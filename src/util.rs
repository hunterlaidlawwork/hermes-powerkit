use serde::{Deserialize, Serialize};
use std::env;
use std::fs;
use std::io::{self, BufRead, IsTerminal, Write};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Settings {
    #[serde(default = "default_install_root")]
    pub install_root: String,
    #[serde(default = "default_backup_root")]
    pub backup_root: String,
    #[serde(default)]
    pub research_library: String,
}

fn default_install_root() -> String {
    env!("CARGO_MANIFEST_DIR").to_string()
}

/// Login user name used to derive machine paths without hardcoding a person.
pub fn login_user() -> String {
    env::var("USER")
        .or_else(|_| env::var("LOGNAME"))
        .ok()
        .filter(|s| !s.trim().is_empty() && !s.contains('/'))
        .unwrap_or_else(|| "user".to_string())
}

/// Default backup drive root for a user name: `/media/<user>/Backup`.
pub fn backup_root_for_user(user: &str) -> PathBuf {
    PathBuf::from(format!("/media/{user}/Backup"))
}

/// Default backup drive root: `/media/<login-user>/Backup`.
pub fn backup_root() -> PathBuf {
    backup_root_for_user(&login_user())
}

fn default_backup_root() -> String {
    backup_root().to_string_lossy().to_string()
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            install_root: default_install_root(),
            backup_root: default_backup_root(),
            research_library: String::new(),
        }
    }
}

pub fn settings_path() -> PathBuf {
    home().join(".config/hermes-powerkit/settings.json")
}

pub fn load_settings() -> Settings {
    let p = settings_path();
    if let Ok(s) = fs::read_to_string(&p) {
        if let Ok(v) = serde_json::from_str::<Settings>(&s) {
            return v;
        }
    }
    Settings::default()
}

pub fn save_settings(s: &Settings) -> anyhow::Result<()> {
    let p = settings_path();
    if let Some(parent) = p.parent() {
        fs::create_dir_all(parent)?;
    }
    fs::write(&p, serde_json::to_string_pretty(s)?)?;
    Ok(())
}

pub fn home() -> PathBuf {
    env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."))
}

pub fn now_ts() -> String {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs().to_string())
        .unwrap_or_else(|_| "0".to_string())
}

/// Resolve the Hermes home. If HERMES_HOME points at a profile dir
/// (~/.hermes/profiles/`<name>`), return the root (~/.hermes).
pub fn hermes_home() -> PathBuf {
    if let Some(h) = env::var_os("HERMES_HOME") {
        let p = PathBuf::from(h);
        if p.parent()
            .and_then(|x| x.file_name())
            .map(|n| n == "profiles")
            .unwrap_or(false)
        {
            if let Some(root) = p.parent().and_then(|x| x.parent()) {
                return root.to_path_buf();
            }
        }
        return p;
    }
    home().join(".hermes")
}

pub fn which(prog: &str) -> Option<PathBuf> {
    if prog.contains('/') || prog.contains('\\') {
        let p = PathBuf::from(prog);
        if p.exists() {
            return Some(p);
        }
        #[cfg(windows)]
        if let Some(pe) = win_exe_variant(&p) {
            return Some(pe);
        }
        return None;
    }
    env::var_os("PATH").and_then(|paths| {
        env::split_paths(&paths).find_map(|dir| {
            let p = dir.join(prog);
            if p.exists() {
                return Some(p);
            }
            #[cfg(windows)]
            if let Some(pe) = win_exe_variant(&p) {
                return Some(pe);
            }
            None
        })
    })
}

/// On Windows the file on disk is `<prog>.exe` (or a `.cmd`/`.bat` shim) while the
/// program is invoked by its bare name, so probe the PATHEXT-style variants.
#[cfg(windows)]
fn win_exe_variant(p: &Path) -> Option<PathBuf> {
    ["exe", "cmd", "bat"].iter().find_map(|ext| {
        let mut os = p.as_os_str().to_os_string();
        os.push(".");
        os.push(ext);
        let cand = PathBuf::from(os);
        cand.exists().then_some(cand)
    })
}

/// Run a command, capture stdout+stderr, return (success, combined text).
pub fn sh(program: &str, args: &[&str]) -> (bool, String) {
    match Command::new(program).args(args).output() {
        Ok(o) => {
            let mut s = String::from_utf8_lossy(&o.stdout).to_string();
            let e = String::from_utf8_lossy(&o.stderr);
            if !e.trim().is_empty() {
                if !s.is_empty() {
                    s.push('\n');
                }
                s.push_str(e.trim());
            }
            (o.status.success(), s.trim().to_string())
        }
        Err(e) => (false, format!("{program}: {e}")),
    }
}

