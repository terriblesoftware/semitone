//! Server configuration.
//!
//! Sources, later ones overriding earlier ones:
//! 1. built-in defaults,
//! 2. a TOML file, if `SEMITONE_CONFIG` names one,
//! 3. `SEMITONE_*` environment variables (e.g. `SEMITONE_PUBLIC_URL`).
//!
//! Unknown keys are rejected so typos fail loudly instead of being ignored.
//! The raw, deserialised form is then parsed into strongly typed values.

use std::{
    fmt,
    net::SocketAddr,
    num::NonZeroU32,
    path::{Path, PathBuf},
};

use figment::{
    Figment,
    providers::{Env, Format, Serialized, Toml},
};
use semitone_app::{
    InvalidSealingKey, LastFmSettings, MusicBrainzContact, MusicBrainzSettings, SealingKey,
    SpotifyClientId, SpotifyClientSecret, SpotifyEndpoints, SpotifySettings,
};
use semitone_domain::registration::RegistrationPolicy;
use semitone_web::{PublicUrl, PublicUrlError};
use serde::{Deserialize, Serialize};
use thiserror::Error;
use url::Url;

/// Fully validated configuration.
#[derive(Debug, Clone)]
pub(crate) struct Config {
    pub(crate) bind: SocketAddr,
    /// Where Prometheus metrics are served, if anywhere.
    pub(crate) metrics_bind: Option<SocketAddr>,
    pub(crate) public_url: PublicUrl,
    pub(crate) registration: RegistrationPolicy,
    pub(crate) database: DatabaseConfig,
    pub(crate) spotify: Option<SpotifySettings>,
    pub(crate) musicbrainz: Option<MusicBrainzSettings>,
    pub(crate) sealing_key: Option<SealingKey>,
    pub(crate) lastfm: Option<LastFmSettings>,
    /// Signing in through an OpenID provider: its name, and how to reach it.
    pub(crate) oidc: Option<(String, semitone_oidc::OidcSettings)>,
}

/// Where Spotify redirects back to after authorization.
pub(crate) const SPOTIFY_CALLBACK_PATH: &str = "/connections/spotify/callback";

#[derive(Debug, Clone)]
pub(crate) struct DatabaseConfig {
    pub(crate) url: DatabaseUrl,
    pub(crate) max_connections: NonZeroU32,
}

/// A database connection string. May embed a password, so it never prints.
#[derive(Clone, Deserialize)]
#[serde(transparent)]
pub(crate) struct DatabaseUrl(String);

impl DatabaseUrl {
    pub(crate) fn expose(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for DatabaseUrl {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("DatabaseUrl([redacted])")
    }
}

/// The configuration exactly as written, before parsing.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawConfig {
    bind: SocketAddr,
    /// Serves Prometheus metrics at `/metrics` on this address (keep it
    /// private); disabled when unset.
    metrics_bind: Option<SocketAddr>,
    public_url: String,
    registration: RegistrationPolicy,
    database_url: Option<DatabaseUrl>,
    database_max_connections: NonZeroU32,
    /// Seals secrets at rest (base64, 32 bytes). Required by integrations.
    secret_key: Option<String>,
    secret_key_file: Option<PathBuf>,
    spotify_client_id: Option<String>,
    spotify_client_secret: Option<String>,
    spotify_client_secret_file: Option<PathBuf>,
    /// Enables MusicBrainz enrichment: where MusicBrainz can reach the
    /// operator (a URL or email address), as their usage policy requires.
    musicbrainz_contact: Option<String>,
    /// A MusicBrainz-compatible service (e.g. a mirror), ending in `/ws/2/`.
    musicbrainz_url: Option<String>,
    /// Enables importing Last.fm history (and duration lookups): an API key.
    lastfm_api_key: Option<String>,
    lastfm_api_key_file: Option<PathBuf>,
    /// Enables signing in with an OpenID provider (issuer URL).
    oidc_issuer: Option<String>,
    oidc_client_id: Option<String>,
    oidc_client_secret: Option<String>,
    oidc_client_secret_file: Option<PathBuf>,
    /// What the sign-in button calls the provider.
    oidc_name: Option<String>,
}

