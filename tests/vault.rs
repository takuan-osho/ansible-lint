//! Native Ansible Vault decryption (AES256, format 1.1).
//!
//! `tests/fixtures/vault/vault_encrypted.yml` is `examples/playbooks/vars/vault_encrypted.yml`
//! of ansible-lint. The original repository decrypts it with the password in
//! its `.vault_pass` (`secret123`), a test password that is public there.
//! No Ansible installation is needed.

use ansible_lint::vault;
use std::path::Path;

const PASSWORD: &[u8] = b"secret123";

fn fixture() -> std::path::PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/vault/vault_encrypted.yml")
}

#[test]
fn detects_vault_header() {
    let text = std::fs::read_to_string(fixture()).unwrap();
    assert!(vault::is_encrypted(&text));
    assert!(!vault::is_encrypted("---\nfoo: bar\n"));
}

#[test]
fn decrypts_with_the_test_password() {
    let text = std::fs::read_to_string(fixture()).unwrap();
    let plain = vault::decrypt(&text, PASSWORD).expect("decryption succeeds");
    let plain = String::from_utf8(plain).unwrap();
    assert!(plain.contains("my_secret"), "{plain}");
    assert!(plain.contains("test_value"), "{plain}");
}

#[test]
fn wrong_password_fails() {
    let text = std::fs::read_to_string(fixture()).unwrap();
    assert!(vault::decrypt(&text, b"x").is_none());
}
