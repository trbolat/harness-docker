use std::io::Write;
use std::path::Path;

use super::{Failure, FlagSet, Kind};
use crate::report::Window;
use crate::{duration, timestamp};

pub(super) fn run(args: &[String]) -> Result<(), Failure> {
    let mut flags = FlagSet::new(
        "report",
        &[
            ("log-dir", Kind::Text, "log directory of the daemon"),
            ("since", Kind::Text, "start of the window: how long ago (24h) or an RFC 3339 time"),
            ("until", Kind::Text, "end of the window: now or an RFC 3339 time"),
        ],
    );
    flags.parse(args)?;
    flags.require_only_flags()?;
    let window = window(flags.text("since"), flags.text("until"), timestamp::now_unix_nanos())?;
    let report = crate::report::report(Path::new(flags.text("log-dir")), &window)?;
    std::io::stdout().write_all(report.as_bytes()).map_err(|e| Failure::Failed(e.to_string()))
}

fn window(since: &str, until: &str, now: i64) -> Result<Window, String> {
    let until = match until {
        "now" => now,
        time => timestamp::parse_rfc3339(time).map_err(|e| format!("--until: {e}, or now"))?,
    };
    let since = match duration::parse(since) {
        Ok(ago) if ago > 0 => now - ago,
        Ok(_) => return Err(format!("--since {since}: want a positive duration")),
        Err(_) => timestamp::parse_rfc3339(since).map_err(|e| format!("--since: {e}, or a duration like 24h"))?,
    };
    if since >= until {
        return Err("--since is not before --until".into());
    }
    Ok(Window { since, until })
}
