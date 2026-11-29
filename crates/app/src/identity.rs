//! Stable identities for things a provider names but does not identify.

use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use semitone_domain::catalog::ExternalId;
use sha2::{Digest as _, Sha256};

/// Text normalised for identity: whitespace collapsed, case folded.
pub(crate) fn normalise(text: &str) -> String {
    text.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}

/// A stable external id `{prefix}:{digest of parts}`. Digests are
/// printable ASCII whatever the input's script, so any name yields a
/// distinct, valid id.
pub(crate) fn derived_id(prefix: &str, parts: &[&str]) -> ExternalId {
    let mut hasher = Sha256::new();
    for part in parts {
        hasher.update(part.as_bytes());
        hasher.update([0x1f]);
    }
    let digest = URL_SAFE_NO_PAD.encode(&hasher.finalize()[..18]);
    ExternalId::parse(&format!("{prefix}:{digest}")).expect("prefix and digest are printable ASCII")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn any_script_yields_distinct_ids() {
        let a = derived_id("artist", &[&normalise("Antonín Dvořák")]);
        let b = derived_id("artist", &[&normalise("Пётр Чайковский")]);
        assert_ne!(a, b);
        assert_eq!(a, derived_id("artist", &[&normalise("antonín   DVOŘÁK")]));
    }
}
