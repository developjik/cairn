//! HTTP-backed gardener loop for `cairn agent watch`.
//!
//! The watcher polls the local folder in the CLI process and sends every Vault
//! operation to a long-lived `cairnd` child over HTTP.

use crate::client::{Daemon, IngestSource};
use cairn_core::agent::{AgentLock, AgentReport, Backoff, WatchOptions};
use cairn_core::llm::{CancelFlag, is_cancelled};
use cairn_core::pipeline::{BatchStatus, PipelineError};
use cairn_core::registry::Registry;
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime};

const SLEEP_SLICE_MS: u64 = 25;

#[derive(Clone, Debug, PartialEq, Eq)]
struct FileStamp {
    modified: Option<SystemTime>,
    len: u64,
}

pub fn run(
    vault_root: &Path,
    options: &WatchOptions,
    cancel: CancelFlag,
) -> Result<AgentReport, PipelineError> {
    if Registry::path_is_read_only(vault_root) {
        return Err(PipelineError::InvalidArgument(format!(
            "vault {} is registered read-only; the agent cannot write",
            vault_root.display()
        )));
    }
    let _lock = AgentLock::acquire(vault_root)
        .map_err(|error| PipelineError::InvalidArgument(error.to_string()))?;
    let daemon = Daemon::start(vault_root, false)?;
    let watch_dir = options
        .watch_dir
        .clone()
        .unwrap_or_else(|| vault_root.join("inbox"));
    fs::create_dir_all(&watch_dir).map_err(|error| {
        PipelineError::InvalidArgument(format!(
            "failed to create watch directory {}: {error}",
            watch_dir.display()
        ))
    })?;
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

    if !is_cancelled(&cancel) && daemon.status()?.pending_queue > 0 && retry_at.is_none() {
        compile_now(&daemon, &cancel, &mut report, &mut backoff, &mut retry_at)?;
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
                match daemon.ingest(IngestSource::File(path.display().to_string())) {
                    Ok(_) => {
                        report.sources_ingested += 1;
                        any_ingested = true;
                        if consume_ingested {
                            match fs::remove_file(&path) {
                                Ok(()) => {}
                                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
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
                compile_now(&daemon, &cancel, &mut report, &mut backoff, &mut retry_at)?;
            }
        }

        if let Some(deadline) = retry_at
            && Instant::now() >= deadline
        {
            retry_at = None;
            if !is_cancelled(&cancel) {
                compile_now(&daemon, &cancel, &mut report, &mut backoff, &mut retry_at)?;
            }
        }

        let health_due = last_health
            .map(|at| now.duration_since(at) >= health_interval)
            .unwrap_or(true);
        if health_due && !is_cancelled(&cancel) {
            match daemon.health() {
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

    Ok(report)
}

fn compile_now(
    daemon: &Daemon,
    cancel: &CancelFlag,
    report: &mut AgentReport,
    backoff: &mut Backoff,
    retry_at: &mut Option<Instant>,
) -> Result<(), PipelineError> {
    if is_cancelled(cancel) {
        return Ok(());
    }
    let result = daemon.compile()?;
    for batch in &result.batches {
        match batch.status {
            BatchStatus::Committed => {
                report.batches_compiled += 1;
                report.sources_compiled += batch.source_ids.len();
                if batch.commit.is_some() {
                    report.commits += 1;
                }
            }
            BatchStatus::RateLimited => {}
            BatchStatus::Failed => {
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

fn scan_watch_dir(watch_dir: &Path) -> Result<BTreeMap<PathBuf, FileStamp>, PipelineError> {
    let entries = fs::read_dir(watch_dir).map_err(|error| {
        PipelineError::InvalidArgument(format!(
            "failed to read watch directory {}: {error}",
            watch_dir.display()
        ))
    })?;
    let mut files = BTreeMap::new();
    for entry in entries {
        let entry = entry.map_err(|error| {
            PipelineError::InvalidArgument(format!("failed to read watch directory entry: {error}"))
        })?;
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

fn validate_watch_dir(vault_root: &Path, watch_dir: &Path) -> Result<(), PipelineError> {
    if same_directory(watch_dir, vault_root) {
        return Err(PipelineError::InvalidArgument(format!(
            "watch directory {} must not be the vault root; use inbox or an external folder",
            watch_dir.display()
        )));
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
            return Err(PipelineError::InvalidArgument(format!(
                "watch directory {} overlaps vault internals; use inbox or an external folder",
                watch_dir.display()
            )));
        }
    }
    Ok(())
}

fn same_directory(left: &Path, right: &Path) -> bool {
    match (left.canonicalize(), right.canonicalize()) {
        (Ok(left), Ok(right)) => left == right,
        _ => left == right,
    }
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
