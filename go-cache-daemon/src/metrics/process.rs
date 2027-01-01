use std::io;

use crate::json::Object;

/// Linux reports /proc/<pid>/stat times in USER_HZ, which is 100 on every
/// architecture we run on.
const USER_HZ: f64 = 100.0;

pub struct Process {
    cpu_seconds: f64,
    rss_bytes: i64,
    hwm_bytes: i64,
    kernel_write_bytes: i64,
}

impl Process {
    pub fn read() -> io::Result<Process> {
        Ok(Process {
            cpu_seconds: cpu_seconds()?,
            rss_bytes: proc_field("/proc/self/status", "VmRSS")? << 10,
            hwm_bytes: proc_field("/proc/self/status", "VmHWM")? << 10,
            kernel_write_bytes: kernel_write_bytes()?,
        })
    }

    pub fn write_fields(&self, object: &mut Object) {
        object.float("daemon_cpu_seconds", self.cpu_seconds);
        object.int("daemon_rss_bytes", self.rss_bytes);
        object.int("daemon_hwm_bytes", self.hwm_bytes);
        object.int("kernel_write_bytes", self.kernel_write_bytes);
    }
}

pub fn kernel_write_bytes() -> io::Result<i64> {
    proc_field("/proc/self/io", "write_bytes")
}

fn cpu_seconds() -> io::Result<f64> {
    let stat = std::fs::read_to_string("/proc/self/stat")?;
    // The command name may hold spaces; the numbered fields start after it,
    // with field 3, so utime (14) and stime (15) are at 11 and 12.
    let unexpected = || io::Error::other(format!("unexpected stat line {stat:?}"));
    let (_, rest) = stat.split_once(") ").ok_or_else(unexpected)?;
    let mut ticks = 0u64;
    for index in [11, 12] {
        let field = rest.split_whitespace().nth(index).ok_or_else(unexpected)?;
        ticks += field.parse::<u64>().map_err(|_| unexpected())?;
    }
    Ok(ticks as f64 / USER_HZ)
}

fn proc_field(path: &str, name: &str) -> io::Result<i64> {
    let text = std::fs::read_to_string(path)?;
    let value = text
        .lines()
        .find_map(|line| {
            let (key, values) = line.split_once(':')?;
            (key == name).then(|| values.split_whitespace().next())
        })
        .flatten()
        .ok_or_else(|| io::Error::other(format!("{path} has no {name}")))?;
    value.parse().map_err(|e| io::Error::other(format!("{path} {name} {value:?}: {e}")))
}
