//! Project-scoped persistent session management for the live single-agent path.
//!
//! Wraps a `SessionStore` and tracks the active session per project directory
//! so follow-up prompts in the same project continue the same conversation.
//! Switching to a new session creates a fresh one and makes it active; the
//! project's indexed file memory is shared across all of its sessions.

use concerto_core::CancellationToken;
use std::sync::Arc;

use camino::{Utf8Path, Utf8PathBuf};
use concerto_core::ids::Ulid;
use concerto_core::types::{Message, ProviderMetrics};
use concerto_sessions::{Session, SessionError, SessionStore, SessionSummary, SqliteSessionStore};
use concerto_tools::git_init::{ensure_git_repo, GitInitOutcome};

/// How a run chooses its conversation. Only the default may implicitly
/// create and activate a conversation on an empty project.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SessionSelection {
    #[default]
    ProjectDefault,
    /// Start a persistent conversation without changing the active mapping.
    New,
    /// Require an existing active conversation.
    Active,
    /// Continue one specific conversation without changing the active mapping.
    Resume(Ulid),
}

/// Pin the selected conversation before context assembly. Defer creating a
/// new one until provider resolution succeeds and we know its model.
#[derive(Debug)]
pub(crate) enum SessionStart {
    Existing(Session),
    Create { project_dir: Utf8PathBuf, activate: bool },
}

/// A resolved active session for a project.
#[derive(Debug, Clone)]
pub struct ActiveProjectSession {
    pub session_id: Ulid,
    pub project_dir: Utf8PathBuf,
    pub provider: String,
    pub model: String,
}

/// Configuration for the session manager.
#[derive(Debug, Clone)]
pub struct SessionManagerConfig {
    /// Automatically `git init` a project directory at session start when it
    /// is not already inside a git repository (see
    /// `concerto_tools::git_init`). Defaults to true; opt out via
    /// `[tool_settings] git_auto_init = false` in the app config.
    pub git_auto_init: bool,
}

impl Default for SessionManagerConfig {
    fn default() -> Self {
        Self { git_auto_init: true }
    }
}

/// Manages persistent sessions scoped to a project directory.
pub struct ProjectSessionManager {
    store: Arc<dyn SessionStore>,
    config: SessionManagerConfig,
}

impl ProjectSessionManager {
    /// Connect to the default on-disk sessions database.
    pub async fn connect_default() -> Result<Self, SessionError> {
        let store = SqliteSessionStore::connect().await?;
        Ok(Self::from_store(Arc::new(store)))
    }

    /// Connect to the default on-disk sessions database with explicit config.
    pub async fn connect_with_config(config: SessionManagerConfig) -> Result<Self, SessionError> {
        let store = SqliteSessionStore::connect().await?;
        Ok(Self::new(Arc::new(store), config))
    }

    /// Wrap an existing session store with explicit session-manager config.
    pub fn new(store: Arc<dyn SessionStore>, config: SessionManagerConfig) -> Self {
        Self { store, config }
    }

    /// Wrap an existing session store without configuration.
    pub fn from_store(store: Arc<dyn SessionStore>) -> Self {
        Self { store, config: SessionManagerConfig::default() }
    }

    /// Restore a selection for display without starting a run. Opening a
    /// frontend must neither create an empty session nor initialize Git.
    pub async fn load_active_session(
        &self,
        project_dir: &Utf8Path,
        cancel: CancellationToken,
    ) -> Result<Option<ActiveProjectSession>, SessionError> {
        match self.prepare(project_dir, SessionSelection::ProjectDefault, cancel).await? {
            SessionStart::Existing(session) => Ok(Some(session.into())),
            SessionStart::Create { .. } => Ok(None),
        }
    }

