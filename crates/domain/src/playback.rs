//! The playback engine: turns periodic snapshots of what a player reports
//! into listens with exact listening time.
//!
//! Providers (Spotify, Jellyfin, ...) are observed by polling or by events,
//! so the engine only ever sees *snapshots*: "at time T, track X was at
//! position P, playing or paused". Between two snapshots it must decide how
//! much was actually listened to. The rules, in order of precedence:
//!
//! 1. **Position is the evidence.** Time is credited only when the playback
//!    position advances, never for merely elapsed time; pauses therefore add
//!    nothing.
//! 2. **Never more than the clock allows.** A single step credits at most
//!    the wall-clock time between snapshots (plus a small slack for request
//!    jitter); a forward seek is not listening.
//! 3. **Backwards is not negative.** Seeking back credits nothing; the
//!    replayed part counts as it plays again.
//! 4. **Restarts and track changes split listens.** When a different track
//!    appears, or the same track jumps back to its start, the current listen
//!    ends and a new one begins. The time between the two snapshots is
//!    divided: the new track's position is how long it has been playing,
//!    and the old track gets (at most) the rest, but never more than it had
//!    left to play.
//! 5. **Stopping is conservative.** When playback stops, the old track is
//!    credited its remainder only if it plausibly ran to its end within the
//!    interval; otherwise nothing is guessed.
//! 6. **Stale state is closed, not extrapolated.** If no snapshot arrived
//!    for too long (an outage), the current listen ends at its last known
//!    state.
//!
//! The engine guarantees that consecutive listens never overlap in time, and
//! that each listen's time fits within its own `[started_at, ended_at]`.

use time::{Duration, OffsetDateTime};

use crate::{SourceTrackId, listening::ListeningTime};

/// A track as the engine needs it: its identity and length.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PlayingTrack {
    pub track: SourceTrackId,
    pub duration: ListeningTime,
}

/// What a player reported at one moment.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Observation {
    /// Nothing is playing (or nothing the engine tracks, such as a podcast).
    Idle,
    Track {
        track: PlayingTrack,
        position: ListeningTime,
        playing: bool,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Snapshot {
    pub at: OffsetDateTime,
    pub observation: Observation,
}

/// A listen in progress: the engine's entire state between snapshots.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ActiveListen {
    pub track: PlayingTrack,
    pub started_at: OffsetDateTime,
    /// Listening time credited so far.
    pub played: ListeningTime,
    /// The position at the last snapshot.
    pub position: ListeningTime,
    /// Whether the player was playing at the last snapshot.
    pub playing: bool,
    /// When the last snapshot was taken.
    pub observed_at: OffsetDateTime,
}

/// A listen that has ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FinishedListen {
    pub track: PlayingTrack,
    pub started_at: OffsetDateTime,
    pub ended_at: OffsetDateTime,
    pub played: ListeningTime,
}

/// Tunables; [`EngineConfig::DEFAULT`] suits polling every few seconds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EngineConfig {
    /// Snapshots further apart than this mean observation was lost.
    pub stale_after: Duration,
    /// Allowance for jitter between the player's clock and ours, per step.
    pub clock_slack: ListeningTime,
    /// A jump back to a position within this window of the start, from
    /// beyond it, is a restart (a new listen), not a seek.
    pub restart_window: ListeningTime,
}

impl EngineConfig {
    pub const DEFAULT: Self = Self {
        stale_after: Duration::minutes(3),
        clock_slack: ListeningTime::from_secs(2),
        restart_window: ListeningTime::from_secs(15),
    };
}

impl Default for EngineConfig {
    fn default() -> Self {
        Self::DEFAULT
    }
}

/// The outcome of one snapshot: possibly a finished listen, and the listen
/// (if any) now in progress.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Transition {
    pub finished: Option<FinishedListen>,
    pub active: Option<ActiveListen>,
}

