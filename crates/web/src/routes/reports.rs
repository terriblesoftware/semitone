//! Weekly, monthly and yearly listening reports, on the owner's wall clock.

use crate::extract::Path;
use askama::Template;
use axum::{
    Router,
    extract::State,
    response::{IntoResponse, Redirect, Response},
    routing::get,
};
use semitone_app::App;
use semitone_domain::{
    account::User,
    listening::ListeningTime,
    report::{DayTotals, ListeningClock, ListeningReport, ReportKind, ReportPeriod},
    stats::{Metric, Totals},
};
use time::{Date, Month, OffsetDateTime};

use super::{
    profile::{Choice, visible_user},
    ranking::{self, RankRow, rank_rows, titled},
};
use crate::{
    WebState,
    auth::Viewer,
    error::WebError,
    page::{Chrome, render},
};

pub(super) fn routes() -> Router<WebState> {
    Router::new()
        .route("/user/{username}/reports", get(current_week))
        .route("/user/{username}/reports/{kind}", get(current))
        .route("/user/{username}/reports/{kind}/{key}", get(page))
}

fn report_path(user: &User, period: ReportPeriod) -> String {
    format!(
        "/user/{}/reports/{}/{}",
        user.username,
        period.kind().as_str(),
        period.key()
    )
}

// ---------------------------------------------------------------------------
// Views
// ---------------------------------------------------------------------------

#[derive(Template)]
#[template(path = "report.html")]
struct ReportPage {
    chrome: Chrome,
    username: String,
    public_name: String,
    title: String,
    kinds: Vec<Choice>,
    previous_href: String,
    /// `None` when the next period has not started yet.
    next_href: Option<String>,
    totals: Totals,
    trend: Trend,
    active_days: usize,
    day_count: usize,
    streak: Option<String>,
    busiest: Option<(String, ListeningTime)>,
    artists: Vec<RankRow>,
    works: Vec<RankRow>,
    recordings: Vec<RankRow>,
    discoveries: Vec<RankRow>,
    timeline: Timeline,
    /// Whether the timeline's bars are months (a yearly report) or days.
    monthly_bars: bool,
    clock: Vec<ClockRow>,
}

/// Listening time against the previous period.
enum Trend {
    /// Nothing was heard in either period.
    Quiet,
    /// Nothing was heard in the previous period.
    Fresh,
    Up(u64),
    Down(u64),
    Same,
}

impl Trend {
    fn new(now: ListeningTime, before: ListeningTime) -> Self {
        let (now, before) = (now.as_millis(), before.as_millis());
        match (now, before) {
            (0, 0) => Self::Quiet,
            (_, 0) => Self::Fresh,
            _ => {
                let percent = (u128::from(now.abs_diff(before)) * 100 + u128::from(before) / 2)
                    / u128::from(before);
                match u64::try_from(percent).unwrap_or(u64::MAX) {
                    0 => Self::Same,
                    p if now > before => Self::Up(p),
                    p => Self::Down(p),
                }
            }
        }
    }
}

/// A bar chart of listening per day (or, for a year, per month), drawn as
/// SVG in a fixed `CHART_WIDTH` × `CHART_HEIGHT` viewBox, so it scales to
/// the page without distorting its bars.
struct Timeline {
    bars: Vec<Bar>,
    first: String,
    last: String,
}

struct Bar {
    /// An SVG path: a bar anchored to the baseline with rounded top corners.
    path: String,
    label: String,
    time: ListeningTime,
}

const CHART_WIDTH: u32 = 720;
const CHART_HEIGHT: u32 = 160;
const GAP: u32 = 4;
const RADIUS: u32 = 4;