    /// Return the active session for a project, creating one if none exists.
    pub async fn get_or_create_active_session(
        &self,
        project_dir: &Utf8Path,
        provider: &str,
        model: &str,
        cancel: CancellationToken,
    ) -> Result<ActiveProjectSession, SessionError> {
        let start =
            self.prepare(project_dir, SessionSelection::ProjectDefault, cancel.clone()).await?;
        let session = self.start(start, provider, model, cancel).await?;
        Ok(session.into())
    }

    pub(crate) async fn prepare(
        &self,
        project_dir: &Utf8Path,
        selection: SessionSelection,
        cancel: CancellationToken,
    ) -> Result<SessionStart, SessionError> {
        if cancel.is_cancelled() {
            return Err(SessionError::Database("session selection cancelled".into()));
        }
        let candidate = match selection {
            SessionSelection::Resume(id) => Some(id),
            SessionSelection::New => None,
            SessionSelection::ProjectDefault | SessionSelection::Active => {
                self.store.get_active_session_for_project(project_dir, cancel.clone()).await?
            }
        };
        if let Some(id) = candidate {
            let session = self
                .store
                .load_session(id, cancel)
                .await?
                .ok_or_else(|| SessionError::NotFound(id.to_string()))?;
            if !session.belongs_to(project_dir) {
                return Err(SessionError::Validation(format!(
                    "session {id} belongs to a different project"
                )));
            }
            return Ok(SessionStart::Existing(session));
        }
        if selection == SessionSelection::Active {
            return Err(SessionError::NotFound("no active session for this project".into()));
        }
        Ok(SessionStart::Create {
            project_dir: project_dir.to_owned(),
            activate: selection == SessionSelection::ProjectDefault,
        })
    }

    pub(crate) async fn start(
        &self,
        start: SessionStart,
        provider: &str,
        model: &str,
        cancel: CancellationToken,
    ) -> Result<Session, SessionError> {
        if cancel.is_cancelled() {
            return Err(SessionError::Database("session start cancelled".into()));
        }
        let project_dir = match &start {
            SessionStart::Existing(session) => &session.project_dir,
            SessionStart::Create { project_dir, .. } => project_dir,
        };
        // Git initialization is best effort and must follow project validation.
        match ensure_git_repo(project_dir, self.config.git_auto_init) {
            GitInitOutcome::Initialized => {
                tracing::info!(%project_dir, "initialized git repository for project");
            }
            GitInitOutcome::GitUnavailable => {
                tracing::debug!(%project_dir, "git not available; skipping automatic git init");
            }
            GitInitOutcome::Failed(error) => {
                tracing::debug!(%project_dir, %error, "automatic git init failed; skipping");
            }
            GitInitOutcome::Disabled | GitInitOutcome::AlreadyInRepo => {}
        }

        match start {
            SessionStart::Existing(session) => Ok(session),
            SessionStart::Create { project_dir, activate } => {
                let session = self
                    .store
                    .create_session(&project_dir, provider, model, cancel.clone())
                    .await?;
                if activate {
                    self.store
                        .set_active_session_for_project(&project_dir, session.id, cancel)
                        .await?;
                }
                Ok(session)
            }
        }
    }

    /// Always create a new session and make it the active one for the project.
    pub async fn create_new_session(
        &self,
        project_dir: &Utf8Path,
        provider: &str,
        model: &str,
        cancel: CancellationToken,
    ) -> Result<ActiveProjectSession, SessionError> {
        let start = SessionStart::Create { project_dir: project_dir.to_owned(), activate: true };
        self.start(start, provider, model, cancel).await.map(Into::into)
    }

    /// Load a session by id.
    pub async fn load_session(
        &self,
        session_id: Ulid,
        cancel: CancellationToken,
    ) -> Result<Option<Session>, SessionError> {
        self.store.load_session(session_id, cancel).await
    }

    /// Load all persisted messages for a session in order.
    pub async fn load_recent_messages(
        &self,
        session_id: Ulid,
        cancel: CancellationToken,
    ) -> Result<Vec<Message>, SessionError> {
        self.store.load_messages(session_id, cancel).await
    }

