//! The GitHub implementation of [`Forge`].
//!
//! Polling goes over GraphQL — one query per repository per poll returns every
//! field the sidebar and every notification need. See
//! `docs/adr/0006-poll-pull-requests-over-graphql.md` for why, and for what
//! editing a query costs.

mod query;
mod translate;

use std::sync::{Arc, PoisonError, RwLock};
use std::time::Duration;

use async_trait::async_trait;
use octocrab::service::middleware::retry::RetryConfig;
use octocrab::{
    DefaultOctocrabBuilderConfig, NoAuth, NoSvc, NotLayerReady, Octocrab, OctocrabBuilder,
};
use serde_json::json;
use time::OffsetDateTime;

use crate::error::{ForgeError, Permission};
use crate::model::{
    ForgeId, Identity, NewPullRequest, PollCursor, PollResult, Project, PullRequest,
    PullRequestDetail, RateBudget, RepoRef, WebTarget,
};
use crate::token::{self, StoredToken, TokenStore};
use crate::{AuthFlow, Forge, auth, detect};

/// The host hideGit knows without being told.
///
/// A GitHub Enterprise instance lives on an arbitrary domain, which no static
/// method can recognise — [`GitHub::detect`] has no configuration to consult —
/// so detection alone only ever claims `github.com`.
pub const PUBLIC_HOST: &str = "github.com";

/// Where a GitHub lives.
///
/// Three separate bases because GitHub uses three: the API is on a different
/// host from the website on `github.com`, and the OAuth endpoints are on the
/// website rather than the API. Carrying them apart is also what lets a test
/// point all three at one mock server.
#[derive(Debug, Clone)]
pub struct Endpoint {
    /// The bare hostname, for display and for web URLs.
    pub host: String,
    /// Base for REST and `/graphql`.
    pub api: String,
    /// Base for `/login/*`.
    pub oauth: String,
}

impl Endpoint {
    pub fn public() -> Self {
        Self {
            host: PUBLIC_HOST.to_owned(),
            api: "https://api.github.com".to_owned(),
            oauth: "https://github.com".to_owned(),
        }
    }

    /// Every base pointed at one server.
    ///
    /// **GitHub Enterprise is not wired up.** It would need `/api/v3` for REST
    /// and `/api/graphql` for GraphQL — a different layout, not a different
    /// hostname — and there is no configuration surface to supply a host from
    /// yet. This constructor exists for tests, and naming it so keeps it from
    /// being mistaken for enterprise support.
    #[cfg(any(test, feature = "fake"))]
    pub fn testing(uri: &str) -> Self {
        Self {
            host: PUBLIC_HOST.to_owned(),
            api: uri.to_owned(),
            oauth: uri.to_owned(),
        }
    }
}

#[derive(Debug)]
pub struct GitHub {
    endpoint: Endpoint,
    client_id: String,
    store: Arc<dyn TokenStore>,
    /// Swapped when a token is issued or refreshed, so the credential lives in
    /// exactly one place and every request picks up the current one. `None` when none
    /// could be made, as on a machine without root certificates.
    crab: RwLock<Option<Octocrab>>,
    /// The token `crab` sends, to know when it runs out.
    held: RwLock<Option<StoredToken>>,
    /// A refresh token is good once, so only one request at a time may use it. The
    /// others wait and find that it has been done.
    refreshing: tokio::sync::Mutex<()>,
    patience: Duration,
}

/// How long a server may say nothing.
pub(crate) const PATIENCE: Duration = Duration::from_secs(30);

impl GitHub {
    /// A client with no credentials yet.
    pub fn new(
        endpoint: Endpoint,
        client_id: impl Into<String>,
        store: Arc<dyn TokenStore>,
    ) -> Self {
        let crab = made(build(&endpoint.api, None, PATIENCE));
        Self {
            endpoint,
            client_id: client_id.into(),
            store,
            crab: RwLock::new(crab),
            held: RwLock::new(None),
            refreshing: tokio::sync::Mutex::new(()),
            patience: PATIENCE,
        }
    }