/// Advances the engine by one snapshot.
#[must_use]
pub fn advance(
    config: &EngineConfig,
    previous: Option<ActiveListen>,
    snapshot: Snapshot,
) -> Transition {
    let Some(prev) = previous else {
        return Transition {
            finished: None,
            active: begin_unobserved(snapshot),
        };
    };

    // A snapshot older than our state carries no new information.
    if snapshot.at < prev.observed_at {
        return Transition {
            finished: None,
            active: Some(prev),
        };
    }

    let elapsed = snapshot.at - prev.observed_at;
    if elapsed > config.stale_after {
        return Transition {
            finished: Some(prev.finish(ListeningTime::ZERO)),
            active: begin_unobserved(snapshot),
        };
    }
    let wall = ListeningTime::from_elapsed(elapsed);
    let remaining = prev.track.duration.saturating_sub(prev.position);

    match snapshot.observation {
        Observation::Idle => {
            let ran_to_end = prev.playing && remaining <= wall + config.clock_slack;
            let tail = if ran_to_end {
                remaining.min(wall)
            } else {
                ListeningTime::ZERO
            };
            Transition {
                finished: Some(prev.finish(tail)),
                active: None,
            }
        }

        Observation::Track {
            track,
            position,
            playing,
        } if track == prev.track && !is_restart(config, &prev, position) => {
            let credit = position
                .saturating_sub(prev.position)
                .min(wall + config.clock_slack);
            Transition {
                finished: None,
                active: Some(ActiveListen {
                    played: prev.played + credit,
                    position,
                    playing,
                    observed_at: snapshot.at,
                    ..prev
                }),
            }
        }

        // A different track, or the same one started over.
        Observation::Track {
            track,
            position,
            playing,
        } => {
            let head = position.min(wall);
            let tail = if prev.playing {
                remaining.min(wall.saturating_sub(head))
            } else {
                ListeningTime::ZERO
            };
            Transition {
                finished: Some(prev.finish(tail)),
                active: Some(ActiveListen {
                    track,
                    started_at: snapshot.at - head.as_elapsed(),
                    played: head,
                    position,
                    playing,
                    observed_at: snapshot.at,
                }),
            }
        }
    }
}

/// Starts tracking without a previous snapshot to compare against. Nothing
/// is credited yet: there is no evidence of how long it has been playing.
fn begin_unobserved(snapshot: Snapshot) -> Option<ActiveListen> {
    match snapshot.observation {
        Observation::Idle => None,
        Observation::Track {
            track,
            position,
            playing,
        } => Some(ActiveListen {
            track,
            started_at: snapshot.at,
            played: ListeningTime::ZERO,
            position,
            playing,
            observed_at: snapshot.at,
        }),
    }
}

fn is_restart(config: &EngineConfig, prev: &ActiveListen, position: ListeningTime) -> bool {
    position < prev.position
        && position <= config.restart_window
        && prev.position > config.restart_window
}

