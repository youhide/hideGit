//! "There is a newer hideGit", and the file it comes in.
//!
//! One unauthenticated `GET` against the releases of one fixed repository, and
//! another for the file when somebody asks for it. Nothing about the machine or
//! what is done with it is sent — this is a read, not telemetry, which is the
//! line [ROADMAP](../../../docs/ROADMAP.md) draws and this stays on the right side
//! of. Putting the new version in place is `hidegit-app`'s.
//!
//! **It does not use `/releases/latest`.** That route ignores pre-releases, which
//! every version up to 0.0.3 is and another may be. So the full list is read and
//! the newest usable entry taken from it.
//!
//! On by default, and switchable. That is a deliberate call rather than a
//! drift: hideGit ships from GitHub Releases and most operating systems will never
//! update it, so a build with a bug in it has no other way of learning there is
//! a fix.

use std::io::Write;
use std::time::Duration;

use hidegit_core::ops::CancelToken;
use http_body_util::BodyExt as _;
use serde::Deserialize;
use sha2::{Digest as _, Sha256};

/// Where releases are read from. `owner/name`.
pub const REPOSITORY: &str = "youhide/hideGit";
/// The API they are read through.
pub const API: &str = "https://api.github.com";

/// A release worth telling someone about.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Update {
    /// The tag, as written — `v0.2.0`.
    pub tag: String,
    /// Where to read about it.
    pub url: String,
    /// The file for this copy of hideGit. `None` when the release has none, or
    /// none that can be checked.
    pub package: Option<Package>,
}

impl Update {
    /// The tag without its `v`, which is how the version calls itself.
    pub fn version(&self) -> &str {
        self.tag.trim_start_matches('v')
    }
}

/// A file of a release.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Package {
    pub name: String,
    pub url: String,
    /// In bytes.
    pub size: u64,
    /// In hexadecimal, as GitHub worked it out when the file was published.
    pub sha256: String,
}

/// The check did not produce an answer, or the file did not arrive whole.
///
/// One variant rather than "unreachable" and "refused": the two cannot be told
/// apart reliably — a 403 with an empty body arrives as a deserialisation
/// failure, not as a status.
#[derive(Debug, thiserror::Error)]
#[error("{0}")]
pub struct UpdateError(String);

/// One release as this needs it. Everything else in the payload is ignored.
#[derive(Debug, Deserialize)]
struct Release {
    tag_name: String,
    html_url: String,
    #[serde(default)]
    draft: bool,
    #[serde(default)]
    assets: Vec<Asset>,
}

#[derive(Debug, Clone, Deserialize)]
struct Asset {
    name: String,
    browser_download_url: String,
    size: u64,
    /// `sha256:…`
    digest: Option<String>,
}

impl Asset {
    /// Nothing for a file without a checksum: it could not be told from another.
    fn package(&self) -> Option<Package> {
        let sha256 = self.digest.as_deref()?.strip_prefix("sha256:")?;
        Some(Package {
            name: self.name.clone(),
            url: self.browser_download_url.clone(),
            size: self.size,
            sha256: sha256.to_ascii_lowercase(),
        })
    }
}

/// A version as three numbers, which is all hideGit's tags ever are.
///
/// Anything after them — `-rc1`, `+build` — makes the version *older* than the
/// same three numbers without it, which is what semver says and what keeps a
/// release candidate from being offered over the release it precedes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Version {
    major: u64,
    minor: u64,
    patch: u64,
    /// `true` for a plain `1.2.3`. Ordered after a suffixed one because `false`
    /// sorts first, which is the whole reason it is stored this way round.
    released: bool,
}

impl Version {
    /// Parses `v1.2.3`, `1.2.3` or `1.2.3-rc1`. `None` for anything else.
    pub fn parse(text: &str) -> Option<Self> {
        let text = text.trim().trim_start_matches('v');
        let (numbers, suffix) = match text.find(['-', '+']) {
            Some(at) => (&text[..at], &text[at..]),
            None => (text, ""),
        };

        let mut parts = numbers.split('.');
        let mut number = || parts.next()?.parse::<u64>().ok();
        let version = Self {
            major: number()?,
            minor: number()?,
            patch: number()?,
            released: suffix.is_empty(),
        };

        // `1.2.3.4` is not a version this understands, and guessing which of
        // the four numbers to drop is worse than saying so.
        parts.next().is_none().then_some(version)
    }
}