    /// Append a single message to a session.
    pub async fn append_message(
        &self,
        session_id: Ulid,
        message: &Message,
        cancel: CancellationToken,
    ) -> Result<(), SessionError> {
        self.store.append_messages(session_id, std::slice::from_ref(message), cancel).await
    }

    /// Append multiple messages to a session.
    pub async fn append_messages(
        &self,
        session_id: Ulid,
        messages: &[Message],
        cancel: CancellationToken,
    ) -> Result<(), SessionError> {
        self.store.append_messages(session_id, messages, cancel).await
    }

    /// List sessions for a project, most recent first.
    pub async fn list_project_sessions(
        &self,
        project_dir: &Utf8Path,
        limit: usize,
        cancel: CancellationToken,
    ) -> Result<Vec<SessionSummary>, SessionError> {
        self.store.list_sessions_for_project(project_dir, limit, cancel).await
    }

    /// Record provider metrics against a session.
    pub async fn record_metrics(
        &self,
        session_id: Ulid,
        metrics: ProviderMetrics,
        cancel: CancellationToken,
    ) -> Result<(), SessionError> {
        self.store.record_metrics(session_id, metrics, cancel).await
    }

    /// List a session's spend records, oldest first.
    pub async fn list_spend_records(
        &self,
        session_id: Ulid,
    ) -> Result<Vec<concerto_sessions::spend::SpendRecord>, SessionError> {
        self.store.list_spend_records(session_id, CancellationToken::new()).await
    }

    /// Access the underlying store.
    pub fn store(&self) -> Arc<dyn SessionStore> {
        self.store.clone()
    }
}