/// Run a command with HERMES_HOME pinned to a Hermes home directory.
pub fn sh_home(program: &str, args: &[&str], hermes_home: &Path) -> (bool, String) {
    match Command::new(program)
        .args(args)
        .env("HERMES_HOME", hermes_home)
        .output()
    {
        Ok(o) => {
            let mut s = String::from_utf8_lossy(&o.stdout).to_string();
            let e = String::from_utf8_lossy(&o.stderr);
            if !e.trim().is_empty() {
                if !s.is_empty() {
                    s.push('\n');
                }
                s.push_str(e.trim());
            }
            (o.status.success(), s.trim().to_string())
        }
        Err(e) => (false, format!("{program}: {e}")),
    }
}

pub fn sh_home_tail(program: &str, args: &[&str], hermes_home: &Path, n: usize) -> (bool, String) {
    let (ok, out) = sh_home(program, args, hermes_home);
    let lines: Vec<&str> = out.lines().collect();
    let start = lines.len().saturating_sub(n);
    (ok, lines[start..].join("\n"))
}

pub fn ask(question: &str, default: &str) -> String {
    let stdin = io::stdin();
    if !stdin.is_terminal() {
        return default.to_string();
    }
    print!("{question} [{}]: ", default);
    let _ = io::stdout().flush();
    let mut line = String::new();
    if stdin.lock().read_line(&mut line).is_ok() {
        let t = line.trim();
        if t.is_empty() {
            default.to_string()
        } else {
            t.to_string()
        }
    } else {
        default.to_string()
    }
}

pub fn copy_dir_all(src: &Path, dst: &Path) -> std::io::Result<()> {
    fs::create_dir_all(dst)?;
    for entry in fs::read_dir(src)? {
        let entry = entry?;
        let ty = entry.file_type()?;
        let to = dst.join(entry.file_name());
        if ty.is_dir() {
            copy_dir_all(&entry.path(), &to)?;
        } else {
            fs::copy(entry.path(), to)?;
        }
    }
    Ok(())
}

pub fn count_files(dir: &Path) -> u64 {
    let mut n = 0;
    if let Ok(rd) = fs::read_dir(dir) {
        for e in rd.flatten() {
            if e.file_type().map(|t| t.is_dir()).unwrap_or(false) {
                n += count_files(&e.path());
            } else {
                n += 1;
            }
        }
    }
    n
}

pub fn human_bytes(b: u64) -> String {
    let f = b as f64;
    if f >= 1024.0 * 1024.0 * 1024.0 {
        format!("{:.1} GiB", f / (1024.0 * 1024.0 * 1024.0))
    } else if f >= 1024.0 * 1024.0 {
        format!("{:.1} MiB", f / (1024.0 * 1024.0))
    } else if f >= 1024.0 {
        format!("{:.1} KiB", f / 1024.0)
    } else {
        format!("{b} B")
    }
}

#[derive(Clone, Debug)]
pub struct Step {
    pub name: String,
    pub ok: bool,
    pub detail: String,
}

impl Step {
    pub fn new(name: &str, ok: bool, detail: impl Into<String>) -> Self {
        Step {
            name: name.to_string(),
            ok,
            detail: detail.into(),
        }
    }
}

/// Backup a path into `<attic>/<ts>/<name>` by moving it. Returns the destination.
pub fn archive_path(
    attic: &Path,
    ts: &str,
    path: &Path,
    name: &str,
) -> anyhow::Result<Option<PathBuf>> {
    if !path.exists() && !path.symlink_metadata().is_ok() {
        return Ok(None);
    }
    let dest_dir = attic.join(ts);
    fs::create_dir_all(&dest_dir)?;
    let dest = dest_dir.join(name);
    if dest.exists() {
        let _ = fs::remove_dir_all(&dest);
        let _ = fs::remove_file(&dest);
    }
    match fs::rename(path, &dest) {
        Ok(_) => Ok(Some(dest)),
        Err(_) => {
            if path.is_dir() {
                copy_dir_all(path, &dest)?;
                fs::remove_dir_all(path)?;
            } else {
                fs::copy(path, &dest)?;
                fs::remove_file(path)?;
            }
            Ok(Some(dest))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn backup_root_derives_from_login_user() {
        assert_eq!(
            backup_root_for_user("alice"),
            PathBuf::from("/media/alice/Backup")
        );
        let root = backup_root();
        assert_eq!(root.file_name().and_then(|n| n.to_str()), Some("Backup"));
        assert_eq!(
            root.parent()
                .and_then(|p| p.parent())
                .and_then(|p| p.to_str()),
            Some("/media")
        );
    }
}
