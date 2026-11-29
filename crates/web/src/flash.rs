//! One-shot messages that survive a redirect (post/redirect/get).

use serde::{Deserialize, Serialize};
use tower_sessions::Session;

use crate::error::WebError;

const KEY: &str = "flash";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) enum Level {
    /// Something worked.
    Notice,
    /// Something went wrong that the user should know about.
    Alert,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Flash {
    pub(crate) level: Level,
    pub(crate) message: String,
}

impl Flash {
    pub(crate) fn notice(message: impl Into<String>) -> Self {
        Self {
            level: Level::Notice,
            message: message.into(),
        }
    }

    pub(crate) fn alert(message: impl Into<String>) -> Self {
        Self {
            level: Level::Alert,
            message: message.into(),
        }
    }

    /// The CSS class for this message.
    pub(crate) fn class(&self) -> &'static str {
        match self.level {
            Level::Notice => "notice",
            Level::Alert => "alert",
        }
    }

    /// Stores the message for the next page the visitor sees.
    pub(crate) async fn set(self, session: &Session) -> Result<(), WebError> {
        session.insert(KEY, self).await?;
        Ok(())
    }

    /// Removes and returns the pending message, if any.
    pub(crate) async fn take(session: &Session) -> Result<Option<Self>, WebError> {
        Ok(session.remove(KEY).await?)
    }
}
