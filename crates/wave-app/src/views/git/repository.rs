//! One repository on some computer: what git says about it, kept fresh while
//! somebody looks, and what can be done with it.

use std::collections::BTreeMap;
use std::time::Duration;

use gpui_kit::*;
use wave_backend::rpc::{
    CommandGitApplyHunkData, CommandGitCheckoutData, CommandGitCommitData, CommandGitDiffData, CommandGitFilesData,
    CommandGitLogData, CommandGitPathData, CommandGitRootData, CommandGitStashData, CommandGitSyncData,
    GitActionResult, GitBranch, GitCommit, GitDiff, GitFileStatus, GitRepoInfo, GitStatus,
};
use wave_backend::{Caller, Client, RpcError};

use super::text::secret_name;
use crate::state::call;
use crate::views::shared::connection::Connection;
use crate::views::shared::notice::Notice;

const POLL: Duration = Duration::from_secs(2);
const PAGE: i64 = 50;
/// A little more than wavesrv gives git itself.
const READ: Duration = Duration::from_secs(20);
const ACT: Duration = Duration::from_secs(40);
const SYNC: Duration = Duration::from_secs(120);

pub enum RepositoryEvent {
    /// A push needs a name and a token; `rejected` when the stored ones are
    /// no good.
    Credentials { host: String, username: String, rejected: bool },
}

#[derive(Clone)]
pub struct Credentials {
    pub username: String,
    pub token: String,
}

pub struct Repository {
    client: Client,
    connection: Entity<Connection>,
    path: String,
    /// None until the path was looked at.
    pub info: Option<GitRepoInfo>,
    pub status: Option<GitStatus>,
    pub branches: Vec<GitBranch>,
    pub commits: Vec<GitCommit>,
    pub has_more: bool,
    pub only_branch: bool,
    /// Why the last look at the status failed.
    pub error: Option<SharedString>,
    pub busy: bool,
    pub notice: Entity<Notice>,
    seen: bool,
    /// Counts the places: an answer about another one is no news.
    place: usize,
    /// Count the questions: only the last one's answer matters.
    status_question: usize,
    log_question: usize,
    _poll: Option<Task<()>>,
}

impl EventEmitter<RepositoryEvent> for Repository {}

type Handle = WeakEntity<Repository>;

impl Repository {
    pub fn new(
        client: Client,
        connection: Entity<Connection>,
        path: String,
        seen: bool,
        notice: Entity<Notice>,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut this = Self {
            client,
            connection,
            path,
            info: None,
            status: None,
            branches: Vec::new(),
            commits: Vec::new(),
            has_more: false,
            only_branch: false,
            error: None,
            busy: false,
            notice,
            seen,
            place: 0,
            status_question: 0,
            log_question: 0,
            _poll: None,
        };
        this.poll(cx);
        this
    }

    pub fn path(&self) -> &str {
        &self.path
    }

    pub fn root(&self) -> Option<&str> {
        self.info.as_ref().filter(|info| info.is_repo).map(|info| info.git_root.as_str())
    }

    pub fn files(&self) -> &[GitFileStatus] {
        self.status.as_ref().map_or(&[], |status| &status.files)
    }

    /// Another folder, or the same one on another computer.
    pub fn go_to(&mut self, path: String, cx: &mut Context<Self>) {
        self.path = path;
        self.place += 1;
        self.info = None;
        self.status = None;
        self.branches.clear();
        self.commits.clear();
        (self.has_more, self.busy, self.error) = (false, false, None);
        self.poll(cx);
        cx.notify();
    }

    pub fn set_seen(&mut self, seen: bool, cx: &mut Context<Self>) {
        if self.seen != seen {
            self.seen = seen;
            self.poll(cx);
        }
    }

