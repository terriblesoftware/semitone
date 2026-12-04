//! Ranked lists of artists, works and recordings, shared by profiles,
//! reports and charts (rendered by `ranking_macros.html`).

use crate::art::Art;
use semitone_domain::{
    listening::{ListeningTime, ScrobbleCount},
    stats::{ArtistEntry, Metric, Ranked, TitledEntry, Totals},
};

pub(super) struct RankRow {
    pub(super) rank: usize,
    pub(super) art: Art,
    /// The entry's catalog page.
    pub(super) href: String,
    pub(super) title: String,
    pub(super) subtitle: String,
    pub(super) time: ListeningTime,
    pub(super) scrobbles: ScrobbleCount,
    /// This row's value of the ranking metric, against the top row's.
    pub(super) value: u64,
    pub(super) max: u64,
}

pub(super) fn metric_value(totals: Totals, metric: Metric) -> u64 {
    match metric {
        Metric::Time => totals.time.as_millis(),
        Metric::Scrobbles => totals.scrobbles.get(),
    }
}

pub(super) fn rank_rows<T>(
    entries: Vec<Ranked<T>>,
    metric: Metric,
    describe: impl Fn(T) -> (String, String, String),
) -> Vec<RankRow> {
    let max = entries
        .first()
        .map_or(0, |top| metric_value(top.totals, metric))
        .max(1);
    (1..)
        .zip(entries)
        .map(|(rank, entry)| {
            let (href, title, subtitle) = describe(entry.item);
            RankRow {
                rank,
                art: Art::named(&title),
                href,
                title,
                subtitle,
                time: entry.totals.time,
                scrobbles: entry.totals.scrobbles,
                value: metric_value(entry.totals, metric),
                max,
            }
        })
        .collect()
}

pub(super) fn titled<Id: std::fmt::Display>(
    kind: &'static str,
) -> impl Fn(TitledEntry<Id>) -> (String, String, String) {
    move |entry| {
        (
            format!("/{kind}/{}", entry.id),
            entry.title,
            entry.artists.join(", "),
        )
    }
}

pub(super) fn artist(entry: ArtistEntry) -> (String, String, String) {
    (format!("/artist/{}", entry.id), entry.name, String::new())
}
