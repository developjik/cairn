use std::process::ExitCode;

const VERSION: &str = env!("CARGO_PKG_VERSION");

fn main() -> ExitCode {
    let mut args = std::env::args().skip(1);
    match args.next().as_deref() {
        Some("--version" | "-V") => {
            println!("ks {VERSION}");
            ExitCode::SUCCESS
        }
        Some(other) => {
            eprintln!("알 수 없는 인자: {other}");
            eprintln!("사용법: ks --version");
            ExitCode::FAILURE
        }
        None => {
            eprintln!("사용법: ks --version");
            ExitCode::FAILURE
        }
    }
}