    /// Looks again and again, beginning now, while anybody sees it.
    pub fn poll(&mut self, cx: &mut Context<Self>) {
        self._poll = (self.seen && self.connection.read(cx).is_connected()).then(|| {
            cx.spawn(async move |this, cx| {
                while this.upgrade().is_some() {
                    look(&this, cx).await;
                    cx.background_executor().timer(POLL).await;
                }
            })
        });
    }

    /// Everything, now.
    pub fn refresh(&mut self, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            if find(&this, cx).await {
                read_all(&this, cx).await;
            }
        })
        .detach();
    }

    pub fn refresh_branches(&mut self, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| read_branches(&this, cx).await).detach();
    }

    pub fn load_more(&mut self, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| read_log(&this, true, cx).await).detach();
    }

    pub fn set_only_branch(&mut self, only_branch: bool, cx: &mut Context<Self>) {
        self.only_branch = only_branch;
        cx.spawn(async move |this, cx| read_log(&this, false, cx).await).detach();
        cx.notify();
    }

    pub fn diff(&self, file: &GitFileStatus, staged: bool, cx: &App) -> Task<Result<GitDiff, RpcError>> {
        let data = CommandGitDiffData {
            git_root: self.root().unwrap_or_default().into(),
            path: file.path.clone(),
            staged,
            // With the usual context it falls into pieces that can be staged.
            full_context: false,
            untracked: file.untracked,
        };
        let route = self.connection.read(cx).route();
        let diff = call(&self.client, move |client| client.rpc().route(&route).timeout(READ).remote_git_diff(&data));
        cx.spawn(async move |_| diff.await.map(Option::unwrap_or_default))
    }

    /// Runs a command that changes something and says how it went. The answer
    /// is whether it did.
    fn act(
        &mut self,
        label: String,
        timeout: Duration,
        command: impl FnOnce(Caller<'_>, String) -> Result<Option<GitActionResult>, RpcError> + Send + 'static,
        cx: &mut Context<Self>,
    ) -> Task<bool> {
        let Some(root) = self.root().map(ToString::to_string) else { return Task::ready(false) };
        let answer = self.run(timeout, move |caller| command(caller, root), cx);
        cx.spawn(async move |this, cx| {
            let result = answer.await;
            let _ = this.update(cx, |this, cx| this.report(&label, &result, cx));
            read_status(&this, cx).await;
            result.success
        })
    }

    /// The part all commands share: busy until there is an answer.
    fn run(
        &mut self,
        timeout: Duration,
        command: impl FnOnce(Caller<'_>) -> Result<Option<GitActionResult>, RpcError> + Send + 'static,
        cx: &mut Context<Self>,
    ) -> Task<GitActionResult> {
        self.busy = true;
        cx.notify();
        let place = self.place;
        let route = self.connection.read(cx).route();
        let answer = call(&self.client, move |client| command(client.rpc().route(&route).timeout(timeout)));
        cx.spawn(async move |this, cx| {
            let answer = answer.await;
            let _ = this.update(cx, |this, cx| {
                if this.place == place {
                    this.busy = false;
                    cx.notify();
                }
            });
            match answer {
                Ok(Some(result)) => result,
                Ok(None) => GitActionResult { output: "unknown error".into(), ..Default::default() },
                Err(error) => GitActionResult { output: error.to_string(), ..Default::default() },
            }
        })
    }

    fn report(&self, label: &str, result: &GitActionResult, cx: &mut Context<Self>) {
        self.notice.update(cx, |notice, cx| {
            if result.success {
                notice.success(format!("{label} succeeded"), cx);
            } else {
                notice.failure(format!("{label} failed: {}", result.output), cx);
            }
        });
    }

    /// Without paths, everything.
    pub fn stage(&mut self, paths: Vec<String>, cx: &mut Context<Self>) {
        let stage = |caller: Caller<'_>, git_root| caller.remote_git_stage(&CommandGitFilesData { git_root, paths });
        self.act("Stage".into(), ACT, stage, cx).detach();
    }

    pub fn unstage(&mut self, paths: Vec<String>, cx: &mut Context<Self>) {
        let unstage =
            |caller: Caller<'_>, git_root| caller.remote_git_unstage(&CommandGitFilesData { git_root, paths });
        self.act("Unstage".into(), ACT, unstage, cx).detach();
    }

    pub fn discard(&mut self, path: String, cx: &mut Context<Self>) {
        let discard = |caller: Caller<'_>, git_root| {
            caller.remote_git_discard(&CommandGitFilesData { git_root, paths: vec![path] })
        };
        self.act("Discard".into(), ACT, discard, cx).detach();
    }

    pub fn apply_hunk(&mut self, path: String, hunk: usize, unstage: bool, cx: &mut Context<Self>) -> Task<bool> {
        let apply = move |caller: Caller<'_>, git_root| {
            let hunk_index = hunk as i64;
            caller.remote_git_apply_hunk(&CommandGitApplyHunkData { git_root, path, hunk_index, unstage })
        };
        self.act(if unstage { "Unstage hunk" } else { "Stage hunk" }.into(), ACT, apply, cx)
    }

    pub fn commit(&mut self, message: String, amend: bool, cx: &mut Context<Self>) -> Task<bool> {
        let commit = move |caller: Caller<'_>, git_root| {
            caller.remote_git_commit(&CommandGitCommitData { git_root, message, amend, all: false })
        };
        let done = self.act("Commit".into(), ACT, commit, cx);
        self.then_read_history(done, cx)
    }

    pub fn checkout(&mut self, branch: String, create: bool, cx: &mut Context<Self>) {
        let label = format!("Checkout {branch}");
        let checkout = move |caller: Caller<'_>, git_root| {
            caller.remote_git_checkout(&CommandGitCheckoutData { git_root, branch, create })
        };
        let done = self.act(label, ACT, checkout, cx);
        self.then_read_history(done, cx).detach();
    }

    /// `pull` or `fetch`.
    pub fn sync(&mut self, action: &'static str, cx: &mut Context<Self>) {
        let sync = move |caller: Caller<'_>, git_root| {
            caller.remote_git_sync(&CommandGitSyncData { git_root, action: action.into(), ..Default::default() })
        };
        let done = self.act(action.into(), SYNC, sync, cx);
        self.then_read_history(done, cx).detach();
    }

    /// `push` or `pop`.
    pub fn stash(&mut self, action: &'static str, cx: &mut Context<Self>) {
        let stash = move |caller: Caller<'_>, git_root| {
            caller.remote_git_stash(&CommandGitStashData { git_root, action: action.into(), ..Default::default() })
        };
        self.act(format!("Stash {action}"), ACT, stash, cx).detach();
    }

    fn then_read_history(&self, done: Task<bool>, cx: &mut Context<Self>) -> Task<bool> {
        cx.spawn(async move |this, cx| {
            let done = done.await;
            if done {
                read_history(&this, cx).await;
            }
            done
        })
    }

    /// Pushes with what git knows, then with what is stored for the host, and
    /// then asks.
    pub fn push(&mut self, cx: &mut Context<Self>) {
        let first = self.push_with(None, cx);
        cx.spawn(async move |this, cx| {
            let Some(result) = first.await.filter(|result| !result.success && result.auth_required) else { return };
            let host = result.auth_host;
            let Ok(stored) = this.update(cx, |this, cx| this.stored_credentials(&host, cx)) else { return };
            let stored = stored.await;
            if let Some(stored) = stored.clone() {
                let Ok(second) = this.update(cx, |this, cx| this.push_with(Some(stored), cx)) else { return };
                if !second.await.is_some_and(|result| !result.success && result.auth_required) {
                    return;
                }
            }
            let rejected = stored.is_some();
            let username = stored.map(|stored| stored.username).unwrap_or_default();
            let _ = this.update(cx, |_, cx| cx.emit(RepositoryEvent::Credentials { host, username, rejected }));
        })
        .detach();
    }

    /// Says how it went, unless credentials are missing. None without a
    /// repository.
    pub fn push_with(
        &mut self,
        credentials: Option<Credentials>,
        cx: &mut Context<Self>,
    ) -> Task<Option<GitActionResult>> {
        let Some(git_root) = self.root().map(ToString::to_string) else { return Task::ready(None) };
        let push = move |caller: Caller<'_>| {
            let (username, token) = credentials.map(|given| (given.username, given.token)).unwrap_or_default();
            let action = "push".into();
            caller.remote_git_sync(&CommandGitSyncData { git_root, action, username, token, ..Default::default() })
        };
        let answer = self.run(SYNC, push, cx);
        cx.spawn(async move |this, cx| {
            let result = answer.await;
            if result.success || !result.auth_required {
                let _ = this.update(cx, |this, cx| this.report("push", &result, cx));
                read_status(&this, cx).await;
            }
            if result.success {
                read_history(&this, cx).await;
            }
            Some(result)
        })
    }

    fn stored_credentials(&self, host: &str, cx: &App) -> Task<Option<Credentials>> {
        if host.is_empty() {
            return Task::ready(None);
        }
        let names = [secret_name(host, "username"), secret_name(host, "token")];
        let secrets = call(&self.client, {
            let names = names.clone();
            move |client| client.rpc().get_secrets(&names)
        });
        cx.spawn(async move |_| match secrets.await {
            Ok(mut secrets) => {
                let [username, token] = names.map(|name| secrets.remove(&name).unwrap_or_default());
                (!username.is_empty() && !token.is_empty()).then_some(Credentials { username, token })
            }
            Err(error) => {
                tracing::warn!(%error, "the stored git credentials cannot be read");
                None
            }
        })
    }

    pub fn store_credentials(&self, host: &str, credentials: Credentials, cx: &App) {
        if host.is_empty() {
            return;
        }
        let secrets = BTreeMap::from([
            (secret_name(host, "username"), Some(credentials.username)),
            (secret_name(host, "token"), Some(credentials.token)),
        ]);
        let stored = call(&self.client, move |client| client.rpc().set_secrets(&secrets));
        cx.spawn(async move |_| {
            if let Err(error) = stored.await {
                tracing::warn!(%error, "the git credentials are not stored");
            }
        })
        .detach();
    }

    /// Which commit of which branch; the rest of the history follows from it.
    fn signature(&self) -> Option<(String, String, bool)> {
        self.status.as_ref().map(|status| (status.branch.clone(), status.head.clone(), status.detached))
    }
}

