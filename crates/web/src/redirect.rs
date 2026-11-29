//! Safe post-sign-in redirect targets.

/// A path on this site, safe to redirect to: it cannot point off-site.
///
/// Rejects scheme-relative (`//evil.example`) and backslash (`/\evil.example`)
/// forms that browsers would resolve to another host.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct LocalPath(String);

impl LocalPath {
    const MAX_LEN: usize = 2048;

    pub(crate) fn parse(input: &str) -> Option<Self> {
        let safe = input.starts_with('/')
            && !input.starts_with("//")
            && !input.contains('\\')
            && input.len() <= Self::MAX_LEN
            && !input.chars().any(char::is_control);
        safe.then(|| Self(input.to_owned()))
    }

    pub(crate) fn root() -> Self {
        Self("/".to_owned())
    }

    pub(crate) fn as_str(&self) -> &str {
        &self.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_local_paths() {
        for ok in ["/", "/settings", "/user/clara?tab=works#top"] {
            assert!(LocalPath::parse(ok).is_some(), "{ok:?}");
        }
    }

    #[test]
    fn rejects_off_site_targets() {
        for bad in [
            "",
            "https://evil.example",
            "//evil.example",
            "/\\evil.example",
            "evil",
            "/a\nb",
        ] {
            assert_eq!(LocalPath::parse(bad), None, "{bad:?}");
        }
    }
}
