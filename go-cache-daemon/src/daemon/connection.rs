//! One peer. It becomes a cache client, which holds pins, by saying hello; the
//! others only control the daemon.
//!
//! The threads of a connection take turns at reading: the one that read a
//! request passes the reading on and answers the request itself. So a request
//! never waits for a slower one, nor for a thread to be woken before its work
//! starts, and a connection grows as many threads as it has requests at once.

use std::io::{BufRead, BufReader, Write};
use std::net::Shutdown;
use std::os::unix::net::UnixStream;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread;

use super::session::Session;
use super::{Daemon, Stop};
use crate::wire::{Op, Request, Response};

struct Connection {
    daemon: Arc<Daemon>,
    reading: Mutex<Reading>,
    /// The threads waiting for their turn to read.
    followers: AtomicUsize,
    writer: Mutex<UnixStream>,
    /// The requests being answered.
    in_flight: Mutex<usize>,
    none_in_flight: Condvar,
}

/// What belongs to the thread whose turn it is.
struct Reading {
    lines: BufReader<UnixStream>,
    line: String,
    session: Option<Arc<Session>>,
    closed: bool,
    finished: bool,
}

/// A request to answer while the others go on.
enum Work {
    Entry(Arc<Session>, Request),
    Control(Request),
}

pub(super) fn serve(daemon: Arc<Daemon>, socket: UnixStream) {
    let reader = match socket.try_clone() {
        Ok(reader) => reader,
        Err(error) => return eprintln!("serve a connection: {error}"),
    };
    let reading =
        Reading { lines: BufReader::new(reader), line: String::new(), session: None, closed: false, finished: false };
    let connection = Arc::new(Connection {
        daemon,
        reading: Mutex::new(reading),
        followers: AtomicUsize::new(0),
        writer: Mutex::new(socket),
        in_flight: Mutex::new(0),
        none_in_flight: Condvar::new(),
    });
    connection.add_thread();
}

impl Connection {
    fn add_thread(self: &Arc<Self>) {
        let connection = self.clone();
        if let Err(error) = thread::Builder::new().spawn(move || connection.take_turns()) {
            eprintln!("serve a connection: {error}");
            self.shut_down();
        }
    }

    fn take_turns(self: Arc<Self>) {
        loop {
            self.followers.fetch_add(1, Ordering::SeqCst);
            let mut reading = self.reading.lock().unwrap();
            self.followers.fetch_sub(1, Ordering::SeqCst);
            let work = loop {
                if reading.finished {
                    return;
                }
                let Some(request) = reading.next_request() else {
                    return self.finish(&mut reading);
                };
                if let Some(work) = self.dispatch(&mut reading, request) {
                    break work;
                }
            };
            *self.in_flight.lock().unwrap() += 1;
            if self.followers.load(Ordering::SeqCst) == 0 {
                self.add_thread();
            }
            drop(reading);
            self.answer(work);
            let mut in_flight = self.in_flight.lock().unwrap();
            *in_flight -= 1;
            if *in_flight == 0 {
                self.none_in_flight.notify_all();
            }
        }
    }

    /// Answers the requests that change the session before the next one is
    /// read, and returns every other one.
    fn dispatch(&self, reading: &mut Reading, request: Request) -> Option<Work> {
        match request.op {
            Op::Hello => self.reply(&request, self.hello(reading, &request)),
            Op::Close => {
                // The pins must outlive every request that takes one.
                self.wait_for_in_flight();
                self.reply(&request, self.close(reading, &request));
                // Asked only after the answer is on its way.
                self.daemon.request_trim();
            }
            Op::Get | Op::Put => match reading.open_session(&request.op) {
                Ok(session) => return Some(Work::Entry(session, request)),
                Err(error) => self.reply(&request, Err(error)),
            },
            _ => return Some(Work::Control(request)),
        }
        None
    }

    fn answer(&self, work: Work) {
        match work {
            Work::Entry(session, request) => {
                let response = self.daemon.serve_entry(&session, &request);
                self.reply(&request, response);
            }
            Work::Control(request) => {
                let response = self.daemon.control(&request);
                self.reply(&request, response);
                // Stopped only after the answer is on its way.
                if request.op == Op::Shutdown {
                    // The daemon is already stopping when nobody receives.
                    let _ = self.daemon.stop.send(Stop::Requested);
                }
            }
        }
    }

    fn reply(&self, request: &Request, response: Result<Response, String>) {
        let mut response = response.unwrap_or_else(|error| {
            eprintln!("{}: {error}", request.op.name());
            self.daemon.record_rpc_error();
            Response { err: error, ..Default::default() }
        });
        response.id = request.id;
        let line = response.encode();
        let written = self.writer.lock().unwrap().write_all(line.as_bytes());
        if let Err(error) = written {
            eprintln!("write response: {error}");
            self.shut_down();
        }
    }

    /// Ends the reading; the socket is useless once a write failed.
    fn shut_down(&self) {
        if let Err(error) = self.writer.lock().unwrap().shutdown(Shutdown::Both) {
            eprintln!("close the connection: {error}");
        }
    }

    fn hello(&self, reading: &mut Reading, request: &Request) -> Result<Response, String> {
        if reading.session.is_some() {
            return Err("second hello on one connection".into());
        }
        let hello = request.hello.as_ref().ok_or("hello without content")?;
        reading.session = Some(Arc::new(self.daemon.begin(hello.clone())?));
        let tmp_dir = self.daemon.store.ram_tmp_dir();
        let tmp_dir = tmp_dir.to_str().ok_or_else(|| format!("{tmp_dir:?} is not UTF-8"))?;
        Ok(Response { tmp_dir: tmp_dir.to_owned(), ..Default::default() })
    }

    fn close(&self, reading: &mut Reading, request: &Request) -> Result<Response, String> {
        let session = reading.open_session(&request.op)?;
        self.daemon.add_report(request.report.as_ref());
        reading.closed = true;
        self.daemon.end(&session);
        Ok(Response::default())
    }

    fn wait_for_in_flight(&self) {
        let in_flight = self.in_flight.lock().unwrap();
        drop(self.none_in_flight.wait_while(in_flight, |in_flight| *in_flight > 0).unwrap());
    }

    /// Ends the session of a client that went away without a close.
    fn finish(&self, reading: &mut Reading) {
        self.wait_for_in_flight();
        reading.finished = true;
        if let Some(session) = reading.session.as_ref().filter(|_| !reading.closed) {
            let hello = &session.hello;
            eprintln!(
                "client dropped without close: pid {}, worktree {}, session {:?}",
                hello.pid, hello.worktree, hello.session
            );
            self.daemon.end(session);
            self.daemon.request_trim();
        }
    }
}

impl Reading {
    /// None once the stream is over or unreadable.
    fn next_request(&mut self) -> Option<Request> {
        self.line.clear();
        match self.lines.read_line(&mut self.line) {
            Ok(0) => return None,
            Ok(_) => {}
            Err(error) => {
                eprintln!("read request: {error}");
                return None;
            }
        }
        Request::decode(&self.line).map_err(|error| eprintln!("read request: {error}")).ok()
    }

    fn open_session(&self, op: &Op) -> Result<Arc<Session>, String> {
        match &self.session {
            Some(session) if !self.closed => Ok(session.clone()),
            _ => Err(format!("{} without an open session", op.name())),
        }
    }
}
