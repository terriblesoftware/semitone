//! Semitone's core domain model.
//!
//! Every type in this crate upholds its own invariants: a value that exists is
//! a valid value. Fallible constructors (`parse`, `new`) are the only way in,
//! so the rest of the system never re-validates. This crate is pure: no I/O,
//! no async, no persistence concerns.

mod id;

pub mod account;
pub mod api_token;
pub mod browse;
pub mod catalog;
pub mod compatibility;
pub mod connection;
pub mod credentials;
pub mod edit;
pub mod explore;
pub mod invite;
pub mod listening;
pub mod love;
pub mod playback;
pub mod registration;
pub mod report;
pub mod stats;
pub mod tag;
pub mod time_zone;
pub mod track_title;

pub use id::{
    ApiTokenId, EditId, ImportId, JellyfinServerId, ListenId, PerformanceId, PersonId, ProposalId,
    RecordingId, ReleaseId, SourceTrackId, UserId, WorkId,
};
