//! Multi-vault registry stored at `~/.config/cairn/registry.toml`.
//!
//! The registry maps stable vault ids to local or external Git vault paths and
//! records whether each vault is writable. `CAIRN_CONFIG_DIR` overrides the config
//! directory for tests and isolated installations.

use crate::vault::{VaultError, atomic_write};
use serde::{Deserialize, Serialize};
use std::env;
use std::fmt;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

pub const CONFIG_DIR_ENV: &str = "CAIRN_CONFIG_DIR";
pub const REGISTRY_FILE: &str = "registry.toml";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VaultPermission {
    ReadWrite,
    ReadOnly,
}

impl VaultPermission {
    pub fn is_writable(self) -> bool {
        matches!(self, Self::ReadWrite)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct VaultEntry {
    pub id: String,
    pub name: String,
    pub path: PathBuf,
    pub permission: VaultPermission,
}

impl VaultEntry {
    pub fn new(
        id: impl Into<String>,
        name: impl Into<String>,
        path: impl Into<PathBuf>,
        permission: VaultPermission,
    ) -> Self {
        Self {
            id: id.into(),
            name: name.into(),
            path: path.into(),
            permission,
        }
    }

    pub fn is_writable(&self) -> bool {
        self.permission.is_writable()
    }

    pub fn read_only(&self) -> bool {
        !self.is_writable()
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Registry {
    #[serde(default)]
    pub vaults: Vec<VaultEntry>,
}

#[derive(Debug)]
pub enum RegistryError {
    Io {
        path: PathBuf,
        message: String,
    },
    Parse {
        path: PathBuf,
        message: String,
    },
    InvalidEntry(String),
    DuplicateId {
        id: String,
        existing: PathBuf,
        requested: PathBuf,
    },
    DuplicatePath {
        path: PathBuf,
        existing_id: String,
    },
    NotFound(String),
}

impl fmt::Display for RegistryError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io { path, message } => {
                write!(f, "registry I/O error at {}: {message}", path.display())
            }
            Self::Parse { path, message } => {
                write!(f, "invalid registry at {}: {message}", path.display())
            }
            Self::InvalidEntry(message) => write!(f, "invalid vault entry: {message}"),
            Self::DuplicateId {
                id,
                existing,
                requested,
            } => write!(
                f,
                "vault id {id:?} already points to {} (refusing {})",
                existing.display(),
                requested.display()
            ),
            Self::DuplicatePath { path, existing_id } => write!(
                f,
                "vault path {} is already registered as {existing_id:?}",
                path.display()
            ),
            Self::NotFound(selector) => write!(f, "vault not found in registry: {selector}"),
        }
    }
}

impl std::error::Error for RegistryError {}

impl Registry {
    /// Default registry path. `CAIRN_CONFIG_DIR` wins; on macOS an existing
    /// Application Support registry is kept for compatibility.
    pub fn default_path() -> PathBuf {
        if let Some(dir) = env::var_os(CONFIG_DIR_ENV) {
            return PathBuf::from(dir).join(REGISTRY_FILE);
        }
        if let Some(home) = env::var_os("HOME") {
            let home = PathBuf::from(home);
            if cfg!(target_os = "macos") {
                let mac_path = home
                    .join("Library")
                    .join("Application Support")
                    .join("Cairn")
                    .join(REGISTRY_FILE);
                if mac_path.is_file() {
                    return mac_path;
                }
            }
            return home.join(".config").join("cairn").join(REGISTRY_FILE);
        }
        PathBuf::from(".config").join("cairn").join(REGISTRY_FILE)
    }

    pub fn load_default() -> Result<Self, RegistryError> {
        Self::load(Self::default_path())
    }

    pub fn load(path: impl AsRef<Path>) -> Result<Self, RegistryError> {
        let path = path.as_ref();
        match fs::read_to_string(path) {
            Ok(text) => {
                if text.trim().is_empty() {
                    return Ok(Self::default());
                }
                toml::from_str(&text).map_err(|error| RegistryError::Parse {
                    path: path.to_path_buf(),
                    message: error.to_string(),
                })
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Self::default()),
            Err(error) => Err(RegistryError::Io {
                path: path.to_path_buf(),
                message: error.to_string(),
            }),
        }
    }

