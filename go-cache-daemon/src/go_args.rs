//! Reads the command line of a go command.

use std::ffi::OsString;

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
