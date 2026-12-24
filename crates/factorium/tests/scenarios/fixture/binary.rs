//! The built binary, run on a database and a home of its own.

use factorium_host::fork::Alone as _;
use std::path::{Path, PathBuf};
use std::process::Command;

use serde_json::Value;

pub struct Dir(pub PathBuf);

impl Dir {
    pub fn new() -> Dir {
        let d = std::env::temp_dir().join("factorium-binary").join(uuid::Uuid::now_v7().to_string());
        std::fs::create_dir_all(&d).unwrap();
        Dir(d)
    }
}

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

pub fn sh(dir: &Path, line: &str) {
    let ok = Command::new("sh")
        .args(["-c", line])
        .current_dir(dir)
        .env("GIT_AUTHOR_NAME", "t")
        .env("GIT_AUTHOR_EMAIL", "t@t")
        .env("GIT_COMMITTER_NAME", "t")
        .env("GIT_COMMITTER_EMAIL", "t@t")
        .status_alone()
        .unwrap();
    assert!(ok.success(), "{line}");
}

/// The programs through which the binary reaches the host's own service,
/// sessions and log, each a stub with the exit code beside it, so no test
/// stops, opens or reads the real ones (a test's `stop` once booted out the
/// host's daemon): each fails but `log`, a log with no memory guard kills,
/// so a red's tail is its command's whatever the host's log holds or
/// refuses.
const HOST_PROGRAMS: [(&str, u8); 6] =
    [("launchctl", 1), ("factorium-orca", 1), ("factorium-rex", 1), ("stablehand", 1), ("brew", 1), ("log", 0)];

/// The binary on `dir`'s database (`XDG_DATA_HOME`) and an empty `HOME` (a
/// fresh host), in no role, with [`HOST_PROGRAMS`] stubbed out, run in `dir`.
pub fn bin(dir: &Dir) -> Command {
    let stubs = dir.0.join("stubs");
    if !stubs.exists() {
        use std::os::unix::fs::PermissionsExt;
        std::fs::create_dir_all(&stubs).unwrap();
        for (p, code) in HOST_PROGRAMS {
            std::fs::write(stubs.join(p), format!("#!/bin/sh\nexit {code}\n")).unwrap();
            std::fs::set_permissions(stubs.join(p), std::fs::Permissions::from_mode(0o755)).unwrap();
        }
    }
    let path = format!("{}:{}", stubs.display(), std::env::var("PATH").unwrap_or_default());
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_factorium"));
    cmd.env("XDG_DATA_HOME", dir.0.join("data")).env_remove("FACTORIUM_DB").env("PATH", path);
    cmd.env("HOME", dir.0.join("home")).env_remove("FACTORIUM_WORKER").env_remove("FACTORIUM_WATCH");
    // Nor in an agent's conversation, whichever the tests themselves run in.
    for name in ["CODEX_THREAD_ID", "CLAUDE_CODE_SESSION_ID", "ANTIGRAVITY_CONVERSATION_ID"] {
        cmd.env_remove(name);
    }
    // In `dir`, beside a file `body` an issue's body is read from (`--body-file body`).
    std::fs::write(dir.0.join("body"), "body").unwrap();
    cmd.current_dir(&dir.0);
    cmd
}

/// Runs [`bin`] with `env` added; answers its exit success and its printed
/// JSON.
pub fn run_with(dir: &Dir, env: &[(&str, &str)], args: &[&str]) -> (bool, Value) {
    let mut cmd = bin(dir);
    cmd.args(args);
    for (k, v) in env {
        cmd.env(k, v);
    }
    let out = cmd.output_alone().unwrap();
    let text = String::from_utf8(out.stdout).unwrap();
    let json = serde_json::from_str(&text).unwrap_or_else(|e| panic!("not JSON ({e}): {text:?}"));
    (out.status.success(), json)
}

pub fn run(dir: &Dir, args: &[&str]) -> (bool, Value) {
    run_with(dir, &[], args)
}
