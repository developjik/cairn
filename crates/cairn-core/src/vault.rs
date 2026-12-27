use crate::domain::{
    ConflictId, ConflictRecord, KnowledgeNode, NodeId, NodeStatus, SourceId, SourceRecord,
    ValidationError, valid_ulid,
};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fmt;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};
use std::thread;

static TEMP_SEQUENCE: AtomicU64 = AtomicU64::new(0);

#[derive(Debug)]
pub enum VaultError {
    Io {
        path: PathBuf,
        source: io::Error,
    },
    Parse {
        path: PathBuf,
        format: &'static str,
        message: String,
    },
    InvalidFrontmatter {
        path: Option<PathBuf>,
        reason: String,
    },
    InvalidConfig(String),
    Domain(ValidationError),
    WorkerPanicked(&'static str),
}

impl fmt::Display for VaultError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io { path, source } => write!(f, "I/O error at {}: {source}", path.display()),
            Self::Parse {
                path,
                format,
                message,
            } => {
                write!(f, "invalid {format} at {}: {message}", path.display())
            }
            Self::InvalidFrontmatter { path, reason } => {
                if let Some(path) = path {
                    write!(
                        f,
                        "invalid node frontmatter at {}: {reason}",
                        path.display()
                    )
                } else {
                    write!(f, "invalid node frontmatter: {reason}")
                }
            }
            Self::InvalidConfig(reason) => write!(f, "invalid vault config: {reason}"),
            Self::Domain(error) => write!(f, "{error}"),
            Self::WorkerPanicked(worker) => write!(f, "{worker} worker thread panicked"),
        }
    }
}

impl std::error::Error for VaultError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io { source, .. } => Some(source),
            Self::Domain(source) => Some(source),
            _ => None,
        }
    }
}

impl From<ValidationError> for VaultError {
    fn from(value: ValidationError) -> Self {
        Self::Domain(value)
    }
}

fn io_error(path: &Path, source: io::Error) -> VaultError {
    VaultError::Io {
        path: path.to_path_buf(),
        source,
    }
}

pub fn atomic_write(path: &Path, bytes: &[u8]) -> Result<(), VaultError> {
    let parent = path.parent().ok_or_else(|| {
        VaultError::InvalidConfig(format!("path has no parent directory: {}", path.display()))
    })?;
    let pid = std::process::id();
    let (temp_path, mut temp_file) = loop {
        let sequence = TEMP_SEQUENCE.fetch_add(1, Ordering::Relaxed);
        let temp_path = parent.join(format!(".tmp-{pid}-{sequence}"));
        match OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temp_path)
        {
            Ok(file) => break (temp_path, file),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(io_error(&temp_path, error)),
        }
    };

    let write_result = temp_file
        .write_all(bytes)
        .and_then(|()| temp_file.sync_all());
    if let Err(error) = write_result {
        drop(temp_file);
        let _ = fs::remove_file(&temp_path);
        return Err(io_error(path, error));
    }
    drop(temp_file);

    if let Err(error) = fs::rename(&temp_path, path) {
        let _ = fs::remove_file(&temp_path);
        return Err(io_error(path, error));
    }
    Ok(())
}

