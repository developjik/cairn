//! Phase 3 gardener loop for `cairn agent watch`.
//!
//! Watches a folder (vault `inbox/` by default or an external directory) with
//! polling plus a quiet-period debounce, ingests files in one batch, compiles
//! them, reports stale `valid_until` nodes, rebuilds stale maps, and waits with
//! exponential backoff when the LLM provider is rate limited.

use crate::domain::{NodeId, NodeStatus};
use crate::git::{self, GitError};
use crate::llm::{CancelFlag, is_cancelled};
use crate::map_gen::{self, MapError};
use crate::pipeline::{IngestInput, PipelineError, VaultService, today_ymd};
use crate::vault::VaultError;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fmt;
use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const LOCK_FILE_NAME: &str = "agent.lock";
const SLEEP_SLICE_MS: u64 = 25;

#[derive(Debug)]
pub enum AgentError {
    Vault(VaultError),
    Pipeline(PipelineError),
    Map(MapError),
    Git(GitError),
    Io { path: PathBuf, source: io::Error },
    Locked { path: PathBuf },
    ReadOnly { path: PathBuf },
    InvalidWatchDir { path: PathBuf },
}

impl fmt::Display for AgentError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Vault(error) => write!(f, "{error}"),
            Self::Pipeline(error) => write!(f, "{error}"),
            Self::Map(error) => write!(f, "{error}"),
            Self::Git(error) => write!(f, "{error}"),
            Self::Io { path, source } => {
                write!(f, "agent I/O error at {}: {source}", path.display())
            }
            Self::Locked { path } => write!(
                f,
                "another agent is already running for this vault (lock {})",
                path.display()
            ),
            Self::ReadOnly { path } => write!(
                f,
                "vault {} is registered read-only; the agent cannot write",
                path.display()
            ),
            Self::InvalidWatchDir { path } => write!(
                f,
                "watch directory {} overlaps vault internals; use inbox or an external folder",
                path.display()
            ),
        }
    }
}

impl std::error::Error for AgentError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Vault(error) => Some(error),
            Self::Pipeline(error) => Some(error),
            Self::Map(error) => Some(error),
            Self::Git(error) => Some(error),
            Self::Io { source, .. } => Some(source),
            Self::Locked { .. } | Self::ReadOnly { .. } | Self::InvalidWatchDir { .. } => None,
        }
    }
}

impl From<VaultError> for AgentError {
    fn from(value: VaultError) -> Self {
        Self::Vault(value)
    }
}

impl From<PipelineError> for AgentError {
    fn from(value: PipelineError) -> Self {
        Self::Pipeline(value)
    }
}

impl From<MapError> for AgentError {
    fn from(value: MapError) -> Self {
        Self::Map(value)
    }
}

impl From<GitError> for AgentError {
    fn from(value: GitError) -> Self {
        Self::Git(value)
    }
}

impl From<io::Error> for AgentError {
    fn from(source: io::Error) -> Self {
        Self::Io {
            path: PathBuf::from("."),
            source,
        }
    }
}

fn io_error(path: &Path, source: io::Error) -> AgentError {
    AgentError::Io {
        path: path.to_path_buf(),
        source,
    }
}

fn now_unix() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs())
        .unwrap_or(0)
}

/// Exclusive `.cairn/agent.lock` guard. Acquisition uses `create_new` so two
/// agents cannot race; dropping the guard removes the lock file.
#[derive(Debug)]
pub struct AgentLock {
    path: PathBuf,
}

impl AgentLock {
    pub fn acquire(vault_root: &Path) -> Result<Self, AgentError> {
        let directory = vault_root.join(".cairn");
        fs::create_dir_all(&directory).map_err(|error| io_error(&directory, error))?;
        let path = directory.join(LOCK_FILE_NAME);
        for attempt in 0..2 {
            match OpenOptions::new().write(true).create_new(true).open(&path) {
                Ok(mut file) => {
                    let _ = writeln!(
                        file,
                        "pid={}\nstarted_at={}",
                        std::process::id(),
                        now_unix()
                    );
                    return Ok(Self { path });
                }
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
                    if attempt == 0 && lock_file_is_stale(&path) {
                        let _ = fs::remove_file(&path);
                        continue;
                    }
                    return Err(AgentError::Locked { path });
                }
                Err(error) => return Err(io_error(&path, error)),
            }
        }
        Err(AgentError::Locked { path })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }
}

