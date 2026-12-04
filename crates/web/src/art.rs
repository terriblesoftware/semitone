//! What stands in for an image: cover art when a provider supplied it,
//! otherwise the name's initials on a muted tint. The tint is derived from
//! the name, so the same artist always looks the same, but carries no
//! meaning. (A class, not a style: the CSP forbids inline styles.)

/// Art for one entity, as templates render it (`art_macros.html`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Art {
    pub(crate) image: Option<String>,
    pub(crate) initials: String,
    pub(crate) hue: &'static str,
}

const HUES: [&str; 8] = [
    "hue-0", "hue-1", "hue-2", "hue-3", "hue-4", "hue-5", "hue-6", "hue-7",
];

impl Art {
    /// Initials on a tint, for something without an image.
    pub(crate) fn named(name: &str) -> Self {
        // FNV-1a: stable across builds and platforms.
        let hash = name.bytes().fold(0xcbf2_9ce4_8422_2325_u64, |h, b| {
            (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3)
        });
        let hue = HUES[usize::try_from(hash % 8).unwrap_or(0)];
        Self {
            image: None,
            initials: initials(name),
            hue,
        }
    }

    /// Cover art if there is any, else initials.
    pub(crate) fn with_image(name: &str, image: Option<&str>) -> Self {
        Self {
            image: image.map(str::to_owned),
            ..Self::named(name)
        }
    }
}

/// Up to two initials: "Glenn Gould" → "GG", "Goldberg Variations, BWV 988" → "GV".
fn initials(name: &str) -> String {
    let words: Vec<char> = name
        .split(|c: char| c.is_whitespace() || c == ',' || c == ':')
        .filter_map(|w| w.chars().find(|c| c.is_alphanumeric()))
        .collect();
    let picked: String = match words.as_slice() {
        [] => "♪".into(),
        [one] => one.to_string(),
        [first, second, ..] => [*first, *second].iter().collect(),
    };
    picked.to_uppercase()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn initials_and_stable_tints() {
        assert_eq!(Art::named("Glenn Gould").initials, "GG");
        assert_eq!(Art::named("Goldberg Variations, BWV 988").initials, "GV");
        assert_eq!(Art::named("ölafur").initials, "Ö");
        assert_eq!(Art::named("").initials, "♪");
        assert_eq!(Art::named("Bach").hue, Art::named("Bach").hue);
        assert_eq!(
            Art::with_image("x", Some("https://i/x.jpg"))
                .image
                .as_deref(),
            Some("https://i/x.jpg")
        );
    }
}
