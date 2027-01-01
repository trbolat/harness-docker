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
        let writer = UnixStream::connect(socket)?;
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
    pub fn call(&self, mut request: Request, done: impl FnOnce(Reply) + Send + 'static) {
        let shared = &self.shared;
        {
            let mut calls = shared.calls.lock().unwrap();
            if let Some(failure) = calls.failure.clone() {
                drop(calls);
                return done(Err(failure));
            }
            calls.last_id += 1;
            request.id = calls.last_id;
            let deadline = shared.rpc_timeout.map(|rpc_timeout| Instant::now() + rpc_timeout);
            calls.pending.insert(request.id, Pending { deadline, done: Box::new(done) });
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

    /// A call that waits for its reply.
    pub fn ask(&self, request: Request) -> Reply {
        let (sender, receiver) = mpsc::sync_channel(1);
        self.call(request, move |reply| {
            // The receiver waits for exactly this one send.
            let _ = sender.send(reply);
        });
        receiver.recv().map_err(|_| CallError::Lost(LOST.to_owned()))?
    }

    /// None while the connection works.
    pub fn failure(&self) -> Option<CallError> {
        self.shared.calls.lock().unwrap().failure.clone()
    }

    /// Returns once the connection to a dialled daemon has ended.
    pub fn wait_closed(&self) {
        let closed = self.shared.closed.lock().unwrap();
        drop(self.shared.ended.wait_while(closed, |closed| !*closed).unwrap());
    }
}

impl Shared {
    fn new(writer: Option<UnixStream>, calls: Calls, rpc_timeout: Option<Duration>) -> Arc<Shared> {
        Arc::new(Shared {
            writer: Mutex::new(writer),
            calls: Mutex::new(calls),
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
            std::mem::take(&mut calls.pending)
        };
        for call in pending.into_values() {
            (call.done)(Err(cause.clone()));
        }
    }

    /// Sleeps to the oldest pending deadline. With nothing pending it sleeps
    /// one timeout, which no later call's deadline can precede, so a call never
    /// has to wake it.
    fn watch_deadlines(&self, rpc_timeout: Duration) {
        loop {
            let now = Instant::now();
            let next = {
                let calls = self.calls.lock().unwrap();
                if calls.failure.is_some() {
                    return;
                }
                calls.pending.values().next().and_then(|call| call.deadline)
            };
            match next {
                Some(deadline) if deadline <= now => {
                    let rpc_timeout = crate::duration::format(rpc_timeout.as_nanos() as i64);
                    return self.fail(CallError::TimedOut(format!("{LOST}: no reply within {rpc_timeout}")));
                }
                Some(deadline) => thread::sleep(deadline - now),
                None => thread::sleep(rpc_timeout),
            }
        }
    }
}
