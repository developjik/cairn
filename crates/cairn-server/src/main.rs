use cairn_core::pipeline::VaultService;
use cairn_server::server::{open_or_init_service, serve};
use clap::Parser;
use std::path::PathBuf;
use std::process::ExitCode;

#[derive(Parser)]
#[command(
    name = "cairnd",
    version,
    about = "Cairn local UI server (loopback HTTP/SSE + embedded web UI)"
)]
struct Cli {
    /// Vault directory (defaults to CAIRN_VAULT or current directory)
    #[arg(long, global = true)]
    vault: Option<PathBuf>,
    /// Loopback port to bind (0 picks a free port)
    #[arg(long, default_value_t = 4317)]
    port: u16,
    /// Do not open the default browser automatically
    #[arg(long)]
    no_open: bool,
    /// Initialize the vault when missing, then exit
    #[arg(long)]
    init_only: bool,
    /// Fail when the vault is missing instead of initializing it
    #[arg(long)]
    no_init: bool,
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    let root = cli
        .vault
        .or_else(|| std::env::var_os("CAIRN_VAULT").map(PathBuf::from))
        .unwrap_or_else(|| PathBuf::from("."));
    let service = if cli.no_init {
        VaultService::open(&root)
    } else {
        open_or_init_service(&root)
    };
    let service = match service {
        Ok(service) => service,
        Err(error) => {
            eprintln!("error: {error}");
            return ExitCode::FAILURE;
        }
    };
    if cli.init_only {
        println!("initialized vault at {}", service.vault().root().display());
        return ExitCode::SUCCESS;
    }
    let runtime = match tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
    {
        Ok(runtime) => runtime,
        Err(error) => {
            eprintln!("error: failed to start async runtime: {error}");
            return ExitCode::FAILURE;
        }
    };
    match runtime.block_on(serve(service, cli.port, !cli.no_open)) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("error: {error}");
            ExitCode::FAILURE
        }
    }
}