fn lock_file_is_stale(path: &Path) -> bool {
    let Ok(text) = fs::read_to_string(path) else {
        return false;
    };
    let pid = text
        .lines()
        .find_map(|line| line.strip_prefix("pid="))
        .and_then(|value| value.trim().parse::<u32>().ok());
    match pid {
        Some(pid) => !process_is_alive(pid),
        None => false,
    }
}

#[cfg(unix)]
fn process_is_alive(pid: u32) -> bool {
    std::process::Command::new("kill")
        .args(["-0", &pid.to_string()])
        .stderr(std::process::Stdio::null())
        .status()
        .map(|status| status.success())
        .unwrap_or(true)
}

#[cfg(windows)]
fn process_is_alive(pid: u32) -> bool {
    let filter = format!("PID eq {pid}");
    std::process::Command::new("tasklist")
        .args(["/FI", &filter, "/NH"])
        .output()
        .ok()
        .is_some_and(|output| String::from_utf8_lossy(&output.stdout).contains(&pid.to_string()))
}

#[cfg(not(any(unix, windows)))]
fn process_is_alive(_pid: u32) -> bool {
    true
}

impl Drop for AgentLock {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
    }
}

/// Options for [`run_agent`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WatchOptions {
    /// Folder to watch. `None` uses `<vault>/inbox`.
    pub watch_dir: Option<PathBuf>,
    /// Polling interval in milliseconds.
    pub interval_ms: u64,
    /// Quiet period after the last file change before one batch flush.
    pub debounce_ms: u64,
    /// Initial exponential backoff delay on rate limits.
    pub backoff_base_ms: u64,
    /// Maximum exponential backoff delay.
    pub backoff_max_ms: u64,
    /// Interval between health checks.
    pub health_interval_ms: u64,
}

impl Default for WatchOptions {
    fn default() -> Self {
        Self {
            watch_dir: None,
            interval_ms: 250,
            debounce_ms: 300,
            backoff_base_ms: 1_000,
            backoff_max_ms: 60_000,
            health_interval_ms: 30_000,
        }
    }
}