/// Defaults for every key that has a sensible one. `database_url` has none.
#[derive(Serialize)]
struct Defaults {
    bind: &'static str,
    public_url: &'static str,
    registration: &'static str,
    database_max_connections: u32,
}

const DEFAULTS: Defaults = Defaults {
    bind: "127.0.0.1:8080",
    // A loopback IP rather than "localhost": OAuth providers such as Spotify
    // reject plain-http redirects to anything else.
    public_url: "http://127.0.0.1:8080",
    registration: "invite-only",
    database_max_connections: 10,
};

/// Environment variable naming an optional TOML configuration file.
const CONFIG_FILE_VAR: &str = "SEMITONE_CONFIG";
const ENV_PREFIX: &str = "SEMITONE_";

#[derive(Debug, Error)]
pub(crate) enum ConfigError {
    #[error(transparent)]
    Load(#[from] Box<figment::Error>),
    #[error("`database_url` (SEMITONE_DATABASE_URL) is required")]
    MissingDatabaseUrl,
    #[error("`public_url` is invalid: {0}")]
    PublicUrl(#[from] PublicUrlError),
    #[error(
        "OpenID sign-in needs `oidc_issuer`, `oidc_client_id` and `oidc_client_secret` (or `oidc_client_secret_file`)"
    )]
    IncompleteOidc,
    #[error("`oidc_issuer` is not a URL: {0}")]
    InvalidOidcIssuer(String),
    #[error("set either `{0}` or `{0}_file`, not both")]
    AmbiguousSecret(&'static str),
    #[error("cannot read `{name}_file` ({path}): {source}")]
    SecretFile {
        name: &'static str,
        path: PathBuf,
        source: std::io::Error,
    },
    #[error("`secret_key` is invalid: {0}")]
    SecretKey(#[from] InvalidSealingKey),
    #[error("`secret_key` (or `secret_key_file`) is required to enable Spotify")]
    MissingSecretKey,
    #[error(
        "Spotify needs both `spotify_client_id` and `spotify_client_secret` (or `spotify_client_secret_file`)"
    )]
    IncompleteSpotify,
    #[error("`spotify_client_id` is not a valid Spotify client id")]
    SpotifyClientId,
    #[error("`spotify_client_secret` is not a valid Spotify client secret")]
    SpotifyClientSecret,
    #[error(
        "Spotify only redirects to https URLs or loopback IP addresses (like http://127.0.0.1:8080), \
         but `public_url` is {0}"
    )]
    InsecureSpotifyRedirect(String),
    #[error("`musicbrainz_contact` must be a URL or email address")]
    MusicBrainzContact,
    #[error("`musicbrainz_url` must be an http(s) URL ending in `/`")]
    MusicBrainzUrl,
    #[error("`musicbrainz_url` needs `musicbrainz_contact` too")]
    MusicBrainzUrlWithoutContact,
}

impl Config {
    pub(crate) fn load() -> Result<Self, ConfigError> {
        let mut figment = Figment::from(Serialized::defaults(DEFAULTS));
        if let Some(path) = std::env::var_os(CONFIG_FILE_VAR).map(PathBuf::from) {
            figment = figment.merge(Toml::file_exact(path));
        }
        figment = figment.merge(
            Env::prefixed(ENV_PREFIX)
                .filter(|key| key != CONFIG_FILE_VAR.trim_start_matches(ENV_PREFIX)),
        );
        Self::from_figment(&figment)
    }