    /// True when `path` is registered with read-only permission.
    pub fn path_is_read_only(path: &Path) -> bool {
        let Ok(registry) = Self::load_default() else {
            return false;
        };
        registry
            .resolve(path.to_string_lossy().as_ref())
            .map(|entry| entry.read_only())
            .unwrap_or(false)
    }

    pub fn save_default(&self) -> Result<(), RegistryError> {
        self.save(Self::default_path())
    }

    pub fn save(&self, path: impl AsRef<Path>) -> Result<(), RegistryError> {
        let path = path.as_ref();
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).map_err(|error| RegistryError::Io {
                path: parent.to_path_buf(),
                message: error.to_string(),
            })?;
        }
        let mut text = toml::to_string_pretty(self).map_err(|error| RegistryError::Parse {
            path: path.to_path_buf(),
            message: error.to_string(),
        })?;
        if !text.ends_with('\n') {
            text.push('\n');
        }
        atomic_write(path, text.as_bytes()).map_err(|error| match error {
            VaultError::Io { path, source } => RegistryError::Io {
                path,
                message: source.to_string(),
            },
            other => RegistryError::Io {
                path: path.to_path_buf(),
                message: other.to_string(),
            },
        })
    }

    pub fn list(&self) -> &[VaultEntry] {
        &self.vaults
    }

    pub fn is_empty(&self) -> bool {
        self.vaults.is_empty()
    }

    pub fn len(&self) -> usize {
        self.vaults.len()
    }

    /// Register a vault. Re-registering the same id and path updates the entry;
    /// conflicting ids or paths are rejected instead of silently overwriting.
    pub fn register(&mut self, mut entry: VaultEntry) -> Result<(), RegistryError> {
        entry.id = entry.id.trim().to_owned();
        if entry.id.is_empty() {
            return Err(RegistryError::InvalidEntry(
                "vault id must not be empty".to_owned(),
            ));
        }
        if entry
            .id
            .chars()
            .any(|ch| !(ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_' | '.')))
        {
            return Err(RegistryError::InvalidEntry(format!(
                "vault id {:?} may only contain letters, digits, '-', '_', and '.'",
                entry.id
            )));
        }
        if entry.path.as_os_str().to_string_lossy().trim().is_empty() {
            return Err(RegistryError::InvalidEntry(
                "vault path must not be empty".to_owned(),
            ));
        }
        if entry.name.trim().is_empty() {
            entry.name = entry.id.clone();
        }

        if let Some(index) = self.vaults.iter().position(|item| item.id == entry.id) {
            if same_path(&self.vaults[index].path, &entry.path) {
                self.vaults[index] = entry;
                return Ok(());
            }
            return Err(RegistryError::DuplicateId {
                id: entry.id,
                existing: self.vaults[index].path.clone(),
                requested: entry.path,
            });
        }
        if let Some(existing) = self
            .vaults
            .iter()
            .find(|item| same_path(&item.path, &entry.path))
        {
            return Err(RegistryError::DuplicatePath {
                path: entry.path,
                existing_id: existing.id.clone(),
            });
        }
        self.vaults.push(entry);
        Ok(())
    }

    pub fn resolve(&self, selector: &str) -> Result<&VaultEntry, RegistryError> {
        let selector = selector.trim();
        if let Some(entry) = self.vaults.iter().find(|entry| entry.id == selector) {
            return Ok(entry);
        }
        let candidate = Path::new(selector);
        if let Some(entry) = self
            .vaults
            .iter()
            .find(|entry| same_path(&entry.path, candidate))
        {
            return Ok(entry);
        }
        Err(RegistryError::NotFound(selector.to_owned()))
    }

    pub fn remove(&mut self, selector: &str) -> Result<VaultEntry, RegistryError> {
        let selector = selector.trim();
        let index = if let Some(index) = self.vaults.iter().position(|entry| entry.id == selector) {
            index
        } else {
            let candidate = Path::new(selector);
            self.vaults
                .iter()
                .position(|entry| same_path(&entry.path, candidate))
                .ok_or_else(|| RegistryError::NotFound(selector.to_owned()))?
        };
        Ok(self.vaults.remove(index))
    }
}

fn same_path(left: &Path, right: &Path) -> bool {
    if left == right {
        return true;
    }
    match (left.canonicalize(), right.canonicalize()) {
        (Ok(left), Ok(right)) => left == right,
        _ => false,
    }
}
