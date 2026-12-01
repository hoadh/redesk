//! Zeroizing secret wrapper.
//!
//! Own ~30-line type instead of `secrecy`: we need only zeroize-on-drop, redacted
//! formatting and an explicit `expose()`; owning it avoids `SecretBox` heap indirection
//! and keeps the dependency set (and cargo-vet surface) small.

use std::fmt;
use zeroize::Zeroize;

/// Holds a sensitive value. Zeroized on drop; `Debug`/`Display` print `[REDACTED]`.
/// Deliberately no `Serialize`, no `Clone`, no `PartialEq`.
pub struct Secret<T: Zeroize>(T);

/// Secret text (passwords, passphrases, tokens).
pub type SecretString = Secret<String>;

impl<T: Zeroize> Secret<T> {
    /// Wraps `value`; the caller must not keep other copies.
    pub fn new(value: T) -> Self {
        Self(value)
    }

    /// Explicit access to the inner value. Keep the borrow short; never log it.
    pub fn expose(&self) -> &T {
        &self.0
    }
}

impl From<String> for Secret<String> {
    fn from(value: String) -> Self {
        Self(value)
    }
}

impl<T: Zeroize> Drop for Secret<T> {
    fn drop(&mut self) {
        self.0.zeroize();
    }
}

impl<T: Zeroize> fmt::Debug for Secret<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("[REDACTED]")
    }
}

impl<T: Zeroize> fmt::Display for Secret<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("[REDACTED]")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formatting_is_redacted() {
        let s = SecretString::from("canary-hunter2".to_owned());
        assert_eq!(format!("{s:?}"), "[REDACTED]");
        assert_eq!(format!("{s}"), "[REDACTED]");
        assert!(!format!("{:#?}", Some(&s)).contains("canary"));
    }

    #[test]
    fn expose_returns_inner() {
        assert_eq!(Secret::new(vec![1u8, 2]).expose(), &vec![1u8, 2]);
    }
}