/// Asks about the current place. None when that is another one meanwhile, or
/// there is no repository.
async fn ask<T: Send + 'static>(
    this: &Handle,
    cx: &mut AsyncApp,
    question: impl FnOnce(Caller<'_>, String) -> Result<Option<T>, RpcError> + Send + 'static,
) -> Option<Result<T, RpcError>> {
    let whom = |this: &Repository, cx: &App| {
        Some((this.client.clone(), this.connection.read(cx).route(), this.root()?.to_string(), this.place))
    };
    let (client, route, root, place) = this.read_with(cx, whom).ok()??;
    let ask = move |client: &Client| question(client.rpc().route(&route).timeout(READ), root);
    let answer = call(&client, ask).await;
    let is_here = this.read_with(cx, |this, _| this.place == place).ok()?;
    let nothing = || RpcError::Remote("no answer".into());
    is_here.then(|| answer.and_then(|answer| answer.ok_or_else(nothing)))
}

/// One look: all of a repository that was just found, else its status, and
/// the history when that is another one.
async fn look(this: &Handle, cx: &mut AsyncApp) {
    let Ok((is_busy, is_found)) = this.read_with(cx, |this, _| (this.busy, this.root().is_some())) else { return };
    if is_busy {
        return;
    }
    if !is_found {
        if find(this, cx).await {
            read_all(this, cx).await;
        }
        return;
    }
    let before = this.read_with(cx, |this, _| this.signature()).ok().flatten();
    read_status(this, cx).await;
    let after = this.read_with(cx, |this, _| this.signature()).ok().flatten();
    if after.is_some() && before != after {
        read_history(this, cx).await;
    }
}

