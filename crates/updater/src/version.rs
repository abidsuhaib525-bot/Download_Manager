//! Semantic version parsing and comparison for the update checker.

use std::fmt;

pub const VERSION: &str = "1.0.0";

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Version {
    pub major: u64,
    pub minor: u64,
    pub patch: u64,
}

impl Version {
    /// Parse "major.minor.patch"; an optional leading 'v' is accepted.
    pub fn parse(text: &str) -> Option<Self> {
        let t = text.trim();
        let t = t.strip_prefix('v').or_else(|| t.strip_prefix('V')).unwrap_or(t);
        let mut parts = t.split('.');
        let major = parts.next()?.parse().ok()?;
        let minor = parts.next()?.parse().ok()?;
        let patch = parts.next()?.parse().ok()?;
        if parts.next().is_some() {
            return None;
        }
        Some(Self { major, minor, patch })
    }
}

impl fmt::Display for Version {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{}.{}", self.major, self.minor, self.patch)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_and_orders_versions() {
        let a = Version::parse("1.2.3").unwrap();
        assert_eq!(a, Version { major: 1, minor: 2, patch: 3 });
        assert_eq!(Version::parse("v1.2.3"), Some(a));
        assert!(Version::parse("1.2.3.4").is_none());
        assert!(Version::parse("1.2").is_none());
        assert!(Version::parse("1.x.3").is_none());
        assert!(Version::parse("").is_none());
        assert!(Version::parse("1.10.0") > Version::parse("1.9.9"));
        assert!(Version::parse("2.0.0") > Version::parse("1.99.99"));
        assert_eq!(Version::parse("1.0.0").unwrap().to_string(), "1.0.0");
    }
}
