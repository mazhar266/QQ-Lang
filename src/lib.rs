// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Mazhar Ahmed

//! # QQL — Quran Query Language
//!
//! Parses compact textual references to Islamic texts and resolves them
//! against local JSON data.
//!
//! ```text
//! Q:2:1-5,255;Q:1;
//! ```
//!
//! ```no_run
//! let mut ctx = qql::Context::new("./sources");
//! for record in ctx.execute("Q:2:255")? {
//!     println!("{}", record.ar);
//! }
//! # Ok::<(), qql::Error>(())
//! ```
//!
//! Parsing alone touches no filesystem:
//!
//! ```
//! let query = qql::parse("Q:2:1-5,255")?;
//! assert_eq!(query.references.len(), 1);
//! # Ok::<(), qql::Error>(())
//! ```
//!
//! ## Layering
//!
//! ```text
//! QQL parser knows syntax.
//! Source handlers know Islamic-book structure.
//! Repository knows storage.
//! ```
//!
//! The parser only knows a reference is `IDENT : INT ( : selectors )`. It has
//! no table of Surah counts, so `Q:500:999` parses cleanly and is rejected by
//! the Quran resolver; `XYZ:1:2` parses cleanly and is rejected by the
//! registry.

#![deny(unsafe_code)]
#![deny(missing_docs)]

mod ast;
mod context;
mod error;
pub mod ffi;
#[cfg(feature = "fulltext")]
pub mod fulltext;
mod lexer;
mod numbering;
mod parser;
mod record;
mod registry;
mod repo;
mod search;
mod sources;
#[cfg(feature = "vector")]
pub mod vector;

pub use ast::{MatchKind, Query, Range, Reference, Search, Segment};
pub use context::Context;
pub use error::Error;
pub use numbering::{NumberLabel, Numbering};
pub use parser::{parse, parse_with_numbering};
pub use record::Record;
pub use registry::Registry;
pub use repo::Repository;
pub use search::Needle;
pub use sources::{
    Bible, HadithCollection, HisnulMuslim, IndexKeys, JsonSource, Psalms, Quran, Source, SourceSpec,
};

/// Crate version, e.g. `"3.0.0"`.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");