/// How long between checks while hideGit runs. It also asks when it starts.
///
/// One request, well inside the sixty an hour GitHub gives an address that is not
/// signed in.
pub const INTERVAL: Duration = Duration::from_secs(60 * 60);

/// The newest release, if it is newer than `current`, with the file whose name
/// ends in `package` when that is asked for.
///
/// `None` is the ordinary answer: nothing is newer. An error is worth telling only
/// to somebody who asked.
pub async fn check(
    api: &str,
    repository: &str,
    current: &str,
    package: Option<&str>,
) -> Result<Option<Update>, UpdateError> {
    let releases = releases(api, repository).await?;
    Ok(newer_than(current, &releases, package))
}

/// Writes `package` to `to`, and makes sure that it is what was published.
///
/// `progress` gets the bytes so far. `cancel` ends it with the next piece that
/// arrives, or when the server has said nothing for [`PATIENCE`].
///
/// [`PATIENCE`]: crate::github::PATIENCE
pub async fn download(
    package: &Package,
    to: &mut (impl Write + Send),
    cancel: &CancelToken,
    mut progress: impl FnMut(u64) + Send,
) -> Result<(), UpdateError> {
    let broken = |why: &dyn std::fmt::Display| UpdateError(why.to_string());
    let answer = client(API)?
        ._get(package.url.as_str())
        .await
        .map_err(|error| UpdateError(reason(&error)))?;
    if !answer.status().is_success() {
        let status = answer.status();
        return Err(broken(&format!("{}: {status}", package.name)));
    }

    let mut body = answer.into_body();
    let (mut hash, mut size) = (Sha256::new(), 0);
    while let Some(frame) = body.frame().await {
        if cancel.is_cancelled() {
            return Err(broken(&"cancelled"));
        }
        let Ok(data) = frame.map_err(|error| broken(&error))?.into_data() else {
            continue;
        };
        size += data.len() as u64;
        if size > package.size {
            break;
        }
        hash.update(&data);
        to.write_all(&data).map_err(|error| broken(&error))?;
        progress(size);
    }
    to.flush().map_err(|error| broken(&error))?;

    let hash: String = hash.finalize().iter().map(|b| format!("{b:02x}")).collect();
    if size != package.size || hash != package.sha256 {
        let why = format!("{} did not arrive as it was published", package.name);
        return Err(broken(&why));
    }
    Ok(())
}

/// Picks the newest release ahead of `current`, given the payload.
///
/// Separated from the request so the decision — which is the part with rules in
/// it — is testable without a server.
fn newer_than(current: &str, releases: &[Release], package: Option<&str>) -> Option<Update> {
    let current = Version::parse(current)?;

    releases
        .iter()
        // A draft is not published; offering one would send somebody to a page
        // they cannot see. Pre-releases are *not* filtered.
        .filter(|release| !release.draft)
        .filter_map(|release| Some((Version::parse(&release.tag_name)?, release)))
        // The list arrives newest-first, but that is GitHub's ordering by
        // creation, not by version — a patch to an older line published after a
        // newer one would come first.
        .max_by_key(|(version, _)| *version)
        .filter(|(version, _)| *version > current)
        .map(|(_, release)| Update {
            tag: release.tag_name.clone(),
            url: release.html_url.clone(),
            package: package.and_then(|end| {
                let mut files = release.assets.iter();
                files.find(|file| file.name.ends_with(end))?.package()
            }),
        })
}

/// Unauthenticated, and built without a token store: this reads one public
/// repository and has nothing to do with whether anybody is signed in.
/// octocrab rather than a second HTTP client.
fn client(api: &str) -> Result<octocrab::Octocrab, UpdateError> {
    crate::github::builder(crate::github::PATIENCE)
        .base_uri(api)
        .and_then(|builder| builder.build())
        .map_err(|error| UpdateError(error.to_string()))
}

async fn releases(api: &str, repository: &str) -> Result<Vec<Release>, UpdateError> {
    // Built from constants, never from anything typed: `repository` is
    // `REPOSITORY` in every caller but the tests.
    let route = format!("/repos/{repository}/releases?per_page=20");

    // `get` with hideGit's own type rather than octocrab's `Release`, which carries
    // three dozen fields this does not read and every one of them would have to be
    // faked in a test.
    client(api)?
        .get(&route, None::<&()>)
        .await
        .map_err(|error| UpdateError(reason(&error)))
}

