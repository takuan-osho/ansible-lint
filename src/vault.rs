//! Reading of Ansible Vault files (format 1.1 and 1.2, AES256).
//!
//! The original loads some files with a `DataLoader` that knows the vault
//! secrets of the Ansible configuration, or a dummy password when there
//! are none. This is a native implementation of the decryption, so that
//! no Ansible code is needed for it.

use sha2::{Digest, Sha256};
use std::path::Path;

/// The password that ansible-lint tries when no secret is configured.
pub const DEFAULT_VAULT_PASSWORD: &str = "x";

fn hmac_sha256(key: &[u8], data: &[u8]) -> [u8; 32] {
    let mut k = [0u8; 64];
    if key.len() > 64 {
        k[..32].copy_from_slice(&Sha256::digest(key));
    } else {
        k[..key.len()].copy_from_slice(key);
    }
    let mut inner = Sha256::new();
    inner.update(k.iter().map(|b| b ^ 0x36).collect::<Vec<u8>>());
    inner.update(data);
    let inner = inner.finalize();
    let mut outer = Sha256::new();
    outer.update(k.iter().map(|b| b ^ 0x5c).collect::<Vec<u8>>());
    outer.update(inner);
    outer.finalize().into()
}

fn pbkdf2_sha256(password: &[u8], salt: &[u8], iterations: u32, len: usize) -> Vec<u8> {
    let mut out = Vec::with_capacity(len);
    let mut block: u32 = 1;
    while out.len() < len {
        let mut msg = salt.to_vec();
        msg.extend_from_slice(&block.to_be_bytes());
        let mut u = hmac_sha256(password, &msg);
        let mut t = u;
        for _ in 1..iterations {
            u = hmac_sha256(password, &u);
            for (a, b) in t.iter_mut().zip(u.iter()) {
                *a ^= b;
            }
        }
        out.extend_from_slice(&t);
        block += 1;
    }
    out.truncate(len);
    out
}

fn sbox() -> [u8; 256] {
    let mut s = [0u8; 256];
    let (mut p, mut q) = (1u8, 1u8);
    loop {
        // multiply p by 3
        p = p ^ (p << 1) ^ (if p & 0x80 != 0 { 0x1B } else { 0 });
        // divide q by 3
        q ^= q << 1;
        q ^= q << 2;
        q ^= q << 4;
        if q & 0x80 != 0 {
            q ^= 0x09;
        }
        let x = q ^ q.rotate_left(1) ^ q.rotate_left(2) ^ q.rotate_left(3) ^ q.rotate_left(4);
        s[p as usize] = x ^ 0x63;
        if p == 1 {
            break;
        }
    }
    s[0] = 0x63;
    s
}

struct Aes256 {
    sbox: [u8; 256],
    round_keys: [[u8; 16]; 15],
}

fn xtime(b: u8) -> u8 {
    (b << 1) ^ (if b & 0x80 != 0 { 0x1B } else { 0 })
}

impl Aes256 {
    fn new(key: &[u8]) -> Aes256 {
        let sbox = sbox();
        let mut w = [[0u8; 4]; 60];
        for i in 0..8 {
            w[i].copy_from_slice(&key[4 * i..4 * i + 4]);
        }
        let mut rcon = 1u8;
        for i in 8..60 {
            let mut temp = w[i - 1];
            if i % 8 == 0 {
                temp.rotate_left(1);
                for b in temp.iter_mut() {
                    *b = sbox[*b as usize];
                }
                temp[0] ^= rcon;
                rcon = xtime(rcon);
            } else if i % 8 == 4 {
                for b in temp.iter_mut() {
                    *b = sbox[*b as usize];
                }
            }
            for j in 0..4 {
                w[i][j] = w[i - 8][j] ^ temp[j];
            }
        }
        let mut round_keys = [[0u8; 16]; 15];
        for (r, rk) in round_keys.iter_mut().enumerate() {
            for c in 0..4 {
                rk[4 * c..4 * c + 4].copy_from_slice(&w[4 * r + c]);
            }
        }
        Aes256 { sbox, round_keys }
    }