async fn find(this: &Handle, cx: &mut AsyncApp) -> bool {
    let whom = |this: &Repository, cx: &App| {
        (this.client.clone(), this.connection.read(cx).route(), this.path.clone(), this.place)
    };
    let Ok((client, route, path, place)) = this.read_with(cx, whom) else { return false };
    let data = CommandGitPathData { path };
    let ask = move |client: &Client| client.rpc().route(&route).timeout(READ).remote_git_repo_info(&data);
    let info = call(&client, ask).await.map(Option::unwrap_or_default);
    let info = info.unwrap_or_else(|error| GitRepoInfo { error_msg: error.to_string(), ..Default::default() });
    this.update(cx, |this, cx| {
        if this.place != place {
            return false;
        }
        if this.info.as_ref() != Some(&info) {
            this.info = Some(info);
            cx.notify();
        }
        this.root().is_some()
    })
    .unwrap_or_default()
}

async fn read_all(this: &Handle, cx: &mut AsyncApp) {
    let (mut first, mut second) = (cx.clone(), cx.clone());
    futures::join!(read_status(this, &mut first), read_history(this, &mut second));
}

async fn read_history(this: &Handle, cx: &mut AsyncApp) {
    let (mut first, mut second) = (cx.clone(), cx.clone());
    futures::join!(read_branches(this, &mut first), read_log(this, false, &mut second));
}

