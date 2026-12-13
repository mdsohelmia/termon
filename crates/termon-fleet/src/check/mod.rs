//! The two command checks. Both are backstops that err on refusing; the
//! real limits are autonomy levels and, in phase 2, plans.
//!
//! - [`read_only`] is an allow-list: a pipeline of known tools, each with
//!   its own allowed flags ([`tools`]), and almost no shell syntax.
//! - [`forbidden`] is a deny-list that reads a command several ways and
//!   peels wrappers ([`unwrap`]) to find what really runs.
//!
//! Case matters for flags (`curl -o` and `-O` differ); only command names
//! are compared case-insensitively, and only in [`forbidden`].

mod forbidden;
mod opts;
mod read_only;
mod tools;
mod unwrap;

pub use forbidden::forbidden;
pub use read_only::read_only;

#[cfg(test)]
mod tests;