/// What octocrab was told, which its own words leave out: a refusal is only
/// "GitHub" to it.
fn reason(error: &octocrab::Error) -> String {
    if let octocrab::Error::GitHub { source, .. } = error {
        return source.message.clone();
    }
    let causes = std::iter::successors(Some(error as &dyn std::error::Error), |e| e.source());
    let mut said = String::new();
    for cause in causes.map(ToString::to_string) {
        // Some end with their own cause.
        if !said.ends_with(&cause) {
            let between = if said.is_empty() { "" } else { ": " };
            said = said + between + &cause;
        }
    }
    said
}

#[cfg(test)]
mod tests {
    use super::*;

    fn release(tag: &str, draft: bool) -> Release {
        Release {
            tag_name: tag.to_owned(),
            html_url: format!("https://github.com/youhide/hideGit/releases/tag/{tag}"),
            draft,
            assets: Vec::new(),
        }
    }

    #[test]
    fn a_version_is_three_numbers_and_maybe_a_suffix() {
        assert_eq!(Version::parse("v1.2.3"), Version::parse("1.2.3"));
        assert!(Version::parse("1.2.4") > Version::parse("1.2.3"));
        assert!(Version::parse("1.3.0") > Version::parse("1.2.99"));
        assert!(Version::parse("2.0.0") > Version::parse("1.99.99"));

        // A release candidate precedes the release, so it must never be
        // offered over it.
        assert!(Version::parse("1.2.3") > Version::parse("1.2.3-rc1"));

        for nonsense in ["", "v", "1.2", "1.2.3.4", "next", "1.x.3"] {
            assert_eq!(Version::parse(nonsense), None, "“{nonsense}” parsed");
        }
    }

    #[test]
    fn a_newer_release_is_offered_and_the_current_one_is_not() {
        let releases = [release("v0.2.0", false), release("v0.1.0", false)];

        assert_eq!(
            newer_than("0.1.0", &releases, None).map(|update| update.tag),
            Some("v0.2.0".to_owned())
        );
        assert_eq!(newer_than("0.2.0", &releases, None), None, "already on it");
        assert_eq!(newer_than("0.3.0", &releases, None), None, "ahead of it");
    }

    #[test]
    fn a_pre_release_is_still_a_release() {
        // The reason `/releases/latest` cannot be used: it skips these, and
        // every hideGit release is one. Checked against the live repository —
        // that route answers 404 today.
        let releases = [release("v0.0.1", false)];

        assert_eq!(
            newer_than("0.0.0", &releases, None).map(|update| update.tag),
            Some("v0.0.1".to_owned()),
            "a pre-release was skipped, which would leave the check finding nothing at all"
        );
    }

    #[test]
    fn a_draft_is_not_offered() {
        // It is not published. Offering it sends somebody to a page that is
        // not there.
        let releases = [release("v0.9.0", true), release("v0.2.0", false)];

        assert_eq!(
            newer_than("0.1.0", &releases, None).map(|update| update.tag),
            Some("v0.2.0".to_owned())
        );
    }

    #[test]
    fn the_newest_version_wins_rather_than_the_most_recently_published() {
        // GitHub orders by creation. A patch to an older line published after a
        // newer release would come first in the list and must not be offered as
        // an upgrade from it.
        let releases = [release("v0.1.1", false), release("v0.2.0", false)];

        assert_eq!(
            newer_than("0.1.0", &releases, None).map(|update| update.tag),
            Some("v0.2.0".to_owned())
        );
    }

    #[test]
    fn a_tag_nothing_can_read_is_skipped_rather_than_taken() {
        let releases = [release("nightly", false), release("v0.2.0", false)];

        assert_eq!(
            newer_than("0.1.0", &releases, None).map(|update| update.tag),
            Some("v0.2.0".to_owned())
        );
    }

    #[test]
    fn the_file_for_this_copy_comes_with_its_checksum_or_not_at_all() {
        let file = |name: &str, digest: Option<&str>| Asset {
            name: name.to_owned(),
            browser_download_url: format!("https://example.invalid/{name}"),
            size: 7,
            digest: digest.map(str::to_owned),
        };
        let releases = [Release {
            assets: vec![
                file("SHA256SUMS.txt", Some("sha256:00")),
                file("hideGit-9.0.0-macos-universal.dmg", Some("sha256:ABcd")),
                file("hideGit-9.0.0-x86_64.AppImage", None),
            ],
            ..release("v9.0.0", false)
        }];
        let found = |end| newer_than("0.1.0", &releases, end).unwrap().package;

        let package = found(Some("-macos-universal.dmg")).unwrap();
        assert_eq!((package.size, package.sha256.as_str()), (7, "abcd"));
        assert_eq!(found(Some("-x86_64.AppImage")), None, "it has no checksum");
        assert_eq!(found(Some("-setup.exe")), None);
        assert_eq!(found(None), None);
    }