impl ActiveListen {
    /// Ends this listen, crediting a final `tail` of playback after the last
    /// snapshot.
    fn finish(self, tail: ListeningTime) -> FinishedListen {
        let played = self.played + tail;
        // Both bounds hold: the listen spans its last observation (plus tail),
        // and is never shorter than the time credited to it.
        let ended_at =
            (self.observed_at + tail.as_elapsed()).max(self.started_at + played.as_elapsed());
        FinishedListen {
            track: self.track,
            started_at: self.started_at,
            ended_at,
            played,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const CONFIG: EngineConfig = EngineConfig::DEFAULT;

    fn secs(s: u64) -> ListeningTime {
        ListeningTime::from_secs(s)
    }

    fn at(s: i64) -> OffsetDateTime {
        OffsetDateTime::UNIX_EPOCH + Duration::days(20_000) + Duration::seconds(s)
    }

    fn track(id: i64, duration_secs: u64) -> PlayingTrack {
        PlayingTrack {
            track: SourceTrackId::from_raw(id),
            duration: secs(duration_secs),
        }
    }

    fn playing(t: PlayingTrack, position_secs: u64, at_secs: i64) -> Snapshot {
        Snapshot {
            at: at(at_secs),
            observation: Observation::Track {
                track: t,
                position: secs(position_secs),
                playing: true,
            },
        }
    }

    fn paused(t: PlayingTrack, position_secs: u64, at_secs: i64) -> Snapshot {
        Snapshot {
            at: at(at_secs),
            observation: Observation::Track {
                track: t,
                position: secs(position_secs),
                playing: false,
            },
        }
    }

    fn idle(at_secs: i64) -> Snapshot {
        Snapshot {
            at: at(at_secs),
            observation: Observation::Idle,
        }
    }

    /// Runs snapshots through the engine, collecting finished listens.
    fn run(
        snapshots: impl IntoIterator<Item = Snapshot>,
    ) -> (Vec<FinishedListen>, Option<ActiveListen>) {
        let mut finished = Vec::new();
        let mut active = None;
        for snapshot in snapshots {
            let step = advance(&CONFIG, active, snapshot);
            finished.extend(step.finished);
            active = step.active;
        }
        assert_no_overlap(&finished, active.as_ref());
        (finished, active)
    }

    fn assert_no_overlap(finished: &[FinishedListen], active: Option<&ActiveListen>) {
        for listen in finished {
            assert!(
                listen.started_at + listen.played.as_elapsed() <= listen.ended_at,
                "{listen:?}"
            );
        }
        let starts = finished
            .iter()
            .map(|l| l.started_at)
            .chain(active.map(|a| a.started_at));
        for (earlier, later_start) in finished.iter().zip(starts.skip(1)) {
            assert!(
                earlier.ended_at <= later_start,
                "{earlier:?} overlaps a listen starting {later_start}"
            );
        }
    }

    #[test]
    fn steady_playback_is_credited_exactly() {
        let a = track(1, 180);
        let (finished, active) =
            run((0..=6_u16).map(|i| playing(a, 30 + u64::from(i) * 10, i64::from(i) * 10)));
        assert_eq!(finished, []);
        let active = active.unwrap();
        // First sighting credits nothing; each of six steps credits 10 s.
        assert_eq!(active.played, secs(60));
        assert_eq!(active.position, secs(90));
    }

    #[test]
    fn pauses_add_nothing() {
        let a = track(1, 180);
        let (_, active) = run([
            playing(a, 0, 0),
            playing(a, 10, 10),
            paused(a, 12, 20),
            paused(a, 12, 80),
            paused(a, 12, 140),
            playing(a, 20, 150),
        ]);
        assert_eq!(active.unwrap().played, secs(20));
    }

    #[test]
    fn forward_seeks_are_capped_by_the_clock() {
        let a = track(1, 300);
        let (_, active) = run([playing(a, 0, 0), playing(a, 200, 10)]);
        assert_eq!(active.unwrap().played, secs(10) + CONFIG.clock_slack);
    }

    #[test]
    fn backward_seeks_credit_nothing_then_replay_counts() {
        let a = track(1, 300);
        let (finished, active) = run([
            playing(a, 100, 0),
            playing(a, 110, 10),
            playing(a, 50, 20),
            playing(a, 60, 30),
        ]);
        assert_eq!(finished, [], "a seek is not a new listen");
        assert_eq!(active.unwrap().played, secs(20));
    }

    #[test]
    fn track_change_splits_the_interval() {
        let a = track(1, 180);
        let b = track(2, 200);
        // A is at 2:50 of 3:00; fourteen seconds later B is 4 s in, so A
        // ran out its last 10 s and B followed immediately.
        let (finished, active) = run([playing(a, 160, 0), playing(a, 170, 10), playing(b, 4, 24)]);
        let [done] = finished[..] else {
            panic!("one finished listen")
        };
        assert_eq!(done.track, a);
        assert_eq!(done.played, secs(20), "10 s observed + its last 10 s");
        assert_eq!(done.ended_at, at(20));
        let active = active.unwrap();
        assert_eq!(active.track, b);
        assert_eq!(active.played, secs(4));
        assert_eq!(active.started_at, at(20));
    }

    #[test]
    fn a_skip_credits_the_old_track_only_until_the_new_one_began() {
        let a = track(1, 600);
        let b = track(2, 200);
        let (finished, active) = run([playing(a, 100, 0), playing(a, 110, 10), playing(b, 3, 20)]);
        // A played until B started (7 s of the 10 s interval).
        assert_eq!(finished[0].played, secs(17));
        assert_eq!(active.unwrap().played, secs(3));
    }

    #[test]
    fn a_paused_track_replaced_by_another_gets_no_tail() {
        let a = track(1, 600);
        let b = track(2, 200);
        let (finished, _) = run([playing(a, 100, 0), paused(a, 105, 10), playing(b, 3, 20)]);
        assert_eq!(finished[0].played, secs(5));
    }

    #[test]
    fn repeating_a_track_makes_two_listens() {
        let a = track(1, 180);
        let (finished, active) = run([playing(a, 165, 0), playing(a, 175, 10), playing(a, 5, 20)]);
        let [done] = finished[..] else {
            panic!("one finished listen")
        };
        assert_eq!(done.played, secs(15), "10 s observed + its last 5 s");
        assert_eq!(active.unwrap().played, secs(5));
    }

    #[test]
    fn stopping_at_the_end_credits_the_remainder() {
        let a = track(1, 180);
        let (finished, active) = run([playing(a, 160, 0), playing(a, 172, 12), idle(24)]);
        assert!(active.is_none());
        assert_eq!(finished[0].played, secs(20));
    }

    #[test]
    fn stopping_midway_credits_only_what_was_seen() {
        let a = track(1, 400);
        let (finished, _) = run([playing(a, 100, 0), playing(a, 110, 10), idle(20)]);
        assert_eq!(finished[0].played, secs(10));
    }

    #[test]
    fn stale_state_is_closed_without_extrapolation() {
        let a = track(1, 400);
        let (finished, active) = run([
            playing(a, 100, 0),
            playing(a, 110, 10),
            playing(a, 300, 10 + 600),
        ]);
        let [done] = finished[..] else {
            panic!("one finished listen")
        };
        assert_eq!(done.played, secs(10));
        assert_eq!(done.ended_at, at(10));
        // Tracking restarts from the new snapshot, crediting nothing yet.
        assert_eq!(active.unwrap().played, ListeningTime::ZERO);
    }

    #[test]
    fn out_of_order_snapshots_are_ignored() {
        let a = track(1, 400);
        let (_, active) = run([playing(a, 100, 10), playing(a, 50, 5)]);
        let active = active.unwrap();
        assert_eq!(active.position, secs(100));
        assert_eq!(active.observed_at, at(10));
    }

    #[test]
    fn a_suite_of_short_movements_sums_exactly() {
        // The five movements from the design discussion, played back to back
        // and polled every 5 s: 1:32, 3:43, 1:25, 2:52, 2:23 = 11:55.
        let lengths = [92, 223, 85, 172, 143];
        let mut snapshots = Vec::new();
        let mut clock = 0_i64;
        for (id, &length) in (1..).zip(lengths.iter()) {
            let t = track(id, length);
            let mut position = 0;
            while position <= length {
                snapshots.push(playing(t, position, clock));
                position += 5;
                clock += 5;
            }
            // The next track starts where this one ended.
            clock -= i64::try_from(position - length).unwrap();
        }
        snapshots.push(idle(clock + 5));
        let (finished, active) = run(snapshots);
        assert!(active.is_none());
        let total: ListeningTime = finished.iter().map(|l| l.played).sum();
        assert_eq!(finished.len(), 5);
        assert_eq!(total, secs(715));
        assert_eq!(total.to_string(), "11:55");
    }
}
