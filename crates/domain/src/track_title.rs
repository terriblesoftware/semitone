//! Understanding provider track titles.
//!
//! Streaming services flatten classical music into one string per track:
//! `Symphony No. 5 in C Minor, Op. 67: I. Allegro con brio`. This module
//! recovers the structure — the whole work, its catalogue number, and the
//! movement with its position — and strips edition markers (`- Remastered
//! 2015`) that describe a release, not the music.
//!
//! The parser is deliberately conservative: it only splits a movement off
//! when the part before the colon clearly names a classical work (it has a
//! catalogue number or a musical form), so `Song: Remix` stays one title.

use crate::catalog::{CatalogNumber, Position, Title};

/// What a track title says about the music.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedTitle {
    /// The work: the whole work if a movement was found, else the track's
    /// own title (minus edition markers).
    pub work: Title,
    pub catalog_number: Option<CatalogNumber>,
    pub movement: Option<ParsedMovement>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedMovement {
    pub title: Title,
    /// From a leading roman or arabic numeral (`IV.`, `3.`), if present.
    pub position: Option<Position>,
}

/// Catalogue prefixes, as written in titles, with their normalised form.
const CATALOGUES: &[(&str, &str)] = &[
    ("BWV", "BWV"),
    ("BuxWV", "BuxWV"),
    ("HWV", "HWV"),
    ("TWV", "TWV"),
    ("RV", "RV"),
    ("Op.", "Op."),
    ("Op", "Op."),
    ("Opus", "Op."),
    ("KV", "K."),
    ("K.", "K."),
    ("K", "K."),
    ("Hob.", "Hob."),
    ("D.", "D."),
    ("D", "D."),
    ("S.", "S."),
    ("WoO", "WoO"),
    ("Sz.", "Sz."),
    ("BB", "BB"),
    ("L.", "L."),
    ("Wq.", "Wq."),
    ("TrV", "TrV"),
    ("FP", "FP"),
    ("JW", "JW"),
];

/// Words that mark a title as naming a classical work.
const FORMS: &[&str] = &[
    "symphony",
    "symphonie",
    "sinfonia",
    "concerto",
    "sonata",
    "sonatina",
    "suite",
    "partita",
    "variations",
    "mass",
    "messe",
    "missa",
    "requiem",
    "quartet",
    "quintet",
    "trio",
    "sextet",
    "octet",
    "serenade",
    "divertimento",
    "cantata",
    "oratorio",
    "passion",
    "magnificat",
    "prelude",
    "preludes",
    "fugue",
    "étude",
    "études",
    "etude",
    "etudes",
    "nocturne",
    "ballade",
    "scherzo",
    "rhapsody",
    "overture",
    "impromptu",
    "fantasia",
    "fantasy",
    "toccata",
    "mazurka",
    "polonaise",
    "waltz",
    "concertino",
    "gymnopédie",
    "gymnopédies",
    "nachtmusik",
];

/// Edition markers that follow ` - ` or sit in trailing parentheses.
const EDITION_WORDS: &[&str] = &[
    "remaster",
    "remastered",
    "live",
    "version",
    "edit",
    "mono",
    "stereo",
    "mix",
    "remix",
    "demo",
    "bonus",
    "recorded",
    "take",
    "single",
    "anniversary",
    "deluxe",
    "edition",
];

/// Parses a provider's track title.
#[must_use]
pub fn parse(title: &Title) -> ParsedTitle {
    let base = strip_edition(title.as_str());
    match split_movement(base) {
        Some((work, movement)) => ParsedTitle {
            catalog_number: catalog_number(work),
            work: Title::parse(work).unwrap_or_else(|_| title.clone()),
            movement: Some(movement),
        },
        None => ParsedTitle {
            catalog_number: catalog_number(base),
            work: Title::parse(base).unwrap_or_else(|_| title.clone()),
            movement: None,
        },
    }
}

fn strip_edition(title: &str) -> &str {
    let mut title = title.trim();
    loop {
        let stripped = strip_dash_suffix(title).or_else(|| strip_paren_suffix(title));
        match stripped {
            Some(shorter) if !shorter.is_empty() => title = shorter,
            _ => return title,
        }
    }
}

