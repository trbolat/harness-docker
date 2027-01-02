use std::collections::BTreeMap;
use std::io::{self, BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::sync::{Arc, Condvar, Mutex, mpsc};
use std::thread;
use std::time::{Duration, Instant};

use super::{Request, Response};

/// What a call came to: the daemon's response, or why there is none.
pub type Reply = Result<Response, CallError>;

#[derive(Clone, Debug, PartialEq)]
pub enum CallError {
    /// The daemon answered with an error and the connection still works.
    Refused(String),
    /// The daemon was not there to talk to.
    Unreachable(String),
    /// The connection failed while the daemon was alive.
    Lost(String),
    /// The daemon missed the deadline, or a request write blocked past it.
    TimedOut(String),
}

impl std::fmt::Display for CallError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            CallError::Refused(message)
            | CallError::Unreachable(message)
            | CallError::Lost(message)
            | CallError::TimedOut(message) => f.write_str(message),
        }
    }
}

type Done = Box<dyn FnOnce(Reply) + Send>;

const LOST: &str = "daemon connection lost";

/// The calling side: concurrent calls share one connection and are matched to
/// their responses by ID. Once the connection fails, every pending and later
/// call gets that failure.
///
/// A call takes what to do with its reply instead of waiting for it, so a
/// request of the go command needs no thread of its own. With a timeout, a daemon
/// that misses it is given up on. The socket stays open even then, so the
/// daemon keeps the files it already handed to this connection until the
/// process ends.
pub struct Conn {
    shared: Arc<Shared>,
}

struct Shared {
    writer: Mutex<Option<UnixStream>>,
    calls: Mutex<Calls>,
    calls_changed: Condvar,
    rpc_timeout: Option<Duration>,
    closed: Mutex<bool>,
    ended: Condvar,
}

#[derive(Default)]
struct Calls {
    last_id: i64,
    /// Ordered by ID, and so by deadline.
    pending: BTreeMap<i64, Pending>,
    failure: Option<CallError>,
}

struct Pending {
    deadline: Option<Instant>,
    done: Done,
}

impl Conn {
    pub fn dial(socket: &Path, rpc_timeout: Option<Duration>) -> io::Result<Conn> {
        let deadline = rpc_timeout.map(|rpc_timeout| Instant::now() + rpc_timeout);
        Conn::dial_before(socket, rpc_timeout, deadline)
    }

    /// Connects and starts the response readers, giving up on the connect once
    /// `deadline` passes.
    pub fn dial_before(socket: &Path, rpc_timeout: Option<Duration>, deadline: Option<Instant>) -> io::Result<Conn> {
        let writer = connect_before(socket, deadline)?;
        // Releases a write the daemon is not reading.
        writer.set_write_timeout(rpc_timeout)?;
        let reader = writer.try_clone()?;
        let shared = Shared::new(Some(writer), Calls::default(), rpc_timeout);
        let responses = shared.clone();
        thread::Builder::new().spawn(move || responses.read_responses(reader))?;
        if let Some(rpc_timeout) = rpc_timeout {
            let watched = shared.clone();
            thread::Builder::new().spawn(move || watched.watch_deadlines(rpc_timeout))?;
        }
        Ok(Conn { shared })
    }

    /// Stands for a daemon that could not be dialled: every call fails.
    pub fn unreachable(cause: CallError) -> Conn {
        let calls = Calls { failure: Some(cause), ..Calls::default() };
        Conn { shared: Shared::new(None, calls, None) }
    }

    /// `done` runs on whichever thread learns the reply.
    pub fn call(&self, request: Request, done: impl FnOnce(Reply) + Send + 'static) {
        self.call_before(request, None, done);
    }

    fn call_before(&self, mut request: Request, deadline: Option<Instant>, done: impl FnOnce(Reply) + Send + 'static) {
        let shared = &self.shared;
        {
            let mut calls = shared.calls.lock().unwrap();
            if let Some(failure) = calls.failure.clone() {
                drop(calls);
                return done(Err(failure));
            }
            calls.last_id += 1;
            request.id = calls.last_id;
            let deadline = deadline.or_else(|| shared.rpc_timeout.map(|rpc_timeout| Instant::now() + rpc_timeout));
            calls.pending.insert(request.id, Pending { deadline, done: Box::new(done) });
            shared.calls_changed.notify_all();
        }
        let line = request.encode();
        let written = match shared.writer.lock().unwrap().as_mut() {
            Some(writer) => writer.write_all(line.as_bytes()),
            None => Err(io::ErrorKind::NotConnected.into()),
        };
        if let Err(error) = written {
            let cause = format!("{LOST}: {error}");
            if matches!(error.kind(), io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut) {
                shared.fail(CallError::TimedOut(cause));
            } else {
                shared.fail(CallError::Lost(cause));
            }
        }
    }

