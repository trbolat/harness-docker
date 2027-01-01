//! What the crate needs from the system beyond the standard library, declared
//! against the C library the standard library already links.

use std::ffi::{c_int, c_void};
use std::io;
use std::os::fd::IntoRawFd;
use std::os::unix::fs::MetadataExt;
use std::os::unix::net::UnixStream;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicI32, Ordering};

const SIGINT: c_int = 2;
const SIGTERM: c_int = 15;
const SIGCHLD: c_int = 17;
const SIG_ERR: usize = usize::MAX;
const RUSAGE_SELF: c_int = 0;

#[repr(C)]
struct Timeval {
    seconds: i64,
    micros: i64,
}

/// `struct rusage` of 64-bit Linux.
#[repr(C)]
struct Rusage {
    user: Timeval,
    system: Timeval,
    rest: [i64; 14],
}

unsafe extern "C" {
    fn signal(signum: c_int, handler: usize) -> usize;
    fn write(fd: c_int, buffer: *const c_void, count: usize) -> isize;
    fn kill(pid: c_int, signum: c_int) -> c_int;
    fn getrusage(who: c_int, usage: *mut Rusage) -> c_int;
}

static SIGNAL_PIPE: AtomicI32 = AtomicI32::new(-1);

extern "C" fn on_signal(signum: c_int) {
    // write is async-signal-safe; signal numbers fit in a byte.
    let byte = signum as u8;
    unsafe { write(SIGNAL_PIPE.load(Ordering::Relaxed), (&raw const byte).cast(), 1) };
}

/// Returns a stream that becomes readable on SIGTERM or SIGINT. From now on
/// neither ends the process by itself.
pub fn catch_termination() -> io::Result<UnixStream> {
    catch_signals(&[SIGINT, SIGTERM])
}

/// Like `catch_termination`, and also reports a child that ended or stopped.
pub fn catch_termination_and_child_exit() -> io::Result<UnixStream> {
    catch_signals(&[SIGINT, SIGTERM, SIGCHLD])
}

fn catch_signals(signals: &[c_int]) -> io::Result<UnixStream> {
    let (received, sent) = UnixStream::pair()?;
    sent.set_nonblocking(true)?;
    SIGNAL_PIPE.store(sent.into_raw_fd(), Ordering::Relaxed);
    for &signum in signals {
        let handler = on_signal as extern "C" fn(c_int) as usize;
        if unsafe { signal(signum, handler) } == SIG_ERR {
            return Err(io::Error::last_os_error());
        }
    }
    Ok(received)
}

pub fn is_termination(signum: u8) -> bool {
    [SIGINT, SIGTERM].contains(&c_int::from(signum))
}

pub fn send_signal(pid: u32, signum: u8) -> io::Result<()> {
    if unsafe { kill(pid as c_int, c_int::from(signum)) } != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

/// The user and system time of this process.
pub fn own_cpu_seconds() -> io::Result<f64> {
    let mut usage: Rusage = unsafe { std::mem::zeroed() };
    if unsafe { getrusage(RUSAGE_SELF, &mut usage) } != 0 {
        return Err(io::Error::last_os_error());
    }
    let micros = (usage.user.seconds + usage.system.seconds) * 1_000_000 + usage.user.micros + usage.system.micros;
    Ok(micros as f64 / 1e6)
}

/// The working directory as Go's os.Getwd names it: $PWD when it is that
/// directory, so symlinked checkouts keep the name.
pub fn working_dir() -> io::Result<PathBuf> {
    if let Some(named) = std::env::var_os("PWD").map(PathBuf::from)
        && named.is_absolute()
        && let (Ok(named_meta), Ok(actual)) = (std::fs::metadata(&named), std::fs::metadata("."))
        && (named_meta.dev(), named_meta.ino()) == (actual.dev(), actual.ino())
    {
        return Ok(named);
    }
    std::env::current_dir()
}

/// The container's hostname, as `/proc` names it. The name has to be one normal
/// path component, since it becomes a directory name.
pub fn hostname() -> io::Result<String> {
    let text = std::fs::read_to_string("/proc/sys/kernel/hostname")?;
    let name = text.trim_end_matches('\n');
    let mut components = Path::new(name).components();
    match (components.next(), components.next()) {
        (Some(Component::Normal(_)), None) => Ok(name.to_owned()),
        _ => Err(io::Error::other(format!("hostname {name:?} is not one path component"))),
    }
}

/// Go's filepath.Abs.
pub fn absolute(path: &str) -> io::Result<PathBuf> {
    let path = Path::new(path);
    if path.is_absolute() {
        return Ok(clean(path));
    }
    Ok(clean(&working_dir()?.join(path)))
}

/// Go's filepath.Clean for absolute paths: lexical, symlinks are not followed.
pub fn clean(path: &Path) -> PathBuf {
    let mut cleaned = PathBuf::from("/");
    for component in path.components() {
        match component {
            Component::Normal(name) => cleaned.push(name),
            Component::ParentDir => {
                cleaned.pop();
            }
            Component::RootDir | Component::CurDir | Component::Prefix(_) => {}
        }
    }
    cleaned
}
