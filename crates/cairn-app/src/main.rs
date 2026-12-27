mod mcp;
mod server;

use cairn_core::pipeline::{IngestInput, PipelineError, VaultService};
use cairn_core::registry::{Registry, VaultEntry, VaultPermission};
use clap::{Args, Parser, Subcommand, ValueEnum};
use serde::Serialize;
use serde_json::json;
use std::io::{self, Read};
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::atomic::Ordering;
use std::time::Duration;

#[derive(Parser)]
#[command(
    name = "cairn",
    version,
    about = "Cairn vectorless knowledge management CLI"
)]
struct Cli {
    /// Vault directory (defaults to CAIRN_VAULT or current directory)
    #[arg(long, global = true)]
    vault: Option<PathBuf>,
    /// Print stable JSON output
    #[arg(long, global = true)]
    json: bool,
    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Subcommand)]
enum Command {
    /// Initialize a new vault directory and local Git repository
    Init { dir: PathBuf },
    /// Ingest a file path, http(s) URL, or "-" for stdin
    Add {
        source: String,
        #[arg(long)]
        name: Option<String>,
    },
    /// Compile pending sources into VaultPatch batches
    Compile,
    /// Deterministic FTS5 index search
    Search {
        query: String,
        #[arg(long, default_value_t = 10)]
        limit: usize,
    },
    /// Ask a question with three-stage vectorless retrieval
    Ask {
        question: String,
        /// Answer read-only across multiple registered vault ids (comma separated)
        #[arg(long, value_delimiter = ',')]
        vaults: Vec<String>,
    },
    /// Show the root map or one topic map
    Map { topic: Option<String> },
    /// Return a source excerpt with citation hash verification
    Source { id: String, anchor: String },
    /// List or resolve conflicts
    Conflicts(ConflictsArgs),
    /// Report vault health issues
    Lint,
    /// Print vault counts, queue, stale nodes, and git status
    Status,
    /// Sync with the configured Git remote
    Sync,
    /// Start the local HTTP/SSE server and open the 4-screen web UI
    Ui {
        /// Do not open the default browser automatically
        #[arg(long)]
        no_open: bool,
        /// Loopback port to bind (0 picks a free port)
        #[arg(long, default_value_t = 4317)]
        port: u16,
    },
    /// Run the stdio JSON-RPC 2.0 MCP server
    Mcp {
        /// Expose only read tools and reject write operations
        #[arg(long)]
        read_only: bool,
    },
    /// List and manage registered vaults
    Vaults(VaultsArgs),
    /// Run the Phase 3 knowledge gardener agent
    Agent(AgentArgs),
}

#[derive(Args)]
struct AgentArgs {
    #[command(subcommand)]
    action: AgentAction,
}

#[derive(Subcommand)]
enum AgentAction {
    /// Watch a folder, batch ingest and compile changes, and report stale nodes
    Watch {
        /// Folder to watch (defaults to <vault>/inbox)
        #[arg(long)]
        dir: Option<PathBuf>,
        /// Polling interval in milliseconds
        #[arg(long, default_value_t = 250)]
        interval_ms: u64,
        /// Quiet period in milliseconds before flushing a batch
        #[arg(long, default_value_t = 300)]
        debounce_ms: u64,
        /// Initial exponential backoff delay in milliseconds
        #[arg(long, default_value_t = 1000)]
        backoff_base_ms: u64,
        /// Maximum exponential backoff delay in milliseconds
        #[arg(long, default_value_t = 60000)]
        backoff_max_ms: u64,
    },
}

#[derive(Args)]
struct VaultsArgs {
    #[command(subcommand)]
    action: VaultsAction,
}

#[derive(Subcommand)]
enum VaultsAction {
    /// List registered vaults
    List,
    /// Register a vault directory
    Register {
        path: PathBuf,
        #[arg(long)]
        id: Option<String>,
        #[arg(long)]
        name: Option<String>,
        #[arg(long)]
        read_only: bool,
    },
    /// Remove a registered vault by id or path
    Remove { selector: String },
}

#[derive(Args)]
struct ConflictsArgs {
    #[command(subcommand)]
    action: Option<ConflictsAction>,
}

#[derive(Subcommand)]
enum ConflictsAction {
    /// List open and resolved conflicts
    List,
    /// Resolve one conflict
    Resolve {
        id: String,
        #[arg(value_enum)]
        choice: ChoiceArg,
        #[arg(long)]
        condition: Option<String>,
    },
}