    #[cfg(test)]
    fn patient_for(mut self, patience: Duration) -> Self {
        self.patience = patience;
        let held = self.held();
        self.put(held);
        self
    }

    /// `github.com`, hideGit's registered app, and the OS keychain.
    pub fn public(store: Arc<dyn TokenStore>) -> Self {
        Self::new(Endpoint::public(), auth::CLIENT_ID, store)
    }

    /// Restores a saved session, refreshing the token if it is about to expire.
    ///
    /// Without a network that is left for the first request that finds one: the
    /// session is not over because it could not be asked for.
    ///
    /// `Ok(None)` when nothing is stored, which is the ordinary state of a
    /// first run rather than a failure.
    pub async fn resume(&self) -> Result<Option<Identity>, ForgeError> {
        let Some(token) = token::load(&self.store, &self.endpoint.host).await? else {
            return Ok(None);
        };

        self.adopt(&token);
        if let Err(error) = self.current().await {
            if matches!(error, ForgeError::NotAuthenticated(_)) {
                self.adopt_none();
                return Err(error);
            }
            tracing::warn!(%error, "the token could not be refreshed yet");
        }
        Ok(Some(Identity {
            login: token.login,
            name: None,
            avatar_url: None,
        }))
    }

    /// Forgets the token, here and in the keychain.
    pub async fn sign_out(&self) -> Result<(), ForgeError> {
        // Or one that is being refreshed would come back after it.
        let _alone = self.refreshing.lock().await;
        self.adopt_none();
        token::clear(&self.store, &self.endpoint.host).await
    }

    /// The client to send a request with, with a token that is good for a while yet.
    ///
    /// Asked for before every one. A token lasts eight hours, and hideGit is left
    /// open for longer.
    async fn current(&self) -> Result<Octocrab, ForgeError> {
        let ends = || {
            self.held()
                .filter(|token| token.needs_refresh(OffsetDateTime::now_utc()))
        };
        if ends().is_some() {
            let _alone = self.refreshing.lock().await;
            if let Some(token) = ends() {
                self.refresh(&token).await?;
            }
        }
        self.crab()
    }

    /// Exchanges a refresh token, and adopts and stores what came back.
    async fn refresh(&self, token: &StoredToken) -> Result<(), ForgeError> {
        let refresh = token
            .refresh
            .as_ref()
            .ok_or(ForgeError::NotAuthenticated(ForgeId::GitHub))?;

        let issued = auth::refresh(
            &self.oauth_client()?,
            &self.endpoint.oauth,
            &self.client_id,
            refresh,
        )
        .await?;
        let fresh = issued.into_stored(token.login.clone());
        self.adopt(&fresh);
        // The old one is spent, so this is the session now, stored or not.
        if let Err(error) = token::save(&self.store, &self.endpoint.host, fresh).await {
            tracing::warn!(%error, "the new token is not stored, and lasts until hideGit is closed");
        }
        Ok(())
    }

    /// A client for the OAuth endpoints, which are unauthenticated and live on
    /// the website rather than the API host.
    fn oauth_client(&self) -> Result<Octocrab, ForgeError> {
        builder(self.patience)
            .base_uri(&self.endpoint.oauth)
            .and_then(|builder| {
                // GitHub's OAuth endpoints answer form-encoded by default;
                // asking for JSON is what makes the reply parseable.
                builder
                    .add_header(http::header::ACCEPT, "application/json".to_owned())
                    .build()
            })
            .map_err(|error| self.transport(error))
    }

    fn adopt(&self, token: &StoredToken) {
        self.put(Some(token.clone()));
    }

    fn adopt_none(&self) {
        self.put(None);
    }

    fn put(&self, token: Option<StoredToken>) {
        *self.crab.write().unwrap_or_else(PoisonError::into_inner) =
            made(build(&self.endpoint.api, token.as_ref(), self.patience));
        *self.held.write().unwrap_or_else(PoisonError::into_inner) = token;
    }