    fn encrypt_block(&self, block: &[u8; 16]) -> [u8; 16] {
        let mut s = *block;
        let add = |s: &mut [u8; 16], rk: &[u8; 16]| {
            for (a, b) in s.iter_mut().zip(rk.iter()) {
                *a ^= b;
            }
        };
        add(&mut s, &self.round_keys[0]);
        for round in 1..=14 {
            for b in s.iter_mut() {
                *b = self.sbox[*b as usize];
            }
            // shift rows (the state is stored by columns)
            let t = s;
            for c in 0..4 {
                for r in 0..4 {
                    s[4 * c + r] = t[4 * ((c + r) % 4) + r];
                }
            }
            if round != 14 {
                for c in 0..4 {
                    let col = [s[4 * c], s[4 * c + 1], s[4 * c + 2], s[4 * c + 3]];
                    let all = col[0] ^ col[1] ^ col[2] ^ col[3];
                    for r in 0..4 {
                        s[4 * c + r] = col[r] ^ all ^ xtime(col[r] ^ col[(r + 1) % 4]);
                    }
                }
            }
            add(&mut s, &self.round_keys[round]);
        }
        s
    }
}

fn unhex(text: &[u8]) -> Option<Vec<u8>> {
    let digits: Vec<u8> = text
        .iter()
        .copied()
        .filter(|b| !b.is_ascii_whitespace())
        .collect();
    if digits.len() % 2 != 0 {
        return None;
    }
    let val = |b: u8| (b as char).to_digit(16).map(|d| d as u8);
    digits
        .chunks(2)
        .map(|p| Some(val(p[0])? << 4 | val(p[1])?))
        .collect()
}

/// True if the text is a vault (`$ANSIBLE_VAULT;...` header).
pub fn is_encrypted(text: &str) -> bool {
    text.starts_with("$ANSIBLE_VAULT;")
}

/// Decrypt a vault text with one password.
pub fn decrypt(text: &str, password: &[u8]) -> Option<Vec<u8>> {
    let mut lines = text.lines();
    let header = lines.next()?;
    let parts: Vec<&str> = header.trim().split(';').collect();
    if parts.len() < 3 || parts[0] != "$ANSIBLE_VAULT" || parts[2] != "AES256" {
        return None;
    }
    let body: String = lines.collect::<Vec<_>>().join("");
    let payload = unhex(body.as_bytes())?;
    let mut fields = payload.splitn(3, |b| *b == b'\n');
    let salt = unhex(fields.next()?)?;
    let mac = unhex(fields.next()?)?;
    let ciphertext = unhex(fields.next()?)?;
    let derived = pbkdf2_sha256(password, &salt, 10000, 80);
    let (key1, rest) = derived.split_at(32);
    let (key2, iv) = rest.split_at(32);
    if hmac_sha256(key2, &ciphertext)[..] != mac[..] {
        return None;
    }
    let aes = Aes256::new(key1);
    let mut counter = [0u8; 16];
    counter.copy_from_slice(iv);
    let mut out = Vec::with_capacity(ciphertext.len());
    for chunk in ciphertext.chunks(16) {
        let ks = aes.encrypt_block(&counter);
        out.extend(chunk.iter().zip(ks.iter()).map(|(a, b)| a ^ b));
        for b in counter.iter_mut().rev() {
            *b = b.wrapping_add(1);
            if *b != 0 {
                break;
            }
        }
    }
    // PKCS7 padding
    let pad = *out.last()? as usize;
    if pad == 0 || pad > 16 || pad > out.len() {
        return None;
    }
    out.truncate(out.len() - pad);
    Some(out)
}