#[derive(Clone, Copy, Debug, ValueEnum)]
enum ChoiceArg {
    AdoptA,
    AdoptB,
    Coexist,
}

impl From<ChoiceArg> for cairn_core::pipeline::ConflictResolutionChoice {
    fn from(value: ChoiceArg) -> Self {
        match value {
            ChoiceArg::AdoptA => Self::AdoptA,
            ChoiceArg::AdoptB => Self::AdoptB,
            ChoiceArg::Coexist => Self::Coexist,
        }
    }
}

#[derive(Serialize)]
struct IngestOutput<'a> {
    source: &'a cairn_core::SourceRecord,
    queued: bool,
}

#[derive(Serialize)]
struct SearchOutput<'a> {
    query: &'a str,
    hits: &'a [cairn_core::SearchHit],
}

#[derive(Serialize)]
struct InitOutput<'a> {
    initialized: bool,
    vault: String,
    name: &'a str,
    llm_adapter: &'a str,
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    let json_mode = cli.json;
    match run(cli) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            if json_mode {
                println!("{}", json!({"error": error.to_string()}));
            } else {
                eprintln!("error: {error}");
            }
            ExitCode::FAILURE
        }
    }
}

fn vault_path(cli_vault: Option<PathBuf>) -> PathBuf {
    cli_vault
        .or_else(|| std::env::var_os("CAIRN_VAULT").map(PathBuf::from))
        .unwrap_or_else(|| PathBuf::from("."))
}

fn open_service(cli_vault: Option<PathBuf>) -> Result<VaultService, PipelineError> {
    VaultService::open(vault_path(cli_vault))
}

