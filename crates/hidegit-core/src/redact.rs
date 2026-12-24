//! Taking passwords out of what is shown, copied or logged.

use std::borrow::Cow;

/// `text` without the passwords and tokens of the addresses in it.
///
/// A remote can have them in its URL, and the URL is in the command that failed, in
/// the log and in the list of remotes. For HTTP the name goes too, because a token is
/// written there: `https://ghp_…@host`, or `https://ghp_…:x-oauth-basic@host`.
pub fn without_passwords(text: &str) -> Cow<'_, str> {
    let mut out = String::new();
    let mut rest = text;
    while let Some(at) = rest.find("://") {
        let (before, after) = rest.split_at(at + 3);
        // A quote can be part of a password.
        let ends = |c: char| c.is_whitespace() || matches!(c, '/' | '?' | '#');
        let host = &after[..after.find(ends).unwrap_or(after.len())];
        out.push_str(before);
        rest = after;
        let Some(end) = host.rfind('@') else {
            continue;
        };
        let who = &host[..end];
        let is_http = before.ends_with("http://") || before.ends_with("https://");
        match who.split_once(':') {
            _ if is_http => out.push_str("***"),
            Some((user, _)) => out.push_str(&format!("{user}:***")),
            None => out.push_str(who),
        }
        rest = &after[end..];
    }
    if out.is_empty() {
        return Cow::Borrowed(text);
    }
    out.push_str(rest);
    Cow::Owned(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_password_goes_and_the_rest_of_the_address_stays() {
        for (text, shown) in [
            (
                "https://ana:pw@h.example/r.git",
                "https://***@h.example/r.git",
            ),
            ("https://ghp_token@h.example/r", "https://***@h.example/r"),
            (
                "https://ghp_token:x-oauth-basic@h.example/r",
                "https://***@h.example/r",
            ),
            ("https://a:p@w@h.example/r", "https://***@h.example/r"),
            ("https://a:it's@h.example/r", "https://***@h.example/r"),
            ("ssh://a:`x\"@h.example/r", "ssh://a:***@h.example/r"),
            (
                "clone http://a:b@h 'https://c:d@i/x' end",
                "clone http://***@h 'https://***@i/x' end",
            ),
            // The name says who logs in there, and is no secret.
            ("ssh://git@h.example:22/r", "ssh://git@h.example:22/r"),
            ("ssh://git:pw@h.example/r", "ssh://git:***@h.example/r"),
        ] {
            assert_eq!(without_passwords(text), shown);
        }
    }

    #[test]
    fn what_has_none_is_left_alone() {
        for text in [
            "",
            "git@github.com:youhide/hideGit.git",
            "https://github.com/a@b/c?d=e@f",
            "see https:// and mail ana@example.invalid",
        ] {
            assert_eq!(without_passwords(text), text);
        }
    }
}