    fn held(&self) -> Option<StoredToken> {
        self.held
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// The HTTP client, recovered if a panic poisoned the lock.
    ///
    /// This guards a client handle, not state anything can be half-way through.
    /// Honouring a poison would mean one panicked request turns every later call
    /// into a panic for the life of the process — sign-in included, so there
    /// would be no way back short of a restart.
    ///
    /// One that could not be made is tried again, because what was missing may have
    /// been installed meanwhile.
    fn crab(&self) -> Result<Octocrab, ForgeError> {
        let crab = self.crab.read().unwrap_or_else(PoisonError::into_inner);
        match &*crab {
            Some(crab) => Ok(crab.clone()),
            None => build(&self.endpoint.api, self.held().as_ref(), self.patience)
                .map_err(|error| self.transport(error)),
        }
    }

    /// `https://github.com`, or `https://<host>` for another instance.
    fn web_root(&self) -> String {
        format!("https://{}", self.endpoint.host)
    }

    /// Runs a GraphQL document, keeping partial results.
    ///
    /// Deliberately not `Octocrab::graphql`, which treats any `errors` array as
    /// a failure. GitHub answers a repository the token cannot see with
    /// `data: { repository: null }` *and* an error, and that pair is the only
    /// way to tell "not installed here" from "no open pull requests" — so both
    /// halves have to survive the call.
    async fn run<T: serde::de::DeserializeOwned>(
        &self,
        document: &str,
        variables: serde_json::Value,
    ) -> Result<(T, Refusals), ForgeError> {
        let payload = json!({ "query": document, "variables": variables });

        let answer: query::Answer<T> = self
            .current()
            .await?
            .post("/graphql", Some(&payload))
            .await
            .map_err(|error| self.transport(error))?;

        let refusals = Refusals(answer.errors);
        match answer.data {
            // A partial success. GitHub's own message is kept in the log rather than
            // shown, because the caller can still see what did arrive, and deciding
            // whether it is enough is its job.
            Some(data) => {
                if !refusals.0.is_empty() {
                    tracing::warn!(errors = %refusals.said(), "GraphQL returned a partial result");
                }
                Ok((data, refusals))
            }
            None if refusals.is_of("") => Err(ForgeError::Forbidden(refusals.said())),
            None => Err(ForgeError::Api {
                status: 200,
                message: refusals.said(),
            }),
        }
    }

    /// What a request about `repo` failed with, once it is known whether the session is
    /// over or hideGit may only not do this.
    ///
    /// GitHub answers both with a 401 over GraphQL. Being signed out is about every
    /// repository and the other about one, so where its words do not say which it is,
    /// GitHub is asked for something that needs a token and no permission.
    async fn about(&self, repo: &RepoRef, what: Permission, error: ForgeError) -> ForgeError {
        match error {
            ForgeError::Unauthorized(said) => {
                match said == BAD_TOKEN || !self.knows_the_token().await {
                    true => ForgeError::NotAuthenticated(ForgeId::GitHub),
                    false => self.not_permitted(repo, what, said),
                }
            }
            ForgeError::Forbidden(said) => self.not_permitted(repo, what, said),
            error => error,
        }
    }

    /// Whether GitHub accepts the token at all. It costs nothing of the budget. Without
    /// an answer it is taken to: the next poll asks again, and signing in cannot be
    /// undone.
    async fn knows_the_token(&self) -> bool {
        let Ok(crab) = self.current().await else {
            return false;
        };
        let asked: Result<serde_json::Value, _> = crab.get("/rate_limit", None::<&()>).await;
        !matches!(
            asked.map_err(|error| self.transport(error)),
            Err(ForgeError::Unauthorized(_))
        )
    }

    /// The open pull requests on `repo` that `document` asks for, and what is left of the
    /// budget.
    async fn open_ones(
        &self,
        repo: &RepoRef,
        document: &str,
        mut variables: serde_json::Value,
    ) -> Result<(Vec<PullRequest>, RateBudget), ForgeError> {
        variables["owner"] = json!(repo.owner);
        variables["name"] = json!(repo.name);
        variables["page"] = json!(query::PAGE);
        variables["nested"] = json!(query::NESTED);
        let (data, refusals): (query::PollData, _) = match self.run(document, variables).await {
            Ok(answer) => answer,
            Err(error) => return Err(self.about(repo, Permission::ReadPullRequests, error).await),
        };

        let budget = translate::budget(data.rate_limit.as_ref());
        let repository = data
            .repository
            .ok_or_else(|| self.no_repository(repo, &refusals))?;
        // It is there, and what is asked of it is not.
        let Some(listed) = repository.pull_requests else {
            return Err(self.not_permitted(repo, Permission::ReadPullRequests, refusals.said()));
        };
        let are_checks_hidden = refusals.is_of(CHECKS);
        let pull_requests = listed
            .nodes
            .iter()
            .flatten()
            .map(|node| translate::pull_request(node, repo, &data.viewer.login))
            .map(|pr| hiding(pr, are_checks_hidden))
            .collect();
        Ok((pull_requests, budget))
    }

    /// The open ones on `repo` that whoever is signed in wrote.
    async fn mine(&self, repo: &RepoRef) -> Result<(Vec<PullRequest>, RateBudget), ForgeError> {
        let asked = json!({ "page": query::PAGE, "nested": query::NESTED });
        let (data, refusals): (query::MineData, _) = self.run(query::MINE, asked).await?;
        let is_here = |node: &&query::Node| {
            let base = node.base_repository.as_ref();
            let base = base.and_then(|base| translate::named(&base.name_with_owner, &repo.host));
            base.is_some_and(|base| base.is(repo))
        };
        let are_checks_hidden = refusals.is_of(CHECKS);
        let all = data.viewer.pull_requests.iter();
        let here = all
            .flat_map(|all| all.nodes.iter().flatten())
            .filter(is_here);
        let here = here
            .map(|node| translate::pull_request(node, repo, &data.viewer.login))
            .map(|pr| hiding(pr, are_checks_hidden));
        Ok((here.collect(), translate::budget(data.rate_limit.as_ref())))
    }

    /// Sends to `path`, and once more to where GitHub says that it is now.
    ///
    /// It says so for a repository that was renamed or moved. The HTTP client follows
    /// that by itself for a request with nothing in it, and not for this. The token
    /// goes along, so nothing is sent to another server.
    async fn send_following(
        &self,
        method: http::Method,
        path: String,
        body: &serde_json::Value,
    ) -> Result<octocrab::models::pulls::PullRequest, ForgeError> {
        let crab = self.current().await?;
        let failed = |error| self.transport(error);
        let send = async |to: String| match method {
            http::Method::PATCH => crab._patch(to, Some(body)).await,
            _ => crab._post(to, Some(body)).await,
        };
        let mut answer = send(path).await.map_err(failed)?;
        if answer.status().is_redirection()
            && let Some(there) = self.on_this_server(answer.headers())
        {
            answer = send(there).await.map_err(failed)?;
        }
        let answer = octocrab::map_github_error(answer).await.map_err(failed)?;
        let text = crab.body_to_string(answer).await.map_err(failed)?;
        serde_json::from_str(&text).map_err(|error| ForgeError::Malformed {
            host: self.endpoint.host.clone(),
            detail: error.to_string(),
        })
    }

    /// Where a redirect goes, if that is the server that it came from.
    fn on_this_server(&self, headers: &http::HeaderMap) -> Option<String> {
        let to = headers.get(http::header::LOCATION)?.to_str().ok()?;
        let path = to.strip_prefix(self.endpoint.api.trim_end_matches('/'))?;
        path.starts_with('/').then(|| path.to_owned())
    }

    /// Classifies an octocrab failure, keeping GitHub's own words.
    ///
    /// The same discipline the Git side uses on stderr: a status GitHub
    /// explains is reported with its explanation, and anything unrecognised
    /// degrades to the transport error rather than to a confident wrong
    /// diagnosis.
    fn transport(&self, error: octocrab::Error) -> ForgeError {
        match error {
            octocrab::Error::GitHub { source, .. } => {
                let status = source.status_code.as_u16();
                if status == 401 {
                    return ForgeError::Unauthorized(source.message.clone());
                }
                if status == 403 && source.message.starts_with(REFUSED) {
                    return ForgeError::Forbidden(source.message.clone());
                }
                // "Validation Failed" alone helps nobody. What failed is beside it.
                let details = source.errors.iter().flatten();
                let details = details.filter_map(|one| one.get("message")?.as_str());
                let said = std::iter::once(source.message.as_str()).chain(details);
                ForgeError::Api {
                    status,
                    message: said.collect::<Vec<_>>().join(": "),
                }
            }
            other => ForgeError::Network {
                host: self.endpoint.host.clone(),
                source: Box::new(other),
            },
        }
    }

    /// The error for a repository the token cannot see.
    ///
    /// For a GitHub App that means it is not installed there, which is a state
    /// with an action attached — install it — rather than an empty list.
    fn not_installed(&self, repo: &RepoRef) -> ForgeError {
        ForgeError::NotInstalled {
            install_url: self.web_url(repo, WebTarget::Install),
            repo: Box::new(repo.clone()),
        }
    }

    /// The error for a repository that the token knows, and where it may not do `what`.
    ///
    /// The page is the same as for installing: it leads to the settings of each account
    /// that has hideGit, where a new permission waits for a yes.
    fn not_permitted(&self, repo: &RepoRef, what: Permission, said: String) -> ForgeError {
        ForgeError::NotPermitted {
            settings_url: self.web_url(repo, WebTarget::Install),
            repo: Box::new(repo.clone()),
            what,
            said,
        }
    }

    /// Why there is no repository in an answer.
    fn no_repository(&self, repo: &RepoRef, refusals: &Refusals) -> ForgeError {
        match refusals.is_of("") {
            true => self.not_permitted(repo, Permission::ReadPullRequests, refusals.said()),
            false => self.not_installed(repo),
        }
    }
}

/// What GitHub says of a token that it does not accept.
const BAD_TOKEN: &str = "Bad credentials";

/// How GitHub begins when an App, or a token, may not do something: "by integration",
/// "by personal access token".
const REFUSED: &str = "Resource not accessible by";

/// What of an answer GitHub kept back.
struct Refusals(Vec<query::Trouble>);

impl Refusals {
    /// Whether a permission was missing for `field`, or for anything with an empty one.
    fn is_of(&self, field: &str) -> bool {
        self.0.iter().any(|one| {
            let is_refused =
                one.kind.as_deref() == Some("FORBIDDEN") || one.message.starts_with(REFUSED);
            is_refused && (field.is_empty() || one.path.iter().any(|part| part == field))
        })
    }

