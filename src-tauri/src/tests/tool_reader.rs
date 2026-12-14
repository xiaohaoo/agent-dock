use crate::{
    config::{
        contract::{ManagedField, ToolContract},
        reader,
    },
    domain::{CapabilityState, ToolId},
};
use std::fs;
use uuid::Uuid;

fn codex_contract() -> ToolContract {
    ToolContract::parse(include_str!("../../contracts/tools/codex.toml")).unwrap()
}

#[test]
fn codex_reader_distinguishes_verified_direct_fields_from_unverified_capability() {
    let mut contract = codex_contract();
    assert_eq!(contract.verified_versions, ["0.162.1"]);
    assert_eq!(contract.capabilities.direct, CapabilityState::Verified);
    assert!(reader::has_writable_fields(&contract));
    contract.capabilities.direct = CapabilityState::Unverified;
    assert!(!reader::has_writable_fields(&contract));
}

#[test]
fn reader_marks_only_verified_non_secret_fields_as_publishable() {
    let mut contract = codex_contract();
    contract.capabilities.direct = CapabilityState::Verified;
    contract.managed_fields = vec![ManagedField {
        mode: "direct".into(),
        key_path: vec!["model".into()],
        value_type: "model".into(),
        secret_slot: String::new(),
    }];
    assert!(reader::has_writable_fields(&contract));
    contract.managed_fields[0].value_type = "secret".into();
    contract.managed_fields[0].secret_slot = "api-key".into();
    assert!(!reader::has_writable_fields(&contract));
}

#[test]
fn reader_snapshot_returns_only_declared_fields_and_rejects_oversized_file() {
    let root =
        std::env::temp_dir().join(format!("agent-dock-tool-reader-{id}", id = Uuid::new_v4()));
    fs::create_dir_all(&root).unwrap();
    let path = root.join("config.toml");
    let mut contract = codex_contract();
    contract.capabilities.direct = CapabilityState::Unverified;
    contract.managed_fields = vec![ManagedField {
        mode: "direct".into(),
        key_path: vec!["model".into()],
        value_type: "model".into(),
        secret_slot: String::new(),
    }];
    fs::write(&path, "model = \"gpt-test\"\nunknown = \"keep\"\n").unwrap();
    let view = reader::read_file(ToolId::Codex, &contract, &path).unwrap();
    assert_eq!(
        view.managed_value_list[0].value.as_deref(),
        Some("\"gpt-test\"")
    );
    assert_eq!(
        view.config_hash,
        crate::platform::filesystem::sha256_bytes(b"model = \"gpt-test\"\nunknown = \"keep\"\n")
    );
    assert!(view.read_only);
    fs::write(&path, vec![b'x'; 64 * 1024 * 1024 + 1]).unwrap();
    assert!(reader::read_file(ToolId::Codex, &contract, &path).is_err());
    fs::remove_dir_all(root).unwrap();
}

#[cfg(unix)]
#[test]
fn reader_rejects_symlink_without_following_external_file() {
    use std::os::unix::fs::symlink;
    let root = std::env::temp_dir().join(format!("agent-dock-tool-link-{id}", id = Uuid::new_v4()));
    fs::create_dir_all(&root).unwrap();
    let target = root.join("target.toml");
    let link = root.join("config.toml");
    fs::write(&target, "model = \"gpt-test\"\n").unwrap();
    symlink(&target, &link).unwrap();
    assert!(reader::read_file(ToolId::Codex, &codex_contract(), &link).is_err());
    fs::remove_dir_all(root).unwrap();
}
