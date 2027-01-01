//! The GOCACHEPROG program: it translates between the go command and the
//! daemon, and keeps the build going without one.

mod fallback;
mod protocol;
mod spool;

use std::io::{self, BufRead, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::metrics::Histogram;
use crate::unanswered::Unanswered;
use crate::wire::{CallError, ClientReport, Conn, Hello, Op, Reply, Request, Response};
use crate::{files, os, store::OutputId};
use fallback::FallbackNotice;
use protocol::{Command, Reader};
use spool::Spool;

pub struct Config {
    pub socket: PathBuf,
    pub fallback_dir: PathBuf,
    pub log_dir: PathBuf,
    /// How long a reply of the daemon may take before the client builds on
    /// without it.
    pub rpc_timeout: Duration,
    // Test only: answer the go command with an error.
    pub inject_get_err: bool,
    pub inject_put_err: bool,
}

struct Client {
    config: Config,
    daemon: Conn,
    /// Where the daemon wants bodies; None without a daemon.
    tmp_dir: Option<PathBuf>,
    unanswered_requests: Unanswered,
    fallback_notice: Arc<FallbackNotice>,
    report: Mutex<ClientReport>,
}

type Histograms = fn(&mut ClientReport) -> &mut Histogram;

/// Serves the go command on input and stdout until it says close or closes the
/// stream.
pub fn run(config: Config, input: impl BufRead) -> Result<(), String> {
    respond(protocol::Response { known_commands: true, ..Default::default() });
    let client = Arc::new(Client::connect(config)?);
    let mut reader = Reader::new(input);
    loop {
        // go list ends the stream without a close.
        let Some(request) = reader.next()? else {
            client.finish();
            return Ok(());
        };
        match request.command {
            Command::Get => client.clone().get(request.id, request.action_id),
            Command::Put => client.clone().put(&mut reader, request)?,
            Command::Close => {
                client.finish();
                respond(protocol::Response { id: request.id, ..Default::default() });
                return Ok(());
            }
        }
    }
}

/// One write per message, so the go command never reads half of one.
fn respond(response: protocol::Response) {
    let mut output = io::stdout().lock();
    if let Err(error) = output.write_all(response.encode().as_bytes()).and_then(|()| output.flush()) {
        eprintln!("go-cache-daemon: write to the go command: {error}");
    }
}

/// The closest directory from cwd upwards holding .git, else cwd.
fn worktree_of(cwd: &Path) -> &Path {
    cwd.ancestors().find(|dir| dir.join(".git").symlink_metadata().is_ok()).unwrap_or(cwd)
}

impl Client {
    /// Fails only on a broken setup; an unreachable daemon is not an error.
    fn connect(config: Config) -> Result<Client, String> {
        let fallback_notice = Arc::new(FallbackNotice::new(config.log_dir.clone()));
        let cwd = os::working_dir().map_err(|e| format!("working directory: {e}"))?;
        let hello = Hello {
            pid: i64::from(std::process::id()),
            cwd: files::path_text(&cwd)?,
            worktree: files::path_text(worktree_of(&cwd))?,
            session: std::env::var("CLAUDE_CODE_SESSION_ID").unwrap_or_default(),
        };
        let deadline = Instant::now() + config.rpc_timeout;
        let greeted = Conn::dial_before(&config.socket, Some(config.rpc_timeout), Some(deadline))
            .map_err(|e| match e.kind() {
                io::ErrorKind::TimedOut => CallError::TimedOut(format!("dial {}: {e}", config.socket.display())),
                _ => CallError::Unreachable(format!("dial {}: {e}", config.socket.display())),
            })
            .and_then(|daemon| {
                let response = daemon
                    .ask_before(Request { op: Op::Hello, hello: Some(hello), ..Default::default() }, Some(deadline))
                    .map_err(|cause| match cause {
                        CallError::Refused(message) => CallError::Unreachable(message),
                        other => other,
                    })?;
                Ok((daemon, response.tmp_dir))
            });
        let (daemon, tmp_dir) = match greeted {
            Ok((daemon, tmp_dir)) => (daemon, Some(PathBuf::from(tmp_dir))),
            Err(cause) => {
                fallback_notice.warn_and_record_failure(&Op::Hello, &cause);
                (Conn::unreachable(cause), None)
            }
        };
        Ok(Client {
            config,
            daemon,
            tmp_dir,
            unanswered_requests: Unanswered::default(),
            fallback_notice,
            report: Mutex::default(),
        })
    }

    /// Calls the daemon and measures the round trip of an answered request.
    fn call(self: &Arc<Self>, histogram: Histograms, request: Request, done: impl FnOnce(Reply) + Send + 'static) {
        let client = self.clone();
        let start = Instant::now();
        let op = request.op.clone();
        self.daemon.call(request, move |reply| {
            match &reply {
                Ok(_) => histogram(&mut client.report.lock().unwrap()).observe(start.elapsed()),
                Err(cause) => client.fallback_notice.warn_and_record_failure(&op, cause),
            }
            done(reply);
        });
    }

    fn get(self: Arc<Self>, id: i64, action_id: Vec<u8>) {
        if self.config.inject_get_err {
            return respond(protocol::Response { id, err: "injected get error".into(), ..Default::default() });
        }
        self.unanswered_requests.begin();
        let client = self.clone();
        let request = Request { op: Op::Get, action_id, ..Default::default() };
        self.call(
            |report| &mut report.rtt_get,
            request,
            move |reply| {
                respond(match reply {
                    Ok(response) if !response.miss => hit(id, response),
                    _ => protocol::Response { id, miss: true, ..Default::default() },
                });
                client.unanswered_requests.end();
            },
        );
    }

    /// Reads the body before the next request can be read; the daemon stores it
    /// while later requests are served.
    fn put(self: Arc<Self>, reader: &mut Reader<impl BufRead>, request: protocol::Request) -> Result<(), String> {
        let failure = self.daemon.failure();
        if let Some(cause) = &failure {
            self.fallback_notice.warn_and_record_failure(&Op::Put, cause);
        }
        let tmp_dir = self.tmp_dir.clone().filter(|_| failure.is_none());
        let mut body = Spool::new(self.config.fallback_dir.clone(), tmp_dir, self.fallback_notice.clone());
        if request.body_size > 0 {
            reader.copy_body(&mut body, request.body_size)?;
        }
        self.unanswered_requests.begin();
        self.store(request, body);
        Ok(())
    }

    fn store(self: Arc<Self>, request: protocol::Request, body: Spool) {
        if self.config.inject_put_err {
            return self.answer_put(request.id, Err("injected put error".into()));
        }
        if let Some(error) = body.error() {
            return self.answer_put(request.id, Err(error));
        }
        if body.in_fallback() {
            return self.publish(request, body);
        }
        let tmp_path = match body.path_text() {
            Ok(path) => path,
            Err(error) => return self.answer_put(request.id, Err(error)),
        };
        let put = Request {
            op: Op::Put,
            action_id: request.action_id.clone(),
            output_id: request.output_id.clone(),
            size: request.body_size,
            tmp_path,
            ..Default::default()
        };
        let client = self.clone();
        self.call(
            |report| &mut report.rtt_put,
            put,
            move |reply| match reply {
                Ok(response) => client.answer_put(request.id, Ok(response.disk_path)),
                Err(_) => client.publish(request, body),
            },
        );
    }

    fn publish(&self, request: protocol::Request, body: Spool) {
        let published = OutputId::from_bytes(&request.output_id).and_then(|output| body.publish(&output.to_string()));
        self.answer_put(request.id, published);
    }

    fn answer_put(&self, id: i64, stored: Result<String, String>) {
        respond(match stored {
            Ok(disk_path) => protocol::Response { id, disk_path, ..Default::default() },
            Err(err) => protocol::Response { id, err, ..Default::default() },
        });
        self.unanswered_requests.end();
    }

    fn finish(&self) {
        self.unanswered_requests.wait();
        let mut report = self.report.lock().unwrap().clone();
        match os::own_cpu_seconds() {
            Ok(cpu_seconds) => report.cpu_seconds = cpu_seconds,
            Err(error) => eprintln!("go-cache-daemon: getrusage: {error}"),
        }
        let close = Request { op: Op::Close, report: Some(report), ..Default::default() };
        if let Err(cause) = self.daemon.ask(close) {
            self.fallback_notice.warn_and_record_failure(&Op::Close, &cause);
        }
    }
}

fn hit(id: i64, response: Response) -> protocol::Response {
    protocol::Response {
        id,
        output_id: response.output_id,
        size: response.size,
        time: response.time,
        disk_path: response.disk_path,
        ..Default::default()
    }
}