/// The secrets to try (`CLI.setup_vault_secrets` with the configuration of
/// Ansible): the password files of `vault_identity_list` and
/// `vault_password_file`. When there are none, or one of them cannot be
/// read (Ansible raises an error, which the original ignores), the dummy
/// password of ansible-lint is used.
fn secrets() -> Vec<Vec<u8>> {
    let environ: std::collections::HashMap<String, String> = std::env::vars().collect();
    let cfg_path = crate::ansible::find_ansible_cfg(&environ);
    let cfg = cfg_path
        .as_ref()
        .map(|p| crate::ansible::read_cfg_defaults(p))
        .unwrap_or_default();
    let cfg_dir = cfg_path
        .as_ref()
        .and_then(|p| p.parent().map(|d| d.to_path_buf()))
        .unwrap_or_default();
    // (value, base directory for relative paths)
    let pick = |env: &str, key: &str| -> Option<(String, std::path::PathBuf)> {
        if let Some(v) = environ.get(env).filter(|v| !v.is_empty()) {
            return Some((v.clone(), crate::pyutil::cwd()));
        }
        cfg.get(key)
            .filter(|v| !v.is_empty())
            .map(|v| (v.clone(), cfg_dir.clone()))
    };
    let resolve = |value: &str, base: &std::path::Path| -> std::path::PathBuf {
        let p = std::path::PathBuf::from(crate::pyutil::expandvars(&crate::pyutil::expanduser(value)));
        if p.is_absolute() {
            p
        } else {
            base.join(p)
        }
    };
    let mut files: Vec<std::path::PathBuf> = Vec::new();
    if let Some((list, base)) = pick("ANSIBLE_VAULT_IDENTITY_LIST", "vault_identity_list") {
        for item in list.split(',') {
            let item = item.trim();
            let path = item.rsplit_once('@').map(|(_, p)| p).unwrap_or(item);
            if !path.is_empty() && path != "prompt" && path != "prompt_ask_vault_pass" {
                files.push(resolve(path, &base));
            }
        }
    }
    if let Some((f, base)) = pick("ANSIBLE_VAULT_PASSWORD_FILE", "vault_password_file") {
        files.push(resolve(&f, &base));
    }
    let mut out = Vec::new();
    for path in files {
        match read_password_file(&path) {
            Some(p) => out.push(p),
            None => {
                out.clear();
                break;
            }
        }
    }
    if out.is_empty() {
        out.push(DEFAULT_VAULT_PASSWORD.as_bytes().to_vec());
    }
    out
}

/// A password file, or the output of a password script (executable file).
fn read_password_file(path: &Path) -> Option<Vec<u8>> {
    let meta = std::fs::metadata(path).ok()?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if meta.permissions().mode() & 0o111 != 0 {
            let out = std::process::Command::new(path).output().ok()?;
            if !out.status.success() {
                return None;
            }
            let text = String::from_utf8_lossy(&out.stdout);
            return Some(text.trim().as_bytes().to_vec());
        }
    }
    let _ = meta;
    let bytes = std::fs::read(path).ok()?;
    let text = String::from_utf8_lossy(&bytes);
    Some(text.trim().as_bytes().to_vec())
}

/// Read a file. A vault is decrypted; `Err` if no secret fits.
pub fn read_to_string(path: &Path) -> Result<String, String> {
    let text = std::fs::read_to_string(path).map_err(|e| e.to_string())?;
    if !is_encrypted(&text) {
        return Ok(text);
    }
    for s in secrets() {
        if let Some(plain) = decrypt(&text, &s) {
            return Ok(String::from_utf8_lossy(&plain).into_owned());
        }
    }
    Err(format!(
        "Decryption failed (no vault secrets were found that could decrypt) on {}",
        path.display()
    ))
}

/// Load a YAML file that is a vault. `Ok(None)` if the file is not a
/// vault (the caller then uses the data it already has).
pub fn load_yaml_file(path: &Path) -> Result<Option<crate::yaml::Node>, String> {
    let Ok(text) = std::fs::read_to_string(path) else {
        return Ok(None);
    };
    if !is_encrypted(&text) {
        return Ok(None);
    }
    let plain = read_to_string(path)?;
    let name: std::sync::Arc<str> = std::sync::Arc::from(path.to_string_lossy().as_ref());
    match crate::yaml::load(&plain, Some(name)) {
        Ok(Some(n)) => Ok(Some(n)),
        Ok(None) => Err("empty vault content".to_string()),
        Err(e) => Err(e.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn aes256_known_answer() {
        // FIPS-197 appendix C.3
        let key: Vec<u8> = (0u8..32).collect();
        let block: [u8; 16] = [
            0x00, 0x11, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77, 0x88, 0x99, 0xaa, 0xbb, 0xcc, 0xdd,
            0xee, 0xff,
        ];
        let out = Aes256::new(&key).encrypt_block(&block);
        assert_eq!(
            out,
            [
                0x8e, 0xa2, 0xb7, 0xca, 0x51, 0x67, 0x45, 0xbf, 0xea, 0xfc, 0x49, 0x90, 0x4b, 0x49,
                0x60, 0x89
            ]
        );
    }

    #[test]
    fn hmac_known_answer() {
        // RFC 4231 test case 2
        let mac = hmac_sha256(b"Jefe", b"what do ya want for nothing?");
        assert_eq!(mac[..4], [0x5b, 0xdc, 0xc1, 0x46]);
    }
}
