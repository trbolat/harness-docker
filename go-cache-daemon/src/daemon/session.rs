use std::io;
use std::path::{Path, PathBuf};
use std::thread;
use std::time::Instant;

use super::Daemon;
use super::caller::Caller;
use super::stats::Activity;
use crate::files;
use crate::metrics::Histogram;
use crate::store::{ActionId, Lease, OutputId};
use crate::timestamp::rfc3339_nano;
use crate::wire::{Hello, Op, Request, Response};

/// One cache client connection.
pub(super) struct Session {
    pub hello: Hello,
    pub lease: Lease,
    /// The program that reads the files of this `go list -export` once it has
    /// ended; None for every other go command.
    pub export_caller: Option<Caller>,
}

type ActivityHistogram = fn(&mut Activity) -> &mut Histogram;

impl Daemon {
    pub fn begin_session(&self, hello: Hello) -> Result<Session, String> {
        let export_caller = find_export_caller(hello.pid);
        let mut sessions = self.sessions.lock().unwrap();
        if sessions.stopping {
            return Err("the daemon is stopping".into());
        }
        sessions.activity.clients_total += 1;
        sessions.activity.clients_live += 1;
        sessions.idle_since = None;
        *sessions.roots.entry(hello.worktree.clone()).or_default() += 1;
        let lease = self.store.new_lease(&hello.worktree);
        Ok(Session { hello, lease, export_caller })
    }

    /// Releases the pins, or leaves them to the caller of a `go list -export`,
    /// and removes what the client left half written.
    pub fn end_session(&self, session: &Session) {
        match session.export_caller {
            Some(caller) => self.export_leases.keep(&self.store, caller, session),
            None => self.store.release(&session.lease),
        }
        self.remove_left_behind(session.hello.pid);
        let mut sessions = self.sessions.lock().unwrap();
        sessions.activity.clients_live -= 1;
        if sessions.activity.clients_live == 0 {
            sessions.idle_since = Some(Instant::now());
        }
        *sessions.roots.get_mut(&session.hello.worktree).expect("the root of a live session stays listed") -= 1;
        drop(sessions);
        self.session_ended.notify_all();
    }

    fn remove_left_behind(&self, pid: i64) {
        let prefix = format!("{pid}-");
        let left = std::fs::read_dir(self.store.ram_tmp_dir())
            .and_then(|files| files.map(|file| file.map(|f| f.path())).collect::<std::io::Result<Vec<PathBuf>>>());
        match left {
            Ok(paths) => {
                let of_client = |path: &&PathBuf| {
                    path.file_name().and_then(|n| n.to_str()).is_some_and(|name| name.starts_with(&prefix))
                };
                paths.iter().filter(of_client).for_each(|path| files::remove(path));
            }
            Err(error) => eprintln!("find temporary files: {error}"),
        }
    }

    pub fn serve_entry(&self, session: &Session, request: &Request) -> Result<Response, String> {
        let start = Instant::now();
        if !self.inject_delay.is_zero() {
            thread::sleep(self.inject_delay);
        }
        let action = ActionId::from_bytes(&request.action_id)?;
        let (response, histogram): (Result<Response, String>, ActivityHistogram) = if request.op == Op::Get {
            (self.get(session, action), |activity| &mut activity.service_get)
        } else {
            (self.put(session, action, request), |activity| &mut activity.service_put)
        };
        self.record_store_events();
        let mut sessions = self.sessions.lock().unwrap();
        histogram(&mut sessions.activity).observe(start.elapsed());
        response
    }

    fn get(&self, session: &Session, action: ActionId) -> Result<Response, String> {
        // A failed get is a miss to the go command.
        match self.store.get(&session.lease, action) {
            Ok(Some(hit)) => Ok(Response {
                output_id: hit.output.0.to_vec(),
                size: hit.size,
                time: rfc3339_nano(hit.put_time),
                disk_path: hit.path,
                ..Default::default()
            }),
            Ok(None) => Ok(Response { miss: true, ..Default::default() }),
            Err(error) => Err(error.to_string()),
        }
    }

    fn put(&self, session: &Session, action: ActionId, request: &Request) -> Result<Response, String> {
        let output = OutputId::from_bytes(&request.output_id)?;
        let tmp_path = (!request.tmp_path.is_empty()).then(|| request.tmp_path.as_ref());
        let path = self.store.put(&session.lease, action, output, request.size, tmp_path).map_err(|e| e.to_string())?;
        Ok(Response { disk_path: path, ..Default::default() })
    }
}

/// A go command whose caller cannot be found is served without the protection.
fn find_export_caller(client_pid: i64) -> Option<Caller> {
    match Caller::of_go_list_export(Path::new("/proc"), client_pid) {
        Ok(caller) => caller,
        Err(error) if error.kind() == io::ErrorKind::NotFound => None,
        Err(error) => {
            eprintln!("find the caller of client {client_pid}: {error}");
            None
        }
    }
}
