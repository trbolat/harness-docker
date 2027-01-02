//! Serves one Store to many client processes over a unix socket.

mod background;
mod caller;
mod connection;
mod control;
mod events;
mod export_leases;
mod fallback;
mod idle;
mod recording;
mod session;
mod stale;
mod stats;
mod trimming;
mod watch;

use std::collections::{BTreeMap, HashMap};
use std::io::{self, Read};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, mpsc};
use std::thread;
use std::time::{Duration, Instant};

use crate::logs::{EventLog, LineFile, LogDir, Source};
use crate::store::{self, Store};
use background::Background;
use export_leases::ExportLeases;
use fallback::FallbackFiles;
use stale::StaleRuns;
use stats::Activity;
use trimming::{Trim, Trimming};

/// A stopping daemon gives open clients this long to finish.
const SHUTDOWN_GRACE: Duration = Duration::from_secs(10);

pub struct Config {
    pub socket: PathBuf,
    pub store: store::Config,
    pub fallback_dir: PathBuf,
    pub log_dir: PathBuf,
    pub stats_interval: Duration,
    /// How long without a client before the RAM tier is emptied.
    pub idle_shrink: Duration,
    /// Writes the admitted RAM entries to disk on a clean stop.
    pub flush_on_shutdown: bool,
    pub inject_delay: Duration,
    /// How often removed worktree roots are looked for and forgotten. None
    /// looks for none.
    pub watch_worktrees: Option<Duration>,
    /// Echoed in the stats, so a sample names what produced it.
    pub flags: BTreeMap<String, String>,
}

struct Daemon {
    store: Store,
    stats_log: LineFile,
    events: EventLog,
    run_started: i64,
    stale: StaleRuns,
    fallback: FallbackFiles,
    inject_delay: Duration,
    flags: BTreeMap<String, String>,
    stop: mpsc::Sender<Stop>,
    sessions: Mutex<Sessions>,
    export_leases: ExportLeases,
    session_ended: Condvar,
    trim_requests: mpsc::SyncSender<Trim>,
}

#[derive(Default)]
struct Sessions {
    stopping: bool,
    activity: Activity,
    /// The live connections of every worktree root a hello named.
    roots: HashMap<String, i64>,
    /// When the last client closed or the files of an exited caller were
    /// released; None while a client is live or nobody has used the daemon.
    idle_since: Option<Instant>,
}

/// Why the daemon stops serving.
enum Stop {
    Requested,
    AcceptFailed(io::Error),
}

/// The socket file, removed when the daemon stops listening on it.
struct SocketFile(PathBuf);

impl Drop for SocketFile {
    fn drop(&mut self) {
        crate::files::remove(&self.0);
    }
}