    fn said(&self) -> String {
        let all: Vec<&str> = self.0.iter().map(|one| one.message.as_str()).collect();
        all.join("; ")
    }
}

#[async_trait]
impl Forge for GitHub {
    fn id(&self) -> ForgeId {
        ForgeId::GitHub
    }

    fn detect(remote_url: &str) -> Option<RepoRef> {
        let repo = detect::parse_remote_url(remote_url)?;
        (repo.host == PUBLIC_HOST).then_some(repo)
    }

    /// Obtains a token, adopts it, and saves it to the keychain.
    ///
    /// The client keeps custody of the token rather than handing it back: it is
    /// the only object that needs the value, and a token that is never returned
    /// is a token that cannot end up in a log line somebody added upstream.
    ///
    /// The keychain is written *before* the identity is returned, so a caller
    /// that sees success can rely on the session surviving a restart.
    async fn authenticate(&self, flow: AuthFlow) -> Result<Identity, ForgeError> {
        let issued = match flow {
            AuthFlow::Device(announce) => {
                auth::device_flow(
                    &self.oauth_client()?,
                    &self.endpoint.oauth,
                    &self.client_id,
                    announce,
                )
                .await?
            }
            // A personal access token is already a token. It has no expiry
            // hideGit can see and no refresh token, which `StoredToken`
            // represents as absent rather than as a guessed lifetime.
            AuthFlow::Token(token) => auth::Issued {
                access: token,
                expires_at: None,
                refresh: None,
                refresh_expires_at: None,
            },
        };

        // Adopted before the login is known, because reading the login is the
        // first request the new credential makes — and that request doubles as
        // proof the token works, which is what a pasted personal access token
        // most needs.
        let provisional = issued.into_stored(String::new());
        self.adopt(&provisional);

        let identity = match self.current_user().await {
            Ok(identity) => identity,
            Err(error) => {
                // A token that could not name its owner is not one to keep
                // holding: leaving it adopted would make every later call fail
                // in the same way, with no sign of why.
                self.adopt_none();
                return Err(error);
            }
        };

        let stored = StoredToken {
            login: identity.login.clone(),
            ..provisional
        };
        token::save(&self.store, &self.endpoint.host, stored.clone()).await?;
        self.adopt(&stored);

        Ok(identity)
    }