impl From<Session> for ActiveProjectSession {
    fn from(session: Session) -> Self {
        Self {
            session_id: session.id,
            project_dir: session.project_dir,
            provider: session.provider,
            model: session.model,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use concerto_core::ids::Ulid;
    use std::env::temp_dir;

    /// A unique project dir per test run so the on-disk active-session map
    /// doesn't collide with previous runs.
    fn unique_project_dir() -> Utf8PathBuf {
        Utf8PathBuf::from_path_buf(temp_dir().join(format!("concerto_test_{}", Ulid::new())))
            .unwrap()
    }

    async fn in_memory_manager() -> ProjectSessionManager {
        let store =
            SqliteSessionStore::connect_in_memory().await.expect("open in-memory sessions store");
        ProjectSessionManager::new(Arc::new(store), SessionManagerConfig::default())
    }

    #[test]
    fn session_manager_config_defaults_to_git_auto_init_on() {
        assert!(
            SessionManagerConfig::default().git_auto_init,
            "automatic git init must default to ON"
        );
    }

    #[tokio::test]
    async fn active_session_is_stable_and_switchable() {
        let mgr = in_memory_manager().await;
        let dir = unique_project_dir();

        // First resolve creates the active session...
        let a = mgr
            .get_or_create_active_session(&dir, "prov", "model", CancellationToken::new())
            .await
            .unwrap();
        // ...and a second resolve returns the SAME active session.
        let b = mgr
            .get_or_create_active_session(&dir, "prov", "model", CancellationToken::new())
            .await
            .unwrap();
        assert_eq!(a.session_id, b.session_id);

        // Starting a new session makes it the active one.
        let c =
            mgr.create_new_session(&dir, "prov", "model", CancellationToken::new()).await.unwrap();
        assert_ne!(a.session_id, c.session_id);

        let active = mgr
            .get_or_create_active_session(&dir, "prov", "model", CancellationToken::new())
            .await
            .unwrap();
        assert_eq!(active.session_id, c.session_id);
    }

    #[tokio::test]
    async fn active_mapping_switch_cannot_redirect_a_prepared_turn() {
        let mgr = in_memory_manager().await;
        let project = unique_project_dir();
        let token = CancellationToken::new();
        let first = mgr.create_new_session(&project, "a", "model", token.clone()).await.unwrap();
        let pinned =
            mgr.prepare(&project, SessionSelection::ProjectDefault, token.clone()).await.unwrap();
        let second = mgr.create_new_session(&project, "b", "model", token.clone()).await.unwrap();
        let started = mgr.start(pinned, "a", "model", token.clone()).await.unwrap();
        assert_eq!(started.id, first.session_id);
        assert_eq!(
            mgr.store.get_active_session_for_project(&project, token).await.unwrap(),
            Some(second.session_id)
        );
    }

    #[tokio::test]
    async fn strict_selection_never_creates_or_redirects_a_session() {
        let mgr = in_memory_manager().await;
        let project = unique_project_dir();
        let other = unique_project_dir();
        let token = CancellationToken::new();
        let foreign = mgr.create_new_session(&other, "a", "model", token.clone()).await.unwrap();
        for selection in [
            SessionSelection::Active,
            SessionSelection::Resume(Ulid::new()),
            SessionSelection::Resume(foreign.session_id),
        ] {
            assert!(mgr.prepare(&project, selection, token.clone()).await.is_err());
        }
        assert!(mgr.list_project_sessions(&project, 10, token.clone()).await.unwrap().is_empty());
        let new = mgr.prepare(&project, SessionSelection::New, token.clone()).await.unwrap();
        let detached = mgr.start(new, "a", "model", token.clone()).await.unwrap();
        assert!(mgr
            .store
            .get_active_session_for_project(&project, token.clone())
            .await
            .unwrap()
            .is_none());
        let selected = mgr
            .prepare(&project, SessionSelection::Resume(detached.id), token.clone())
            .await
            .unwrap();
        assert_eq!(mgr.start(selected, "b", "model", token).await.unwrap().id, detached.id);
    }

    #[tokio::test]
    async fn list_project_sessions_includes_active() {
        let mgr = in_memory_manager().await;
        let dir = unique_project_dir();
        let created =
            mgr.create_new_session(&dir, "prov", "model", CancellationToken::new()).await.unwrap();

        let sessions = mgr.list_project_sessions(&dir, 10, CancellationToken::new()).await.unwrap();
        assert!(sessions.iter().any(|s| s.id == created.session_id));
    }

    // ------------------------------------------------------------------
    // Per-message token accounting (ADR-48 §4)
    // ------------------------------------------------------------------
    /// Per-turn usage must survive the real write: `Some(n)` restores as
    /// `Some(n)` through `append_messages`/`load_messages`, so the row is a
    /// measurement and not just an in-memory value that stores as `0`.
    #[tokio::test]
    async fn per_turn_usage_round_trips_through_the_messages_table() {
        let store = SqliteSessionStore::connect_in_memory().await.expect("in-memory store");
        let store: Arc<dyn SessionStore> = Arc::new(store);
        let session = store
            .create_session(
                Utf8Path::new("/tmp/message-row-usage"),
                "openai",
                "gpt-4",
                CancellationToken::new(),
            )
            .await
            .expect("session");

        let assistant = Message {
            gemini_replay: None,
            role: concerto_core::types::Role::Assistant,
            content: "done".to_string(),
            tool_calls: None,
            tool_results: None,
            reasoning_content: None,
            tokens_in: Some(120),
            tokens_out: Some(60),
        };
        store
            .append_messages(session.id, &[assistant], CancellationToken::new())
            .await
            .expect("append");

        let loaded = store.load_messages(session.id, CancellationToken::new()).await.expect("load");
        assert_eq!(loaded.len(), 1, "exactly one assistant row");
        assert_eq!(loaded[0].tokens_in, Some(120), "provider-reported tokens_in must be recorded");
        assert_eq!(loaded[0].tokens_out, Some(60), "provider-reported tokens_out must be recorded");
    }
}