/// Serves until `signalled` becomes readable or a client asks for a shutdown.
pub fn run(config: Config, mut signalled: UnixStream) -> Result<(), String> {
    let listener = listen(&config.socket).map_err(|e| e.to_string())?;
    let socket_file = SocketFile(config.socket.clone());
    let log_dir = LogDir::open(&config.log_dir).map_err(|e| format!("log directory: {e}"))?;
    let stats_log = log_dir.stats().map_err(|e| format!("stats log: {e}"))?;
    let events = log_dir.events(Source::Daemon).map_err(|e| format!("events log: {e}"))?;
    let run_started = crate::timestamp::now_unix_nanos();
    let ram_dir = config.store.ram_dir.clone();
    // Opened only once the socket is ours: its disk tier rebuild and the
    // directories it creates belong to the one serving daemon.
    let store = Store::open(config.store, run_started).map_err(|e| format!("open the store: {e}"))?;
    let restored_roots: HashMap<String, i64> = store.worktree_roots().into_iter().map(|root| (root, 0)).collect();
    let stale = StaleRuns::discover(&ram_dir, run_started).map_err(|e| format!("stale RAM directories: {e}"))?;
    let fallback =
        FallbackFiles::new(config.fallback_dir, run_started).map_err(|e| format!("fallback directory: {e}"))?;
    let (stop, stopped) = mpsc::channel();
    let (trim_requests, asked_trims) = trimming::channel();
    let daemon = Arc::new(Daemon {
        store,
        stats_log,
        events,
        run_started,
        stale,
        fallback,
        inject_delay: config.inject_delay,
        flags: config.flags,
        stop: stop.clone(),
        sessions: Mutex::new(Sessions { roots: restored_roots, ..Sessions::default() }),
        export_leases: ExportLeases::default(),
        session_ended: Condvar::new(),
        trim_requests,
    });
    let signal_stop = stop.clone();
    thread::spawn(move || {
        if signalled.read(&mut [0]).is_ok() {
            // The daemon is already gone when nobody receives.
            let _ = signal_stop.send(Stop::Requested);
        }
    });
    daemon.record_start();
    // A container restart leaves no earlier client behind, so the old run's RAM
    // directories can go before the first client of this run connects.
    daemon.remove_stale_runs();
    // The stats log is kept up through the drain and the flush.
    let recording = recording::start(daemon.clone(), config.stats_interval);
    let mut housekeeping: Vec<Background> = Vec::new();
    if let Some(every) = config.watch_worktrees {
        housekeeping.push(watch::start(daemon.clone(), every));
    }
    housekeeping.push(idle::start(daemon.clone(), config.idle_shrink));
    // Clients closing during the drain still ask for a trim.
    let trimming = Trimming::start(daemon.clone(), asked_trims);
    let closing = Arc::new(AtomicBool::new(false));
    let accepting = {
        let (daemon, closing) = (daemon.clone(), closing.clone());
        thread::spawn(move || daemon.accept(listener, &closing, stop))
    };
    eprintln!("serving on {}: {:?}", config.socket.display(), daemon.flags);

    let accept_error = match stopped.recv() {
        Ok(Stop::Requested) => {
            // A blocked accept is only woken by a connection.
            closing.store(true, Ordering::SeqCst);
            wake_accept(&config.socket)?;
            None
        }
        Ok(Stop::AcceptFailed(error)) => Some(error),
        Err(error) => return Err(format!("wait for a stop: {error}")),
    };
    accepting.join().map_err(|_| "the accepting thread panicked".to_owned())?;
    drop(socket_file);

    for thread in housekeeping {
        thread.stop();
    }
    daemon.drain();
    // No write-back may be under way when the daemon exits, and the last closes
    // may not have asked for their trim yet.
    trimming.stop(&daemon);
    daemon.trim_ram();
    let flushed = if config.flush_on_shutdown { daemon.store.flush() } else { store::TierMoves::default() };
    daemon.record_store_events();
    recording.stop();
    // The last sample is the only one that shows what the flush wrote.
    daemon.record_stats();
    daemon.record_exit(flushed);
    match accept_error {
        Some(error) => Err(format!("accept: {error}")),
        None => Ok(()),
    }
}

/// Wakes the accepting thread so it sees the closing flag. A refused
/// connection means it has already closed the listener.
fn wake_accept(socket: &Path) -> Result<(), String> {
    match UnixStream::connect(socket) {
        Ok(_) => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::ConnectionRefused => Ok(()),
        Err(error) => Err(format!("stop listening: {error}")),
    }
}

/// Takes the socket over from a daemon that died without removing it.
fn listen(socket: &Path) -> io::Result<UnixListener> {
    if UnixStream::connect(socket).is_ok() {
        return Err(io::Error::other(format!("a daemon is already serving {}", socket.display())));
    }
    match std::fs::remove_file(socket) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error),
        _ => {}
    }
    if let Some(dir) = socket.parent().filter(|dir| !dir.as_os_str().is_empty()) {
        std::fs::create_dir_all(dir)?;
    }
    UnixListener::bind(socket)
}

impl Daemon {
    fn accept(self: Arc<Self>, listener: UnixListener, closing: &AtomicBool, stop: mpsc::Sender<Stop>) {
        loop {
            let accepted = listener.accept();
            if closing.load(Ordering::SeqCst) {
                return;
            }
            match accepted {
                Ok((socket, _)) => connection::serve(self.clone(), socket),
                Err(error) => {
                    // The daemon is already stopping when nobody receives.
                    let _ = stop.send(Stop::AcceptFailed(error));
                    return;
                }
            }
        }
    }

    fn drain(&self) {
        let mut sessions = self.sessions.lock().unwrap();
        sessions.stopping = true;
        let (_sessions, waited) = self
            .session_ended
            .wait_timeout_while(sessions, SHUTDOWN_GRACE, |sessions| sessions.activity.clients_live > 0)
            .unwrap();
        if waited.timed_out() {
            eprintln!("stopping with clients still open after {SHUTDOWN_GRACE:?}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_refused_wake_connection_means_the_listener_is_closed() {
        let dir = std::env::temp_dir().join(format!("go-cache-daemon-wake-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let closed = dir.join("closed.sock");
        drop(UnixListener::bind(&closed).unwrap());
        assert!(wake_accept(&closed).is_ok());
        assert!(wake_accept(&dir.join("missing.sock")).is_err());
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
