//! Listens submitted by other players through the API, and the tokens
//! those players authenticate with.
//!
//! A submission is a *scrobble*: the player says "this was played (to the
//! end, or far enough)". Its listening time is the track's length — an
//! estimate, which an exact listen covering the same time replaces.
//! Tracks are identified by their MusicBrainz recording id when the player
//! knows it, else by their normalised artist, title and release, so the same
//! song submitted twice lands on the same source track.

use semitone_db::{
    api_tokens::{self, ApiTokenSummary},
    catalog,
    listening::{NewListen, Recorded},
};
use semitone_domain::{
    ApiTokenId,
    account::User,
    api_token::ApiToken,
    catalog::{
        ExternalId, Isrc, Mbid, PersonName, Provider, ProviderArtist, ProviderRelease,
        ProviderTrack, Title,
    },
    listening::{ImportedPlay, ListenOrigin, ListeningTime, ScrobbleRule, Verdict},
};
use thiserror::Error;
use time::OffsetDateTime;

use crate::{
    InternalError, SubmissionService, entropy,
    identity::{derived_id, normalise},
};

/// What a player tells us about one play.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Submission {
    pub started_at: OffsetDateTime,
    pub artist: PersonName,
    pub title: Title,
    pub release: Option<Title>,
    pub duration: ListeningTime,
    pub recording_mbid: Option<Mbid>,
    pub isrc: Option<Isrc>,
}

/// What happened to a batch of submissions.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Accepted {
    pub recorded: usize,
    /// Already known (e.g. a player retrying), or too short to count.
    pub ignored: usize,
}

impl SubmissionService<'_> {
    /// Creates a token; the plaintext is returned exactly once.
    pub async fn create_token(self, user: &User, name: &str) -> Result<ApiToken, CreateTokenError> {
        let name = name.trim();
        if !(1..=64).contains(&name.chars().count()) || name.chars().any(char::is_control) {
            return Err(CreateTokenError::InvalidName);
        }
        let token = ApiToken::from_entropy(entropy::bytes()?);
        api_tokens::create(self.app.db.pool(), user.id, name, &token.hash()).await?;
        Ok(token)
    }

    pub async fn tokens(self, user: &User) -> Result<Vec<ApiTokenSummary>, InternalError> {
        Ok(api_tokens::for_user(self.app.db.pool(), user.id).await?)
    }

    pub async fn revoke_token(self, user: &User, id: ApiTokenId) -> Result<bool, InternalError> {
        Ok(api_tokens::revoke(self.app.db.pool(), user.id, id).await?)
    }

    /// The active user a presented token belongs to.
    pub async fn authenticate(self, token: &ApiToken) -> Result<Option<User>, InternalError> {
        let Some(user) = api_tokens::use_token(self.app.db.pool(), &token.hash()).await? else {
            return Ok(None);
        };
        Ok(self
            .app
            .accounts()
            .user(user)
            .await?
            .filter(User::is_active))
    }

    /// Records submitted plays for `user`.
    pub async fn submit(
        self,
        user: &User,
        submissions: &[Submission],
    ) -> Result<Accepted, InternalError> {
        let mut accepted = Accepted::default();
        for submission in submissions {
            if self
                .record(user, submission, ListenOrigin::Submitted)
                .await?
            {
                accepted.recorded += 1;
            } else {
                accepted.ignored += 1;
            }
        }
        Ok(accepted)
    }

    /// Records one play named by metadata; `false` if it was too short to
    /// count or overlaps a listen `user` already has.
    pub(crate) async fn record(
        self,
        user: &User,
        submission: &Submission,
        origin: ListenOrigin,
    ) -> Result<bool, InternalError> {
        let track = provider_track(submission);
        let source = self.app.ingest_track(&track).await?;
        let Verdict::Listen { scrobbled } =
            ScrobbleRule::DEFAULT.judge(submission.duration, submission.duration)
        else {
            return Ok(false);
        };
        let listen = NewListen {
            user: user.id,
            source_track: source.id,
            provider: Provider::Submission,
            started_at: submission.started_at,
            ended_at: submission.started_at + submission.duration.as_elapsed(),
            played: submission.duration,
            track_duration: source.duration,
            scrobbled,
            origin,
            estimated: true,
        };
        let mut conn = self.app.db.connection().await?;
        Ok(matches!(
            crate::listening::record_listen(&mut conn, &listen).await?,
            Recorded::Inserted(_)
        ))
    }

    /// The duration of the catalog track a play names, if it is known.
    pub(crate) async fn known_duration(
        self,
        play: &ImportedPlay,
    ) -> Result<Option<ListeningTime>, InternalError> {
        let id = identity(
            &play.artist,
            &play.title,
            play.release.as_ref(),
            play.recording,
        );
        Ok(
            catalog::find_source_track(self.app.db.pool(), Provider::Submission, &id)
                .await?
                .map(|known| known.duration),
        )
    }
}

