//! Saved commands ("snippets") for Termon.
//!
//! Independent of GPUI, SQLite and SSH. It owns:
//! - the [`Snippet`] record and where it applies ([`Relevance`]),
//! - [`SnippetDraft`], the unvalidated form input, and its validation rules,
//! - `{{placeholder}}` parsing and filling ([`placeholders`], [`fill`]),
//! - the built-in [`LIBRARY`] of ready-made snippet packs.

mod draft;
mod library;
mod model;
mod placeholder;

pub use draft::{FieldError, SnippetDraft, SnippetField, ValidatedSnippet};
pub use library::{Entry, LIBRARY, Pack};
pub use model::{Relevance, Snippet, SnippetId, for_host};
pub use placeholder::{FillError, Placeholder, fill, placeholders, problem};
