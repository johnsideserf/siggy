//! Free-function handlers extracted from `App`.
//!
//! Submodules implement what used to be `impl App` methods. Each handler
//! takes `&mut App` (and the parsed action it dispatches on) so that
//! per-arm logic lives outside `app.rs` while still operating on the
//! same global state.

pub(crate) mod calls;
pub(crate) mod chat_delete;
#[cfg(test)]
mod chat_delete_tests;
pub(crate) mod files;
pub(crate) mod input;
pub(crate) mod keys;
pub(crate) mod outcome;
#[cfg(test)]
mod own_rows_tests;
pub(crate) mod profile;
pub(crate) mod quit;
pub(crate) mod resend;
pub(crate) mod revisions;
pub(crate) mod signal;
pub(crate) mod stickers;
pub(crate) mod undo;