async fn read_status(this: &Handle, cx: &mut AsyncApp) {
    let count = |this: &mut Repository, _: &mut Context<Repository>| {
        this.status_question += 1;
        this.status_question
    };
    let Ok(question) = this.update(cx, count) else { return };
    let status = ask(this, cx, |caller, git_root| caller.remote_git_status(&CommandGitRootData { git_root })).await;
    let Some(status) = status else { return };
    let _ = this.update(cx, |this, cx| {
        if this.status_question != question {
            return;
        }
        let (status, error) = match status {
            Ok(status) => (Some(status), None),
            Err(error) => (this.status.take(), Some(error.to_string().into())),
        };
        // Mostly nothing happened, and then nothing is drawn.
        if this.status != status || this.error != error {
            cx.notify();
        }
        (this.status, this.error) = (status, error);
    });
}

async fn read_branches(this: &Handle, cx: &mut AsyncApp) {
    let branches = ask(this, cx, |caller, git_root| caller.remote_git_branches(&CommandGitRootData { git_root }));
    match branches.await {
        Some(Ok(list)) => {
            let _ = this.update(cx, |this, cx| {
                this.branches = list.branches;
                cx.notify();
            });
        }
        Some(Err(error)) => tracing::warn!(%error, "the branches cannot be read"),
        None => {}
    }
}

/// The first page, or one more.
async fn read_log(this: &Handle, more: bool, cx: &mut AsyncApp) {
    let start = this.update(cx, |this, _| {
        this.log_question += 1;
        (this.log_question, if more { this.commits.len() } else { 0 }, this.only_branch)
    });
    let Ok((question, offset, only_branch)) = start else { return };
    let log = ask(this, cx, move |caller, git_root| {
        let (offset, r#ref) = (offset as i64, String::new());
        caller.remote_git_log(&CommandGitLogData { git_root, offset, limit: PAGE, r#ref, only_branch })
    });
    match log.await {
        Some(Ok(log)) => {
            let _ = this.update(cx, |this, cx| {
                if this.log_question == question {
                    this.commits.truncate(offset);
                    this.commits.extend(log.commits);
                    this.has_more = log.has_more;
                    cx.notify();
                }
            });
        }
        Some(Err(error)) => tracing::warn!(%error, "the history cannot be read"),
        None => {}
    }
}