    async fn current_user(&self) -> Result<Identity, ForgeError> {
        // It needs no permission, so no is no.
        let asked = self.run(query::VIEWER, json!({})).await;
        let (data, _): (query::ViewerData, _) = asked.map_err(|error| match error {
            ForgeError::Unauthorized(_) => ForgeError::NotAuthenticated(ForgeId::GitHub),
            error => error,
        })?;
        Ok(translate::identity(&data.viewer))
    }

    async fn forked_from(&self, repo: &RepoRef) -> Result<Vec<Project>, ForgeError> {
        let asked = json!({ "owner": repo.owner, "name": repo.name });
        let (data, refusals): (query::ForkedData, _) = match self.run(query::FORKED, asked).await {
            Ok(answer) => answer,
            Err(error) => return Err(self.about(repo, Permission::ReadPullRequests, error).await),
        };
        let repository = data.repository;
        let repository = repository.ok_or_else(|| self.no_repository(repo, &refusals))?;
        Ok(translate::projects(repository.parent, &repo.host))
    }

    async fn pull_requests(
        &self,
        repo: &RepoRef,
        _since: Option<PollCursor>,
    ) -> Result<PollResult<Vec<PullRequest>>, ForgeError> {
        let (mut pull_requests, mut budget) = self.open_ones(repo, query::POLL, json!({})).await?;
        // There are more than were read, and one's own may be among those.
        if pull_requests.len() >= query::PAGE {
            match self.mine(repo).await {
                Ok((mine, left)) => {
                    let is_new =
                        |one: &PullRequest| pull_requests.iter().all(|pr| pr.number != one.number);
                    let more: Vec<_> = mine.into_iter().filter(is_new).collect();
                    pull_requests.extend(more);
                    budget = left;
                }
                Err(error) => tracing::warn!(%error, "one's own could not be asked for"),
            }
        }
        Ok(PollResult {
            data: Some(pull_requests),
            // GraphQL has no conditional requests, so there is nothing to carry
            // forward. The cursor stays on the trait for a REST-based forge.
            cursor: PollCursor::none(),
            budget,
        })
    }

