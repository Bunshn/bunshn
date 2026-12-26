//! Release versions, and which of them an install goes to: one rule for the desktop, the server
//! and the phone app (docs/RELEASING.md "Updates").

use std::fmt;

/// `X.Y.Z` of the stable line, or `X.Y.Z-dev.N` of the dev line. Nothing else is a release.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Version {
    number: [u32; 3],
    dev: Option<u32>,
}

impl Version {
    pub fn parse(s: &str) -> Option<Self> {
        let num = |s: &str| {
            let digits = !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
            digits.then(|| s.parse().ok()).flatten()
        };
        let (number, dev) = match s.split_once('-') {
            Some((n, pre)) => (n, Some(num(pre.strip_prefix("dev.")?)?)),
            None => (s, None),
        };
        let mut parts = number.split('.').map(num);
        let number = [parts.next()??, parts.next()??, parts.next()??];
        parts.next().is_none().then_some(Self { number, dev })
    }

    pub fn is_dev(self) -> bool {
        self.dev.is_some()
    }

    /// Newer, and of the same line: an install never changes its line by itself.
    pub fn follows(self, current: Self) -> bool {
        self.is_dev() == current.is_dev() && (self.number, self.dev) > (current.number, current.dev)
    }

    /// The newest of `versions` that an install of this one goes to.
    pub fn newest<'a>(self, versions: impl Iterator<Item = &'a str>) -> Option<Self> {
        versions
            .filter_map(Self::parse)
            .filter(|v| v.follows(self))
            .max_by_key(|v| (v.number, v.dev))
    }
}

impl fmt::Display for Version {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let [a, b, c] = self.number;
        write!(f, "{a}.{b}.{c}")?;
        self.dev.map_or(Ok(()), |n| write!(f, "-dev.{n}"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_install_stays_on_its_line_and_never_goes_back() {
        let newest = |current: &str, list: &[&str]| {
            let current = Version::parse(current).unwrap();
            current.newest(list.iter().copied()).map(|v| v.to_string())
        };
        let list = ["0.1.0", "0.2.0-dev.9", "0.2.0-dev.10", "0.2.0", "junk"];
        assert_eq!(
            newest("0.2.0-dev.9", &list).as_deref(),
            Some("0.2.0-dev.10")
        );
        assert_eq!(newest("0.1.0", &list).as_deref(), Some("0.2.0"));
        assert_eq!(newest("0.2.0", &list), None);
        assert_eq!(newest("0.3.0-dev.1", &list), None);
    }
}