/// Report returned when the gardener loop stops.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentReport {
    pub sources_ingested: usize,
    pub batches_compiled: usize,
    pub sources_compiled: usize,
    pub commits: usize,
    pub rate_limit_retries: usize,
    pub health_checks: usize,
    pub maps_rebuilt: usize,
    pub stale_nodes: usize,
    pub errors: Vec<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HealthStatus {
    Ok,
    Stale,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct NodeHealth {
    pub vault_id: String,
    pub node_id: NodeId,
    pub title: String,
    pub valid_until: Option<String>,
    pub status: HealthStatus,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentHealth {
    pub vault_id: String,
    pub checked_on: String,
    pub nodes: Vec<NodeHealth>,
    pub stale_nodes: Vec<NodeHealth>,
    pub pending_sources: usize,
    pub maps_split: bool,
    pub maps_rebuilt: bool,
}

/// Exponential backoff helper with an optional provider `Retry-After` floor.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Backoff {
    base: Duration,
    max: Duration,
    current: Option<Duration>,
}

impl Backoff {
    pub fn new(base_ms: u64, max_ms: u64) -> Self {
        let base = Duration::from_millis(base_ms.max(1));
        let max = Duration::from_millis(max_ms.max(base_ms.max(1))).max(base);
        Self {
            base,
            max,
            current: None,
        }
    }

    pub fn next_delay(&mut self, retry_after_secs: Option<u64>) -> Duration {
        let next = match self.current {
            None => self.base,
            Some(previous) => previous.saturating_mul(2).min(self.max),
        };
        let delay = match retry_after_secs {
            Some(seconds) if seconds > 0 => next.max(Duration::from_secs(seconds)).min(self.max),
            _ => next,
        };
        let delay = delay.max(self.base).min(self.max);
        self.current = Some(delay);
        delay
    }

    pub fn reset(&mut self) {
        self.current = None;
    }

    pub fn current(&self) -> Option<Duration> {
        self.current
    }

    pub fn base(&self) -> Duration {
        self.base
    }

    pub fn max(&self) -> Duration {
        self.max
    }
}

fn resolve_watch_dir(service: &VaultService, options: &WatchOptions) -> PathBuf {
    options
        .watch_dir
        .clone()
        .unwrap_or_else(|| service.vault().root().join("inbox"))
}

fn same_directory(left: &Path, right: &Path) -> bool {
    match (left.canonicalize(), right.canonicalize()) {
        (Ok(left), Ok(right)) => left == right,
        _ => left == right,
    }
}
fn validate_watch_dir(vault_root: &Path, watch_dir: &Path) -> Result<(), AgentError> {
    if same_directory(watch_dir, vault_root) {
        return Err(AgentError::InvalidWatchDir {
            path: watch_dir.to_path_buf(),
        });
    }
    let root = vault_root
        .canonicalize()
        .unwrap_or_else(|_| vault_root.to_path_buf());
    let watch = watch_dir
        .canonicalize()
        .unwrap_or_else(|_| watch_dir.to_path_buf());
    if let Ok(relative) = watch.strip_prefix(&root)
        && let Some(component) = relative.components().next()
    {
        let name = component.as_os_str().to_string_lossy();
        if matches!(
            name.as_ref(),
            "sources" | "nodes" | "maps" | "conflicts" | ".cairn" | ".git"
        ) {
            return Err(AgentError::InvalidWatchDir {
                path: watch_dir.to_path_buf(),
            });
        }
    }
    Ok(())
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct FileStamp {
    modified: Option<SystemTime>,
    len: u64,
}

fn scan_watch_dir(watch_dir: &Path) -> Result<BTreeMap<PathBuf, FileStamp>, AgentError> {
    let entries = fs::read_dir(watch_dir).map_err(|error| io_error(watch_dir, error))?;
    let mut files = BTreeMap::new();
    for entry in entries {
        let entry = entry.map_err(|error| io_error(watch_dir, error))?;
        let path = entry.path();
        let Some(name) = path.file_name().and_then(|value| value.to_str()) else {
            continue;
        };
        if is_ignored_name(name) {
            continue;
        }
        let metadata = match entry.metadata() {
            Ok(metadata) => metadata,
            Err(_) => continue,
        };
        if !metadata.is_file() {
            continue;
        }
        files.insert(
            path,
            FileStamp {
                modified: metadata.modified().ok(),
                len: metadata.len(),
            },
        );
    }
    Ok(files)
}

fn is_ignored_name(name: &str) -> bool {
    name.starts_with('.')
        || name.ends_with('~')
        || name.ends_with(".tmp")
        || name.ends_with(".swp")
        || name.ends_with(".part")
}

/// Run the gardener loop until `cancel` is set.
pub fn run_agent(
    service: &VaultService,
    options: &WatchOptions,
    cancel: CancelFlag,
) -> Result<AgentReport, AgentError> {
    let vault_root = service.vault().root();
    if crate::registry::Registry::path_is_read_only(vault_root) {
        return Err(AgentError::ReadOnly {
            path: vault_root.to_path_buf(),
        });
    }
    let lock = AgentLock::acquire(vault_root)?;
    let watch_dir = resolve_watch_dir(service, options);
    fs::create_dir_all(&watch_dir).map_err(|error| io_error(&watch_dir, error))?;
    validate_watch_dir(vault_root, &watch_dir)?;
    let inbox_dir = vault_root.join("inbox");
    let consume_ingested = same_directory(&watch_dir, &inbox_dir);

    let interval = Duration::from_millis(options.interval_ms.max(1));
    let debounce = Duration::from_millis(options.debounce_ms);
    let health_interval =
        Duration::from_millis(options.health_interval_ms.max(options.interval_ms.max(1)));
    let mut report = AgentReport::default();
    let mut backoff = Backoff::new(options.backoff_base_ms, options.backoff_max_ms);
    let mut observed: BTreeMap<PathBuf, FileStamp> = BTreeMap::new();
    let mut pending: BTreeMap<PathBuf, ()> = BTreeMap::new();
    let mut last_activity: Option<Instant> = None;
    let mut retry_at: Option<Instant> = None;
    let mut last_health: Option<Instant> = None;

    if !is_cancelled(&cancel) && service.vault_status()?.pending_queue > 0 && retry_at.is_none() {
        compile_now(service, &cancel, &mut report, &mut backoff, &mut retry_at)?;
    }

    while !is_cancelled(&cancel) {
        let now = Instant::now();
        let current = scan_watch_dir(&watch_dir)?;
        let mut changed = false;
        for (path, stamp) in &current {
            if observed.get(path) != Some(stamp) {
                pending.insert(path.clone(), ());
                changed = true;
            }
        }
        observed = current;
        pending.retain(|path, _| observed.contains_key(path));
        if changed {
            last_activity = Some(now);
        }

        let quiet = last_activity
            .map(|at| now.duration_since(at) >= debounce)
            .unwrap_or(true);
        if !pending.is_empty() && quiet {
            let paths: Vec<PathBuf> = pending.keys().cloned().collect();
            pending.clear();
            last_activity = None;
            let mut any_ingested = false;
            for path in paths {
                if is_cancelled(&cancel) {
                    break;
                }
                match service.vault_ingest(&IngestInput::File(path.clone())) {
                    Ok(_record) => {
                        report.sources_ingested += 1;
                        any_ingested = true;
                        if consume_ingested {
                            match fs::remove_file(&path) {
                                Ok(()) => {}
                                Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                                Err(error) => {
                                    report.errors.push(format!(
                                        "failed to remove ingested file {}: {error}",
                                        path.display()
                                    ));
                                }
                            }
                            observed.remove(&path);
                        }
                    }
                    Err(error) => {
                        report
                            .errors
                            .push(format!("ingest {}: {error}", path.display()));
                    }
                }
            }
            if any_ingested && retry_at.is_none() && !is_cancelled(&cancel) {
                compile_now(service, &cancel, &mut report, &mut backoff, &mut retry_at)?;
            }
        }

        if let Some(deadline) = retry_at
            && Instant::now() >= deadline
        {
            retry_at = None;
            if !is_cancelled(&cancel) {
                compile_now(service, &cancel, &mut report, &mut backoff, &mut retry_at)?;
            }
        }

        let health_due = last_health
            .map(|at| now.duration_since(at) >= health_interval)
            .unwrap_or(true);
        if health_due && !is_cancelled(&cancel) {
            match check_health(service) {
                Ok(health) => {
                    report.health_checks += 1;
                    report.stale_nodes = health.stale_nodes.len();
                    if health.maps_rebuilt {
                        report.maps_rebuilt += 1;
                    }
                }
                Err(error) => report.errors.push(format!("health check: {error}")),
            }
            last_health = Some(Instant::now());
        }

        if is_cancelled(&cancel) {
            break;
        }
        let next_deadline = match (retry_at, last_health) {
            (Some(retry), Some(health)) => Some(retry.min(health + health_interval)),
            (Some(retry), None) => Some(retry),
            (None, Some(health)) => Some(health + health_interval),
            (None, None) => None,
        };
        let sleep_for = match next_deadline {
            Some(deadline) => {
                let remaining = deadline.saturating_duration_since(Instant::now());
                interval.min(remaining.max(Duration::from_millis(1)))
            }
            None => interval,
        };
        sleep_interruptible(sleep_for, &cancel);
    }

    drop(lock);
    Ok(report)
}

fn compile_now(
    service: &VaultService,
    cancel: &CancelFlag,
    report: &mut AgentReport,
    backoff: &mut Backoff,
    retry_at: &mut Option<Instant>,
) -> Result<(), AgentError> {
    if is_cancelled(cancel) {
        return Ok(());
    }
    let result = service.vault_compile_with_cancel(cancel.clone())?;
    for batch in &result.batches {
        match batch.status {
            crate::pipeline::BatchStatus::Committed => {
                report.batches_compiled += 1;
                report.sources_compiled += batch.source_ids.len();
                if batch.commit.is_some() {
                    report.commits += 1;
                }
            }
            crate::pipeline::BatchStatus::RateLimited => {}
            crate::pipeline::BatchStatus::Failed => {
                if let Some(error) = &batch.error {
                    report.errors.push(format!("compile batch: {error}"));
                }
            }
        }
    }
    if result.rate_limited {
        report.rate_limit_retries += 1;
        let delay = backoff.next_delay(result.retry_after_secs);
        *retry_at = Some(Instant::now() + delay);
    } else if result.remaining_pending == 0 {
        backoff.reset();
        *retry_at = None;
    }
    Ok(())
}

fn sleep_interruptible(duration: Duration, cancel: &CancelFlag) {
    let deadline = Instant::now() + duration;
    let slice = Duration::from_millis(SLEEP_SLICE_MS);
    loop {
        if is_cancelled(cancel) {
            return;
        }
        let now = Instant::now();
        if now >= deadline {
            return;
        }
        std::thread::sleep((deadline - now).min(slice));
    }
}

/// Inspect node health and rebuild maps when they are missing or stale. Maps
/// already split by `map_gen` report `maps_split = true`.
pub fn check_health(service: &VaultService) -> Result<AgentHealth, AgentError> {
    let vault = service.vault();
    let _lock = vault.lock_writes()?;
    let vault_id = vault.config().vault_id.clone();
    let nodes = vault.read_nodes()?;
    let today = today_ymd();
    let mut node_healths = Vec::new();
    let mut stale_nodes = Vec::new();
    let mut has_visible_nodes = false;
    for node in nodes.values() {
        let visible = matches!(
            node.status,
            NodeStatus::Active | NodeStatus::Conflicting { .. }
        );
        if visible {
            has_visible_nodes = true;
        }
        let stale = visible
            && node
                .valid_until
                .as_deref()
                .is_some_and(|valid_until| valid_until < today.as_str());
        let status = if stale {
            HealthStatus::Stale
        } else {
            HealthStatus::Ok
        };
        let item = NodeHealth {
            vault_id: vault_id.clone(),
            node_id: node.id.clone(),
            title: node.title.clone(),
            valid_until: node.valid_until.clone(),
            status,
        };
        if stale {
            stale_nodes.push(item.clone());
        }
        node_healths.push(item);
    }

    let read_only = crate::registry::Registry::path_is_read_only(vault.root());
    let map_exists = vault.maps_dir().join("MAP.md").is_file();
    let (maps_rebuilt, maps_split) = if has_visible_nodes || map_exists {
        match map_gen::validate_maps(vault) {
            Ok(report) => (false, report.split),
            Err(_) if read_only => (false, false),
            Err(_) => {
                let report = map_gen::rebuild_maps(vault)?;
                if vault.config().git.auto_commit {
                    git::stage_vault_changes(vault.root())?;
                    let _ = git::commit_staged(vault.root(), "cairn: agent - rebuild maps")?;
                }
                (true, report.split)
            }
        }
    } else {
        (false, false)
    };

    let pending_sources = service.vault_status()?.pending_queue;
    Ok(AgentHealth {
        vault_id,
        checked_on: today,
        nodes: node_healths,
        stale_nodes,
        pending_sources,
        maps_split,
        maps_rebuilt,
    })
}
