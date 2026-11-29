use std::fmt;

use thiserror::Error;
use url::Url;

/// The externally visible root of this instance, e.g. `https://music.example.org/`.
///
/// Invariants: `http` or `https`, has a host, is mounted at the root path,
/// and carries no credentials, query or fragment.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PublicUrl(Url);

#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum PublicUrlError {
    #[error("not a valid URL: {0}")]
    Malformed(#[from] url::ParseError),
    #[error("must use http or https")]
    Scheme,
    #[error("must have a host")]
    Host,
    #[error(
        "must be the site root (no path, query, fragment or credentials); mounting under a sub-path is not supported"
    )]
    NotRoot,
}

impl PublicUrl {
    pub fn parse(input: &str) -> Result<Self, PublicUrlError> {
        let url = Url::parse(input)?;
        if !matches!(url.scheme(), "http" | "https") {
            return Err(PublicUrlError::Scheme);
        }
        if url.host().is_none() {
            return Err(PublicUrlError::Host);
        }
        let is_root = url.path() == "/"
            && url.query().is_none()
            && url.fragment().is_none()
            && url.username().is_empty()
            && url.password().is_none();
        if !is_root {
            return Err(PublicUrlError::NotRoot);
        }
        Ok(Self(url))
    }

    /// Whether the site is served over TLS (and cookies must be `Secure`).
    #[must_use]
    pub fn is_https(&self) -> bool {
        self.0.scheme() == "https"
    }

    /// Whether OAuth providers will redirect here: Spotify (like most)
    /// accepts only `https`, or plain `http` to a loopback IP address.
    #[must_use]
    pub fn accepts_oauth_redirects(&self) -> bool {
        let loopback_ip = match self.0.host() {
            Some(url::Host::Ipv4(ip)) => ip.is_loopback(),
            Some(url::Host::Ipv6(ip)) => ip.is_loopback(),
            _ => false,
        };
        self.is_https() || loopback_ip
    }

    /// The origin, e.g. `https://music.example.org`, as browsers send it.
    #[must_use]
    pub fn origin(&self) -> String {
        self.0.origin().ascii_serialization()
    }

    /// An absolute URL for a site-relative `path` (which must start with `/`).
    #[must_use]
    pub fn absolute(&self, path_and_query: &str) -> String {
        format!("{}{}", self.origin(), path_and_query)
    }
}

impl fmt::Display for PublicUrl {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_site_roots() {
        let url = PublicUrl::parse("https://music.example.org").unwrap();
        assert!(url.is_https());
        assert_eq!(url.origin(), "https://music.example.org");
        assert_eq!(
            url.absolute("/register?invite=x"),
            "https://music.example.org/register?invite=x"
        );
        assert_eq!(
            PublicUrl::parse("http://localhost:8080/").unwrap().origin(),
            "http://localhost:8080"
        );
    }

    #[test]
    fn rejects_everything_else() {
        assert!(matches!(
            PublicUrl::parse("music.example.org"),
            Err(PublicUrlError::Malformed(_))
        ));
        assert_eq!(
            PublicUrl::parse("ftp://example.org"),
            Err(PublicUrlError::Scheme)
        );
        for bad in [
            "https://example.org/semitone",
            "https://example.org/?a=b",
            "https://u:p@example.org/",
        ] {
            assert_eq!(PublicUrl::parse(bad), Err(PublicUrlError::NotRoot), "{bad}");
        }
    }
}