fn run(cli: Cli) -> Result<(), PipelineError> {
    let json_mode = cli.json;
    let command = cli.command.unwrap_or(Command::Ui {
        no_open: false,
        port: 4317,
    });
    match command {
        Command::Init { dir } => {
            let name = dir
                .file_name()
                .and_then(|value| value.to_str())
                .filter(|value| !value.trim().is_empty())
                .unwrap_or("knowledge-vault")
                .to_owned();
            let service = VaultService::init(&dir, &name)?;
            if json_mode {
                print_json(&InitOutput {
                    initialized: true,
                    vault: service.vault().root().display().to_string(),
                    name: &name,
                    llm_adapter: service.provider_id(),
                })?;
            } else {
                println!(
                    "initialized vault at {} ({}) using {} adapter",
                    service.vault().root().display(),
                    name,
                    service.provider_id()
                );
            }
        }
        Command::Add { source, name } => {
            let service = open_service(cli.vault)?;
            let input = if source == "-" {
                let mut text = String::new();
                io::stdin().read_to_string(&mut text).map_err(|error| {
                    PipelineError::InvalidArgument(format!("stdin read failed: {error}"))
                })?;
                IngestInput::Text {
                    name: name.unwrap_or_else(|| "stdin.txt".to_owned()),
                    text,
                }
            } else if source.starts_with("http://") || source.starts_with("https://") {
                IngestInput::Url(source)
            } else {
                IngestInput::File(PathBuf::from(source))
            };
            let record = service.vault_ingest(&input)?;
            let queued = service.is_pending(&record.id)?;
            if json_mode {
                print_json(&IngestOutput {
                    source: &record,
                    queued,
                })?;
            } else {
                println!(
                    "ingested {} ({}) bytes={} extracted={} {}",
                    record.id,
                    record.original_name,
                    record.byte_len,
                    record.extracted_len,
                    if queued { "queued" } else { "not queued" }
                );
            }
        }
        Command::Compile => {
            let service = open_service(cli.vault)?;
            let result = service.vault_compile()?;
            if json_mode {
                print_json(&result)?;
            } else {
                if result.batches.is_empty() {
                    println!("compile queue is empty");
                }
                for batch in &result.batches {
                    match batch.status {
                        cairn_core::pipeline::BatchStatus::Committed => {
                            println!(
                                "batch {}: {} source(s) compiled, commit {}",
                                batch.batch_index,
                                batch.source_ids.len(),
                                batch.commit.as_deref().unwrap_or("-")
                            );
                        }
                        cairn_core::pipeline::BatchStatus::RateLimited => {
                            println!(
                                "batch {}: rate limited ({})",
                                batch.batch_index,
                                batch.error.as_deref().unwrap_or("no detail")
                            );
                        }
                        cairn_core::pipeline::BatchStatus::Failed => {
                            println!(
                                "batch {}: failed ({})",
                                batch.batch_index,
                                batch.error.as_deref().unwrap_or("no detail")
                            );
                        }
                    }
                }
                println!(
                    "compiled {} source(s), {} still pending",
                    result.compiled_sources.len(),
                    result.remaining_pending
                );
            }
        }
        Command::Search { query, limit } => {
            let service = open_service(cli.vault)?;
            let hits = service.vault_search(&query, limit)?;
            if json_mode {
                print_json(&SearchOutput {
                    query: &query,
                    hits: &hits,
                })?;
            } else if hits.is_empty() {
                println!("no matches for {query:?}");
            } else {
                for hit in &hits {
                    println!(
                        "{:.4} {} {} - {}",
                        hit.score, hit.node_id, hit.title, hit.summary
                    );
                }
            }
        }
        Command::Ask { question, vaults } => {
            let result = if vaults.is_empty() {
                open_service(cli.vault)?.vault_ask(&question)?
            } else {
                let registry = Registry::load_default()
                    .map_err(|error| PipelineError::InvalidArgument(error.to_string()))?;
                cairn_core::pipeline::vault_ask_registry(&question, &registry, &vaults)?
            };
            print_ask_result(&result, json_mode)?;
        }
        Command::Map { topic } => {
            let service = open_service(cli.vault)?;
            let view = service.vault_map(topic.as_deref())?;
            if json_mode {
                print_json(&view)?;
            } else if let Some(content) = &view.topic_content {
                print!("{content}");
            } else {
                print!("{}", view.root);
            }
        }
        Command::Source { id, anchor } => {
            let service = open_service(cli.vault)?;
            let slice = service.vault_source_slice(&id, &anchor)?;
            if json_mode {
                print_json(&slice)?;
            } else {
                println!("{}", slice.excerpt);
                println!(
                    "\nsource={} anchor={} hash={} citation_match={:?}",
                    slice.source_id, slice.anchor, slice.excerpt_hash, slice.matches_citations
                );
            }
        }
        Command::Conflicts(args) => {
            let service = open_service(cli.vault)?;
            match args.action {
                None | Some(ConflictsAction::List) => {
                    let report = service.vault_conflicts()?;
                    if json_mode {
                        print_json(&report)?;
                    } else if report.total == 0 {
                        println!("no conflicts");
                    } else {
                        println!("open: {}", report.open.len());
                        for view in &report.open {
                            println!(
                                "  {} topic={} A={} B={} reason={}",
                                view.conflict.id,
                                view.conflict.topic,
                                view.conflict.claim_a,
                                view.conflict.claim_b,
                                view.conflict.reason
                            );
                        }
                        println!("resolved: {}", report.resolved.len());
                        for view in &report.resolved {
                            let choice = view
                                .resolution
                                .as_ref()
                                .map(|resolution| format!("{:?}", resolution.choice))
                                .unwrap_or_else(|| "resolved".to_owned());
                            println!(
                                "  {} topic={} ({choice})",
                                view.conflict.id, view.conflict.topic
                            );
                        }
                    }
                }
                Some(ConflictsAction::Resolve {
                    id,
                    choice,
                    condition,
                }) => {
                    let result =
                        service.resolve_conflict_with_condition(&id, choice.into(), condition)?;
                    if json_mode {
                        print_json(&result)?;
                    } else {
                        println!(
                            "resolved conflict {} via {:?}",
                            result.conflict.conflict.id,
                            result.conflict.resolution.as_ref().map(|r| r.choice)
                        );
                        println!("commit: {}", result.commit.as_deref().unwrap_or("-"));
                    }
                }
            }
        }
        Command::Lint => {
            let service = open_service(cli.vault)?;
            let report = service.vault_lint()?;
            if json_mode {
                print_json(&report)?;
            } else {
                print_status_summary(&report.status);
                if report.issues.is_empty() {
                    println!("lint: ok");
                } else {
                    println!("lint: {} issue(s)", report.issues.len());
                    for issue in &report.issues {
                        println!("- {issue}");
                    }
                }
            }
        }
        Command::Status => {
            let service = open_service(cli.vault)?;
            let report = service.vault_status()?;
            if json_mode {
                print_json(&report)?;
            } else {
                print_status_summary(&report);
            }
        }
        Command::Sync => {
            let service = open_service(cli.vault)?;
            let report = service.vault_sync()?;
            if json_mode {
                print_json(&report)?;
            } else {
                println!(
                    "sync {:?}: remote={} branch={} pushed={} clean={}",
                    report.outcome,
                    report.remote,
                    report.branch,
                    report.pushed,
                    report.worktree_clean
                );
            }
        }
        Command::Ui { no_open, port } => {
            let root = vault_path(cli.vault);
            let service = server::open_or_init_service(&root)?;
            let runtime = tokio::runtime::Builder::new_multi_thread()
                .enable_all()
                .build()
                .map_err(|error| {
                    PipelineError::InvalidArgument(format!(
                        "failed to start async runtime: {error}"
                    ))
                })?;
            runtime
                .block_on(server::serve(service, port, !no_open))
                .map_err(PipelineError::InvalidArgument)?;
        }
        Command::Mcp { read_only } => {
            mcp::run(cli.vault, read_only)?;
        }
        Command::Agent(args) => match args.action {
            AgentAction::Watch {
                dir,
                interval_ms,
                debounce_ms,
                backoff_base_ms,
                backoff_max_ms,
            } => {
                let service = open_service(cli.vault)?;
                let root = service.vault().root().to_path_buf();
                let watch_dir = dir.clone().unwrap_or_else(|| root.join("inbox"));
                let cancel = cairn_core::llm::CancelFlag::default();
                install_sigint_handler(cancel.clone())?;
                let options = cairn_core::agent::WatchOptions {
                    watch_dir: dir,
                    interval_ms,
                    debounce_ms,
                    backoff_base_ms,
                    backoff_max_ms,
                    ..cairn_core::agent::WatchOptions::default()
                };
                if !json_mode {
                    eprintln!(
                        "watching {} with interval={}ms debounce={}ms (Ctrl-C to stop)",
                        watch_dir.display(),
                        interval_ms,
                        debounce_ms
                    );
                }
                let report = cairn_core::agent::run_agent(&service, &options, cancel)
                    .map_err(|error| PipelineError::InvalidArgument(error.to_string()))?;
                if json_mode {
                    print_json(&report)?;
                } else {
                    println!(
                        "agent stopped: ingested={} batches={} commits={} rate_limit_retries={} health_checks={} maps_rebuilt={} stale_nodes={}",
                        report.sources_ingested,
                        report.batches_compiled,
                        report.commits,
                        report.rate_limit_retries,
                        report.health_checks,
                        report.maps_rebuilt,
                        report.stale_nodes
                    );
                }
            }
        },
        Command::Vaults(args) => {
            let registry_path = Registry::default_path();
            let mut registry = Registry::load(&registry_path)
                .map_err(|error| PipelineError::InvalidArgument(error.to_string()))?;
            match args.action {
                VaultsAction::List => {
                    if json_mode {
                        print_json(&registry)?;
                    } else if registry.is_empty() {
                        println!("no vaults registered ({})", registry_path.display());
                    } else {
                        for entry in registry.list() {
                            println!(
                                "{} {} {} {}",
                                entry.id,
                                entry.name,
                                if entry.is_writable() {
                                    "read-write"
                                } else {
                                    "read-only"
                                },
                                entry.path.display()
                            );
                        }
                    }
                }
                VaultsAction::Register {
                    path: vault_dir,
                    id,
                    name,
                    read_only,
                } => {
                    let id = id.unwrap_or_else(|| derive_vault_id(&vault_dir));
                    let permission = if read_only {
                        VaultPermission::ReadOnly
                    } else {
                        VaultPermission::ReadWrite
                    };
                    let entry = VaultEntry::new(
                        id.clone(),
                        name.unwrap_or_else(|| id.clone()),
                        vault_dir,
                        permission,
                    );
                    registry
                        .register(entry.clone())
                        .map_err(|error| PipelineError::InvalidArgument(error.to_string()))?;
                    registry
                        .save(&registry_path)
                        .map_err(|error| PipelineError::InvalidArgument(error.to_string()))?;
                    if json_mode {
                        print_json(&entry)?;
                    } else {
                        println!(
                            "registered vault {} at {} ({})",
                            entry.id,
                            entry.path.display(),
                            if entry.is_writable() {
                                "read-write"
                            } else {
                                "read-only"
                            }
                        );
                    }
                }
                VaultsAction::Remove { selector } => {
                    let removed = registry
                        .remove(&selector)
                        .map_err(|error| PipelineError::InvalidArgument(error.to_string()))?;
                    registry
                        .save(&registry_path)
                        .map_err(|error| PipelineError::InvalidArgument(error.to_string()))?;
                    if json_mode {
                        print_json(&removed)?;
                    } else {
                        println!("removed vault {} at {}", removed.id, removed.path.display());
                    }
                }
            }
        }
    }
    Ok(())
}

