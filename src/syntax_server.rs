//! Fork server for `ansible-playbook --syntax-check` (see
//! `data/syntax_server.py`).
//!
//! Starting `ansible-playbook` costs most of a second, nearly all of it the
//! import of ansible-core. The server imports it once and forks a child per
//! playbook. Requests are only answered when the server is ready; callers
//! fall back to a normal process otherwise, so a slow start never delays
//! a check.

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{channel, Sender};
use std::sync::{Arc, Mutex};

use crate::ansible::CommandOutput;

const SERVER_SOURCE: &str = include_str!("../data/syntax_server.py");

struct Inner {
    ready: AtomicBool,
    dead: AtomicBool,
    pending: Mutex<HashMap<u64, Sender<i32>>>,
}

pub struct SyntaxServer {
    inner: Arc<Inner>,
    child: Mutex<Child>,
    stdin: Mutex<ChildStdin>,
    next: AtomicU64,
    dir: PathBuf,
    prog: String,
    base_env: HashMap<String, String>,
    cwd: PathBuf,
}

/// The `ansible-playbook` script and the Python interpreter named in it.
/// `None` unless it is the usual entry point script.
fn find_entry(environ: &HashMap<String, String>) -> Option<(String, String)> {
    let path_var = environ.get("PATH").cloned().unwrap_or_default();
    for dir in path_var.split(':').filter(|d| !d.is_empty()) {
        let cand = Path::new(dir).join("ansible-playbook");
        if !cand.is_file() {
            continue;
        }
        let text = std::fs::read_to_string(&cand).ok()?;
        if !text.contains("from ansible.cli.playbook import main") {
            return None;
        }
        let first = text.lines().next()?;
        let rest = first.strip_prefix("#!")?;
        let mut parts = rest.split_whitespace();
        let prog = parts.next()?;
        let python = if prog.ends_with("/env") {
            parts.next()?.to_string()
        } else {
            prog.to_string()
        };
        if parts.next().is_some() {
            return None;
        }
        return Some((cand.to_string_lossy().into_owned(), python));
    }
    None
}

impl SyntaxServer {
    /// Start the server. `environ` is the environment the syntax checks
    /// would get; `extra` are the variables added by every check.
    pub fn start(
        environ: &HashMap<String, String>,
        extra: &[(&str, &str)],
    ) -> Option<SyntaxServer> {
        let (prog, python) = find_entry(environ)?;
        let cwd = std::env::current_dir().ok()?;
        let dir = std::env::temp_dir().join(format!("ansible-lint-sc-{}", std::process::id()));
        std::fs::create_dir_all(&dir).ok()?;
        let mut cmd = Command::new(python);
        cmd.arg("-c").arg(SERVER_SOURCE);
        cmd.env_clear();
        cmd.envs(environ);
        for (k, v) in extra {
            cmd.env(k, v);
        }
        cmd.stdin(Stdio::piped());
        cmd.stdout(Stdio::piped());
        cmd.stderr(Stdio::null());
        let mut child = cmd.spawn().ok()?;
        let stdin = child.stdin.take()?;
        let stdout = child.stdout.take()?;
        let inner = Arc::new(Inner {
            ready: AtomicBool::new(false),
            dead: AtomicBool::new(false),
            pending: Mutex::new(HashMap::new()),
        });
        let reader_inner = inner.clone();
        std::thread::spawn(move || {
            for line in BufReader::new(stdout).lines() {
                let Ok(line) = line else { break };
                if line == "ready" {
                    reader_inner.ready.store(true, Ordering::SeqCst);
                    continue;
                }
                let mut it = line.split_whitespace();
                let (Some(id), Some(rc)) = (it.next(), it.next()) else {
                    continue;
                };
                if let (Ok(id), Ok(rc)) = (id.parse::<u64>(), rc.parse::<i32>()) {
                    if let Some(tx) = reader_inner.pending.lock().unwrap().remove(&id) {
                        let _ = tx.send(rc);
                    }
                }
            }
            reader_inner.dead.store(true, Ordering::SeqCst);
            reader_inner.pending.lock().unwrap().clear();
        });
        Some(SyntaxServer {
            inner,
            child: Mutex::new(child),
            stdin: Mutex::new(stdin),
            next: AtomicU64::new(1),
            dir,
            prog,
            base_env: environ.clone(),
            cwd,
        })
    }

    /// Run `ansible-playbook ARGS`. `None` if the server cannot answer now
    /// (not ready yet, other environment or directory, or failed).
    pub fn run(&self, environ: &HashMap<String, String>, args: &[&str]) -> Option<CommandOutput> {
        if !self.inner.ready.load(Ordering::SeqCst) || self.inner.dead.load(Ordering::SeqCst) {
            return None;
        }
        let cwd = std::env::current_dir().ok()?;
        if cwd != self.cwd || *environ != self.base_env {
            return None;
        }
        let id = self.next.fetch_add(1, Ordering::SeqCst);
        let out = self.dir.join(format!("{id}.out"));
        let err = self.dir.join(format!("{id}.err"));
        let req = serde_json::json!({
            "id": id,
            "prog": self.prog,
            "argv": args,
            "cwd": cwd.to_string_lossy(),
            "out": out.to_string_lossy(),
            "err": err.to_string_lossy(),
        });
        let (tx, rx) = channel();
        self.inner.pending.lock().unwrap().insert(id, tx);
        {
            let mut line = serde_json::to_string(&req).ok()?;
            line.push('\n');
            let mut stdin = self.stdin.lock().unwrap();
            if stdin.write_all(line.as_bytes()).and_then(|_| stdin.flush()).is_err() {
                self.inner.pending.lock().unwrap().remove(&id);
                return None;
            }
        }
        let rc = rx.recv_timeout(std::time::Duration::from_secs(600)).ok()?;
        let stdout = std::fs::read(&out).ok()?;
        let stderr = std::fs::read(&err).ok()?;
        let _ = std::fs::remove_file(&out);
        let _ = std::fs::remove_file(&err);
        Some(CommandOutput {
            rc,
            stdout: String::from_utf8_lossy(&stdout).into_owned(),
            stderr: String::from_utf8_lossy(&stderr).into_owned(),
        })
    }
}

impl Drop for SyntaxServer {
    fn drop(&mut self) {
        if let Ok(mut c) = self.child.lock() {
            let _ = c.kill();
            let _ = c.wait();
        }
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}