#[derive(Debug, Error)]
pub enum CreateTokenError {
    #[error("a token name must be 1–64 characters")]
    InvalidName,
    #[error(transparent)]
    Internal(InternalError),
}

crate::error::internal_error_conversions!(CreateTokenError);

/// The catalog identity of a track named by metadata: its recording MBID,
/// or a digest of its normalised artist, title and release.
fn identity(
    artist: &PersonName,
    title: &Title,
    release: Option<&Title>,
    mbid: Option<Mbid>,
) -> ExternalId {
    match mbid {
        Some(mbid) => {
            ExternalId::parse(&format!("mbid:{mbid}")).expect("MBIDs are printable ASCII")
        }
        None => derived_id(
            "meta",
            &[
                &normalise(artist.as_str()),
                &normalise(title.as_str()),
                &release.map(|r| normalise(r.as_str())).unwrap_or_default(),
            ],
        ),
    }
}

fn provider_track(s: &Submission) -> ProviderTrack {
    let artist = normalise(s.artist.as_str());
    let id = identity(&s.artist, &s.title, s.release.as_ref(), s.recording_mbid);
    ProviderTrack {
        provider: Provider::Submission,
        id,
        title: s.title.clone(),
        duration: s.duration,
        isrc: s.isrc.clone(),
        recording_mbid: s.recording_mbid,
        artists: vec![ProviderArtist {
            id: derived_id("artist", &[&artist]),
            name: s.artist.clone(),
        }],
        release: s.release.as_ref().map(|title| ProviderRelease {
            id: derived_id("release", &[&artist, &normalise(title.as_str())]),
            title: title.clone(),
            image: None,
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn submission(artist: &str, title: &str) -> Submission {
        Submission {
            started_at: OffsetDateTime::UNIX_EPOCH,
            artist: PersonName::parse(artist).unwrap(),
            title: Title::parse(title).unwrap(),
            release: None,
            duration: ListeningTime::from_secs(200),
            recording_mbid: None,
            isrc: None,
        }
    }

    #[test]
    fn identities_ignore_case_and_spacing() {
        let a = provider_track(&submission("Glenn  Gould", "Aria"));
        let b = provider_track(&submission("glenn gould", "ARIA"));
        assert_eq!(a.id, b.id);
        assert_eq!(a.artists[0].id, b.artists[0].id);
        assert_ne!(
            a.id,
            provider_track(&submission("Glenn Gould", "Variatio 1")).id
        );
    }

    #[test]
    fn mbids_are_preferred() {
        let mut s = submission("Glenn Gould", "Aria");
        s.recording_mbid = Some(Mbid::parse("93036a0a-0513-4d27-b384-4a5d9b674a37").unwrap());
        assert_eq!(
            provider_track(&s).id.as_str(),
            "mbid:93036a0a-0513-4d27-b384-4a5d9b674a37"
        );
    }
}