fn is_edition(text: &str) -> bool {
    text.split(|c: char| !c.is_alphanumeric())
        .any(|word| EDITION_WORDS.contains(&word.to_lowercase().as_str()))
}

fn strip_dash_suffix(title: &str) -> Option<&str> {
    let (head, tail) = title.rsplit_once(" - ")?;
    is_edition(tail).then(|| head.trim_end())
}

fn strip_paren_suffix(title: &str) -> Option<&str> {
    let inner = title.strip_suffix(')')?;
    let open = inner.rfind('(')?;
    is_edition(&inner[open + 1..]).then(|| inner[..open].trim_end())
}

fn split_movement(title: &str) -> Option<(&str, ParsedMovement)> {
    let (work, rest) = title.split_once(": ")?;
    let work = work.trim();
    if !(names_a_work(work)) {
        return None;
    }
    let (position, name) = leading_numeral(rest.trim());
    let movement = Title::parse(name).ok()?;
    Some((
        work,
        ParsedMovement {
            title: movement,
            position,
        },
    ))
}

fn names_a_work(text: &str) -> bool {
    catalog_number(text).is_some()
        || words(text).any(|word| FORMS.contains(&word.to_lowercase().as_str()))
}

fn words(text: &str) -> impl Iterator<Item = &str> {
    text.split(|c: char| c.is_whitespace() || matches!(c, ',' | ';' | '(' | ')'))
        .filter(|word| !word.is_empty())
}

/// The last catalogue number in `text`, normalised (`Op. 67`, `K. 525`).
fn catalog_number(text: &str) -> Option<CatalogNumber> {
    let tokens: Vec<&str> = words(text).collect();
    tokens.windows(2).rev().find_map(|pair| {
        let (prefix, number) = (pair[0], pair[1]);
        let (_, normalised) = CATALOGUES.iter().find(|(written, _)| *written == prefix)?;
        let number = number.trim_end_matches(['.', ':']);
        let numeric = number
            .chars()
            .next()
            .is_some_and(|c| c.is_ascii_digit() || is_roman_numeral(number));
        let digits = number.chars().any(|c| c.is_ascii_digit());
        (numeric && digits).then(|| CatalogNumber::parse(&format!("{normalised} {number}")).ok())?
    })
}

fn is_roman_numeral(text: &str) -> bool {
    // Hob. XVI:52 style: roman group, colon, number.
    text.split(':')
        .next()
        .is_some_and(|group| !group.is_empty() && group.chars().all(|c| "IVXLC".contains(c)))
}

/// Splits `IV. Allegro` into (4, "Allegro"); leaves other titles whole.
fn leading_numeral(text: &str) -> (Option<Position>, &str) {
    let Some((numeral, rest)) = text.split_once(". ") else {
        return (None, text);
    };
    let value = numeral.parse::<u16>().ok().or_else(|| roman_value(numeral));
    match value.and_then(|v| Position::new(v).ok()) {
        Some(position) if !rest.trim().is_empty() => (Some(position), rest.trim()),
        _ => (None, text),
    }
}

