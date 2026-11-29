//! OAuth 2.0 authorization code flow with PKCE (RFC 7636).

use std::fmt;

use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};

/// The permissions Semitone asks for: read-only access to playback.
pub const SCOPES: &[&str] = &[
    "user-read-currently-playing",
    "user-read-playback-state",
    "user-read-recently-played",
];

/// Characters allowed in PKCE verifiers and OAuth state (RFC 7636 §4.1).
fn is_unreserved(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~')
}

macro_rules! opaque_token {
    ($(#[$meta:meta])* $name:ident, entropy = $bytes:literal, length = $min:literal..=$max:literal) => {
        $(#[$meta])*
        ///
        /// (De)serialises as its string form, re-validated on the way in, so
        /// it can be kept in a session store without losing its invariant.
        #[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
        #[serde(try_from = "String", into = "String")]
        pub struct $name(String);

        impl TryFrom<String> for $name {
            type Error = &'static str;

            fn try_from(value: String) -> Result<Self, Self::Error> {
                Self::parse(&value).ok_or(concat!("not a valid ", stringify!($name)))
            }
        }

        impl From<$name> for String {
            fn from(value: $name) -> Self {
                value.0
            }
        }

        impl $name {
            /// Bytes of entropy needed by [`Self::from_entropy`].
            pub const ENTROPY_BYTES: usize = $bytes;

            /// Builds a fresh value from caller-supplied CSPRNG output.
            #[must_use]
            pub fn from_entropy(entropy: [u8; $bytes]) -> Self {
                Self(URL_SAFE_NO_PAD.encode(entropy))
            }

            /// Parses a value previously produced by [`Self::from_entropy`]
            /// (e.g. read back from a session).
            #[must_use]
            pub fn parse(input: &str) -> Option<Self> {
                let valid = ($min..=$max).contains(&input.len()) && input.bytes().all(is_unreserved);
                valid.then(|| Self(input.to_owned()))
            }

            #[must_use]
            pub fn as_str(&self) -> &str {
                &self.0
            }
        }

        impl fmt::Debug for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(concat!(stringify!($name), "([redacted])"))
            }
        }
    };
}

opaque_token!(
    /// The PKCE code verifier: kept server-side, revealed only when
    /// exchanging the authorization code.
    PkceVerifier,
    entropy = 48,
    length = 43..=128
);

opaque_token!(
    /// The OAuth `state` parameter: binds the callback to the browser session
    /// that started the flow, defeating login CSRF.
    OAuthState,
    entropy = 32,
    length = 43..=128
);

impl PkceVerifier {
    /// The S256 challenge sent with the authorization request.
    #[must_use]
    pub fn challenge(&self) -> String {
        URL_SAFE_NO_PAD.encode(Sha256::digest(self.0.as_bytes()))
    }
}

impl OAuthState {
    /// Constant-time comparison with the `state` echoed back to the callback.
    #[must_use]
    pub fn matches(&self, returned: &str) -> bool {
        let (a, b) = (self.0.as_bytes(), returned.as_bytes());
        a.len() == b.len() && a.iter().zip(b).fold(0, |acc, (x, y)| acc | (x ^ y)) == 0
    }
}

/// The one-time code Spotify hands back to the callback.
#[derive(Clone, PartialEq, Eq)]
pub struct AuthorizationCode(String);

impl AuthorizationCode {
    #[must_use]
    pub fn parse(input: &str) -> Option<Self> {
        let valid =
            (1..=2048).contains(&input.len()) && input.bytes().all(|b| b.is_ascii_graphic());
        valid.then(|| Self(input.to_owned()))
    }

    pub(crate) fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for AuthorizationCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("AuthorizationCode([redacted])")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn challenge_matches_rfc_7636_appendix_b() {
        let verifier = PkceVerifier::parse("dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk").unwrap();
        assert_eq!(
            verifier.challenge(),
            "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM"
        );
    }

    #[test]
    fn generated_values_parse_back() {
        let verifier = PkceVerifier::from_entropy([7; PkceVerifier::ENTROPY_BYTES]);
        assert_eq!(verifier.as_str().len(), 64);
        assert_eq!(PkceVerifier::parse(verifier.as_str()), Some(verifier));
        let state = OAuthState::from_entropy([9; OAuthState::ENTROPY_BYTES]);
        assert_eq!(OAuthState::parse(state.as_str()), Some(state));
        assert_eq!(OAuthState::parse("short"), None);
        assert_eq!(OAuthState::parse(&"a b".repeat(20)), None);
    }

    #[test]
    fn state_comparison() {
        let state = OAuthState::from_entropy([1; OAuthState::ENTROPY_BYTES]);
        assert!(state.matches(state.as_str()));
        assert!(!state.matches(&state.as_str()[1..]));
        assert!(!state.matches(&state.as_str().replace('A', "B")));
    }

    #[test]
    fn serialisation_revalidates() {
        let state = OAuthState::from_entropy([3; OAuthState::ENTROPY_BYTES]);
        let json = serde_json::to_string(&state).unwrap();
        assert_eq!(serde_json::from_str::<OAuthState>(&json).unwrap(), state);
        assert!(serde_json::from_str::<OAuthState>("\"short\"").is_err());
    }

    #[test]
    fn secrets_are_redacted() {
        let verifier = PkceVerifier::from_entropy([7; PkceVerifier::ENTROPY_BYTES]);
        assert!(!format!("{verifier:?}").contains(verifier.as_str()));
    }
}
