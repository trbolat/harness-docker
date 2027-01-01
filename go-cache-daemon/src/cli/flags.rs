//! The parts of Go's flag package the command line relies on.

use std::collections::BTreeMap;
use std::time::Duration;

use super::Failure;

/// Flags with this prefix exist for tests and are left out of the usage text.
const HIDDEN_PREFIX: &str = "inject-";

#[derive(Clone, Copy)]
pub enum Kind {
    Text,
    Bool,
    Duration,
}

struct Flag {
    kind: Kind,
    value: String,
    given: bool,
    usage: &'static str,
}

pub struct FlagSet {
    name: &'static str,
    flags: BTreeMap<&'static str, Flag>,
    args: Vec<String>,
}

impl FlagSet {
    pub fn new(name: &'static str, defined: &[(&'static str, Kind, &'static str)]) -> FlagSet {
        let flags = defined
            .iter()
            .map(|&(name, kind, usage)| {
                let value = match kind {
                    Kind::Text => String::new(),
                    Kind::Bool => "false".into(),
                    Kind::Duration => "0s".into(),
                };
                (name, Flag { kind, value, given: false, usage })
            })
            .collect();
        FlagSet { name, flags, args: Vec::new() }
    }

    /// Flags come first; the first other argument ends them.
    pub(super) fn parse(&mut self, args: &[String]) -> Result<(), Failure> {
        let mut rest = args.iter();
        while let Some(arg) = rest.next() {
            if arg == "--" {
                break;
            }
            let Some(flag) = arg.strip_prefix('-').filter(|flag| !flag.is_empty()) else {
                self.args.push(arg.clone());
                break;
            };
            let flag = flag.strip_prefix('-').unwrap_or(flag);
            if flag.starts_with(['-', '=']) {
                return Err(Failure::Failed(format!("bad flag syntax: {arg}")));
            }
            let (name, value) = match flag.split_once('=') {
                Some((name, value)) => (name, Some(value.to_owned())),
                None => (flag, None),
            };
            self.set(name, value, &mut rest)?;
        }
        self.args.extend(rest.cloned());
        Ok(())
    }

    fn set<'a>(
        &mut self,
        name: &str,
        value: Option<String>,
        rest: &mut impl Iterator<Item = &'a String>,
    ) -> Result<(), Failure> {
        let Some(flag) = self.flags.get_mut(name) else {
            let help = name == "help" || name == "h";
            let error = format!("flag provided but not defined: -{name}");
            if !help {
                eprintln!("{error}");
            }
            self.print_usage();
            return Err(if help { Failure::Help } else { Failure::Failed(error) });
        };
        let value = match (value, flag.kind) {
            (Some(value), _) => value,
            (None, Kind::Bool) => "true".into(),
            (None, _) => {
                rest.next().cloned().ok_or_else(|| Failure::Failed(format!("flag needs an argument: -{name}")))?
            }
        };
        let invalid = |why: &str| Failure::Failed(format!("invalid value {value:?} for flag -{name}: {why}"));
        flag.value = match flag.kind {
            Kind::Text => value.clone(),
            Kind::Bool => match value.as_str() {
                "1" | "t" | "T" | "TRUE" | "true" | "True" => "true".into(),
                "0" | "f" | "F" | "FALSE" | "false" | "False" => "false".into(),
                _ => return Err(invalid("parse error")),
            },
            Kind::Duration => crate::duration::format(crate::duration::parse(&value).map_err(|e| invalid(&e))?),
        };
        flag.given = true;
        Ok(())
    }

    fn print_usage(&self) {
        eprintln!("usage of go-cache-daemon {}:", self.name);
        for (name, flag) in self.flags.iter().filter(|(name, _)| !name.starts_with(HIDDEN_PREFIX)) {
            eprintln!("  --{name}\t{}", flag.usage);
        }
    }

    /// Rejects a command line that leaves a flag out: no flag has a default,
    /// so a result always names every setting that produced it.
    pub(super) fn require_all(&self) -> Result<(), Failure> {
        let missing: Vec<String> = self
            .flags
            .iter()
            .filter(|(name, flag)| !name.starts_with(HIDDEN_PREFIX) && (!flag.given || flag.value.is_empty()))
            .map(|(name, _)| format!("--{name} is required"))
            .collect();
        if missing.is_empty() { Ok(()) } else { Err(Failure::Refused(missing.join("\n"))) }
    }

    /// Also rejects a leftover argument, which would otherwise be ignored:
    /// "--flush-on-shutdown false" reads as true followed by "false".
    pub(super) fn require_only_flags(&self) -> Result<(), Failure> {
        self.require_all()?;
        match self.args.first() {
            Some(arg) => Err(Failure::Failed(format!("unexpected argument {arg:?}"))),
            None => Ok(()),
        }
    }

    pub fn text(&self, name: &str) -> &str {
        &self.flags[name].value
    }

    pub fn boolean(&self, name: &str) -> bool {
        self.flags[name].value == "true"
    }

    /// Nanoseconds.
    pub fn duration(&self, name: &str) -> i64 {
        // The value was formatted by set, so it parses.
        crate::duration::parse(&self.flags[name].value).expect("a formatted duration")
    }

    pub fn positive_duration(&self, name: &str) -> Result<Duration, String> {
        let nanos = self.duration(name);
        if nanos <= 0 {
            let value = crate::duration::format(nanos);
            return Err(format!("--{name} {value}: want a positive duration"));
        }
        Ok(Duration::from_nanos(nanos.unsigned_abs()))
    }

    /// Replaces a value, so the echoed one is what was used.
    pub fn replace(&mut self, name: &str, value: String) {
        if let Some(flag) = self.flags.get_mut(name) {
            flag.value = value;
        }
    }

    pub fn args(&self) -> &[String] {
        &self.args
    }

    /// The settings the usage text shows, without the test-only flags.
    pub fn values(&self) -> BTreeMap<String, String> {
        self.flags
            .iter()
            .filter(|(name, _)| !name.starts_with(HIDDEN_PREFIX))
            .map(|(name, flag)| (name.to_string(), flag.value.clone()))
            .collect()
    }
}
