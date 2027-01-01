/// The size under which a body is admitted to disk; the only admission rule.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AdmissionLimit(i64);

impl AdmissionLimit {
    pub fn parse(spec: &str) -> Result<AdmissionLimit, String> {
        let Some(argument) = spec.strip_prefix("size_lt:") else {
            return Err(format!("admission {spec:?}: want size_lt:<size>"));
        };
        crate::bytesize::parse(argument)
            .map(AdmissionLimit)
            .map_err(|error| format!("admission {spec:?}: {error}; want size_lt:<size>"))
    }

    pub fn admits(self, size: i64) -> bool {
        size < self.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_only_the_size_rule_and_names_it_when_refusing() {
        let limit = AdmissionLimit::parse("size_lt:60").unwrap();
        assert!(limit.admits(59));
        assert!(!limit.admits(60));

        for spec in [
            "all",
            "none",
            "age:1h",
            "hits:1",
            "age-or-hits:1h,1",
            "shared:2",
            "all_of:hits:1+size_lt:1MB",
            "any:size_lt:1MB",
            "size_lt:0",
            "size_lt",
            "size_lt:small",
            "sometimes",
        ] {
            let error = AdmissionLimit::parse(spec).unwrap_err();
            assert!(error.contains("size_lt:<size>"), "{spec:?}: {error}");
        }
    }
}
