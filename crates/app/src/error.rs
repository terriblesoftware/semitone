use semitone_db::DbError;
use thiserror::Error;

/// A failure that is never the caller's fault: infrastructure, or a broken
/// invariant in stored data. Interfaces should log it and apologise.
#[derive(Debug, Error)]
pub enum InternalError {
    #[error(transparent)]
    Db(#[from] DbError),
    #[error("password hashing failed: {0}")]
    Hashing(String),
    #[error("the operating system's random number generator failed: {0}")]
    Entropy(String),
    #[error("a blocking task failed: {0}")]
    Task(#[from] tokio::task::JoinError),
    #[error("sealed secret: {0}")]
    Sealing(String),
    #[error("startup: {0}")]
    Startup(String),
    /// A dependency is temporarily unavailable; the operation may be retried.
    #[error("temporarily unavailable: {0}")]
    Retryable(String),
}

/// Lets `?` lift both [`InternalError`] and [`DbError`] into a use-case error
/// enum that has an `Internal(InternalError)` variant.
macro_rules! internal_error_conversions {
    ($($error:ty),+ $(,)?) => {$(
        impl From<$crate::InternalError> for $error {
            fn from(err: $crate::InternalError) -> Self {
                Self::Internal(err)
            }
        }

        impl From<semitone_db::DbError> for $error {
            fn from(err: semitone_db::DbError) -> Self {
                Self::Internal(err.into())
            }
        }
    )+};
}

pub(crate) use internal_error_conversions;