fn roman_value(numeral: &str) -> Option<u16> {
    if numeral.is_empty() || numeral.len() > 7 {
        return None;
    }
    let digit = |c| match c {
        'I' => Some(1),
        'V' => Some(5),
        'X' => Some(10),
        'L' => Some(50),
        _ => None,
    };
    let values: Vec<u16> = numeral.chars().map(digit).collect::<Option<_>>()?;
    let total = values.iter().enumerate().fold(0_i32, |sum, (i, &v)| {
        let next = values.get(i + 1).copied().unwrap_or(0);
        if v < next {
            sum - i32::from(v)
        } else {
            sum + i32::from(v)
        }
    });
    u16::try_from(total).ok().filter(|&v| v > 0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parsed(title: &str) -> ParsedTitle {
        parse(&Title::parse(title).unwrap())
    }

    fn movement(title: &str) -> (String, Option<u16>) {
        let m = parsed(title).movement.expect("a movement");
        (m.title.to_string(), m.position.map(Position::get))
    }

    #[test]
    fn splits_classical_movements() {
        let p = parsed("Symphony No. 5 in C Minor, Op. 67: I. Allegro con brio");
        assert_eq!(p.work.as_str(), "Symphony No. 5 in C Minor, Op. 67");
        assert_eq!(p.catalog_number.unwrap().as_str(), "Op. 67");
        assert_eq!(
            movement("Symphony No. 5 in C Minor, Op. 67: I. Allegro con brio"),
            ("Allegro con brio".into(), Some(1))
        );

        let p = parsed("Goldberg Variations, BWV 988: Aria");
        assert_eq!(p.work.as_str(), "Goldberg Variations, BWV 988");
        assert_eq!(p.catalog_number.unwrap().as_str(), "BWV 988");
        assert_eq!(
            movement("Goldberg Variations, BWV 988: Aria"),
            ("Aria".into(), None)
        );

        assert_eq!(
            movement("Piano Sonata No. 14, Op. 27 No. 2: III. Presto agitato"),
            ("Presto agitato".into(), Some(3))
        );
        assert_eq!(
            movement("Gymnopédies: 1. Lent et douloureux"),
            ("Lent et douloureux".into(), Some(1))
        );
        assert_eq!(
            movement("Mass in B Minor, BWV 232: Gloria: Domine Deus"),
            ("Gloria: Domine Deus".into(), None)
        );
    }

    #[test]
    fn normalises_catalogue_numbers() {
        for (title, expected) in [
            ("Eine kleine Nachtmusik, KV 525: II. Romanze", "K. 525"),
            ("Serenade in G, K 525", "K. 525"),
            ("Piano Sonata in B-flat, D. 960", "D. 960"),
            ("Piano Sonata, Hob. XVI:52", "Hob. XVI:52"),
            ("Concerto in E, RV 269 \"Spring\"", "RV 269"),
            ("Für Elise, WoO 59", "WoO 59"),
        ] {
            assert_eq!(
                parsed(title)
                    .catalog_number
                    .map(|c| c.to_string())
                    .as_deref(),
                Some(expected),
                "{title}"
            );
        }
        assert_eq!(parsed("Bohemian Rhapsody").catalog_number, None);
    }

    #[test]
    fn leaves_ordinary_songs_whole() {
        for title in [
            "Anti-Hero",
            "Song 2",
            "Interlude: Into the Night",
            "Track 1: The Beginning",
        ] {
            let p = parsed(title);
            assert_eq!(p.movement, None, "{title}");
            assert_eq!(p.work.as_str(), title);
        }
    }

    #[test]
    fn strips_edition_markers_from_the_work() {
        assert_eq!(
            parsed("Bohemian Rhapsody - Remastered 2011").work.as_str(),
            "Bohemian Rhapsody"
        );
        assert_eq!(parsed("Heroes - 2017 Remaster").work.as_str(), "Heroes");
        assert_eq!(
            parsed("Yesterday (Remastered 2009)").work.as_str(),
            "Yesterday"
        );
        assert_eq!(
            parsed("Song - Live at Wembley - Remastered").work.as_str(),
            "Song"
        );
        // Hyphenated titles without edition words stay intact.
        assert_eq!(
            parsed("Ob-La-Di, Ob-La-Da").work.as_str(),
            "Ob-La-Di, Ob-La-Da"
        );
        assert_eq!(parsed("Here - There").work.as_str(), "Here - There");
        let p = parsed("Symphony No. 9, Op. 125: IV. Presto - Live");
        assert_eq!(p.movement.unwrap().title.as_str(), "Presto");
    }

    #[test]
    fn reads_roman_numerals() {
        for (numeral, value) in [("I", 1), ("IV", 4), ("IX", 9), ("XIV", 14), ("XL", 40)] {
            assert_eq!(roman_value(numeral), Some(value), "{numeral}");
        }
        assert_eq!(roman_value("Aria"), None);
    }
}
