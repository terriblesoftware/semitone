//! Server configuration.
//!
//! Sources, later ones overriding earlier ones:
//! 1. built-in defaults,
//! 2. a TOML file, if `SEMITONE_CONFIG` names one,
//! 3. `SEMITONE_*` environment variables (e.g. `SEMITONE_PUBLIC_URL`).
//!
//! Unknown keys are rejected so typos fail loudly instead of being ignored.
//! The raw, deserialised form is then parsed into strongly typed values.

use std::{fmt, net::SocketAddr, num::NonZeroU32, path::PathBuf};

use figment::{
    Figment,
    providers::{Env, Format, Serialized, Toml},
};
use semitone_domain::registration::RegistrationPolicy;
use semitone_web::{PublicUrl, PublicUrlError};
use serde::{Deserialize, Serialize};
use thiserror::Error;

/// Fully validated configuration.
#[derive(Debug, Clone)]
pub(crate) struct Config {
    pub(crate) bind: SocketAddr,
    pub(crate) public_url: PublicUrl,
    pub(crate) registration: RegistrationPolicy,
    pub(crate) database: DatabaseConfig,
}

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
    public_url: String,
    registration: RegistrationPolicy,
    database_url: Option<DatabaseUrl>,
    database_max_connections: NonZeroU32,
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
    public_url: "http://localhost:8080",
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
        Ok(Self {
            bind: raw.bind,
            public_url: PublicUrl::parse(&raw.public_url)?,
            registration: raw.registration,
            database: DatabaseConfig {
                url: raw.database_url.ok_or(ConfigError::MissingDatabaseUrl)?,
                max_connections: raw.database_max_connections,
            },
        })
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
}
