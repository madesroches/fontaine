use std::error::Error;
use std::fmt;

use fontaine_sdk::tools::error_chain::chain;

/// Display-only: nothing dispatches on the kind, and boxing keeps each cause's `source()`.
pub type EvalError = Box<dyn Error + Send + Sync>;

#[derive(Debug)]
struct Context {
    message: String,
    source: EvalError,
}

impl fmt::Display for Context {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl Error for Context {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        Some(&*self.source)
    }
}

/// Puts a message in front of a cause without flattening the cause into it.
pub trait WithContext<T> {
    fn context(self, message: impl Into<String>) -> Result<T, EvalError>;
}

impl<T, E: Into<EvalError>> WithContext<T> for Result<T, E> {
    fn context(self, message: impl Into<String>) -> Result<T, EvalError> {
        self.map_err(|source| caused(message, source))
    }
}

/// An error with `message` in front of `source`, which stays its `source()`.
pub fn caused(message: impl Into<String>, source: impl Into<EvalError>) -> EvalError {
    Context {
        message: message.into(),
        source: source.into(),
    }
    .into()
}

/// The error and its causes as one line, for the entry points that show it.
pub fn render(error: &EvalError) -> String {
    chain(&**error)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn context_keeps_the_cause_in_the_rendered_chain() {
        let io: Result<(), std::io::Error> = Err(std::io::Error::other("disk full"));
        let error = io.context("cannot write the report").unwrap_err();
        assert_eq!(render(&error), "cannot write the report: disk full");
        assert!(error.source().is_some());
    }
}
