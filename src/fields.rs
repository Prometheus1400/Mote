//! The fields of a table that a plugin gives Mote. Each has one name.

/// Refuse a field that Mote does not read. Ignored, it would be a mistake that
/// nobody tells the author of the plugin about.
pub fn only<'a>(
    given: impl IntoIterator<Item = &'a str>,
    what: impl std::fmt::Display,
    known: &[&str],
) -> anyhow::Result<()> {
    for field in given {
        anyhow::ensure!(
            known.contains(&field),
            "{what} has an unknown field \"{field}\"; it can have {}",
            known.join(", ")
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    #[test]
    fn an_unknown_field_is_named_with_those_that_exist() {
        let known = ["name", "handler"];
        assert!(super::only(["handler"], "action \"a\"", &known).is_ok());
        let error = super::only(["name", "run"], "action \"a\"", &known).unwrap_err();
        let wanted = "action \"a\" has an unknown field \"run\"; it can have name, handler";
        assert_eq!(error.to_string(), wanted);
    }
}