    fn from_figment(figment: &Figment) -> Result<Self, ConfigError> {
        let raw: RawConfig = figment.extract().map_err(Box::new)?;
        let public_url = PublicUrl::parse(&raw.public_url)?;
        let oidc_secret = secret(
            "oidc_client_secret",
            raw.oidc_client_secret,
            raw.oidc_client_secret_file.as_deref(),
        )?;
        let oidc = oidc_settings(
            &public_url,
            raw.oidc_issuer,
            raw.oidc_client_id,
            oidc_secret,
            raw.oidc_name,
        )?;
        let secret_key = secret("secret_key", raw.secret_key, raw.secret_key_file.as_deref())?;
        let client_secret = secret(
            "spotify_client_secret",
            raw.spotify_client_secret,
            raw.spotify_client_secret_file.as_deref(),
        )?;

        let spotify = match (raw.spotify_client_id, client_secret) {
            (None, None) => None,
            (Some(id), Some(client_secret)) => Some({
                if secret_key.is_none() {
                    return Err(ConfigError::MissingSecretKey);
                }
                spotify_settings(&public_url, &id, &client_secret)?
            }),
            _ => return Err(ConfigError::IncompleteSpotify),
        };

        Ok(Self {
            bind: raw.bind,
            metrics_bind: raw.metrics_bind,
            public_url,
            registration: raw.registration,
            database: DatabaseConfig {
                url: raw.database_url.ok_or(ConfigError::MissingDatabaseUrl)?,
                max_connections: raw.database_max_connections,
            },
            spotify,
            sealing_key: secret_key
                .as_deref()
                .map(SealingKey::from_base64)
                .transpose()?,
            musicbrainz: musicbrainz_settings(raw.musicbrainz_contact, raw.musicbrainz_url)?,
            oidc,
            lastfm: secret(
                "lastfm_api_key",
                raw.lastfm_api_key,
                raw.lastfm_api_key_file.as_deref(),
            )?
            .map(|api_key| LastFmSettings {
                api_key,
                base: None,
            }),
        })
    }
}

fn oidc_settings(
    public_url: &PublicUrl,
    issuer: Option<String>,
    client_id: Option<String>,
    client_secret: Option<String>,
    name: Option<String>,
) -> Result<Option<(String, semitone_oidc::OidcSettings)>, ConfigError> {
    let (issuer, client_id, client_secret) = match (issuer, client_id, client_secret) {
        (None, None, None) => return Ok(None),
        (Some(issuer), Some(id), Some(secret)) => (issuer, id, secret),
        _ => return Err(ConfigError::IncompleteOidc),
    };
    let issuer = Url::parse(&issuer).map_err(|_| ConfigError::InvalidOidcIssuer(issuer))?;
    let redirect = Url::parse(&public_url.absolute(semitone_web::OIDC_CALLBACK_PATH))
        .map_err(|_| ConfigError::InvalidOidcIssuer(public_url.to_string()))?;
    let name = name
        .map(|n| n.trim().to_owned())
        .filter(|n| !n.is_empty())
        .unwrap_or_else(|| "single sign-on".to_owned());
    Ok(Some((
        name,
        semitone_oidc::OidcSettings {
            issuer,
            client_id,
            client_secret,
            redirect,
        },
    )))
}

fn spotify_settings(
    public_url: &PublicUrl,
    client_id: &str,
    client_secret: &str,
) -> Result<SpotifySettings, ConfigError> {
    if !public_url.accepts_oauth_redirects() {
        return Err(ConfigError::InsecureSpotifyRedirect(public_url.to_string()));
    }
    let redirect_uri = Url::parse(&public_url.absolute(SPOTIFY_CALLBACK_PATH))
        .map_err(|e| ConfigError::PublicUrl(PublicUrlError::Malformed(e)))?;
    Ok(SpotifySettings {
        client_id: SpotifyClientId::parse(client_id).ok_or(ConfigError::SpotifyClientId)?,
        client_secret: SpotifyClientSecret::parse(client_secret)
            .ok_or(ConfigError::SpotifyClientSecret)?,
        redirect_uri,
        endpoints: SpotifyEndpoints::spotify(),
    })
}

