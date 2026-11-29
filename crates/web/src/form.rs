//! Turning raw form input into domain values, collecting every problem at
//! once so a form can be re-rendered with all of its errors.

use std::{collections::BTreeMap, fmt::Display};

/// Per-field error messages for one form submission.
#[derive(Debug, Default)]
pub(crate) struct FieldErrors(BTreeMap<&'static str, String>);

impl FieldErrors {
    /// Records the error of `result` against `field`, if any.
    pub(crate) fn check<T, E: Display>(
        &mut self,
        field: &'static str,
        result: Result<T, E>,
    ) -> Option<T> {
        result
            .map_err(|err| self.add(field, capitalise(&err.to_string())))
            .ok()
    }

    pub(crate) fn add(&mut self, field: &'static str, message: impl Into<String>) {
        // Keep the first error per field: it is usually the most fundamental.
        self.0.entry(field).or_insert_with(|| message.into());
    }

    /// The error recorded for `field`. Used by templates.
    pub(crate) fn get(&self, field: &str) -> Option<&str> {
        self.0.get(field).map(String::as_str)
    }

    /// Yields the parsed values only if every field parsed and no error was
    /// recorded at all (including cross-field errors added via [`Self::add`]).
    pub(crate) fn complete<T: AllParsed>(&self, values: T) -> Option<T::Output> {
        if self.0.is_empty() {
            values.all_parsed()
        } else {
            None
        }
    }
}

/// Parses an optional field: blank input means "not provided".
pub(crate) fn optional<T, E>(
    input: &str,
    parse: impl FnOnce(&str) -> Result<T, E>,
) -> Result<Option<T>, E> {
    if input.trim().is_empty() {
        Ok(None)
    } else {
        parse(input).map(Some)
    }
}

/// Domain errors read as sentence fragments ("must be at least 8
/// characters"); forms show them as sentences.
fn capitalise(message: &str) -> String {
    let mut chars = message.chars();
    chars
        .next()
        .map(|first| first.to_uppercase().chain(chars).collect())
        .unwrap_or_default()
}

/// A tuple of `Option`s that is complete only when every element is `Some`.
pub(crate) trait AllParsed {
    type Output;
    fn all_parsed(self) -> Option<Self::Output>;
}

macro_rules! all_parsed_for_tuples {
    ($(($($t:ident),+)),+ $(,)?) => {$(
        impl<$($t),+> AllParsed for ($(Option<$t>,)+) {
            type Output = ($($t,)+);

            #[allow(non_snake_case)]
            fn all_parsed(self) -> Option<Self::Output> {
                let ($($t,)+) = self;
                Some(($($t?,)+))
            }
        }
    )+};
}

all_parsed_for_tuples!((A), (A, B), (A, B, C), (A, B, C, D), (A, B, C, D, E));

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn complete_requires_every_value_and_no_errors() {
        let mut errors = FieldErrors::default();
        assert_eq!(errors.complete((Some(1), Some("a"))), Some((1, "a")));
        assert_eq!(errors.complete((Some(1), None::<&str>)), None);
        errors.add("confirm", "Passwords do not match");
        assert_eq!(errors.complete((Some(1), Some("a"))), None);
    }

    #[test]
    fn check_records_capitalised_messages_once_per_field() {
        let mut errors = FieldErrors::default();
        let parsed: Option<u8> = errors.check("age", "x".parse::<u8>());
        assert_eq!(parsed, None);
        errors.add("age", "second error");
        assert_eq!(errors.get("age"), Some("Invalid digit found in string"));
    }

    #[test]
    fn blank_optional_fields_are_absent() {
        assert_eq!(optional("  ", str::parse::<u8>), Ok(None));
        assert_eq!(optional("7", str::parse::<u8>), Ok(Some(7)));
    }
}
