//! Platform-specific code (hidden-file flags, `O_NOFOLLOW` opens, keep-awake).
//!
//! This is the only module in the workspace where `unsafe` may appear, and
//! every `unsafe` block must have a `// SAFETY:` comment. It is empty in M0.

#![allow(unsafe_code)]