impl Timeline {
    fn new(period: ReportPeriod, days: &[DayTotals]) -> Self {
        let time_on = |day: Date| {
            days.iter()
                .find(|d| d.day == day)
                .map_or(ListeningTime::ZERO, |d| d.totals.time)
        };
        let buckets: Vec<(String, ListeningTime)> = if period.kind() == ReportKind::Year {
            (1..=12u8)
                .filter_map(|m| Month::try_from(m).ok())
                .map(|month| {
                    let total = days
                        .iter()
                        .filter(|d| d.day.month() == month)
                        .fold(ListeningTime::ZERO, |sum, d| sum + d.totals.time);
                    (format!("{month} {}", period.start().year()), total)
                })
                .collect()
        } else {
            period
                .days()
                .map(|day| (day_label(day), time_on(day)))
                .collect()
        };
        let peak = buckets
            .iter()
            .map(|(_, t)| t.as_millis())
            .max()
            .unwrap_or(0)
            .max(1);
        let slot = CHART_WIDTH / u32::try_from(buckets.len()).unwrap_or(1).max(1);
        let bars = (0..)
            .zip(&buckets)
            .map(|(i, (label, time)): (u32, _)| {
                let height = u32::try_from(
                    u128::from(time.as_millis()) * u128::from(CHART_HEIGHT) / u128::from(peak),
                )
                .unwrap_or(CHART_HEIGHT);
                Bar {
                    path: bar_path(i * slot, slot.saturating_sub(GAP).max(1), height),
                    label: label.clone(),
                    time: *time,
                }
            })
            .collect();
        Self {
            bars,
            first: buckets.first().map(|(l, _)| l.clone()).unwrap_or_default(),
            last: buckets.last().map(|(l, _)| l.clone()).unwrap_or_default(),
        }
    }
}

/// A `width` × `height` bar at `x`, anchored to the baseline with rounded
/// top corners; empty bars are a hairline so the day still shows (and can
/// be hovered).
fn bar_path(x: u32, width: u32, height: u32) -> String {
    let height = height.clamp(1, CHART_HEIGHT);
    let base = CHART_HEIGHT;
    let top = base - height;
    let r = RADIUS.min(height).min(width / 2);
    let right = x + width;
    format!(
        "M{x} {base}V{}Q{x} {top} {} {top}H{}Q{right} {top} {right} {}V{base}Z",
        top + r,
        x + r,
        right - r,
        top + r
    )
}

fn day_label(day: Date) -> String {
    format!(
        "{} {} {}",
        day.weekday().to_string().get(..3).unwrap_or(""),
        day.day(),
        short_month(day.month())
    )
}

fn short_month(month: Month) -> &'static str {
    const NAMES: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    NAMES[usize::from(u8::from(month)) - 1]
}

/// One weekday of the listening clock.
struct ClockRow {
    day: &'static str,
    cells: Vec<ClockCell>,
}

struct ClockCell {
    hour: usize,
    time: ListeningTime,
    /// `heat-0` (nothing) to `heat-6` (the busiest hour).
    class: &'static str,
}

/// Heat classes; the colors live in the stylesheet (inline styles are
/// blocked by the content security policy).
const HEAT: [&str; 7] = [
    "heat-0", "heat-1", "heat-2", "heat-3", "heat-4", "heat-5", "heat-6",
];

fn clock_rows(clock: &ListeningClock) -> Vec<ClockRow> {
    const DAYS: [&str; 7] = ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"];
    let peak = clock.peak().as_millis().max(1);
    DAYS.into_iter()
        .zip(&clock.cells)
        .map(|(day, hours)| ClockRow {
            day,
            cells: hours
                .iter()
                .enumerate()
                .map(|(hour, time)| {
                    // Any listening is at least level 1, so it never looks empty.
                    let level = match time.as_millis() {
                        0 => 0,
                        ms => (u128::from(ms) * 6).div_ceil(u128::from(peak)).clamp(1, 6),
                    };
                    ClockCell {
                        hour,
                        time: *time,
                        class: HEAT[usize::try_from(level).unwrap_or(6)],
                    }
                })
                .collect(),
        })
        .collect()
}

