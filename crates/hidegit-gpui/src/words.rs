//! Filling the catalogue's sentences in.

use hidegit_app::i18n::Catalogue;

/// The sentence at `key`, with each `{name}` in it replaced by its value.
///
/// In one pass, so a branch called `{head}` stays a branch called `{head}`.
pub fn fill(text: &Catalogue, key: &str, values: &[(&str, &str)]) -> String {
    let mut rest = text.get(key);
    let mut out = String::with_capacity(rest.len());
    while let Some(open) = rest.find('{') {
        out.push_str(&rest[..open]);
        rest = &rest[open..];
        let known = rest.find('}').and_then(|close| {
            let (_, value) = values.iter().find(|(name, _)| *name == &rest[1..close])?;
            Some((close, value))
        });
        if let Some((close, value)) = known {
            out.push_str(value);
            rest = &rest[close + 1..];
        } else {
            out.push('{');
            rest = &rest[1..];
        }
    }
    out.push_str(rest);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_value_that_looks_like_a_placeholder_is_left_alone() {
        let text = Catalogue::default();
        assert_eq!(
            fill(
                &text,
                "branch.merge",
                &[("branch", "{head}"), ("head", "main")]
            ),
            "Merge {head} into main"
        );
    }
}