fn musicbrainz_settings(
    contact: Option<String>,
    url: Option<String>,
) -> Result<Option<MusicBrainzSettings>, ConfigError> {
    let Some(contact) = contact else {
        return match url {
            Some(_) => Err(ConfigError::MusicBrainzUrlWithoutContact),
            None => Ok(None),
        };
    };
    let base = url
        .map(|url| {
            Url::parse(&url)
                .ok()
                .filter(|u| matches!(u.scheme(), "http" | "https") && u.path().ends_with('/'))
                .ok_or(ConfigError::MusicBrainzUrl)
        })
        .transpose()?;
    Ok(Some(MusicBrainzSettings {
        contact: MusicBrainzContact::parse(&contact).ok_or(ConfigError::MusicBrainzContact)?,
        base,
    }))
}

/// A secret given either inline or as a file (e.g. a systemd credential).
fn secret(
    name: &'static str,
    value: Option<String>,
    file: Option<&Path>,
) -> Result<Option<String>, ConfigError> {
    match (value, file) {
        (Some(_), Some(_)) => Err(ConfigError::AmbiguousSecret(name)),
        (Some(value), None) => Ok(Some(value)),
        (None, Some(path)) => std::fs::read_to_string(path)
            .map(|contents| Some(contents.trim().to_owned()))
            .map_err(|source| ConfigError::SecretFile {
                name,
                path: path.to_owned(),
                source,
            }),
        (None, None) => Ok(None),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn with(toml: &str) -> Result<Config, ConfigError> {
        Config::from_figment(
            &Figment::from(Serialized::defaults(DEFAULTS)).merge(Toml::string(toml)),
        )
    }

    #[test]
    fn defaults_need_only_a_database() {
        let config = with(r#"database_url = "postgres:///semitone""#).unwrap();
        assert_eq!(config.bind, "127.0.0.1:8080".parse().unwrap());
        assert_eq!(config.registration, RegistrationPolicy::InviteOnly);
        assert_eq!(config.database.max_connections.get(), 10);
        assert!(!format!("{config:?}").contains("postgres:///"));
    }

    #[test]
    fn missing_database_is_reported() {
        assert!(matches!(with(""), Err(ConfigError::MissingDatabaseUrl)));
    }

    #[test]
    fn invalid_values_are_rejected() {
        let base = r#"database_url = "postgres:///semitone""#;
        assert!(matches!(
            with(&format!("{base}\npublic_url = \"https://x.org/sub\"")),
            Err(ConfigError::PublicUrl(_))
        ));
        assert!(with(&format!("{base}\nregistration = \"sometimes\"")).is_err());
        assert!(with(&format!("{base}\ndatabase_max_connections = 0")).is_err());
        assert!(with(&format!("{base}\npublik_url = \"typo\"")).is_err());
    }

    #[test]
    fn registration_accepts_both_spellings() {
        let base = r#"database_url = "postgres:///semitone""#;
        for spelling in ["invite-only", "invite"] {
            let config = with(&format!("{base}\nregistration = \"{spelling}\"")).unwrap();
            assert_eq!(config.registration, RegistrationPolicy::InviteOnly);
        }
    }

    const KEY: &str = "AwMDAwMDAwMDAwMDAwMDAwMDAwMDAwMDAwMDAwMDAwM=";

    fn spotify(extra: &str) -> Result<Config, ConfigError> {
        with(&format!(
            "database_url = \"postgres:///semitone\"\npublic_url = \"https://music.example.org\"\n{extra}"
        ))
    }

    #[test]
    fn spotify_is_optional_but_complete_when_enabled() {
        assert!(spotify("").unwrap().spotify.is_none());
        let config = spotify(&format!(
            "spotify_client_id = \"abc123\"\nspotify_client_secret = \"s3cret\"\nsecret_key = \"{KEY}\""
        ))
        .unwrap();
        let settings = config.spotify.unwrap();
        assert_eq!(
            settings.redirect_uri.as_str(),
            "https://music.example.org/connections/spotify/callback"
        );
        assert!(matches!(
            spotify("spotify_client_id = \"abc123\""),
            Err(ConfigError::IncompleteSpotify)
        ));
        assert!(matches!(
            spotify("spotify_client_id = \"abc123\"\nspotify_client_secret = \"s3cret\""),
            Err(ConfigError::MissingSecretKey)
        ));
    }

    #[test]
    fn openid_sign_in_is_optional_but_complete_when_enabled() {
        assert!(spotify("").unwrap().oidc.is_none());
        let config = spotify(
            "oidc_issuer = \"https://auth.example.org\"\noidc_client_id = \"semitone\"\noidc_client_secret = \"s3cret\"\noidc_name = \"Authelia\"",
        )
        .unwrap();
        let (name, settings) = config.oidc.unwrap();
        assert_eq!(name, "Authelia");
        assert_eq!(
            settings.redirect.as_str(),
            "https://music.example.org/login/oidc/callback"
        );
        assert!(matches!(
            spotify("oidc_issuer = \"https://auth.example.org\""),
            Err(ConfigError::IncompleteOidc)
        ));
        assert!(matches!(
            spotify("oidc_issuer = \"nope\"\noidc_client_id = \"x\"\noidc_client_secret = \"y\""),
            Err(ConfigError::InvalidOidcIssuer(_))
        ));
    }

    #[test]
    fn secrets_can_come_from_files() {
        let dir = std::env::temp_dir().join(format!("semitone-config-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let key_file = dir.join("key");
        std::fs::write(&key_file, format!("{KEY}\n")).unwrap();
        let config = spotify(&format!(
            "spotify_client_id = \"abc123\"\nspotify_client_secret = \"s3cret\"\nsecret_key_file = \"{}\"",
            key_file.display()
        ));
        std::fs::remove_dir_all(&dir).unwrap();
        assert!(config.unwrap().spotify.is_some());
        assert!(matches!(
            spotify(&format!(
                "secret_key = \"{KEY}\"\nsecret_key_file = \"/nope\""
            )),
            Err(ConfigError::AmbiguousSecret("secret_key"))
        ));
    }

    #[test]
    fn spotify_requires_an_acceptable_redirect() {
        let creds = format!(
            "spotify_client_id = \"abc123\"\nspotify_client_secret = \"s3cret\"\nsecret_key = \"{KEY}\""
        );
        let at = |url: &str| {
            with(&format!(
                "database_url = \"postgres:///semitone\"\npublic_url = \"{url}\"\n{creds}"
            ))
        };
        assert!(matches!(
            at("http://localhost:8080"),
            Err(ConfigError::InsecureSpotifyRedirect(_))
        ));
        assert!(matches!(
            at("http://music.example.org"),
            Err(ConfigError::InsecureSpotifyRedirect(_))
        ));
        assert!(at("http://127.0.0.1:8080").is_ok());
        assert!(at("https://music.example.org").is_ok());
    }

    #[test]
    fn musicbrainz_is_opt_in() {
        let base = r#"database_url = "postgres:///semitone""#;
        assert!(with(base).unwrap().musicbrainz.is_none());
        let enabled = with(&format!(
            "{base}\nmusicbrainz_contact = \"ops@example.org\""
        ))
        .unwrap();
        assert!(enabled.musicbrainz.is_some());
        assert!(matches!(
            with(&format!(
                "{base}\nmusicbrainz_url = \"https://mb.local/ws/2/\""
            )),
            Err(ConfigError::MusicBrainzUrlWithoutContact)
        ));
        assert!(matches!(
            with(&format!(
                "{base}\nmusicbrainz_contact = \"x@y.z\"\nmusicbrainz_url = \"https://mb.local/ws/2\""
            )),
            Err(ConfigError::MusicBrainzUrl)
        ));
    }
}
