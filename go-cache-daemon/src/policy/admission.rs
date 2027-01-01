/// What admission knows about an entry.
pub struct AdmissionInput {
    pub age_nanos: i64,
    pub hits: i64,
    /// The distinct worktrees that got or put the entry.
    pub worktrees: i64,
    /// The body's length in bytes.
    pub size: i64,
}

/// Whether an entry leaving RAM is written to disk or dropped.
#[derive(Debug)]
pub enum Admission {
    All,
    Never,
    Age(i64),
    Hits(i64),
    Shared(i64),
    /// A body smaller than this.
    SizeBelow(i64),
    AllOf(Vec<Admission>),
    Any(Vec<Admission>),
}

const FORMS: &str = "all, none, age:<dur>, hits:<n>, age-or-hits:<dur>,<n>, shared:<n>, size_lt:<size>, \
     any:<p>+<p>+... or all_of:<p>+<p>+... (lists do not nest)";

impl Admission {
    /// The lists of any and all_of do not nest: one sign separates the parts of
    /// both, so a nested list would have no end.
    pub fn parse(spec: &str) -> Result<Admission, String> {
        match spec.split_once(':').unwrap_or((spec, "")) {
            ("any", list) => parse_parts(list).map(Admission::Any),
            ("all_of", list) => parse_parts(list).map(Admission::AllOf),
            _ => Admission::parse_single(spec),
        }
    }

    /// A form that is not a list.
    fn parse_single(spec: &str) -> Result<Admission, String> {
        let (name, argument) = spec.split_once(':').unwrap_or((spec, ""));
        match (spec, name) {
            ("all", _) => Ok(Admission::All),
            ("none", _) => Ok(Admission::Never),
            (_, "age") => parse_age(argument),
            (_, "hits") => Ok(Admission::Hits(parse_count("hits", argument)?)),
            (_, "shared") => Ok(Admission::Shared(parse_count("shared", argument)?)),
            (_, "size_lt") => crate::bytesize::parse(argument)
                .map(Admission::SizeBelow)
                .map_err(|e| format!("admission size_lt: {e}")),
            (_, "age-or-hits") => {
                let (age, hits) = argument.split_once(',').unwrap_or((argument, ""));
                Ok(Admission::Any(vec![parse_age(age)?, Admission::Hits(parse_count("hits", hits)?)]))
            }
            _ => Err(format!("admission {spec:?}: want {FORMS}")),
        }
    }

    pub fn admits(&self, input: &AdmissionInput) -> bool {
        match self {
            Admission::All => true,
            Admission::Never => false,
            Admission::Age(min) => input.age_nanos >= *min,
            Admission::Hits(min) => input.hits >= *min,
            Admission::Shared(min) => input.worktrees >= *min,
            Admission::SizeBelow(limit) => input.size < *limit,
            Admission::AllOf(admissions) => admissions.iter().all(|admission| admission.admits(input)),
            Admission::Any(admissions) => admissions.iter().any(|admission| admission.admits(input)),
        }
    }
}

fn parse_parts(list: &str) -> Result<Vec<Admission>, String> {
    list.split('+').map(Admission::parse_single).collect()
}

fn parse_age(duration: &str) -> Result<Admission, String> {
    crate::duration::parse(duration).map(Admission::Age).map_err(|e| format!("admission age: {e}"))
}

fn parse_count(name: &str, count: &str) -> Result<i64, String> {
    count.parse().map_err(|e| format!("admission {name}: {count:?}: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    // A list inside a list has no end the parser could see, so it is refused
    // rather than read as something the caller did not mean.
    #[test]
    fn refuses_nested_lists_and_sizes_that_are_none() {
        for spec in [
            "any:shared:2+all_of:hits:2+size_lt:1MB",
            "all_of:any:hits:2+shared:2",
            "any:any:hits:2",
            "all_of:",
            "size_lt:0",
            "size_lt:small",
            "size_lt",
        ] {
            assert!(Admission::parse(spec).is_err(), "{spec:?}: {:?}", Admission::parse(spec));
        }
    }
}