    async fn pull_requests_from(
        &self,
        repo: &RepoRef,
        head: &RepoRef,
        branch: &str,
    ) -> Result<Vec<PullRequest>, ForgeError> {
        let only = json!({ "branch": branch });
        let (mut found, _) = self.open_ones(repo, query::FROM, only).await?;
        found.retain(|pull| pull.is_from(head, branch));
        Ok(found)
    }

    async fn pull_request(
        &self,
        repo: &RepoRef,
        number: u64,
    ) -> Result<PullRequestDetail, ForgeError> {
        let asked = self
            .run(
                query::DETAIL,
                json!({
                    "owner": repo.owner,
                    "name": repo.name,
                    "number": number,
                    "nested": query::NESTED,
                }),
            )
            .await;
        let (data, refusals): (query::DetailData, _) = match asked {
            Ok(answer) => answer,
            Err(error) => return Err(self.about(repo, Permission::ReadPullRequests, error).await),
        };

        let node = data
            .repository
            .ok_or_else(|| self.no_repository(repo, &refusals))?
            .pull_request
            .ok_or_else(|| match refusals.is_of("") {
                true => self.not_permitted(repo, Permission::ReadPullRequests, refusals.said()),
                false => ForgeError::Api {
                    status: 404,
                    message: format!("{repo} has no pull request #{number}"),
                },
            })?;

        let mut detail = translate::detail(&node, repo, &data.viewer.login);
        detail.pr = hiding(detail.pr, refusals.is_of(CHECKS));
        Ok(detail)
    }