    pub fn ask(&self, request: Request) -> Reply {
        self.ask_before(request, None)
    }

    /// Asks with an explicit deadline instead of one measured from the call.
    pub fn ask_before(&self, request: Request, deadline: Option<Instant>) -> Reply {
        let (sender, receiver) = mpsc::sync_channel(1);
        self.call_before(request, deadline, move |reply| {
            // The receiver waits for exactly this one send.
            let _ = sender.send(reply);
        });
        receiver.recv().map_err(|_| CallError::Lost(LOST.to_owned()))?
    }

    pub fn failure(&self) -> Option<CallError> {
        self.shared.calls.lock().unwrap().failure.clone()
    }

    /// Returns once the connection to a dialled daemon has ended.
    pub fn wait_closed(&self) {
        let closed = self.shared.closed.lock().unwrap();
        drop(self.shared.ended.wait_while(closed, |closed| !*closed).unwrap());
    }
}

fn connect_before(socket: &Path, deadline: Option<Instant>) -> io::Result<UnixStream> {
    let Some(deadline) = deadline else { return UnixStream::connect(socket) };
    let left = deadline.saturating_duration_since(Instant::now());
    if left.is_zero() {
        return Err(io::Error::new(io::ErrorKind::TimedOut, "connect deadline passed"));
    }
    let (sender, receiver) = mpsc::sync_channel(1);
    let path = socket.to_path_buf();
    thread::Builder::new().spawn(move || {
        let _ = sender.send(UnixStream::connect(&path));
    })?;
    match receiver.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
        Ok(connected) => connected,
        Err(mpsc::RecvTimeoutError::Timeout) => {
            Err(io::Error::new(io::ErrorKind::TimedOut, format!("connect to {} timed out", socket.display())))
        }
        Err(mpsc::RecvTimeoutError::Disconnected) => Err(io::Error::other("connect thread ended")),
    }
}

impl Shared {
    fn new(writer: Option<UnixStream>, calls: Calls, rpc_timeout: Option<Duration>) -> Arc<Shared> {
        Arc::new(Shared {
            writer: Mutex::new(writer),
            calls: Mutex::new(calls),
            calls_changed: Condvar::new(),
            rpc_timeout,
            closed: Mutex::new(false),
            ended: Condvar::new(),
        })
    }

    fn read_responses(&self, socket: UnixStream) {
        let mut lines = BufReader::new(socket);
        let mut line = String::new();
        let cause = loop {
            line.clear();
            match lines.read_line(&mut line) {
                Ok(0) => break CallError::Lost(LOST.to_owned()),
                Ok(_) => {}
                Err(error) => break CallError::Lost(format!("{LOST}: {error}")),
            }
            match Response::decode(&line) {
                Ok(response) => self.deliver(response),
                Err(error) => break CallError::Lost(format!("{LOST}: {error}")),
            }
        };
        self.fail(cause);
        *self.closed.lock().unwrap() = true;
        self.ended.notify_all();
    }

    fn deliver(&self, response: Response) {
        let pending = self.calls.lock().unwrap().pending.remove(&response.id);
        let Some(pending) = pending else { return };
        if response.err.is_empty() {
            (pending.done)(Ok(response));
        } else {
            (pending.done)(Err(CallError::Refused(format!("daemon: {}", response.err))));
        }
    }

    fn fail(&self, cause: CallError) {
        let pending = {
            let mut calls = self.calls.lock().unwrap();
            if calls.failure.is_some() {
                return;
            }
            calls.failure = Some(cause.clone());
            self.calls_changed.notify_all();
            std::mem::take(&mut calls.pending)
        };
        for call in pending.into_values() {
            (call.done)(Err(cause.clone()));
        }
    }

    /// Sleeps to the oldest pending deadline and is woken when one is added.
    fn watch_deadlines(&self, rpc_timeout: Duration) {
        loop {
            let now = Instant::now();
            let calls = self.calls.lock().unwrap();
            if calls.failure.is_some() {
                return;
            }
            let next = calls.pending.values().filter_map(|call| call.deadline).min();
            let wait = match next {
                Some(deadline) if deadline <= now => {
                    drop(calls);
                    let rpc_timeout = crate::duration::format(rpc_timeout.as_nanos() as i64);
                    return self.fail(CallError::TimedOut(format!("{LOST}: no reply within {rpc_timeout}")));
                }
                Some(deadline) => deadline - now,
                None => rpc_timeout,
            };
            let _ = self.calls_changed.wait_timeout(calls, wait).unwrap();
        }
    }
}
