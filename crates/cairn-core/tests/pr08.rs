use cairn_core::registry::{Registry, RegistryError, VaultEntry, VaultPermission};
use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

static TEST_SEQUENCE: AtomicU64 = AtomicU64::new(0);

struct TestDir {
    path: PathBuf,
}

impl TestDir {
    fn new() -> Self {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("system time")
            .as_nanos();
        let sequence = TEST_SEQUENCE.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "cairn-core-pr08-{}-{nanos}-{sequence}",
            std::process::id()
        ));
        fs::create_dir_all(&path).expect("create temp dir");
        Self { path }
    }
}

impl Drop for TestDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

fn entry(id: &str, name: &str, path: PathBuf, permission: VaultPermission) -> VaultEntry {
    VaultEntry::new(id, name, path, permission)
}

#[test]
fn registry_round_trip_resolve_remove_and_atomic_save() {
    let temp = TestDir::new();
    let config_dir = temp.path.join("config");
    let registry_path = config_dir.join("registry.toml");
    let vault_a = temp.path.join("vault-a");
    let vault_b = temp.path.join("vault-b");
    fs::create_dir_all(&vault_a).expect("create vault a");
    fs::create_dir_all(&vault_b).expect("create vault b");

    let mut registry = Registry::load(&registry_path).expect("load missing registry");
    assert!(registry.is_empty());

    registry
        .register(entry(
            "personal",
            "Personal Vault",
            vault_a.clone(),
            VaultPermission::ReadWrite,
        ))
        .expect("register personal");
    registry
        .register(entry(
            "work",
            "Work Vault",
            vault_b.clone(),
            VaultPermission::ReadOnly,
        ))
        .expect("register work");
    assert_eq!(registry.len(), 2);

    let personal = registry.resolve("personal").expect("resolve by id");
    assert_eq!(personal.path, vault_a);
    assert!(personal.is_writable());
    assert!(!personal.read_only());

    let work = registry
        .resolve(vault_b.to_str().expect("utf8 vault path"))
        .expect("resolve by path");
    assert_eq!(work.id, "work");
    assert!(work.read_only());
    assert!(!work.is_writable());

    registry.save(&registry_path).expect("save registry");
    let saved = fs::read_to_string(&registry_path).expect("read saved registry");
    assert!(saved.contains("[[vaults]]"));
    assert!(saved.contains("id = \"personal\""));
    assert!(saved.contains("permission = \"read_only\""));
    assert!(saved.ends_with('\n'));
    let leftovers: Vec<String> = fs::read_dir(&config_dir)
        .expect("read config dir")
        .filter_map(|item| item.ok())
        .map(|item| item.file_name().to_string_lossy().into_owned())
        .filter(|name| name != "registry.toml")
        .collect();
    assert!(leftovers.is_empty(), "leftover temp files: {leftovers:?}");

    let reloaded = Registry::load(&registry_path).expect("reload registry");
    assert_eq!(reloaded.list(), registry.list());
    assert_eq!(
        reloaded.resolve("personal").expect("resolve reloaded").path,
        vault_a
    );

    registry
        .register(entry(
            "personal",
            "Personal Vault",
            vault_a.clone(),
            VaultPermission::ReadOnly,
        ))
        .expect("update existing entry");
    assert_eq!(registry.len(), 2);
    assert!(
        registry
            .resolve("personal")
            .expect("resolve updated")
            .read_only()
    );

    let duplicate_id = registry
        .register(entry(
            "personal",
            "Other",
            vault_b.clone(),
            VaultPermission::ReadWrite,
        ))
        .expect_err("duplicate id rejected");
    assert!(matches!(duplicate_id, RegistryError::DuplicateId { .. }));

    let duplicate_path = registry
        .register(entry(
            "other",
            "Other",
            vault_a.clone(),
            VaultPermission::ReadWrite,
        ))
        .expect_err("duplicate path rejected");
    assert!(matches!(
        duplicate_path,
        RegistryError::DuplicatePath { .. }
    ));

    let removed = registry
        .remove(vault_b.to_str().expect("utf8 vault path"))
        .expect("remove by path");
    assert_eq!(removed.id, "work");
    assert!(matches!(
        registry.resolve("work"),
        Err(RegistryError::NotFound(_))
    ));
    assert!(matches!(
        registry.remove("missing"),
        Err(RegistryError::NotFound(_))
    ));

    registry.save(&registry_path).expect("save updated");
    let reloaded = Registry::load(&registry_path).expect("reload updated");
    assert_eq!(reloaded.len(), 1);
    assert_eq!(reloaded.list()[0].id, "personal");
}

#[test]
fn registry_rejects_invalid_entries_and_malformed_files() {
    let temp = TestDir::new();
    let vault = temp.path.join("vault");
    let mut registry = Registry::default();

    let bad_id = registry
        .register(entry(
            "bad id",
            "Bad",
            vault.clone(),
            VaultPermission::ReadWrite,
        ))
        .expect_err("space in id rejected");
    assert!(matches!(bad_id, RegistryError::InvalidEntry(_)));

    let empty_id = registry
        .register(entry(
            "  ",
            "Empty",
            vault.clone(),
            VaultPermission::ReadWrite,
        ))
        .expect_err("empty id rejected");
    assert!(matches!(empty_id, RegistryError::InvalidEntry(_)));

    let empty_path = registry
        .register(entry(
            "ok",
            "Ok",
            PathBuf::new(),
            VaultPermission::ReadWrite,
        ))
        .expect_err("empty path rejected");
    assert!(matches!(empty_path, RegistryError::InvalidEntry(_)));

    registry
        .register(entry(
            "ok",
            "Input For Test",
            vault,
            VaultPermission::ReadWrite,
        ))
        .expect("valid entry");
    assert_eq!(
        registry.resolve("ok").expect("resolve").name,
        "Input For Test"
    );

    let malformed_path = temp.path.join("registry.toml");
    fs::write(&malformed_path, "[[vaults]\nid = \"broken\"\n").expect("write malformed");
    let error = Registry::load(&malformed_path).expect_err("malformed registry rejected");
    assert!(matches!(error, RegistryError::Parse { .. }));

    fs::write(&malformed_path, "vaults = []\n").expect("write empty registry");
    let empty = Registry::load(&malformed_path).expect("empty vault list loads");
    assert!(empty.is_empty());
}
