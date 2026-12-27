use std::path::PathBuf;
use std::process::Command;
use std::sync::OnceLock;

/// Build the sibling `cairnd` binary when a test selects only `cairn-cli`.
pub fn ensure_cairnd() {
    static READY: OnceLock<()> = OnceLock::new();
    READY.get_or_init(|| {
        let cairn = PathBuf::from(env!("CARGO_BIN_EXE_cairn"));
        let profile_dir = cairn.parent().expect("cairn binary parent").to_path_buf();
        let server = profile_dir.join(format!("cairnd{}", std::env::consts::EXE_SUFFIX));
        if server.is_file() {
            return;
        }
        let workspace = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../..")
            .join("Cargo.toml");
        let target_dir = profile_dir
            .parent()
            .expect("profile dir parent")
            .to_path_buf();
        let mut command = Command::new(
            std::env::var_os("CARGO").unwrap_or_else(|| std::ffi::OsString::from("cargo")),
        );
        command
            .arg("build")
            .arg("--manifest-path")
            .arg(&workspace)
            .args(["-p", "cairn-server", "--target-dir"])
            .arg(&target_dir);
        if profile_dir.file_name().and_then(|value| value.to_str()) == Some("release") {
            command.arg("--release");
        }
        let status = command.status().expect("build cairn-server for CLI tests");
        assert!(status.success(), "cairn-server build failed");
    });
}
