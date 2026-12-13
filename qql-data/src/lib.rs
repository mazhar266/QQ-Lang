// SPDX-License-Identifier: GPL-3.0-or-later

//! Shared publisher adapters, offline readers and release tooling.
//! A lookup never invokes the installer.
pub mod build;
mod provider;
mod read;
mod search;
pub mod store;

pub use provider::{Client, Filter, Mode, Page};
pub use read::{Library, Read};
use serde_json::Value;
use thiserror::Error;

#[derive(Debug, Error)]
pub enum Error {
    #[error("Invalid request: {0}")]
    Invalid(&'static str),
    #[error("{0}")]
    Reference(#[from] qql::Error),
    #[error("Unsupported operation: {0}")]
    Unsupported(&'static str),
    #[error("Missing pack. Install with qql data install {0}")]
    Missing(String),
    #[error("Publisher record, edition or language unavailable")]
    Unavailable,
    #[error("Publisher request limit reached")]
    Throttled,
    #[error("Publisher unavailable or invalid response")]
    Upstream,
    #[error("Installed data is invalid. Verify or reinstall the pack")]
    Corrupt,
}
type Result<T> = std::result::Result<T, Error>;

fn number(v: &Value) -> Result<u32> {
    v.as_u64()
        .and_then(|n| n.try_into().ok())
        .or_else(|| v.as_str()?.parse().ok())
        .filter(|n| *n > 0)
        .ok_or(Error::Upstream)
}

fn token(s: &str) -> Result<&str> {
    if s.is_empty()
        || s.len() > 100
        || !s
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-'))
    {
        return Err(Error::Invalid("Invalid provider identifier"));
    }
    Ok(s)
}