pub fn atomic_write_batch(files: &[(PathBuf, Vec<u8>)]) -> Result<(), VaultError> {
    let mut changed_files = Vec::new();
    for (path, bytes) in files {
        match fs::read(path) {
            Ok(existing) if existing == *bytes => {}
            Ok(_) => changed_files.push((path.clone(), bytes.clone())),
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                changed_files.push((path.clone(), bytes.clone()));
            }
            Err(error) => return Err(io_error(path, error)),
        }
    }
    if changed_files.is_empty() {
        return Ok(());
    }
    if changed_files.len() == 1 {
        let (path, bytes) = &changed_files[0];
        return atomic_write(path, bytes);
    }
    let workers = thread::available_parallelism()
        .map(|count| count.get())
        .unwrap_or(1)
        .min(changed_files.len());
    if workers <= 1 {
        for (path, bytes) in &changed_files {
            atomic_write(path, bytes)?;
        }
        return Ok(());
    }
    let chunk_size = changed_files.len().div_ceil(workers);
    thread::scope(|scope| -> Result<(), VaultError> {
        let mut handles = Vec::new();
        for chunk in changed_files.chunks(chunk_size) {
            handles.push(scope.spawn(move || -> Result<(), VaultError> {
                for (path, bytes) in chunk {
                    atomic_write(path, bytes)?;
                }
                Ok(())
            }));
        }
        for handle in handles {
            match handle.join() {
                Ok(result) => result?,
                Err(_) => return Err(VaultError::WorkerPanicked("atomic write")),
            }
        }
        Ok(())
    })
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct VaultConfig {
    pub schema_version: u32,
    pub vault_id: String,
    pub name: String,
    pub default_language: String,
    pub budgets: Budgets,
    pub git: GitConfig,
    pub llm: LlmConfig,
    pub ingest: IngestConfig,
}

impl VaultConfig {
    pub fn new(name: &str) -> Self {
        Self {
            schema_version: 1,
            vault_id: ulid::Ulid::generate().to_string(),
            name: name.to_owned(),
            ..Self::default()
        }
    }

    pub fn validate(&self) -> Result<(), VaultError> {
        if self.schema_version != 1 {
            return Err(VaultError::InvalidConfig(format!(
                "unsupported schema_version {}",
                self.schema_version
            )));
        }
        if !valid_ulid(&self.vault_id) {
            return Err(VaultError::InvalidConfig(format!(
                "vault_id is not a valid ULID: {}",
                self.vault_id
            )));
        }
        if self.name.trim().is_empty() {
            return Err(VaultError::InvalidConfig("name is empty".to_owned()));
        }
        if self.budgets.root_map_max_tokens == 0 {
            return Err(VaultError::InvalidConfig(
                "root_map_max_tokens must be greater than zero".to_owned(),
            ));
        }
        if self.budgets.topic_map_max_tokens == 0 {
            return Err(VaultError::InvalidConfig(
                "topic_map_max_tokens must be greater than zero".to_owned(),
            ));
        }
        Ok(())
    }
}

