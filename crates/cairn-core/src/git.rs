use crate::domain::{ConflictId, NodeId, SourceId};
use crate::index::{self, IndexError, SyncReport as IndexSyncReport};
use crate::map_gen::{self, MapError};
use crate::vault::{Vault, VaultError, atomic_write, parse_node_document};
use serde::{Deserialize, Serialize};
use std::fmt;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

const BATCH_TRAILER: &str = "Cairn-Batch: compile";
const REVERT_TRAILER_PREFIX: &str = "Cairn-Revert-Of: ";

#[derive(Debug)]
pub enum GitError {
    Io {
        path: PathBuf,
        source: io::Error,
    },
    Vault(VaultError),
    Map(MapError),
    Index(IndexError),
    Command {
        args: Vec<String>,
        status: Option<i32>,
        output: String,
    },
    NoRemote {
        root: PathBuf,
    },
    DirtyWorktree(Vec<String>),
    NoCompileCommit,
    RevertConflict {
        commit: String,
        files: Vec<String>,
    },
    MergeConflict {
        path: String,
        message: String,
    },
}

impl fmt::Display for GitError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io { path, source } => write!(f, "I/O error at {}: {source}", path.display()),
            Self::Vault(error) => write!(f, "{error}"),
            Self::Map(error) => write!(f, "{error}"),
            Self::Index(error) => write!(f, "{error}"),
            Self::Command {
                args,
                status,
                output,
            } => write!(
                f,
                "git {} failed (status {}): {output}",
                args.join(" "),
                status.map_or_else(|| "signal".to_owned(), |code| code.to_string())
            ),
            Self::NoRemote { root } => write!(
                f,
                "no git remote is configured for vault at {}",
                root.display()
            ),
            Self::DirtyWorktree(files) => {
                write!(f, "worktree has uncommitted changes: {}", files.join(", "))
            }
            Self::NoCompileCommit => write!(f, "no compile batch commit was found"),
            Self::RevertConflict { commit, files } => write!(
                f,
                "cannot revert commit {commit} because of conflicts: {}",
                files.join(", ")
            ),
            Self::MergeConflict { path, message } => {
                write!(f, "cannot auto-resolve merge conflict at {path}: {message}")
            }
        }
    }
}

impl std::error::Error for GitError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io { source, .. } => Some(source),
            Self::Vault(error) => Some(error),
            Self::Map(error) => Some(error),
            Self::Index(error) => Some(error),
            _ => None,
        }
    }
}

impl From<VaultError> for GitError {
    fn from(value: VaultError) -> Self {
        Self::Vault(value)
    }
}

impl From<MapError> for GitError {
    fn from(value: MapError) -> Self {
        Self::Map(value)
    }
}

impl From<IndexError> for GitError {
    fn from(value: IndexError) -> Self {
        Self::Index(value)
    }
}

fn io_error(path: &Path, source: io::Error) -> GitError {
    GitError::Io {
        path: path.to_path_buf(),
        source,
    }
}

fn run_git(root: &Path, args: &[&str]) -> Result<Output, GitError> {
    Command::new("git")
        .current_dir(root)
        .args(args)
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_EDITOR", "true")
        .env("GIT_SEQUENCE_EDITOR", "true")
        .output()
        .map_err(|error| io_error(root, error))
}

fn command_output(output: &Output) -> String {
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    let stdout = stdout.trim();
    let stderr = stderr.trim();
    match (stdout.is_empty(), stderr.is_empty()) {
        (false, false) => format!("{stderr}\n{stdout}"),
        (false, true) => stdout.to_owned(),
        (true, false) => stderr.to_owned(),
        (true, true) => String::new(),
    }
}

fn command_error(args: &[&str], output: &Output) -> GitError {
    GitError::Command {
        args: args.iter().map(|arg| (*arg).to_owned()).collect(),
        status: output.status.code(),
        output: command_output(output),
    }
}