fn print_ask_result(
    result: &cairn_core::pipeline::AskResult,
    json_mode: bool,
) -> Result<(), PipelineError> {
    if json_mode {
        print_json(result)?;
    } else {
        println!("{}", result.answer_markdown);
        if !result.citations.is_empty() {
            println!("\nCitations:");
            for citation in &result.citations {
                println!(
                    "- [{}] {} ({})",
                    citation.vault_id, citation.node_id, citation.title
                );
            }
        }
        if !result.gaps.is_empty() {
            println!("\nGaps:");
            for gap in &result.gaps {
                println!("- {gap}");
            }
        }
        if let Some(error) = &result.error {
            println!("\nError: {error}");
        }
        println!(
            "\nTrace: queries={:?} read_nodes={} used_nodes={}",
            result.trace.search_queries,
            result.trace.read_nodes.len(),
            result.trace.used_nodes.len()
        );
    }
    Ok(())
}

fn install_sigint_handler(cancel: cairn_core::llm::CancelFlag) -> Result<(), PipelineError> {
    use std::sync::mpsc;
    let (ready_tx, ready_rx) = mpsc::channel();
    std::thread::spawn(move || {
        let Ok(runtime) = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
        else {
            let _ = ready_tx.send(false);
            return;
        };
        runtime.block_on(async move {
            #[cfg(unix)]
            {
                use tokio::signal::unix::{SignalKind, signal};
                match signal(SignalKind::interrupt()) {
                    Ok(mut stream) => {
                        let _ = ready_tx.send(true);
                        if stream.recv().await.is_some() {
                            cancel.store(true, Ordering::Relaxed);
                        }
                    }
                    Err(_) => {
                        let _ = ready_tx.send(false);
                    }
                }
            }
            #[cfg(not(unix))]
            {
                let _ = ready_tx.send(true);
                if tokio::signal::ctrl_c().await.is_ok() {
                    cancel.store(true, Ordering::Relaxed);
                }
            }
        });
    });
    match ready_rx.recv_timeout(Duration::from_secs(2)) {
        Ok(true) => Ok(()),
        Ok(false) | Err(_) => Err(PipelineError::InvalidArgument(
            "failed to install SIGINT handler".to_owned(),
        )),
    }
}