impl Default for VaultConfig {
    fn default() -> Self {
        Self {
            schema_version: 1,
            vault_id: ulid::Ulid::nil().to_string(),
            name: "personal-kb".to_owned(),
            default_language: "ko".to_owned(),
            budgets: Budgets::default(),
            git: GitConfig::default(),
            llm: LlmConfig::default(),
            ingest: IngestConfig::default(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Budgets {
    pub root_map_max_tokens: usize,
    pub topic_map_max_tokens: usize,
    pub compile_context_max_nodes: usize,
    pub ask_max_read_nodes: usize,
}

impl Default for Budgets {
    fn default() -> Self {
        Self {
            root_map_max_tokens: 3000,
            topic_map_max_tokens: 2500,
            compile_context_max_nodes: 15,
            ask_max_read_nodes: 8,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct GitConfig {
    pub auto_commit: bool,
    pub remote: String,
    pub branch: String,
}

impl Default for GitConfig {
    fn default() -> Self {
        Self {
            auto_commit: true,
            remote: String::new(),
            branch: "main".to_owned(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct LlmConfig {
    pub primary_adapter: String,
    pub provider: String,
    pub model: String,
    pub fallback_adapter: String,
    /// `isolated` (default) uses a vault-local Pi profile; `user` uses the
    /// user's `~/.pi/agent` profile; any other value is an explicit path.
    pub pi_profile: String,
}

impl Default for LlmConfig {
    fn default() -> Self {
        Self {
            primary_adapter: "pi".to_owned(),
            provider: "openai-codex".to_owned(),
            model: String::new(),
            fallback_adapter: String::new(),
            pi_profile: "isolated".to_owned(),
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct IngestConfig {
    /// External executable that takes a raw document path as its only argument
    /// and prints UTF-8 Markdown to stdout. Example: `markitdown`.
    pub doc_converter: String,
}

pub struct Vault {
    root: PathBuf,
    config: VaultConfig,
}

/// Exclusive cross-process guard for vault mutations.
///
/// `cairn` CLI, `cairnd` UI server, and MCP processes share one vault on disk.
/// Holding this lock serializes writes (including compile, sync, conflict
/// resolution, and revert) across processes. Dropping it releases the OS lock.
#[derive(Debug)]
pub struct VaultLock {
    _file: File,
}

impl Vault {
    pub fn init(root: impl AsRef<Path>, name: &str) -> Result<Self, VaultError> {
        let root = root.as_ref().to_path_buf();
        for directory in [
            root.join("inbox"),
            root.join("sources"),
            root.join("nodes"),
            root.join("maps"),
            root.join("conflicts"),
            root.join(".cairn").join("runs"),
        ] {
            fs::create_dir_all(&directory).map_err(|error| io_error(&directory, error))?;
        }

        let config_path = root.join("vault.toml");
        let config = if config_path.exists() {
            read_config(&config_path)?
        } else {
            let config = VaultConfig::new(name);
            config.validate()?;
            let serialized =
                toml::to_string_pretty(&config).map_err(|error| VaultError::Parse {
                    path: config_path.clone(),
                    format: "TOML",
                    message: error.to_string(),
                })?;
            atomic_write(&config_path, serialized.as_bytes())?;
            config
        };
        ensure_gitignore(&root)?;
        Ok(Self { root, config })
    }

    pub fn open(root: impl AsRef<Path>) -> Result<Self, VaultError> {
        let root = root.as_ref().to_path_buf();
        let config = read_config(&root.join("vault.toml"))?;
        Ok(Self { root, config })
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn config(&self) -> &VaultConfig {
        &self.config
    }

    /// Acquire the vault-wide write lock, blocking until another process
    /// releases it.
    pub fn lock_writes(&self) -> Result<VaultLock, VaultError> {
        let directory = self.root.join(".cairn");
        fs::create_dir_all(&directory).map_err(|error| io_error(&directory, error))?;
        let path = directory.join("vault.lock");
        let file = OpenOptions::new()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(&path)
            .map_err(|error| io_error(&path, error))?;
        file.lock().map_err(|error| io_error(&path, error))?;
        Ok(VaultLock { _file: file })
    }

    pub fn nodes_dir(&self) -> PathBuf {
        self.root.join("nodes")
    }

    pub fn maps_dir(&self) -> PathBuf {
        self.root.join("maps")
    }

    pub fn conflicts_dir(&self) -> PathBuf {
        self.root.join("conflicts")
    }

    pub fn node_path(&self, id: &NodeId) -> PathBuf {
        self.nodes_dir().join(format!("{id}.md"))
    }

    pub fn conflict_path(&self, id: &ConflictId) -> PathBuf {
        self.conflicts_dir().join(format!("{id}.json"))
    }

    pub fn source_dir(&self, id: &SourceId) -> PathBuf {
        self.root.join("sources").join(id.as_str())
    }

    pub fn source_extracted_path(&self, id: &SourceId) -> PathBuf {
        self.source_dir(id).join("extracted.txt")
    }

    pub fn source_exists(&self, id: &SourceId) -> bool {
        self.source_extracted_path(id).is_file()
    }

    pub fn write_node(&self, node: &KnowledgeNode) -> Result<(), VaultError> {
        node.validate()?;
        let serialized = serialize_node_document(node)?;
        atomic_write(&self.node_path(&node.id), serialized.as_bytes())
    }

    pub fn read_node(&self, id: &NodeId) -> Result<KnowledgeNode, VaultError> {
        let path = self.node_path(id);
        let text = fs::read_to_string(&path).map_err(|error| io_error(&path, error))?;
        let node = parse_node_document(&text).map_err(|reason| VaultError::InvalidFrontmatter {
            path: Some(path.clone()),
            reason,
        })?;
        if node.id != *id {
            return Err(VaultError::InvalidFrontmatter {
                path: Some(path),
                reason: format!("frontmatter id {} does not match filename id {id}", node.id),
            });
        }
        Ok(node)
    }

    pub fn read_nodes(&self) -> Result<BTreeMap<NodeId, KnowledgeNode>, VaultError> {
        let directory = self.nodes_dir();
        let mut nodes = BTreeMap::new();
        if !directory.exists() {
            return Ok(nodes);
        }
        let mut paths = fs::read_dir(&directory)
            .map_err(|error| io_error(&directory, error))?
            .collect::<Result<Vec<_>, io::Error>>()
            .map_err(|error| io_error(&directory, error))?;
        paths.sort_by_key(|entry| entry.path());
        let mut items = Vec::new();
        for entry in paths {
            let path = entry.path();
            if path.extension().and_then(|value| value.to_str()) != Some("md") {
                continue;
            }
            let Some(stem) = path.file_stem().and_then(|value| value.to_str()) else {
                return Err(VaultError::InvalidFrontmatter {
                    path: Some(path),
                    reason: "filename is not valid UTF-8".to_owned(),
                });
            };
            let id = NodeId::parse(stem).map_err(|error| VaultError::InvalidFrontmatter {
                path: Some(path.clone()),
                reason: error.to_string(),
            })?;
            items.push(id);
        }
        if items.len() < 16 {
            for id in items {
                let node = self.read_node(&id)?;
                nodes.insert(id, node);
            }
            return Ok(nodes);
        }

        let workers = thread::available_parallelism()
            .map(|count| count.get())
            .unwrap_or(1)
            .min(items.len());
        let chunk_size = items.len().div_ceil(workers);
        let chunks = thread::scope(
            |scope| -> Result<Vec<Vec<(NodeId, KnowledgeNode)>>, VaultError> {
                let mut handles = Vec::new();
                for chunk in items.chunks(chunk_size) {
                    handles.push(scope.spawn(
                        move || -> Result<Vec<(NodeId, KnowledgeNode)>, VaultError> {
                            let mut local = Vec::new();
                            for id in chunk {
                                let node = self.read_node(id)?;
                                local.push((id.clone(), node));
                            }
                            Ok(local)
                        },
                    ));
                }
                let mut chunks = Vec::new();
                for handle in handles {
                    match handle.join() {
                        Ok(result) => chunks.push(result?),
                        Err(_) => return Err(VaultError::WorkerPanicked("node read")),
                    }
                }
                Ok(chunks)
            },
        )?;
        for chunk in chunks {
            for (id, node) in chunk {
                nodes.insert(id, node);
            }
        }
        Ok(nodes)
    }

    pub fn ingest_source(
        &self,
        original_name: &str,
        bytes: &[u8],
        ingested_at: u64,
    ) -> Result<SourceRecord, VaultError> {
        let id = SourceId::from_bytes(bytes);
        let directory = self.source_dir(&id);
        let meta_path = directory.join("meta.json");
        if meta_path.is_file() {
            return self.read_source_record(&id);
        }

        let extension = Path::new(original_name)
            .extension()
            .and_then(|value| value.to_str())
            .map(|value| value.to_ascii_lowercase())
            .filter(|value| {
                !value.is_empty() && value.bytes().all(|byte| byte.is_ascii_alphanumeric())
            })
            .unwrap_or_else(|| "txt".to_owned());
        let raw_path = directory.join(format!("raw.{extension}"));
        let is_binary_document =
            matches!(extension.as_str(), "pdf" | "doc" | "docx" | "pptx" | "xlsx");
        let extracted = if is_binary_document {
            let converter = self.config.ingest.doc_converter.trim();
            if converter.is_empty() {
                return Err(VaultError::Domain(ValidationError::InvalidSourceRecord(
                    format!(
                        "binary document .{extension} requires a converter; set [ingest].doc_converter in vault.toml (for example \"markitdown\")"
                    ),
                )));
            }
            fs::create_dir_all(&directory).map_err(|error| io_error(&directory, error))?;
            atomic_write(&raw_path, bytes)?;
            match convert_document(converter, &raw_path) {
                Ok(text) => text,
                Err(error) => {
                    let _ = fs::remove_dir_all(&directory);
                    return Err(error);
                }
            }
        } else {
            let text = std::str::from_utf8(bytes).map_err(|error| {
                VaultError::Domain(ValidationError::InvalidSourceRecord(format!(
                    "source bytes are not valid UTF-8: {error}"
                )))
            })?;
            let normalized = normalize_source_text(text);
            if matches!(extension.as_str(), "html" | "htm" | "xhtml") {
                extract_html_text(&normalized)
            } else {
                normalized
            }
        };
        let record = SourceRecord {
            id: id.clone(),
            original_name: original_name.to_owned(),
            extension,
            byte_len: bytes.len() as u64,
            extracted_len: extracted.len() as u64,
            ingested_at,
        };
        record.validate()?;

        fs::create_dir_all(&directory).map_err(|error| io_error(&directory, error))?;
        atomic_write(&raw_path, bytes)?;
        atomic_write(&directory.join("extracted.txt"), extracted.as_bytes())?;
        let meta = serde_json::to_string_pretty(&record).map_err(|error| VaultError::Parse {
            path: meta_path.clone(),
            format: "JSON",
            message: error.to_string(),
        })?;
        atomic_write(&meta_path, format!("{meta}\n").as_bytes())?;
        Ok(record)
    }

    pub fn ingest_file(
        &self,
        path: impl AsRef<Path>,
        ingested_at: u64,
    ) -> Result<SourceRecord, VaultError> {
        let path = path.as_ref();
        let bytes = fs::read(path).map_err(|error| io_error(path, error))?;
        let name = path
            .file_name()
            .and_then(|value| value.to_str())
            .ok_or_else(|| {
                VaultError::InvalidConfig(format!(
                    "source path has no UTF-8 filename: {}",
                    path.display()
                ))
            })?;
        self.ingest_source(name, &bytes, ingested_at)
    }

    pub fn read_source_record(&self, id: &SourceId) -> Result<SourceRecord, VaultError> {
        let path = self.source_dir(id).join("meta.json");
        let text = fs::read_to_string(&path).map_err(|error| io_error(&path, error))?;
        let record: SourceRecord =
            serde_json::from_str(&text).map_err(|error| VaultError::Parse {
                path: path.clone(),
                format: "JSON",
                message: error.to_string(),
            })?;
        record.validate()?;
        if record.id != *id {
            return Err(VaultError::Parse {
                path,
                format: "JSON",
                message: format!("source id {} does not match directory id {id}", record.id),
            });
        }
        Ok(record)
    }

    pub fn read_source_extracted(&self, id: &SourceId) -> Result<String, VaultError> {
        let path = self.source_extracted_path(id);
        fs::read_to_string(&path).map_err(|error| io_error(&path, error))
    }

    pub fn write_conflict(&self, record: &ConflictRecord) -> Result<(), VaultError> {
        record.validate()?;
        let path = self.conflict_path(&record.id);
        let serialized =
            serde_json::to_string_pretty(record).map_err(|error| VaultError::Parse {
                path: path.clone(),
                format: "JSON",
                message: error.to_string(),
            })?;
        atomic_write(&path, format!("{serialized}\n").as_bytes())
    }

    pub fn read_conflict(&self, id: &ConflictId) -> Result<ConflictRecord, VaultError> {
        let path = self.conflict_path(id);
        let text = fs::read_to_string(&path).map_err(|error| io_error(&path, error))?;
        let record: ConflictRecord =
            serde_json::from_str(&text).map_err(|error| VaultError::Parse {
                path: path.clone(),
                format: "JSON",
                message: error.to_string(),
            })?;
        record.validate()?;
        if record.id != *id {
            return Err(VaultError::Parse {
                path,
                format: "JSON",
                message: format!("conflict id {} does not match filename id {id}", record.id),
            });
        }
        Ok(record)
    }

    pub fn read_conflicts(&self) -> Result<BTreeMap<ConflictId, ConflictRecord>, VaultError> {
        let directory = self.conflicts_dir();
        let mut conflicts = BTreeMap::new();
        if !directory.exists() {
            return Ok(conflicts);
        }
        let mut paths = fs::read_dir(&directory)
            .map_err(|error| io_error(&directory, error))?
            .collect::<Result<Vec<_>, io::Error>>()
            .map_err(|error| io_error(&directory, error))?;
        paths.sort_by_key(|entry| entry.path());
        for entry in paths {
            let path = entry.path();
            if path.extension().and_then(|value| value.to_str()) != Some("json") {
                continue;
            }
            let Some(stem) = path.file_stem().and_then(|value| value.to_str()) else {
                return Err(VaultError::Parse {
                    path,
                    format: "JSON",
                    message: "filename is not valid UTF-8".to_owned(),
                });
            };
            let id = ConflictId::parse(stem).map_err(|error| VaultError::Parse {
                path: path.clone(),
                format: "JSON",
                message: error.to_string(),
            })?;
            let conflict = self.read_conflict(&id)?;
            conflicts.insert(id, conflict);
        }
        Ok(conflicts)
    }
}

fn read_config(path: &Path) -> Result<VaultConfig, VaultError> {
    let text = fs::read_to_string(path).map_err(|error| io_error(path, error))?;
    let config: VaultConfig = toml::from_str(&text).map_err(|error| VaultError::Parse {
        path: path.to_path_buf(),
        format: "TOML",
        message: error.to_string(),
    })?;
    config.validate()?;
    Ok(config)
}

fn ensure_gitignore(root: &Path) -> Result<(), VaultError> {
    let path = root.join(".gitignore");
    if !path.exists() {
        return atomic_write(&path, b".cairn/\n");
    }
    let text = fs::read_to_string(&path).map_err(|error| io_error(&path, error))?;
    if text.lines().any(|line| line.trim() == ".cairn/") {
        return Ok(());
    }
    let mut next = text;
    if !next.ends_with('\n') {
        next.push('\n');
    }
    next.push_str(".cairn/\n");
    atomic_write(&path, next.as_bytes())
}

fn normalize_source_text(text: &str) -> String {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    text.replace("\r\n", "\n").replace('\r', "\n")
}

const HTML_BLOCK_TAGS: &[&str] = &[
    "address",
    "article",
    "aside",
    "blockquote",
    "br",
    "dd",
    "div",
    "dl",
    "dt",
    "fieldset",
    "figcaption",
    "figure",
    "footer",
    "form",
    "h1",
    "h2",
    "h3",
    "h4",
    "h5",
    "h6",
    "header",
    "hr",
    "li",
    "main",
    "nav",
    "ol",
    "p",
    "pre",
    "section",
    "table",
    "tbody",
    "td",
    "tfoot",
    "th",
    "thead",
    "tr",
    "ul",
];

fn convert_document(converter: &str, raw_path: &Path) -> Result<String, VaultError> {
    let output = Command::new(converter)
        .arg(raw_path)
        .output()
        .map_err(|error| {
            VaultError::Domain(ValidationError::InvalidSourceRecord(format!(
                "failed to run document converter {converter}: {error}"
            )))
        })?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(VaultError::Domain(ValidationError::InvalidSourceRecord(
            format!(
                "document converter {converter} failed for {}: {}",
                raw_path.display(),
                stderr.trim()
            ),
        )));
    }
    let text = String::from_utf8(output.stdout).map_err(|error| {
        VaultError::Domain(ValidationError::InvalidSourceRecord(format!(
            "document converter {converter} returned non UTF-8 output: {error}"
        )))
    })?;
    if text.trim().is_empty() {
        return Err(VaultError::Domain(ValidationError::InvalidSourceRecord(
            format!(
                "document converter {converter} returned empty text for {}",
                raw_path.display()
            ),
        )));
    }
    Ok(normalize_source_text(&text))
}

fn extract_html_text(input: &str) -> String {
    let mut collected = String::new();
    let bytes = input.as_bytes();
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'<' {
            if input[index..].starts_with("<!--") {
                if let Some(end) = input[index + 4..].find("-->") {
                    index += 4 + end + 3;
                    continue;
                }
                break;
            }
            let Some(relative_end) = input[index..].find('>') else {
                collected.push_str(&input[index..]);
                break;
            };
            let tag = input[index + 1..index + relative_end].trim();
            let closing = tag.starts_with('/');
            let name = tag
                .trim_start_matches('/')
                .split(|ch: char| ch.is_whitespace() || ch == '/')
                .next()
                .unwrap_or("")
                .to_ascii_lowercase();
            if !closing && matches!(name.as_str(), "script" | "style") {
                let needle = format!("</{name}");
                let after_tag = index + relative_end + 1;
                if let Some(close_relative) = input[after_tag..].to_ascii_lowercase().find(&needle)
                {
                    let close_start = after_tag + close_relative;
                    if let Some(close_end) = input[close_start..].find('>') {
                        index = close_start + close_end + 1;
                        continue;
                    }
                }
                break;
            }
            if HTML_BLOCK_TAGS.contains(&name.as_str()) {
                collected.push('\n');
            }
            index += relative_end + 1;
            continue;
        }
        let next = input[index..]
            .find('<')
            .map(|offset| index + offset)
            .unwrap_or(bytes.len());
        collected.push_str(&input[index..next]);
        index = next;
    }
    normalize_html_whitespace(&decode_html_entities(&collected))
}

fn decode_html_entities(input: &str) -> String {
    let mut output = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(position) = rest.find('&') {
        output.push_str(&rest[..position]);
        let after = &rest[position + 1..];
        if let Some(semicolon) = after
            .find(';')
            .filter(|semicolon| *semicolon > 0 && *semicolon <= 16)
            && let Some(decoded) = decode_entity(&after[..semicolon])
        {
            output.push_str(&decoded);
            rest = &after[semicolon + 1..];
            continue;
        }
        output.push('&');
        rest = after;
    }
    output.push_str(rest);
    output
}

fn decode_entity(entity: &str) -> Option<String> {
    if let Some(number) = entity.strip_prefix('#') {
        let code = if let Some(hex) = number
            .strip_prefix('x')
            .or_else(|| number.strip_prefix('X'))
        {
            u32::from_str_radix(hex, 16).ok()?
        } else {
            number.parse::<u32>().ok()?
        };
        return char::from_u32(code).map(|ch| ch.to_string());
    }
    let ch = match entity {
        "amp" => '&',
        "lt" => '<',
        "gt" => '>',
        "quot" => '"',
        "apos" => '\'',
        "nbsp" => ' ',
        "mdash" => '\u{2014}',
        "ndash" => '\u{2013}',
        "hellip" => '\u{2026}',
        "lsquo" => '\u{2018}',
        "rsquo" => '\u{2019}',
        "ldquo" => '\u{201c}',
        "rdquo" => '\u{201d}',
        "middot" => '\u{00b7}',
        "copy" => '\u{00a9}',
        "reg" => '\u{00ae}',
        "times" => '\u{00d7}',
        "laquo" => '\u{00ab}',
        "raquo" => '\u{00bb}',
        "bull" => '\u{2022}',
        _ => return None,
    };
    Some(ch.to_string())
}

fn normalize_html_whitespace(text: &str) -> String {
    let mut lines = Vec::new();
    let mut previous_blank = false;
    for raw_line in text.lines() {
        let mut line = String::new();
        let mut pending_space = false;
        for ch in raw_line.chars() {
            if ch.is_whitespace() {
                pending_space = !line.is_empty();
            } else {
                if pending_space {
                    line.push(' ');
                    pending_space = false;
                }
                line.push(ch);
            }
        }
        if line.is_empty() {
            if lines.is_empty() || previous_blank {
                continue;
            }
            previous_blank = true;
            lines.push(line);
        } else {
            previous_blank = false;
            lines.push(line);
        }
    }
    lines.join("\n").trim().to_owned()
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct NodeFrontmatter {
    id: NodeId,
    kind: crate::domain::NodeKind,
    title: String,
    summary: String,
    status: String,
    #[serde(default)]
    superseded_by: Option<NodeId>,
    #[serde(default)]
    conflict_id: Option<ConflictId>,
    confidence: crate::domain::Confidence,
    #[serde(default)]
    valid_until: Option<String>,
    topics: Vec<crate::domain::TopicSlug>,
    #[serde(default)]
    entities: Vec<String>,
    citations: Vec<crate::domain::CitationAnchor>,
    #[serde(default)]
    links: Vec<crate::domain::Edge>,
    updated_at: u64,
}

impl NodeFrontmatter {
    fn from_node(node: &KnowledgeNode) -> Self {
        let (status, superseded_by, conflict_id) = match &node.status {
            NodeStatus::Active => ("active".to_owned(), None, None),
            NodeStatus::Superseded { by } => ("superseded".to_owned(), Some(by.clone()), None),
            NodeStatus::Conflicting { conflict_id } => {
                ("conflicting".to_owned(), None, Some(conflict_id.clone()))
            }
            NodeStatus::Archived => ("archived".to_owned(), None, None),
        };
        Self {
            id: node.id.clone(),
            kind: node.kind,
            title: node.title.clone(),
            summary: node.summary.clone(),
            status,
            superseded_by,
            conflict_id,
            confidence: node.confidence,
            valid_until: node.valid_until.clone(),
            topics: node.topics.clone(),
            entities: node.entities.clone(),
            citations: node.citations.clone(),
            links: node.links.clone(),
            updated_at: node.updated_at,
        }
    }

    fn into_node(self) -> Result<KnowledgeNode, String> {
        let status = match self.status.as_str() {
            "active" if self.superseded_by.is_none() && self.conflict_id.is_none() => {
                NodeStatus::Active
            }
            "superseded" if self.superseded_by.is_some() && self.conflict_id.is_none() => {
                NodeStatus::Superseded {
                    by: self.superseded_by.clone().expect("checked above"),
                }
            }
            "conflicting" if self.superseded_by.is_none() && self.conflict_id.is_some() => {
                NodeStatus::Conflicting {
                    conflict_id: self.conflict_id.clone().expect("checked above"),
                }
            }
            "archived" if self.superseded_by.is_none() && self.conflict_id.is_none() => {
                NodeStatus::Archived
            }
            other => {
                return Err(format!(
                    "status {other} is inconsistent with superseded_by and conflict_id"
                ));
            }
        };
        let node = KnowledgeNode {
            id: self.id,
            kind: self.kind,
            title: self.title,
            summary: self.summary,
            status,
            confidence: self.confidence,
            valid_until: self.valid_until,
            topics: self.topics,
            entities: self.entities,
            citations: self.citations,
            links: self.links,
            body: String::new(),
            updated_at: self.updated_at,
        };
        node.validate().map_err(|error| error.to_string())?;
        Ok(node)
    }
}

pub fn serialize_node_document(node: &KnowledgeNode) -> Result<String, VaultError> {
    node.validate()?;
    let frontmatter = NodeFrontmatter::from_node(node);
    let yaml = serde_yaml_ng::to_string(&frontmatter).map_err(|error| VaultError::Parse {
        path: PathBuf::from("<memory>"),
        format: "YAML",
        message: error.to_string(),
    })?;
    Ok(format!("---\n{}\n---\n\n{}", yaml.trim_end(), node.body))
}

pub fn parse_node_document(text: &str) -> Result<KnowledgeNode, String> {
    if !text.starts_with("---\n") {
        return Err("document does not start with a YAML frontmatter delimiter".to_owned());
    }
    let closing = text
        .find("\n---\n")
        .ok_or_else(|| "document has no closing frontmatter delimiter".to_owned())?;
    let yaml = &text[4..closing];
    let frontmatter: NodeFrontmatter =
        serde_yaml_ng::from_str(yaml).map_err(|error| error.to_string())?;
    let mut node = frontmatter.into_node()?;
    let body_start = closing + "\n---\n".len();
    let rest = &text[body_start..];
    node.body = rest.strip_prefix('\n').unwrap_or(rest).to_owned();
    Ok(node)
}
