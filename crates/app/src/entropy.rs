//! The application's single source of randomness: the operating system CSPRNG.

use semitone_domain::invite::InviteCode;

use crate::InternalError;

pub(crate) fn bytes<const N: usize>() -> Result<[u8; N], InternalError> {
    let mut buf = [0u8; N];
    getrandom::fill(&mut buf).map_err(|e| InternalError::Entropy(e.to_string()))?;
    Ok(buf)
}

pub(crate) fn invite_code() -> Result<InviteCode, InternalError> {
    Ok(InviteCode::from_entropy(bytes()?))
}