impl ReportPage {
    fn new(chrome: Chrome, user: &User, report: ListeningReport, today: Date) -> Self {
        let period = report.period;
        let next = period.next();
        let kinds = ReportKind::ALL
            .into_iter()
            .map(|kind| Choice {
                href: report_path(user, ReportPeriod::containing(kind, period.start())),
                label: kind.label(),
                selected: kind == period.kind(),
            })
            .collect();
        let date = |day: Date| format!("{} {} {}", day.day(), short_month(day.month()), day.year());
        Self {
            chrome,
            username: user.username.to_string(),
            public_name: user.public_name().to_owned(),
            title: period.to_string(),
            kinds,
            previous_href: report_path(user, period.previous()),
            next_href: (next.start() <= today).then(|| report_path(user, next)),
            totals: report.totals,
            trend: Trend::new(report.totals.time, report.previous.time),
            active_days: report.active_days(),
            day_count: period.days().filter(|day| *day <= today).count(),
            streak: report
                .longest_streak()
                .filter(|s| s.days > 1)
                .map(|s| format!("{} days, from {}", s.days, date(s.first))),
            busiest: report.busiest_day().map(|d| (date(d.day), d.totals.time)),
            timeline: Timeline::new(period, &report.days),
            monthly_bars: period.kind() == ReportKind::Year,
            clock: clock_rows(&report.clock),
            artists: rank_rows(report.top_artists, Metric::Time, ranking::artist),
            works: rank_rows(report.top_works, Metric::Time, titled("work")),
            recordings: rank_rows(report.top_recordings, Metric::Time, titled("recording")),
            discoveries: rank_rows(report.discoveries, Metric::Time, ranking::artist),
        }
    }
}

// ---------------------------------------------------------------------------
// Handlers
// ---------------------------------------------------------------------------

async fn current_week(
    State(app): State<App>,
    Viewer(viewer): Viewer,
    Path(handle): Path<String>,
) -> Result<Response, WebError> {
    let user = visible_user(&app, viewer.as_ref(), &handle).await?;
    let period = app.stats().current_period(&user, ReportKind::Week);
    Ok(Redirect::to(&report_path(&user, period)).into_response())
}

async fn current(
    State(app): State<App>,
    Viewer(viewer): Viewer,
    Path((handle, kind)): Path<(String, String)>,
) -> Result<Response, WebError> {
    let user = visible_user(&app, viewer.as_ref(), &handle).await?;
    let kind = ReportKind::parse(&kind).ok_or(WebError::NotFound)?;
    let period = app.stats().current_period(&user, kind);
    Ok(Redirect::to(&report_path(&user, period)).into_response())
}

async fn page(
    State(app): State<App>,
    Viewer(viewer): Viewer,
    Path((handle, kind, key)): Path<(String, String, String)>,
) -> Result<Response, WebError> {
    let user = visible_user(&app, viewer.as_ref(), &handle).await?;
    let kind = ReportKind::parse(&kind).ok_or(WebError::NotFound)?;
    let period = ReportPeriod::parse(kind, &key).ok_or(WebError::NotFound)?;
    if handle != user.username.as_str() {
        return Ok(Redirect::permanent(&report_path(&user, period)).into_response());
    }
    let today = user.time_zone.today(OffsetDateTime::now_utc());
    // Reports of the future would be empty; there is nothing to show yet.
    if period.start() > today {
        return Err(WebError::NotFound);
    }
    let report = app.stats().report(&user, period).await?;
    render(&ReportPage::new(
        Chrome::for_viewer(viewer.as_ref()),
        &user,
        report,
        today,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn trends_compare_with_the_previous_period() {
        let mins = |m: u64| ListeningTime::from_secs(m * 60);
        assert!(matches!(Trend::new(mins(0), mins(0)), Trend::Quiet));
        assert!(matches!(Trend::new(mins(5), mins(0)), Trend::Fresh));
        assert!(matches!(Trend::new(mins(15), mins(10)), Trend::Up(50)));
        assert!(matches!(Trend::new(mins(5), mins(10)), Trend::Down(50)));
        assert!(matches!(Trend::new(mins(1000), mins(1001)), Trend::Same));
    }

    #[test]
    fn bars_stay_inside_the_chart() {
        assert_eq!(
            bar_path(0, 100, 160),
            "M0 160V4Q0 0 4 0H96Q100 0 100 4V160Z"
        );
        assert_eq!(
            bar_path(100, 100, 0),
            "M100 160V160Q100 159 101 159H199Q200 159 200 160V160Z"
        );
        assert_eq!(bar_path(0, 4, 999), "M0 160V2Q0 0 2 0H2Q4 0 4 2V160Z");
    }
}