fn derive_vault_id(path: &std::path::Path) -> String {
    let raw = path
        .file_name()
        .and_then(|value| value.to_str())
        .filter(|value| !value.trim().is_empty())
        .unwrap_or("vault");
    let mut id = String::new();
    for ch in raw.chars() {
        if ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_' | '.') {
            id.push(ch);
        } else if !id.ends_with('-') {
            id.push('-');
        }
    }
    let id = id.trim_matches('-');
    if id.is_empty() {
        "vault".to_owned()
    } else {
        id.to_owned()
    }
}

fn print_status_summary(status: &cairn_core::pipeline::StatusReport) {
    println!("vault: {} ({})", status.vault, status.name);
    println!(
        "nodes: {} total ({} active, {} conflicting, {} superseded, {} archived)",
        status.node_count,
        status.active_nodes,
        status.conflicting_nodes,
        status.superseded_nodes,
        status.archived_nodes
    );
    println!(
        "conflicts: {} open, {} resolved",
        status.open_conflicts, status.resolved_conflicts
    );
    println!("pending queue: {}", status.pending_queue);
    println!("stale nodes: {}", status.stale_nodes.len());
    for stale in &status.stale_nodes {
        println!(
            "  {} expired {} - {}",
            stale.node_id, stale.valid_until, stale.title
        );
    }
    println!(
        "git: repo={} branch={} dirty={} head={}",
        status.git.is_repo,
        status.git.branch.as_deref().unwrap_or("-"),
        status.git.dirty,
        status.git.head.as_deref().unwrap_or("-")
    );
    println!("llm: {} model={}", status.llm_adapter, status.llm_model);
}

fn print_json<T: Serialize>(value: &T) -> Result<(), PipelineError> {
    let text = serde_json::to_string_pretty(value)?;
    println!("{text}");
    Ok(())
}