    async fn create_pull_request(
        &self,
        repo: &RepoRef,
        draft: NewPullRequest,
    ) -> Result<PullRequest, ForgeError> {
        // REST rather than the GraphQL mutation, which needs the repository's
        // node id and therefore a round trip to look it up first.
        let mut asked = json!({
            "title": draft.title,
            "head": qualified(&draft.head, draft.fork.as_ref()),
            "base": draft.base,
            "body": draft.body,
            "draft": draft.draft,
        });
        // The owner alone does not say which one, if both are of the same.
        let fork = draft.fork.as_ref();
        if let Some(fork) = fork.filter(|fork| fork.owner.eq_ignore_ascii_case(&repo.owner)) {
            asked["head_repo"] = json!(fork.name);
        }
        let created = self
            .send_following(
                http::Method::POST,
                format!("/repos/{}/{}/pulls", repo.owner, repo.name),
                &asked,
            )
            .await;
        let created = match created {
            Ok(created) => created,
            // It says so in words only. That there is one is looked up, and is news if
            // it was opened since, or is older than what a poll reads.
            Err(error @ ForgeError::Api { status: 422, .. }) => {
                let head = draft.fork.as_ref().unwrap_or(repo);
                let there = self.pull_requests_from(repo, head, &draft.head).await;
                let mut there = there.unwrap_or_default().into_iter();
                return Err(match there.find(|pull| pull.base == draft.base) {
                    Some(pull) => ForgeError::AlreadyOpen(Box::new(pull)),
                    None => error,
                });
            }
            Err(error) => return Err(self.about(repo, Permission::WritePullRequests, error).await),
        };

        // Review and check state are deliberately not invented here. A pull
        // request one second old has no review decision and no checks that have
        // reported, and the poll that follows is what fills them in.
        Ok(PullRequest {
            number: created.number,
            title: created.title.clone().unwrap_or(draft.title),
            url: created.html_url.as_ref().map_or_else(
                || self.web_url(repo, WebTarget::Repository),
                ToString::to_string,
            ),
            author: created
                .user
                .as_ref()
                .map_or_else(|| "ghost".to_owned(), |user| user.login.clone()),
            head: draft.head,
            head_repo: Some(draft.fork.unwrap_or_else(|| repo.clone())),
            base: draft.base,
            draft: created.draft.unwrap_or(draft.draft),
            updated: time::OffsetDateTime::now_utc(),
            roles: std::collections::BTreeSet::from([crate::model::PrRole::Author]),
            review: crate::model::ReviewState::NotRequired,
            checks: crate::model::CheckState::None,
            merge: crate::model::MergeState::Unknown,
            comments: 0,
        })
    }

    async fn describe_pull_request(
        &self,
        repo: &RepoRef,
        number: u64,
        body: &str,
    ) -> Result<(), ForgeError> {
        let path = format!("/repos/{}/{}/pulls/{number}", repo.owner, repo.name);
        let sent = self
            .send_following(http::Method::PATCH, path, &json!({ "body": body }))
            .await;
        match sent {
            Ok(_) => Ok(()),
            Err(error) => Err(self.about(repo, Permission::WritePullRequests, error).await),
        }
    }

