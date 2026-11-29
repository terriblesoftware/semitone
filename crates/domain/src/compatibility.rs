//! How alike two people's listening is, computed only when someone asks.

use std::{collections::HashMap, hash::Hash};

use crate::{listening::ListeningTime, stats::Ranked};

/// Listening similarity as a whole percentage (0–100): the cosine
/// similarity of the two listening-time vectors. Time, not play counts,
/// so a symphony weighs more than a two-minute song.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Similarity(u8);

impl Similarity {
    #[must_use]
    pub const fn percent(self) -> u8 {
        self.0
    }

    #[must_use]
    pub const fn label(self) -> &'static str {
        match self.0 {
            80.. => "Very similar",
            60..80 => "Similar",
            40..60 => "Somewhat similar",
            20..40 => "A little similar",
            _ => "Different",
        }
    }
}

/// Milliseconds as a float. Exact below 2⁵² ms (about 142,000 years of
/// listening), so no real total loses precision.
#[expect(
    clippy::cast_precision_loss,
    reason = "exact for any real listening time"
)]
fn millis(time: ListeningTime) -> f64 {
    time.as_millis() as f64
}

/// Something both people listened to, with each one's time.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Shared<T> {
    pub item: T,
    pub mine: ListeningTime,
    pub theirs: ListeningTime,
}

/// Compares two rankings of the same kind of entry, identified by `key`.
/// The similarity is `None` when either side has no listening at all.
/// Shared entries come most balanced-and-listened first: ordered by the
/// smaller of the two shares of each person's total.
pub fn compare<T, K: Eq + Hash>(
    mine: Vec<Ranked<T>>,
    theirs: Vec<Ranked<T>>,
    key: impl Fn(&T) -> K,
    limit: usize,
) -> (Option<Similarity>, Vec<Shared<T>>) {
    let total = |list: &[Ranked<T>]| list.iter().map(|r| millis(r.totals.time)).sum::<f64>();
    let (my_total, their_total) = (total(&mine), total(&theirs));
    let theirs: HashMap<K, Ranked<T>> = theirs.into_iter().map(|r| (key(&r.item), r)).collect();

    let norm = |list: &mut dyn Iterator<Item = f64>| list.map(|x| x * x).sum::<f64>().sqrt();
    let my_norm = norm(&mut mine.iter().map(|r| millis(r.totals.time)));
    let their_norm = norm(&mut theirs.values().map(|r| millis(r.totals.time)));

    let mut dot = 0.0;
    let mut shared = Vec::new();
    for entry in mine {
        if let Some(other) = theirs.get(&key(&entry.item)) {
            let (a, b) = (millis(entry.totals.time), millis(other.totals.time));
            dot += a * b;
            let weight = (a / my_total).min(b / their_total);
            shared.push((
                weight,
                Shared {
                    item: entry.item,
                    mine: entry.totals.time,
                    theirs: other.totals.time,
                },
            ));
        }
    }
    shared.sort_by(|(a, _), (b, _)| b.total_cmp(a));
    let similarity = (my_norm > 0.0 && their_norm > 0.0).then(|| {
        // Cosine similarity of non-negative vectors lies in [0, 1].
        #[expect(
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss,
            reason = "clamped to 0..=100"
        )]
        let percent = ((dot / (my_norm * their_norm)) * 100.0)
            .round()
            .clamp(0.0, 100.0) as u8;
        Similarity(percent)
    });
    (
        similarity,
        shared.into_iter().take(limit).map(|(_, s)| s).collect(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{listening::ScrobbleCount, stats::Totals};

    fn ranked(entries: &[(&'static str, u64)]) -> Vec<Ranked<&'static str>> {
        entries
            .iter()
            .map(|&(name, minutes)| Ranked {
                item: name,
                totals: Totals {
                    time: ListeningTime::from_secs(minutes * 60),
                    scrobbles: ScrobbleCount::new(1),
                },
            })
            .collect()
    }

    #[test]
    fn identical_taste_is_fully_similar_and_disjoint_taste_not_at_all() {
        let a = ranked(&[("Bach", 300), ("Hahn", 100)]);
        let (same, shared) = compare(a.clone(), ranked(&[("Hahn", 10), ("Bach", 30)]), |n| *n, 10);
        assert_eq!(
            same.map(Similarity::percent),
            Some(100),
            "proportions matter, not volume"
        );
        assert_eq!(
            shared.iter().map(|s| s.item).collect::<Vec<_>>(),
            ["Bach", "Hahn"]
        );

        let (none, shared) = compare(a.clone(), ranked(&[("Frahm", 50)]), |n| *n, 10);
        assert_eq!(none.map(Similarity::percent), Some(0));
        assert_eq!(shared, Vec::new());
        assert_eq!(compare(a, Vec::new(), |n| *n, 10).0, None);
    }

    #[test]
    fn shared_entries_favour_what_both_listen_to_most() {
        let mine = ranked(&[("Bach", 900), ("Hahn", 50), ("Gould", 50)]);
        let theirs = ranked(&[("Gould", 500), ("Bach", 400), ("Hahn", 100)]);
        let (similarity, shared) = compare(mine, theirs, |n| *n, 2);
        assert_eq!(
            shared.iter().map(|s| s.item).collect::<Vec<_>>(),
            ["Bach", "Hahn"]
        );
        assert_eq!(shared[0].mine, ListeningTime::from_secs(900 * 60));
        assert!(similarity.unwrap().percent() > 50);
    }
}
