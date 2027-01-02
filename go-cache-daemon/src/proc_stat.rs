//! What the crate reads of a process's `/proc/<pid>/stat`.

use std::io;
use std::path::Path;

pub struct ProcStat {
    pub parent: u32,
    /// With the process ID this names one process: a reused ID starts later.
    pub start_ticks: u64,
}

impl ProcStat {
    pub fn read(proc_root: &Path, pid: impl std::fmt::Display) -> io::Result<ProcStat> {
        ProcStat::parse(&std::fs::read_to_string(proc_root.join(format!("{pid}/stat")))?)
    }

    /// The 4th and 22nd field, counted after the parenthesized command name,
    /// which may itself contain spaces and parentheses.
    fn parse(stat: &str) -> io::Result<ProcStat> {
        let (_, rest) = stat.rsplit_once(')').ok_or_else(|| io::Error::other("no command name in stat"))?;
        let fields: Vec<&str> = rest.split_whitespace().collect();
        Ok(ProcStat { parent: number(&fields, 1)?, start_ticks: number(&fields, 19)? })
    }
}

fn number<T: std::str::FromStr>(fields: &[&str], index: usize) -> io::Result<T> {
    fields
        .get(index)
        .and_then(|field| field.parse().ok())
        .ok_or_else(|| io::Error::other(format!("no number in field {} of stat", index + 3)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_fields_are_counted_after_the_command_name() {
        let stat = ProcStat::parse("1234 (a) b) R 77 2 3 4 5 6 7 8 9 10 11 12 13 14 15 16 17 18 987654321 20").unwrap();
        assert_eq!((stat.parent, stat.start_ticks), (77, 987_654_321));
        assert!(ProcStat::parse("1234 no-command").is_err());
        assert!(ProcStat::parse("1234 (comm) R 1 2").is_err());
    }
}
