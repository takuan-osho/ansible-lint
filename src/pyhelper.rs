//! The Python helper process (see `data/helper.py`).
//!
//! It serves the Ansible capabilities that are not native yet. One process
//! is started on first use and answers JSON requests, one per line.

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Write};
use std::path::Path;
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::Mutex;

const HELPER_SOURCE: &str = include_str!("../data/helper.py");

struct Process {
    child: Child,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
}

impl Drop for Process {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[derive(Default)]
struct State {
    process: Option<Process>,
    /// Directories whose adjacent plugin directories are searched.
    plugin_dirs: Vec<String>,
    /// How many of them the helper already knows.
    sent: usize,
    initialized: bool,
}

#[derive(Default)]
pub struct Handle {
    state: Mutex<State>,
}

/// Python interpreter that has ansible-core: the one named in the first
/// line of the `ansible` command.
pub(crate) fn find_python(environ: &HashMap<String, String>) -> String {
    let path_var = environ.get("PATH").cloned().unwrap_or_default();
    for dir in path_var.split(':').filter(|d| !d.is_empty()) {
        let cand = Path::new(dir).join("ansible");
        if !cand.is_file() {
            continue;
        }
        if let Ok(bytes) = std::fs::read(&cand) {
            let first = bytes.split(|b| *b == b'\n').next().unwrap_or(&[]);
            let line = String::from_utf8_lossy(first);
            if let Some(rest) = line.strip_prefix("#!") {
                let mut parts = rest.split_whitespace();
                if let Some(prog) = parts.next() {
                    if prog.ends_with("/env") {
                        if let Some(p) = parts.next() {
                            return p.to_string();
                        }
                    } else {
                        return prog.to_string();
                    }
                }
            }
        }
        break;
    }
    "python3".to_string()
}

fn roundtrip(p: &mut Process, req: &serde_json::Value) -> Result<serde_json::Value, String> {
    let mut line = serde_json::to_string(req).map_err(|e| e.to_string())?;
    line.push('\n');
    p.stdin
        .write_all(line.as_bytes())
        .and_then(|_| p.stdin.flush())
        .map_err(|e| format!("Ansible helper process failed: {e}"))?;
    let mut reply = String::new();
    let n = p
        .stdout
        .read_line(&mut reply)
        .map_err(|e| format!("Ansible helper process failed: {e}"))?;
    if n == 0 {
        return Err("Ansible helper process ended unexpectedly".to_string());
    }
    serde_json::from_str(&reply).map_err(|e| e.to_string())
}

impl Handle {
    pub fn add_plugin_dirs(&self, dirs: &[String]) {
        let mut st = self.state.lock().unwrap();
        for d in dirs {
            if !st.plugin_dirs.contains(d) {
                st.plugin_dirs.push(d.clone());
            }
        }
    }

    /// Send a request and return the reply. `Err` holds the message of an
    /// exception raised in the helper.
    pub fn request(
        &self,
        environ: &HashMap<String, String>,
        collections_paths: &[String],
        req: &serde_json::Value,
    ) -> Result<serde_json::Value, String> {
        let mut st = self.state.lock().unwrap();
        if st.process.is_none() {
            let mut cmd = Command::new(find_python(environ));
            cmd.arg("-c").arg(HELPER_SOURCE);
            cmd.env_clear();
            cmd.envs(environ);
            cmd.env("PYTHONWARNINGS", "ignore");
            cmd.stdin(Stdio::piped());
            cmd.stdout(Stdio::piped());
            cmd.stderr(if crate::output::log_enabled(crate::output::DEBUG) {
                Stdio::inherit()
            } else {
                Stdio::null()
            });
            let mut child = cmd
                .spawn()
                .map_err(|e| format!("Unable to start the Ansible helper process: {e}"))?;
            let stdin = child.stdin.take().ok_or("no stdin")?;
            let stdout = BufReader::new(child.stdout.take().ok_or("no stdout")?);
            st.process = Some(Process {
                child,
                stdin,
                stdout,
            });
            st.sent = 0;
            st.initialized = false;
        }
        // Tell the helper about new plugin directories.
        if !st.initialized || st.sent < st.plugin_dirs.len() {
            let new: Vec<String> = st.plugin_dirs[st.sent..].to_vec();
            let init = serde_json::json!({
                "op": "init",
                "collections_paths": collections_paths,
                "plugin_dirs": new,
                "collections_basedir": st.plugin_dirs.last(),
            });
            st.sent = st.plugin_dirs.len();
            st.initialized = true;
            let r = roundtrip(st.process.as_mut().unwrap(), &init)?;
            if let Some(e) = r.get("error").and_then(|e| e.as_str()) {
                return Err(e.to_string());
            }
        }
        let v = roundtrip(st.process.as_mut().unwrap(), req)?;
        if let Some(notes) = v.get("notes").and_then(|n| n.as_array()) {
            for n in notes {
                let (kind, text) = (n[0].as_str().unwrap_or(""), n[1].as_str().unwrap_or(""));
                match kind {
                    "deprecation" => crate::output::deprecation_block(text),
                    _ => crate::output::defer_warning(text),
                }
            }
        }
        if let Some(e) = v.get("error").and_then(|e| e.as_str()) {
            return Err(e.to_string());
        }
        Ok(v)
    }
}
