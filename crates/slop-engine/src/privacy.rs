//! Captured text must never reach logs. Wrap it in [`Redacted`] wherever it
//! travels; its `Debug` and `Display` print only the length.

use std::fmt;

#[derive(Clone, Default, PartialEq, Eq)]
pub struct Redacted(String);

impl Redacted {
    pub fn new(s: String) -> Self {
        Self(s)
    }

    /// The only way to read the text. Name makes misuse obvious in review.
    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for Redacted {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Redacted({} bytes)", self.0.len())
    }
}

impl fmt::Display for Redacted {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "<{} bytes redacted>", self.0.len())
    }
}

impl Drop for Redacted {
    fn drop(&mut self) {
        // Best-effort wipe so freed heap pages don't keep the text around.
        // SAFETY: zero bytes are valid UTF-8.
        unsafe { self.0.as_bytes_mut().fill(0) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn debug_and_display_hide_text() {
        let r = Redacted::new("secret words".into());
        assert_eq!(format!("{r:?}"), "Redacted(12 bytes)");
        assert!(!format!("{r}").contains("secret"));
        assert_eq!(r.expose(), "secret words");
    }
}
