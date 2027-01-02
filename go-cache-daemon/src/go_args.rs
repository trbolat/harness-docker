//! Reads the command line of a go command.

use std::ffi::OsString;

/// Whether the command is a `go list -export`, which prints the paths of cache
/// files. Anything in front of `--` counts as a flag, since telling a flag's
/// value from a package would need the flags go list knows.
pub fn lists_export_files(args: &[OsString]) -> bool {
    let Some(index) = subcommand_position(args).filter(|&index| args[index] == "list") else { return false };
    args[index + 1..]
        .iter()
        .take_while(|&arg| arg != "--")
        .filter_map(|arg| match arg.to_str()? {
            "-export" | "--export" => Some(true),
            flag => bool_flag_value(flag, "-export", "--export"),
        })
        .last()
        .unwrap_or(false)
}

pub fn subcommand_position(args: &[OsString]) -> Option<usize> {
    let mut index = 0;
    while index < args.len() {
        match args[index].to_str() {
            Some("-C" | "--C") => index += 2,
            Some(flag) if flag.starts_with("-C=") || flag.starts_with("--C=") => index += 1,
            _ => return Some(index),
        }
    }
    None
}

pub fn bool_flag_value(flag: &str, short: &str, long: &str) -> Option<bool> {
    let value = flag
        .strip_prefix(short)
        .and_then(|value| value.strip_prefix('='))
        .or_else(|| flag.strip_prefix(long).and_then(|value| value.strip_prefix('=')))?;
    match value {
        "1" | "t" | "T" | "true" | "TRUE" | "True" => Some(true),
        "0" | "f" | "F" | "false" | "FALSE" | "False" => Some(false),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn go_list_export_is_found_in_every_spelling() {
        for (command, exports) in [
            ("list -export ./...", true),
            ("list --export ./...", true),
            ("-C dir list -export", true),
            ("list -f {{.Export}} -deps -export net/http", true),
            ("list -e -compiled=true -export=true -- ./...", true),
            ("list -export=false -export=1 ./...", true),
            ("list -e -compiled=true -export=false -- ./...", false),
            ("list -export -export=false ./...", false),
            ("list -- -export", false),
            ("list ./...", false),
            ("build -export ./...", false),
            ("", false),
        ] {
            let args: Vec<OsString> = command.split_whitespace().map(OsString::from).collect();
            assert_eq!(lists_export_files(&args), exports, "go {command}");
        }
    }
}