    fn web_url(&self, repo: &RepoRef, target: WebTarget) -> String {
        let root = self.web_root();
        let RepoRef { owner, name, .. } = repo;

        match target {
            WebTarget::Repository => format!("{root}/{owner}/{name}"),
            WebTarget::PullRequest(number) => format!("{root}/{owner}/{name}/pull/{number}"),
            WebTarget::NewPullRequest {
                head,
                fork,
                base,
                title,
                body,
            } => {
                let base = base.map(|base| segment(&base) + "...").unwrap_or_default();
                let mut url = format!(
                    "{root}/{owner}/{name}/compare/{base}{}?expand=1",
                    qualified(&segment(&head), fork.as_ref())
                );
                for (key, value) in [("title", title), ("body", body)] {
                    if !value.is_empty() {
                        url += &format!("&{key}={}", encoded(&value));
                    }
                }
                // A server refuses an address that is too long, and then nothing opens.
                // The text can be written there again.
                match url.len() > LONGEST {
                    true => url[..url.find("&body=").unwrap_or(url.len())].to_owned(),
                    false => url,
                }
            }
            // Where the App is installed or granted access to more
            // repositories. Not a deep link to this repository: GitHub's
            // installation settings live under the account that owns the App,
            // and the owner is the one who has to act.
            //
            // The slug is a constant rather than the project's name because
            // GitHub generates one at registration and it need not match — see
            // `auth::APP_SLUG`.
            WebTarget::Install => {
                format!("{root}/apps/{}/installations/new", auth::APP_SLUG)
            }
        }
    }
}

/// A branch as GitHub wants it said: with the owner before it if it is in a fork.
fn qualified(branch: &str, fork: Option<&RepoRef>) -> String {
    match fork {
        Some(fork) => format!("{}:{branch}", fork.owner),
        None => branch.to_owned(),
    }
}

/// The field whose refusal means that checks cannot be read.
const CHECKS: &str = "statusCheckRollup";

fn hiding(pr: PullRequest, are_checks_hidden: bool) -> PullRequest {
    use crate::model::CheckState;

    match pr.checks {
        CheckState::None if are_checks_hidden => PullRequest {
            checks: CheckState::Unreadable,
            ..pr
        },
        _ => pr,
    }
}

/// The longest address that GitHub still opens, with some room.
const LONGEST: usize = 7_000;

/// `text` as a value in the query of an address.
fn encoded(text: &str) -> String {
    escaped(text, b"-._~")
}

/// The name of a branch in the path of an address, where its slashes stay.
fn segment(text: &str) -> String {
    escaped(text, b"-._~/")
}

fn escaped(text: &str, kept: &[u8]) -> String {
    text.bytes().fold(String::new(), |mut out, byte| {
        match byte.is_ascii_alphanumeric() || kept.contains(&byte) {
            true => out.push(byte.into()),
            false => out += &format!("%{byte:02X}"),
        }
        out
    })
}

/// What every client starts from: one that gives up on a server that says nothing,
/// and that asks once. By itself it asks three more times at once, also when it was
/// told that it asks too much. When to ask again is for `poll::Schedule`.
pub(crate) fn builder(
    patience: Duration,
) -> OctocrabBuilder<NoSvc, DefaultOctocrabBuilderConfig, NoAuth, NotLayerReady> {
    Octocrab::builder()
        .add_retry_config(RetryConfig::None)
        .set_connect_timeout(Some(patience))
        .set_read_timeout(Some(patience))
        .set_write_timeout(Some(patience))
}

/// An API client, with a token if there is one.
///
/// `user_access_token` rather than `personal_token`: both send a bearer token,
/// but the first is what a GitHub App's user-to-server token is, and naming it
/// correctly is what keeps the next reader from concluding the App path was
/// never implemented.
///
/// It fails where the system has no root certificates to check a server against.
fn build(
    api: &str,
    token: Option<&StoredToken>,
    patience: Duration,
) -> Result<Octocrab, octocrab::Error> {
    let builder = builder(patience);
    let builder = match token {
        Some(token) => builder.user_access_token(token.access.expose().to_owned()),
        None => builder,
    };

    builder.base_uri(api)?.build()
}

fn made(crab: Result<Octocrab, octocrab::Error>) -> Option<Octocrab> {
    crab.inspect_err(|error| tracing::error!(?error, "there is no client for GitHub"))
        .ok()
}

#[cfg(test)]
mod tests;