    #[tokio::test]
    async fn a_check_that_github_refuses_says_why() {
        use wiremock::matchers::method;
        use wiremock::{Mock, MockServer, ResponseTemplate};

        let server = MockServer::start().await;
        let body = serde_json::json!({ "message": "API rate limit exceeded for 203.0.113.7." });
        let refused = ResponseTemplate::new(403).set_body_json(body);
        let mock = Mock::given(method("GET")).respond_with(refused);
        mock.mount(&server).await;
        let error = check(&server.uri(), REPOSITORY, "0.1.0", None).await;
        let error = error.unwrap_err().to_string();
        assert_eq!(error, "API rate limit exceeded for 203.0.113.7.");

        // Port 9 of this machine, where nobody listens.
        let error = check("http://127.0.0.1:9", REPOSITORY, "0.1.0", None).await;
        let error = error.unwrap_err().to_string();
        assert_eq!(error.matches("client error").count(), 1, "{error}");
        assert!(error.contains("tcp connect"), "{error}");
    }

    /// What `download` makes of a file that says it is `size` long and `sha256`.
    async fn downloaded(size: u64, sha256: &str, cancel: &CancelToken) -> (bool, Vec<u8>, u64) {
        use wiremock::matchers::path;
        use wiremock::{Mock, MockServer, ResponseTemplate};

        let server = MockServer::start().await;
        let elsewhere = format!("{}/elsewhere", server.uri());
        // GitHub sends whoever asks for a file to another server.
        let moved = ResponseTemplate::new(302).insert_header("Location", elsewhere.as_str());
        let given = ResponseTemplate::new(200).set_body_string("hideGit");
        for (at, answer) in [("/file", moved), ("/elsewhere", given)] {
            let mock = Mock::given(path(at)).respond_with(answer);
            mock.mount(&server).await;
        }
        let package = Package {
            name: "file".to_owned(),
            url: format!("{}/file", server.uri()),
            size,
            sha256: sha256.to_owned(),
        };
        let (mut to, mut told) = (Vec::new(), 0);
        let done = download(&package, &mut to, cancel, |bytes| told = bytes).await;
        (done.is_ok(), to, told)
    }

    #[tokio::test]
    async fn a_download_is_what_was_published_or_it_failed() {
        let right: String = Sha256::digest("hideGit")
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect();
        let go = CancelToken::new();
        let whole = downloaded(7, &right, &go).await;
        assert_eq!(whole, (true, b"hideGit".to_vec(), 7));

        assert!(!downloaded(7, "00", &go).await.0, "another file");
        assert!(!downloaded(8, &right, &go).await.0, "cut short");
        assert!(!downloaded(6, &right, &go).await.0, "longer than it says");

        let stop = CancelToken::new();
        stop.cancel();
        assert!(!downloaded(7, &right, &stop).await.0);
    }

    #[tokio::test]
    async fn the_list_route_is_read_rather_than_the_latest_route() {
        use wiremock::matchers::{method, path, query_param};
        use wiremock::{Mock, MockServer, ResponseTemplate};

        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/repos/youhide/hideGit/releases"))
            .and(query_param("per_page", "20"))
            .respond_with(
                ResponseTemplate::new(200).set_body_json(serde_json::json!([{
                    "tag_name": "v9.0.0",
                    "html_url": "https://example.invalid/9",
                    "draft": false,
                    "prerelease": true,
                }])),
            )
            .mount(&server)
            .await;

        let update = check(&server.uri(), "youhide/hideGit", "0.0.1", None)
            .await
            .expect("the server answered");

        assert_eq!(
            update,
            Some(Update {
                tag: "v9.0.0".to_owned(),
                url: "https://example.invalid/9".to_owned(),
                package: None,
            })
        );
    }

    #[tokio::test]
    async fn a_refusal_is_an_error_rather_than_no_update() {
        // "Nothing is newer" and "nobody answered" are different answers, and
        // reporting the second as the first hides a check that stopped working.
        use wiremock::matchers::method;
        use wiremock::{Mock, MockServer, ResponseTemplate};

        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .respond_with(ResponseTemplate::new(403))
            .mount(&server)
            .await;

        let outcome = check(&server.uri(), "youhide/hideGit", "0.0.1", None).await;

        assert!(outcome.is_err(), "got {outcome:?}");
    }
}