fn run_git_checked(root: &Path, args: &[&str]) -> Result<Output, GitError> {
    let output = run_git(root, args)?;
    if output.status.success() {
        Ok(output)
    } else {
        Err(command_error(args, &output))
    }
}

fn git_stdout(root: &Path, args: &[&str]) -> Result<String, GitError> {
    let output = run_git_checked(root, args)?;
    Ok(String::from_utf8_lossy(&output.stdout).trim().to_owned())
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RepoReport {
    pub initialized: bool,
    pub gitignore_updated: bool,
}

pub fn is_repo(root: &Path) -> bool {
    root.join(".git").exists()
}

pub fn ensure_repo(root: impl AsRef<Path>) -> Result<RepoReport, GitError> {
    let root = root.as_ref();
    fs::create_dir_all(root).map_err(|error| io_error(root, error))?;
    let initialized = if is_repo(root) {
        false
    } else {
        run_git_checked(root, &["init", "-b", "main"])?;
        true
    };
    let gitignore_updated = ensure_gitignore(root)?;
    ensure_identity(root)?;
    Ok(RepoReport {
        initialized,
        gitignore_updated,
    })
}

fn ensure_gitignore(root: &Path) -> Result<bool, GitError> {
    let path = root.join(".gitignore");
    if path.exists() {
        let text = fs::read_to_string(&path).map_err(|error| io_error(&path, error))?;
        if text.lines().any(|line| line.trim() == ".cairn/") {
            return Ok(false);
        }
        let mut next = text;
        if !next.is_empty() && !next.ends_with('\n') {
            next.push('\n');
        }
        next.push_str(".cairn/\n");
        atomic_write(&path, next.as_bytes())?;
    } else {
        atomic_write(&path, b".cairn/\n")?;
    }
    Ok(true)
}

fn ensure_identity(root: &Path) -> Result<(), GitError> {
    for (key, fallback) in [("user.name", "Cairn"), ("user.email", "cairn@localhost")] {
        let output = run_git(root, &["config", "--get", key])?;
        let configured =
            output.status.success() && !String::from_utf8_lossy(&output.stdout).trim().is_empty();
        if !configured {
            run_git_checked(root, &["config", key, fallback])?;
        }
    }
    Ok(())
}

pub fn porcelain_status(root: &Path) -> Result<String, GitError> {
    let output = run_git_checked(root, &["status", "--porcelain=v1", "--untracked-files=all"])?;
    Ok(String::from_utf8_lossy(&output.stdout)
        .trim_end()
        .to_owned())
}

fn dirty_files_from_status(status: &str) -> Vec<String> {
    status
        .lines()
        .filter(|line| !line.trim().is_empty())
        .map(|line| {
            line.get(3..)
                .unwrap_or(line)
                .trim()
                .trim_matches('"')
                .to_owned()
        })
        .collect()
}

pub fn head_commit(root: &Path) -> Result<String, GitError> {
    git_stdout(root, &["rev-parse", "HEAD"])
}

fn head_commit_optional(root: &Path) -> Result<Option<String>, GitError> {
    let output = run_git(root, &["rev-parse", "--verify", "HEAD"])?;
    if output.status.success() {
        Ok(Some(
            String::from_utf8_lossy(&output.stdout).trim().to_owned(),
        ))
    } else {
        Ok(None)
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CommitBatch {
    pub summary: String,
    pub source_ids: Vec<SourceId>,
    pub node_ids: Vec<NodeId>,
    pub conflict_ids: Vec<ConflictId>,
}

impl CommitBatch {
    pub fn new(summary: impl Into<String>) -> Self {
        Self {
            summary: summary.into(),
            ..Self::default()
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CommitReport {
    pub committed: bool,
    pub commit: Option<String>,
    pub subject: String,
    pub files: Vec<String>,
}

pub fn stage_vault_changes(root: &Path) -> Result<(), GitError> {
    run_git_checked(root, &["add", "-A", "--", "."])?;
    Ok(())
}

pub fn staged_files(root: &Path) -> Result<Vec<String>, GitError> {
    let output = run_git_checked(root, &["diff", "--cached", "--name-only"])?;
    let text = String::from_utf8_lossy(&output.stdout);
    Ok(text
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .map(str::to_owned)
        .collect())
}

pub fn commit_staged(root: &Path, message: &str) -> Result<Option<String>, GitError> {
    ensure_repo(root)?;
    let files = staged_files(root)?;
    if files.is_empty() {
        return Ok(None);
    }
    run_git_checked(root, &["commit", "-m", message])?;
    Ok(Some(head_commit(root)?))
}

pub fn auto_commit(vault: &Vault, batch: &CommitBatch) -> Result<CommitReport, GitError> {
    let root = vault.root();
    ensure_repo(root)?;
    let summary = batch.summary.replace(['\r', '\n'], " ").trim().to_owned();
    let summary = if summary.is_empty() {
        "vault batch".to_owned()
    } else {
        summary
    };
    let subject = format!("cairn: compile - {summary}");
    if !vault.config().git.auto_commit {
        return Ok(CommitReport {
            committed: false,
            commit: head_commit_optional(root)?,
            subject,
            files: Vec::new(),
        });
    }

    stage_vault_changes(root)?;
    let files = staged_files(root)?;
    if files.is_empty() {
        return Ok(CommitReport {
            committed: false,
            commit: head_commit_optional(root)?,
            subject,
            files,
        });
    }
    let message = structured_message(&subject, batch);
    run_git_checked(root, &["commit", "-m", &message])?;
    let commit = head_commit(root)?;
    Ok(CommitReport {
        committed: true,
        commit: Some(commit),
        subject,
        files,
    })
}

fn structured_message(subject: &str, batch: &CommitBatch) -> String {
    let mut message = format!("{subject}\n\n{BATCH_TRAILER}\n");
    if !batch.source_ids.is_empty() {
        let ids = batch
            .source_ids
            .iter()
            .map(SourceId::as_str)
            .collect::<Vec<_>>()
            .join(", ");
        message.push_str(&format!("Cairn-Sources: {ids}\n"));
    }
    if !batch.node_ids.is_empty() {
        let ids = batch
            .node_ids
            .iter()
            .map(NodeId::as_str)
            .collect::<Vec<_>>()
            .join(", ");
        message.push_str(&format!("Cairn-Nodes: {ids}\n"));
    }
    if !batch.conflict_ids.is_empty() {
        let ids = batch
            .conflict_ids
            .iter()
            .map(ConflictId::as_str)
            .collect::<Vec<_>>()
            .join(", ");
        message.push_str(&format!("Cairn-Conflicts: {ids}\n"));
    }
    message
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RevertReport {
    pub reverted_commit: String,
    pub revert_commit: String,
    pub files: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecoveryReport {
    pub recovered: bool,
    pub commit: Option<String>,
    pub files: Vec<String>,
}

fn latest_unreverted_compile_commit(root: &Path) -> Result<Option<String>, GitError> {
    let log = git_stdout(
        root,
        &[
            "log",
            "--format=%H",
            "--fixed-strings",
            "--grep=Cairn-Batch: compile",
            "--grep=Knowledge-Studio-Batch: compile",
        ],
    )?;
    for commit in log.lines().map(str::trim).filter(|line| !line.is_empty()) {
        let revert_pattern = format!("{REVERT_TRAILER_PREFIX}{commit}");
        let reverted = run_git(
            root,
            &[
                "log",
                "--format=%H",
                "--fixed-strings",
                "--grep",
                &revert_pattern,
            ],
        )?;
        if reverted.status.success()
            && String::from_utf8_lossy(&reverted.stdout)
                .lines()
                .all(|line| line.trim().is_empty())
        {
            return Ok(Some(commit.to_owned()));
        }
    }
    Ok(None)
}

fn is_vault_content_path(path: &str) -> bool {
    ["nodes/", "maps/", "conflicts/", "sources/"]
        .iter()
        .any(|prefix| path.starts_with(prefix))
}

fn is_derived_path(path: &str) -> bool {
    ["nodes/", "maps/", "conflicts/"]
        .iter()
        .any(|prefix| path.starts_with(prefix))
}

pub fn dirty_vault_files(root: &Path) -> Result<Vec<String>, GitError> {
    let status = porcelain_status(root)?;
    Ok(dirty_files_from_status(&status))
}

/// Commit leftover nodes, maps, or conflicts from a compile whose git commit
/// failed before queue cleanup. Sources-only changes are normal pending input
/// and are not committed. Non-vault files block automatic recovery.
pub fn recover_pending_compile(vault: &Vault) -> Result<RecoveryReport, GitError> {
    let root = vault.root();
    ensure_repo(root)?;
    if !vault.config().git.auto_commit {
        return Ok(RecoveryReport {
            recovered: false,
            commit: None,
            files: Vec::new(),
        });
    }
    let files = dirty_vault_files(root)?;
    if files.is_empty() {
        return Ok(RecoveryReport {
            recovered: false,
            commit: None,
            files,
        });
    }
    if !files.iter().any(|path| is_derived_path(path))
        || !files.iter().all(|path| is_vault_content_path(path))
    {
        return Ok(RecoveryReport {
            recovered: false,
            commit: None,
            files,
        });
    }
    stage_vault_changes(root)?;
    let staged = staged_files(root)?;
    if staged.is_empty() {
        return Ok(RecoveryReport {
            recovered: false,
            commit: None,
            files,
        });
    }
    run_git_checked(
        root,
        &[
            "commit",
            "-m",
            "cairn: recover pending compile\n\nCairn-Batch: compile-recovery\n",
        ],
    )?;
    Ok(RecoveryReport {
        recovered: true,
        commit: Some(head_commit(root)?),
        files: staged,
    })
}

pub fn revert_commit(vault: &Vault) -> Result<RevertReport, GitError> {
    let root = vault.root();
    ensure_repo(root)?;
    let status = porcelain_status(root)?;
    if !status.is_empty() {
        return Err(GitError::DirtyWorktree(dirty_files_from_status(&status)));
    }
    let target = latest_unreverted_compile_commit(root)?.ok_or(GitError::NoCompileCommit)?;

    let output = run_git(root, &["revert", "--no-commit", &target])?;
    if !output.status.success() {
        let files = unmerged_files(root)?;
        abort_revert(root)?;
        if files.is_empty() {
            return Err(command_error(&["revert", "--no-commit", &target], &output));
        }
        return Err(GitError::RevertConflict {
            commit: target,
            files,
        });
    }

    // Sources are immutable. A compile commit may have staged newly ingested
    // sources, so restore the pre-revert source tree before creating the revert
    // commit. Only derived nodes, maps, and conflicts are reverted.
    let tracked_sources = git_stdout(
        root,
        &["ls-tree", "-r", "--name-only", "HEAD", "--", "sources"],
    )?;
    if !tracked_sources.is_empty() {
        run_git_checked(root, &["checkout", "HEAD", "--", "sources"])?;
    }

    let subject = git_stdout(root, &["log", "-1", "--format=%s", &target])?;
    let message = format!("Revert \"{subject}\"\n\n{REVERT_TRAILER_PREFIX}{target}\n");
    run_git_checked(root, &["commit", "-m", &message])?;
    let revert_commit = head_commit(root)?;
    let files_output = run_git_checked(
        root,
        &[
            "diff-tree",
            "--no-commit-id",
            "--name-only",
            "-r",
            "--root",
            &revert_commit,
        ],
    )?;
    let files = String::from_utf8_lossy(&files_output.stdout)
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .map(str::to_owned)
        .collect();
    Ok(RevertReport {
        reverted_commit: target,
        revert_commit,
        files,
    })
}

fn abort_revert(root: &Path) -> Result<(), GitError> {
    let output = run_git(root, &["revert", "--abort"])?;
    if output.status.success() {
        return Ok(());
    }
    let combined = command_output(&output).to_ascii_lowercase();
    if combined.contains("no revert in progress")
        || combined.contains("no cherry-pick or revert in progress")
    {
        return Ok(());
    }
    Err(command_error(&["revert", "--abort"], &output))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SyncOutcome {
    UpToDate,
    Synced,
    MapConflictsResolved,
    NodeConflictsResolved,
    ConflictAborted,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SyncReport {
    pub remote: String,
    pub branch: String,
    pub outcome: SyncOutcome,
    pub rebased: bool,
    pub pushed: bool,
    pub resolved_map_conflicts: Vec<String>,
    #[serde(default)]
    pub resolved_node_conflicts: Vec<String>,
    #[serde(default)]
    pub resolved_conflict_files: Vec<String>,
    pub conflict_files: Vec<String>,
    pub worktree_clean: bool,
    pub index: Option<IndexSyncReport>,
}

fn is_node_markdown(path: &str) -> bool {
    let Some(rest) = path.strip_prefix("nodes/") else {
        return false;
    };
    !rest.is_empty() && !rest.contains('/') && rest.ends_with(".md")
}

fn is_conflict_json(path: &str) -> bool {
    let Some(rest) = path.strip_prefix("conflicts/") else {
        return false;
    };
    !rest.is_empty() && !rest.contains('/') && rest.ends_with(".json")
}

fn git_show_stage(root: &Path, stage: &str, path: &str) -> Result<Option<String>, GitError> {
    let spec = format!(":{stage}:{path}");
    let output = run_git(root, &["show", &spec])?;
    if !output.status.success() {
        return Ok(None);
    }
    Ok(String::from_utf8(output.stdout).ok())
}

fn resolve_node_conflict(root: &Path, path: &str) -> Result<(), GitError> {
    let ours = git_show_stage(root, "2", path)?;
    let theirs = git_show_stage(root, "3", path)?;
    let mut candidates: Vec<(u64, u8, String)> = Vec::new();
    for (rank, text) in [(0_u8, ours), (1_u8, theirs)] {
        let Some(text) = text else {
            continue;
        };
        if let Ok(node) = parse_node_document(&text) {
            candidates.push((node.updated_at, rank, text));
        }
    }
    let Some((_, _, chosen)) = candidates
        .iter()
        .max_by_key(|(updated_at, rank, _)| (*updated_at, *rank))
    else {
        return Err(GitError::MergeConflict {
            path: path.to_owned(),
            message: "neither side is a valid node document".to_owned(),
        });
    };
    atomic_write(&root.join(path), chosen.as_bytes())?;
    Ok(())
}

fn resolve_conflict_json_conflict(root: &Path, path: &str) -> Result<(), GitError> {
    let ours = git_show_stage(root, "2", path)?;
    let theirs = git_show_stage(root, "3", path)?;
    let mut candidates: Vec<(bool, u64, u8, String)> = Vec::new();
    for (rank, text) in [(0_u8, ours), (1_u8, theirs)] {
        let Some(text) = text else {
            continue;
        };
        let Ok(value) = serde_json::from_str::<serde_json::Value>(&text) else {
            continue;
        };
        let resolved = value.get("resolution").is_some();
        let resolved_at = value
            .pointer("/resolution/resolved_at")
            .and_then(serde_json::Value::as_u64)
            .unwrap_or(0);
        candidates.push((resolved, resolved_at, rank, text));
    }
    let Some((_, _, _, chosen)) = candidates
        .iter()
        .max_by_key(|(resolved, resolved_at, rank, _)| (*resolved, *resolved_at, *rank))
    else {
        return Err(GitError::MergeConflict {
            path: path.to_owned(),
            message: "neither side is valid conflict JSON".to_owned(),
        });
    };
    atomic_write(&root.join(path), chosen.as_bytes())?;
    Ok(())
}

pub fn sync(vault: &Vault) -> Result<SyncReport, GitError> {
    let root = vault.root();
    ensure_repo(root)?;
    let remote = resolve_remote(root, &vault.config().git.remote)?;
    let branch = resolve_branch(root, &vault.config().git.branch)?;

    let status = porcelain_status(root)?;
    if !status.is_empty() {
        return Err(GitError::DirtyWorktree(dirty_files_from_status(&status)));
    }

    run_git_checked(root, &["fetch", &remote])?;
    let head_before = head_commit(root)?;
    let has_remote_branch = remote_branch_exists(root, &remote, &branch)?;

    let mut resolved_map_conflicts = Vec::new();
    let mut resolved_node_conflicts = Vec::new();
    let mut resolved_conflict_files = Vec::new();
    if has_remote_branch {
        let pull_args = ["pull", "--rebase", remote.as_str(), branch.as_str()];
        let mut output = run_git(root, &pull_args)?;
        loop {
            if output.status.success() {
                break;
            }
            let unmerged = unmerged_files(root)?;
            if !unmerged.is_empty() {
                let resolvable = unmerged.iter().all(|path| {
                    is_map_markdown(path) || is_node_markdown(path) || is_conflict_json(path)
                });
                if resolvable {
                    for path in &unmerged {
                        if is_node_markdown(path) {
                            if let Err(error) = resolve_node_conflict(root, path) {
                                let _ = abort_rebase(root);
                                return Err(error);
                            }
                            if !resolved_node_conflicts.contains(path) {
                                resolved_node_conflicts.push(path.clone());
                            }
                        } else if is_conflict_json(path) {
                            if let Err(error) = resolve_conflict_json_conflict(root, path) {
                                let _ = abort_rebase(root);
                                return Err(error);
                            }
                            if !resolved_conflict_files.contains(path) {
                                resolved_conflict_files.push(path.clone());
                            }
                        }
                    }
                    let map_conflicts: Vec<String> = unmerged
                        .iter()
                        .filter(|path| is_map_markdown(path))
                        .cloned()
                        .collect();
                    merge_map_conflicts(&mut resolved_map_conflicts, &map_conflicts);
                    if !resolved_node_conflicts.is_empty() || !map_conflicts.is_empty() {
                        if let Err(error) = map_gen::rebuild_maps(vault) {
                            let _ = abort_rebase(root);
                            return Err(GitError::Map(error));
                        }
                        if let Err(error) = run_git_checked(root, &["add", "-A", "--", "maps"]) {
                            let _ = abort_rebase(root);
                            return Err(error);
                        }
                    }
                    for path in resolved_node_conflicts
                        .iter()
                        .chain(resolved_conflict_files.iter())
                    {
                        if let Err(error) = run_git_checked(root, &["add", "--", path]) {
                            let _ = abort_rebase(root);
                            return Err(error);
                        }
                    }
                    let continue_args = ["rebase", "--continue"];
                    output = match run_git(root, &continue_args) {
                        Ok(output) => output,
                        Err(error) => {
                            let _ = abort_rebase(root);
                            return Err(error);
                        }
                    };
                    continue;
                }
                abort_rebase(root)?;
                let worktree_clean = porcelain_status(root)?.is_empty();
                return Ok(SyncReport {
                    remote,
                    branch,
                    outcome: SyncOutcome::ConflictAborted,
                    rebased: false,
                    pushed: false,
                    resolved_map_conflicts: Vec::new(),
                    resolved_node_conflicts: Vec::new(),
                    resolved_conflict_files: Vec::new(),
                    conflict_files: unmerged,
                    worktree_clean,
                    index: None,
                });
            }
            let combined = command_output(&output).to_ascii_lowercase();
            if is_empty_rebase_hint(&combined) {
                let skip_args = ["rebase", "--skip"];
                output = match run_git(root, &skip_args) {
                    Ok(output) => output,
                    Err(error) => {
                        let _ = abort_rebase(root);
                        return Err(error);
                    }
                };
                continue;
            }
            let _ = abort_rebase(root);
            return Err(command_error(&pull_args, &output));
        }
    }

    let head_after = head_commit(root)?;
    let rebased = head_before != head_after;
    let index_report = index::sync(vault)?;

    let refspec = format!("HEAD:{branch}");
    let push_args = ["push", remote.as_str(), refspec.as_str()];
    let push = run_git(root, &push_args)?;
    if !push.status.success() {
        return Err(command_error(&push_args, &push));
    }
    let final_status = porcelain_status(root)?;
    let outcome = if !resolved_node_conflicts.is_empty() || !resolved_conflict_files.is_empty() {
        SyncOutcome::NodeConflictsResolved
    } else if !resolved_map_conflicts.is_empty() {
        SyncOutcome::MapConflictsResolved
    } else if rebased {
        SyncOutcome::Synced
    } else {
        SyncOutcome::UpToDate
    };
    Ok(SyncReport {
        remote,
        branch,
        outcome,
        rebased,
        pushed: true,
        resolved_map_conflicts,
        resolved_node_conflicts,
        resolved_conflict_files,
        conflict_files: Vec::new(),
        worktree_clean: final_status.is_empty(),
        index: Some(index_report),
    })
}

fn resolve_remote(root: &Path, configured: &str) -> Result<String, GitError> {
    let configured = configured.trim();
    if !configured.is_empty() {
        return Ok(configured.to_owned());
    }
    let output = run_git_checked(root, &["remote"])?;
    let names = String::from_utf8_lossy(&output.stdout)
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .map(str::to_owned)
        .collect::<Vec<_>>();
    if names.iter().any(|name| name == "origin") {
        return Ok("origin".to_owned());
    }
    if names.len() == 1 {
        return Ok(names[0].clone());
    }
    Err(GitError::NoRemote {
        root: root.to_path_buf(),
    })
}

fn resolve_branch(root: &Path, configured: &str) -> Result<String, GitError> {
    let configured = configured.trim();
    if !configured.is_empty() {
        return Ok(configured.to_owned());
    }
    let output = run_git(root, &["symbolic-ref", "--short", "HEAD"])?;
    if output.status.success() {
        let branch = String::from_utf8_lossy(&output.stdout).trim().to_owned();
        if !branch.is_empty() {
            return Ok(branch);
        }
    }
    Ok("main".to_owned())
}

fn remote_branch_exists(root: &Path, remote: &str, branch: &str) -> Result<bool, GitError> {
    let args = ["ls-remote", "--heads", remote, branch];
    let output = run_git(root, &args)?;
    if !output.status.success() {
        return Err(command_error(&args, &output));
    }
    Ok(!String::from_utf8_lossy(&output.stdout).trim().is_empty())
}

fn unmerged_files(root: &Path) -> Result<Vec<String>, GitError> {
    let args = ["diff", "--name-only", "--diff-filter=U", "-z"];
    let output = run_git_checked(root, &args)?;
    let text = String::from_utf8_lossy(&output.stdout);
    let mut files = text
        .split('\0')
        .filter(|path| !path.is_empty())
        .map(str::to_owned)
        .collect::<Vec<_>>();
    files.sort();
    files.dedup();
    Ok(files)
}

fn is_map_markdown(path: &str) -> bool {
    let Some(rest) = path.strip_prefix("maps/") else {
        return false;
    };
    !rest.is_empty() && !rest.contains('/') && rest.ends_with(".md")
}

fn merge_map_conflicts(resolved: &mut Vec<String>, files: &[String]) {
    for path in files {
        if !resolved.contains(path) {
            resolved.push(path.clone());
        }
    }
    resolved.sort();
}

fn is_empty_rebase_hint(output_lower: &str) -> bool {
    output_lower.contains("no changes")
        || output_lower.contains("nothing to commit")
        || output_lower.contains("already introduced the same changes")
        || output_lower.contains("rebase --skip")
}

fn abort_rebase(root: &Path) -> Result<(), GitError> {
    let output = run_git(root, &["rebase", "--abort"])?;
    if output.status.success() {
        return Ok(());
    }
    let combined = command_output(&output).to_ascii_lowercase();
    if combined.contains("no rebase in progress") {
        return Ok(());
    }
    Err(command_error(&["rebase", "--abort"], &output))
}
