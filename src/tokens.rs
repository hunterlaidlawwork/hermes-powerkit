//! Token-usage ON/OFF switch for Hermes profiles.
//!
//! Hermes has no native token or spend cap key (the closest keys are `agent.max_turns` and
//! `agent.run_budget_seconds`, which cap turns and wall-clock time, not metered tokens). The
//! strongest switch Hermes honours is the resolved model route: `OFF` snapshots the profile's
//! model configuration into `~/.hermes/attic/model-backup-<ts>.json`, writes a marker at
//! `~/.hermes/token-switch.json`, and points the profile at a free local endpoint (a
//! `model.aliases.local` custom seat when one exists, otherwise the default local endpoint) or,
//! in `--mode off`, at a dead loopback endpoint so no request can reach a metered provider.
//! `fallback_providers` is cleared and explicit delegation/auxiliary provider pins are
//! redirected/cleared while OFF so no secondary path can spend tokens. `ON` restores every
//! backed-up section byte-for-value.

use std::collections::BTreeMap;
use std::env;
use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_yaml::{Mapping, Value};

use crate::util::{hermes_home, home, now_ts};

const DEAD_BASE_URL: &str = "http://127.0.0.1:9/v1";
const DEFAULT_LOCAL_BASE_URL: &str = "http://127.0.0.1:8081/v1";
const DEFAULT_LOCAL_MODEL: &str = "local";
const DEFAULT_LOCAL_KEY: &str = "local";

/// A local OpenAI-compatible endpoint discovered from a Hermes model alias or explicit override.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LocalEndpoint {
    pub base_url: String,
    pub model: String,
    pub api_key: String,
    pub source: String,
}

/// A provider/model summary read from a profile's `config.yaml`.
#[derive(Clone, Debug, Default, Serialize)]
pub struct ModelSummary {
    pub provider: String,
    pub model: String,
    pub base_url: String,
}

/// Per-profile record stored in the token-switch marker.
#[derive(Clone, Debug, Serialize, Deserialize, Default)]
pub struct ProfileRecord {
    #[serde(default)]
    pub mode: String,
    #[serde(default)]
    pub at: String,
    #[serde(default)]
    pub backup: String,
}

/// Marker at `~/.hermes/token-switch.json`. The top-level `state`/`at` mirror the most recent
/// switch; `records` keeps the state of every profile switched OFF.
#[derive(Clone, Debug, Serialize, Deserialize, Default)]
pub struct TokenMarker {
    #[serde(default)]
    pub state: String,
    #[serde(default)]
    pub at: String,
    #[serde(default)]
    pub profile: String,
    #[serde(default)]
    pub mode: Option<String>,
    #[serde(default)]
    pub backup: Option<String>,
    #[serde(default)]
    pub records: BTreeMap<String, ProfileRecord>,
}

/// Snapshot of the sections OFF changes. Written to the attic with mode 600.
#[derive(Clone, Debug, Serialize, Deserialize, Default)]
pub struct ModelBackup {
    #[serde(default)]
    pub profile: String,
    #[serde(default)]
    pub config_path: String,
    #[serde(default)]
    pub at: String,
    #[serde(default)]
    pub had_model: bool,
    #[serde(default)]
    pub model: Option<serde_json::Value>,
    #[serde(default)]
    pub had_fallback_providers: bool,
    #[serde(default)]
    pub fallback_providers: Option<serde_json::Value>,
    #[serde(default)]
    pub delegation_touched: bool,
    #[serde(default)]
    pub had_delegation: bool,
    #[serde(default)]
    pub delegation: Option<serde_json::Value>,
    #[serde(default)]
    pub auxiliary_touched: bool,
    #[serde(default)]
    pub had_auxiliary: bool,
    #[serde(default)]
    pub auxiliary: Option<serde_json::Value>,
    #[serde(default)]
    pub mode: String,
    #[serde(default)]
    pub local_base_url: String,
    #[serde(default)]
    pub local_model: String,
}

/// Current token-switch status for one profile.
#[derive(Clone, Debug, Serialize)]
pub struct TokenStatus {
    /// `off` when this profile is currently switched OFF, else `on`.
    pub state: String,
    pub at: String,
    pub profile: String,
    pub mode: Option<String>,
    pub backup: Option<String>,
    pub provider: String,
    pub model: String,
    pub base_url: String,
    pub off_profiles: Vec<String>,
    pub marker_path: String,
}

/// Result of an ON/OFF operation.
#[derive(Clone, Debug)]
#[allow(dead_code)] // full outcome fields are part of the module API and asserted by tests
pub struct TokenOutcome {
    pub state: String,
    pub profile: String,
    pub mode: String,
    pub provider: String,
    pub model: String,
    pub base_url: String,
    pub backup: String,
    pub diff: Vec<String>,
    pub message: String,
}

fn key(k: &str) -> Value {
    Value::String(k.to_string())
}

fn map_get<'a>(m: &'a Mapping, name: &str) -> Option<&'a Value> {
    m.get(key(name))
}

fn map_set(m: &mut Mapping, name: &str, v: Value) {
    m.insert(key(name), v);
}

fn map_remove(m: &mut Mapping, name: &str) -> Option<Value> {
    m.remove(key(name))
}

fn yaml_to_json(v: &Value) -> Option<serde_json::Value> {
    serde_json::to_value(v).ok()
}

fn json_to_yaml(v: &serde_json::Value) -> Result<Value, String> {
    serde_json::from_value::<Value>(v.clone()).map_err(|e| format!("backup value is not YAML: {e}"))
}

/// Convert a path under the user's home directory to `~/...` for display.
pub fn tilde_path(p: &Path, home_dir: &Path) -> String {
    match p.strip_prefix(home_dir) {
        Ok(rest) => format!("~/{}", rest.display()),
        Err(_) => p.display().to_string(),
    }
}

fn marker_path_at(root: &Path) -> PathBuf {
    root.join("token-switch.json")
}

fn read_marker_at(root: &Path) -> Result<TokenMarker, String> {
    let p = marker_path_at(root);
    if !p.exists() {
        return Ok(TokenMarker {
            state: "on".to_string(),
            ..TokenMarker::default()
        });
    }
    let text = fs::read_to_string(&p).map_err(|e| format!("read {}: {e}", p.display()))?;
    if text.trim().is_empty() {
        return Ok(TokenMarker {
            state: "on".to_string(),
            ..TokenMarker::default()
        });
    }
    serde_json::from_str::<TokenMarker>(&text).map_err(|e| format!("parse {}: {e}", p.display()))
}

fn write_marker_at(root: &Path, marker: &TokenMarker) -> Result<(), String> {
    let p = marker_path_at(root);
    let body = serde_json::to_string_pretty(marker).map_err(|e| e.to_string())?;
    write_atomic(&p, body.as_bytes(), 0o600)
}

fn write_atomic(path: &Path, bytes: &[u8], mode: u32) -> Result<(), String> {
    #[cfg(not(unix))]
    let _ = mode;
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("create {}: {e}", parent.display()))?;
    }
    let tmp = path.with_extension(format!("tmp-{}", std::process::id()));
    fs::write(&tmp, bytes).map_err(|e| format!("write {}: {e}", tmp.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(&tmp, fs::Permissions::from_mode(mode));
    }
    fs::rename(&tmp, path).map_err(|e| format!("rename {}: {e}", path.display()))
}

/// Hermes home directory for a profile name (`default` or `None` = root `~/.hermes`).
pub fn profile_home_at(root: &Path, profile: Option<&str>) -> Result<PathBuf, String> {
    match profile {
        None | Some("") | Some("default") => Ok(root.to_path_buf()),
        Some(name) => {
            if name.contains('/') || name.contains("..") {
                return Err(format!("invalid profile name: {name}"));
            }
            let p = root.join("profiles").join(name);
            if !p.is_dir() {
                return Err(format!(
                    "profile `{name}` not found at {}",
                    tilde_path(&p, &home())
                ));
            }
            Ok(p)
        }
    }
}

fn profile_label(profile: Option<&str>) -> String {
    match profile {
        None | Some("") | Some("default") => "default".to_string(),
        Some(n) => n.to_string(),
    }
}

/// Read the resolved model summary from a profile's `config.yaml` (model section, with
/// root-level legacy keys as fallback).
pub fn read_model_summary(profile_home: &Path) -> ModelSummary {
    let path = profile_home.join("config.yaml");
    let Ok(text) = fs::read_to_string(&path) else {
        return ModelSummary::default();
    };
    let Ok(Value::Mapping(cfg)) = serde_yaml::from_str::<Value>(&text) else {
        return ModelSummary::default();
    };
    let mut out = ModelSummary::default();
    if let Some(Value::Mapping(m)) = map_get(&cfg, "model") {
        if let Some(Value::String(s)) = map_get(m, "default") {
            out.model = s.clone();
        }
        if let Some(Value::String(s)) = map_get(m, "provider") {
            out.provider = s.clone();
        }
        if let Some(Value::String(s)) = map_get(m, "base_url") {
            out.base_url = s.clone();
        }
    } else if let Some(Value::String(s)) = map_get(&cfg, "model") {
        out.model = s.clone();
    }
    if out.provider.is_empty() {
        if let Some(Value::String(s)) = map_get(&cfg, "provider") {
            out.provider = s.clone();
        }
    }
    if out.base_url.is_empty() {
        if let Some(Value::String(s)) = map_get(&cfg, "base_url") {
            out.base_url = s.clone();
        }
    }
    out
}

fn read_config_mapping(path: &Path) -> Result<Mapping, String> {
    if !path.exists() {
        return Ok(Mapping::new());
    }
    let text = fs::read_to_string(path).map_err(|e| format!("read {}: {e}", path.display()))?;
    if text.trim().is_empty() {
        return Ok(Mapping::new());
    }
    match serde_yaml::from_str::<Value>(&text) {
        Ok(Value::Mapping(m)) => Ok(m),
        Ok(Value::Null) => Ok(Mapping::new()),
        Ok(_) => Err(format!("{} is not a YAML mapping", path.display())),
        Err(e) => Err(format!("parse {}: {e}", path.display())),
    }
}

fn write_config_mapping(path: &Path, cfg: &Mapping) -> Result<(), String> {
    let val = Value::Mapping(cfg.clone());
    let text = serde_yaml::to_string(&val).map_err(|e| format!("serialize config: {e}"))?;
    write_atomic(path, text.as_bytes(), 0o600)
}

fn unique_backup_path(attic: &Path, profile_label: &str) -> PathBuf {
    let ts = now_ts();
    let base = if profile_label == "default" {
        attic.join(format!("model-backup-{ts}.json"))
    } else {
        attic.join(format!("model-backup-{profile_label}-{ts}.json"))
    };
    if !base.exists() {
        return base;
    }
    attic.join(format!(
        "model-backup-{profile_label}-{ts}-{}.json",
        std::process::id()
    ))
}

/// Extract a local endpoint from a `model.aliases` mapping entry (dict form) when its base URL
/// is a loopback endpoint. Never returns or prints secret contents beyond the alias key value.
fn alias_to_local(alias: &Value, source: &str) -> Option<LocalEndpoint> {
    let Value::Mapping(m) = alias else {
        return None;
    };
    let base_url = match map_get(m, "base_url") {
        Some(Value::String(s)) if is_loopback_url(s) => s.trim_end_matches('/').to_string(),
        _ => return None,
    };
    let provider = map_get(m, "provider")
        .and_then(|v| v.as_str())
        .unwrap_or("custom");
    if !provider.is_empty() && provider != "custom" {
        return None;
    }
    let model = map_get(m, "model")
        .and_then(|v| v.as_str())
        .unwrap_or(DEFAULT_LOCAL_MODEL)
        .trim()
        .to_string();
    let model = if model.is_empty() {
        DEFAULT_LOCAL_MODEL.to_string()
    } else {
        model
    };
    let api_key = map_get(m, "api_key")
        .and_then(|v| v.as_str())
        .filter(|s| !s.trim().is_empty() && !s.contains("${"))
        .unwrap_or(DEFAULT_LOCAL_KEY)
        .to_string();
    Some(LocalEndpoint {
        base_url,
        model,
        api_key,
        source: source.to_string(),
    })
}

fn is_loopback_url(url: &str) -> bool {
    let u = url.trim().to_lowercase();
    u.starts_with("http://127.0.0.1")
        || u.starts_with("http://localhost")
        || u.starts_with("http://[::1]")
        || u.starts_with("http://0.0.0.0")
}

fn local_from_config(cfg_path: &Path, source: &str) -> Option<LocalEndpoint> {
    let text = fs::read_to_string(cfg_path).ok()?;
    let Ok(Value::Mapping(cfg)) = serde_yaml::from_str::<Value>(&text) else {
        return None;
    };
    let model = match map_get(&cfg, "model") {
        Some(Value::Mapping(m)) => m,
        _ => return None,
    };
    if let Some(Value::Mapping(aliases)) = map_get(model, "aliases") {
        if let Some(v) = map_get(aliases, "local") {
            if let Some(ep) = alias_to_local(v, source) {
                return Some(ep);
            }
        }
        let mut keys: Vec<String> = aliases
            .keys()
            .filter_map(|k| k.as_str().map(str::to_string))
            .collect();
        keys.sort();
        for alias in &keys {
            if let Some(v) = map_get(aliases, alias) {
                if let Some(ep) = alias_to_local(v, &format!("{source}:{alias}")) {
                    return Some(ep);
                }
            }
        }
    }
    // A profile directly configured against a local custom endpoint also counts as a local seat.
    if let Some(provider) = map_get(model, "provider").and_then(|v| v.as_str()) {
        if provider == "custom" {
            if let Some(url) = map_get(model, "base_url").and_then(|v| v.as_str()) {
                if is_loopback_url(url) {
                    let m = map_get(model, "default")
                        .and_then(|v| v.as_str())
                        .unwrap_or(DEFAULT_LOCAL_MODEL)
                        .to_string();
                    let api_key = map_get(model, "api_key")
                        .and_then(|v| v.as_str())
                        .filter(|s| !s.trim().is_empty() && !s.contains("${"))
                        .unwrap_or(DEFAULT_LOCAL_KEY)
                        .to_string();
                    return Some(LocalEndpoint {
                        base_url: url.trim_end_matches('/').to_string(),
                        model: if m.is_empty() {
                            DEFAULT_LOCAL_MODEL.to_string()
                        } else {
                            m
                        },
                        api_key,
                        source: format!("{source}:model"),
                    });
                }
            }
        }
    }
    None
}

/// Find a local OpenRouter-style custom endpoint: explicit env override, target profile alias,
/// root default profile alias, then any profile's alias (sorted, deterministic).
pub fn find_local_endpoint(
    root: &Path,
    target_profile_home: &Path,
    home_dir: &Path,
) -> Option<LocalEndpoint> {
    if let Ok(url) = env::var("HERMES_LOCAL_BASE_URL") {
        if is_loopback_url(&url) {
            let model =
                env::var("HERMES_LOCAL_MODEL").unwrap_or_else(|_| DEFAULT_LOCAL_MODEL.to_string());
            let api_key =
                env::var("HERMES_LOCAL_API_KEY").unwrap_or_else(|_| DEFAULT_LOCAL_KEY.to_string());
            return Some(LocalEndpoint {
                base_url: url.trim_end_matches('/').to_string(),
                model,
                api_key,
                source: "env".to_string(),
            });
        }
    }
    let target_home = tilde_path(target_profile_home, home_dir);
    if let Some(ep) = local_from_config(
        &target_profile_home.join("config.yaml"),
        &format!("{target_home}/config.yaml"),
    ) {
        return Some(ep);
    }
    let root_cfg = root.join("config.yaml");
    if root_cfg != target_profile_home.join("config.yaml") {
        if let Some(ep) = local_from_config(&root_cfg, "default/config.yaml") {
            return Some(ep);
        }
    }
    let profiles = root.join("profiles");
    if let Ok(rd) = fs::read_dir(&profiles) {
        let mut dirs: Vec<PathBuf> = rd
            .flatten()
            .filter(|e| e.file_type().map(|t| t.is_dir()).unwrap_or(false))
            .map(|e| e.path())
            .collect();
        dirs.sort();
        for d in dirs {
            if d == target_profile_home {
                continue;
            }
            let name = d
                .file_name()
                .map(|n| n.to_string_lossy().to_string())
                .unwrap_or_default();
            if let Some(ep) = local_from_config(&d.join("config.yaml"), &format!("profiles/{name}"))
            {
                return Some(ep);
            }
        }
    }
    None
}

fn read_config_at(
    hermes_root: &Path,
    profile: Option<&str>,
) -> Result<(String, PathBuf, Mapping), String> {
    let label = profile_label(profile);
    let ph = profile_home_at(hermes_root, profile)?;
    let path = ph.join("config.yaml");
    let cfg = read_config_mapping(&path)?;
    if !path.exists() {
        return Err(format!(
            "no config.yaml at {} — is Hermes installed for profile `{label}`?",
            tilde_path(&path, &home())
        ));
    }
    Ok((label, ph, cfg))
}

fn build_backup(
    label: &str,
    path: &Path,
    cfg: &Mapping,
    mode: &str,
    local: &LocalEndpoint,
    delegation_touched: bool,
    auxiliary_touched: bool,
) -> ModelBackup {
    let model_val = map_get(cfg, "model").cloned();
    let fb_val = map_get(cfg, "fallback_providers").cloned();
    let del_val = map_get(cfg, "delegation").cloned();
    let aux_val = map_get(cfg, "auxiliary").cloned();
    ModelBackup {
        profile: label.to_string(),
        config_path: path.display().to_string(),
        at: now_ts(),
        had_model: model_val.is_some(),
        model: model_val.as_ref().and_then(yaml_to_json),
        had_fallback_providers: fb_val.is_some(),
        fallback_providers: fb_val.as_ref().and_then(yaml_to_json),
        delegation_touched,
        had_delegation: del_val.is_some(),
        delegation: del_val.as_ref().and_then(yaml_to_json),
        auxiliary_touched,
        had_auxiliary: aux_val.is_some(),
        auxiliary: aux_val.as_ref().and_then(yaml_to_json),
        mode: mode.to_string(),
        local_base_url: local.base_url.clone(),
        local_model: local.model.clone(),
    }
}

/// Back up a profile's model section (and touched secondary sections) into
/// `~/.hermes/attic/model-backup-<ts>.json`. Used by `subscriptions use` and `tokens off`.
pub fn backup_model_section(
    hermes_root: &Path,
    profile_home: &Path,
    profile_label_name: &str,
) -> Result<PathBuf, String> {
    let path = profile_home.join("config.yaml");
    let cfg = read_config_mapping(&path)?;
    let source_empty = LocalEndpoint {
        base_url: String::new(),
        model: String::new(),
        api_key: String::new(),
        source: String::new(),
    };
    let backup = build_backup(
        profile_label_name,
        &path,
        &cfg,
        "backup",
        &source_empty,
        false,
        false,
    );
    let attic = hermes_root.join("attic");
    fs::create_dir_all(&attic).map_err(|e| format!("create {}: {e}", attic.display()))?;
    let dest = unique_backup_path(&attic, profile_label_name);
    let body = serde_json::to_string_pretty(&backup).map_err(|e| e.to_string())?;
    write_atomic(&dest, body.as_bytes(), 0o600)?;
    Ok(dest)
}

/// Build the switched model mapping used while OFF.
fn local_model_mapping(local: &LocalEndpoint) -> Mapping {
    let mut m = Mapping::new();
    map_set(&mut m, "default", Value::String(local.model.clone()));
    map_set(&mut m, "provider", Value::String("custom".to_string()));
    map_set(&mut m, "base_url", Value::String(local.base_url.clone()));
    map_set(&mut m, "api_key", Value::String(local.api_key.clone()));
    map_set(
        &mut m,
        "api_mode",
        Value::String("chat_completions".to_string()),
    );
    m
}

fn has_pin(v: Option<&Value>) -> bool {
    match v {
        Some(Value::String(s)) => {
            let t = s.trim();
            !t.is_empty() && !t.eq_ignore_ascii_case("auto")
        }
        Some(Value::Null) | None => false,
        Some(_) => true,
    }
}

fn neutralize_delegation(cfg: &mut Mapping, local: &LocalEndpoint) -> bool {
    let Some(Value::Mapping(m)) = map_get(cfg, "delegation") else {
        return false;
    };
    let mut m = m.clone();
    let touched = ["provider", "model", "base_url", "api_key", "api_mode"]
        .iter()
        .any(|k| has_pin(map_get(&m, k)));
    if touched {
        map_set(&mut m, "provider", Value::String("custom".to_string()));
        map_set(&mut m, "model", Value::String(local.model.clone()));
        map_set(&mut m, "base_url", Value::String(local.base_url.clone()));
        map_set(&mut m, "api_key", Value::String(local.api_key.clone()));
        map_set(
            &mut m,
            "api_mode",
            Value::String("chat_completions".to_string()),
        );
        map_set(cfg, "delegation", Value::Mapping(m));
    }
    touched
}

fn neutralize_auxiliary(cfg: &mut Mapping) -> bool {
    let Some(Value::Mapping(m)) = map_get(cfg, "auxiliary") else {
        return false;
    };
    let mut m = m.clone();
    let mut touched = false;
    for (task_key, task_val) in m.clone() {
        let Value::Mapping(tm) = task_val else {
            continue;
        };
        let mut tm = tm;
        if has_pin(map_get(&tm, "provider")) {
            map_set(&mut tm, "provider", Value::String("auto".to_string()));
            for k in ["model", "base_url", "api_key", "api_mode"] {
                if tm.contains_key(key(k)) {
                    map_set(&mut tm, k, Value::String(String::new()));
                }
            }
            m.insert(task_key, Value::Mapping(tm));
            touched = true;
        }
    }
    if touched {
        map_set(cfg, "auxiliary", Value::Mapping(m));
    }
    touched
}

fn describe_model_diff(before: &ModelSummary, after: &ModelSummary) -> Vec<String> {
    let mut out = Vec::new();
    if before.provider != after.provider {
        out.push(format!(
            "model.provider: {} -> {}",
            empty_dash(&before.provider),
            empty_dash(&after.provider)
        ));
    }
    if before.model != after.model {
        out.push(format!(
            "model.default: {} -> {}",
            empty_dash(&before.model),
            empty_dash(&after.model)
        ));
    }
    if before.base_url != after.base_url {
        out.push(format!(
            "model.base_url: {} -> {}",
            empty_dash(&before.base_url),
            empty_dash(&after.base_url)
        ));
    }
    out
}

fn empty_dash(s: &str) -> &str {
    if s.is_empty() {
        "(unset)"
    } else {
        s
    }
}

fn resolve_mode(mode: Option<&str>) -> Result<Option<&str>, String> {
    match mode {
        None => Ok(None),
        Some("local") => Ok(Some("local")),
        Some("off") => Ok(Some("off")),
        Some(other) => Err(format!(
            "unknown token-switch mode `{other}` (use local or off)"
        )),
    }
}

/// OFF at an explicit Hermes root (testable). Backs up the profile, switches the model route to
/// the local endpoint (or dead loopback endpoint in `off` mode), and writes the marker.
pub fn off_at(
    hermes_root: &Path,
    profile: Option<&str>,
    mode: Option<&str>,
    local_override: Option<LocalEndpoint>,
) -> Result<TokenOutcome, String> {
    let mode_arg = resolve_mode(mode)?;
    let (label, profile_home, mut cfg) = read_config_at(hermes_root, profile)?;
    let config_path = profile_home.join("config.yaml");

    let before = read_model_summary(&profile_home);

    let mut marker = read_marker_at(hermes_root)?;
    if marker.state.is_empty() {
        marker.state = "on".to_string();
    }

    // Reuse the original backup if this profile is already switched OFF (switching it again must
    // not back up the already-switched config).
    let existing = marker.records.get(&label).cloned();
    let (backup_path, backup_mode, reused) = if let Some(rec) = existing {
        let p = PathBuf::from(&rec.backup);
        if p.exists() {
            (p, rec.mode.clone(), true)
        } else {
            return Err(format!(
                "profile `{label}` is marked OFF but its backup is missing at {}",
                rec.backup
            ));
        }
    } else {
        let b = backup_model_section(hermes_root, &profile_home, &label)?;
        (b, String::new(), false)
    };

    let discovered = if reused && backup_mode == "local" {
        find_local_endpoint(hermes_root, &profile_home, &home())
    } else {
        local_override
            .clone()
            .or_else(|| find_local_endpoint(hermes_root, &profile_home, &home()))
    };
    let m = match mode_arg {
        Some(m) => m.to_string(),
        None => {
            if discovered.is_some() {
                "local".to_string()
            } else {
                "off".to_string()
            }
        }
    };

    let local = if m == "local" {
        match local_override {
            Some(ep) => ep,
            None => discovered.unwrap_or_else(|| LocalEndpoint {
                base_url: DEFAULT_LOCAL_BASE_URL.to_string(),
                model: DEFAULT_LOCAL_MODEL.to_string(),
                api_key: DEFAULT_LOCAL_KEY.to_string(),
                source: "default local endpoint".to_string(),
            }),
        }
    } else {
        LocalEndpoint {
            base_url: DEAD_BASE_URL.to_string(),
            model: "tokens-off".to_string(),
            api_key: DEFAULT_LOCAL_KEY.to_string(),
            source: "dead loopback endpoint (off)".to_string(),
        }
    };

    let orig_model = map_get(&cfg, "model").cloned();
    let orig_del = map_get(&cfg, "delegation").cloned();
    let orig_aux = map_get(&cfg, "auxiliary").cloned();
    let orig_fb = map_get(&cfg, "fallback_providers").cloned();

    map_set(
        &mut cfg,
        "model",
        Value::Mapping(local_model_mapping(&local)),
    );
    map_set(&mut cfg, "fallback_providers", Value::Sequence(Vec::new()));
    let delegation_touched = neutralize_delegation(&mut cfg, &local);
    let auxiliary_touched = neutralize_auxiliary(&mut cfg);

    if !reused {
        // Rewrite the backup with the exact touched flags and local mode now known. Every
        // captured section comes from the pre-mutation config.
        let real = ModelBackup {
            profile: label.clone(),
            config_path: config_path.display().to_string(),
            at: now_ts(),
            had_model: orig_model.is_some(),
            model: orig_model.as_ref().and_then(yaml_to_json),
            had_fallback_providers: orig_fb.is_some(),
            fallback_providers: orig_fb.as_ref().and_then(yaml_to_json),
            delegation_touched,
            had_delegation: orig_del.is_some(),
            delegation: orig_del.as_ref().and_then(yaml_to_json),
            auxiliary_touched,
            had_auxiliary: orig_aux.is_some(),
            auxiliary: orig_aux.as_ref().and_then(yaml_to_json),
            mode: m.clone(),
            local_base_url: local.base_url.clone(),
            local_model: local.model.clone(),
        };
        let body = serde_json::to_string_pretty(&real).map_err(|e| e.to_string())?;
        write_atomic(&backup_path, body.as_bytes(), 0o600)?;
    }

    write_config_mapping(&config_path, &cfg)?;

    let after = read_model_summary(&profile_home);
    let mut diff = describe_model_diff(&before, &after);
    let fb_before = orig_fb
        .as_ref()
        .map(short_yaml_summary)
        .unwrap_or_else(|| "(unset)".to_string());
    diff.push(format!("fallback_providers: {fb_before} -> []"));
    if delegation_touched {
        diff.push("delegation pins -> local endpoint (provider custom)".to_string());
    }
    if auxiliary_touched {
        diff.push("auxiliary explicit provider pins -> auto (inherit main model)".to_string());
    }
    diff.push(format!(
        "model.api_key: -> local key (value not printed; base_url {})",
        local.base_url
    ));

    let at = now_ts();
    marker.records.insert(
        label.clone(),
        ProfileRecord {
            mode: m.clone(),
            at: at.clone(),
            backup: backup_path.display().to_string(),
        },
    );
    marker.state = "off".to_string();
    marker.at = at;
    marker.profile = label.clone();
    marker.mode = Some(m.clone());
    marker.backup = Some(backup_path.display().to_string());
    write_marker_at(hermes_root, &marker)?;

    let message = format!(
        "token usage OFF for profile `{label}` ({m}): provider=custom model={} base_url={} ({}) — backup {}",
        local.model,
        local.base_url,
        local.source,
        tilde_path(&backup_path, &home())
    );

    Ok(TokenOutcome {
        state: "off".to_string(),
        profile: label,
        mode: m,
        provider: after.provider,
        model: after.model,
        base_url: after.base_url,
        backup: backup_path.display().to_string(),
        diff,
        message,
    })
}

fn short_yaml_summary(v: &Value) -> String {
    match v {
        Value::Sequence(s) if s.is_empty() => "[]".to_string(),
        Value::Sequence(s) => format!(
            "[{} entr{}]",
            s.len(),
            if s.len() == 1 { "y" } else { "ies" }
        ),
        Value::Null => "(unset)".to_string(),
        other => serde_json::to_string(&yaml_to_json(other).unwrap_or(serde_json::Value::Null))
            .unwrap_or_else(|_| "(set)".to_string()),
    }
}

/// Restore a profile's backed-up sections from its attic backup (testable at an explicit root).
pub fn on_at(hermes_root: &Path, profile: Option<&str>) -> Result<TokenOutcome, String> {
    let mut marker = read_marker_at(hermes_root)?;
    if marker.records.is_empty() && marker.state != "off" {
        return Err("token usage is already ON (no OFF marker)".to_string());
    }
    let requested_label = match profile {
        Some(p) if !p.is_empty() && p != "default" => Some(p.to_string()),
        Some(_) => Some("default".to_string()),
        None => {
            if !marker.profile.is_empty() {
                Some(marker.profile.clone())
            } else {
                Some("default".to_string())
            }
        }
    };
    let label = requested_label.unwrap_or_else(|| "default".to_string());

    let record = marker
        .records
        .get(&label)
        .cloned()
        .or_else(|| {
            if marker.profile == label {
                marker.backup.as_ref().map(|b| ProfileRecord {
                    mode: marker.mode.clone().unwrap_or_default(),
                    at: marker.at.clone(),
                    backup: b.clone(),
                })
            } else {
                None
            }
        })
        .ok_or_else(|| format!("token switch has no OFF record for profile `{label}`"))?;

    let backup_path = PathBuf::from(&record.backup);
    let body = fs::read_to_string(&backup_path)
        .map_err(|e| format!("read backup {}: {e}", backup_path.display()))?;
    let backup: ModelBackup = serde_json::from_str(&body)
        .map_err(|e| format!("parse backup {}: {e}", backup_path.display()))?;

    let profile_arg = if label == "default" {
        None
    } else {
        Some(label.as_str())
    };
    let (_, profile_home, mut cfg) = read_config_at(hermes_root, profile_arg)?;
    let config_path = profile_home.join("config.yaml");
    let before = read_model_summary(&profile_home);

    if backup.had_model {
        let v = backup
            .model
            .as_ref()
            .ok_or_else(|| "backup has had_model=true but no model value".to_string())?;
        map_set(&mut cfg, "model", json_to_yaml(v)?);
    } else {
        map_remove(&mut cfg, "model");
    }

    if backup.had_fallback_providers {
        let v = backup
            .fallback_providers
            .as_ref()
            .ok_or_else(|| "backup has fallback_providers but no value".to_string())?;
        map_set(&mut cfg, "fallback_providers", json_to_yaml(v)?);
    } else if backup.fallback_providers.is_none() {
        map_remove(&mut cfg, "fallback_providers");
    }

    if backup.delegation_touched {
        if backup.had_delegation {
            if let Some(v) = backup.delegation.as_ref() {
                map_set(&mut cfg, "delegation", json_to_yaml(v)?);
            }
        } else {
            map_remove(&mut cfg, "delegation");
        }
    }
    if backup.auxiliary_touched {
        if backup.had_auxiliary {
            if let Some(v) = backup.auxiliary.as_ref() {
                map_set(&mut cfg, "auxiliary", json_to_yaml(v)?);
            }
        } else {
            map_remove(&mut cfg, "auxiliary");
        }
    }

    write_config_mapping(&config_path, &cfg)?;

    let after = read_model_summary(&profile_home);
    let mut diff = describe_model_diff(&before, &after);
    if backup.had_fallback_providers {
        diff.push("fallback_providers: restored".to_string());
    }
    if backup.delegation_touched {
        diff.push("delegation: restored".to_string());
    }
    if backup.auxiliary_touched {
        diff.push("auxiliary: restored".to_string());
    }

    marker.records.remove(&label);
    let at = now_ts();
    marker.at = at.clone();
    if let Some((next_label, rec)) = marker.records.iter().next() {
        marker.state = "off".to_string();
        marker.profile = next_label.clone();
        marker.mode = Some(rec.mode.clone());
        marker.backup = Some(rec.backup.clone());
    } else {
        marker.state = "on".to_string();
        marker.profile = label.clone();
        marker.mode = None;
        marker.backup = Some(backup_path.display().to_string());
    }
    write_marker_at(hermes_root, &marker)?;

    let message = format!(
        "token usage ON for profile `{label}`: restored provider={} model={} base_url={} from {}",
        empty_dash(&after.provider),
        empty_dash(&after.model),
        empty_dash(&after.base_url),
        tilde_path(&backup_path, &home())
    );

    Ok(TokenOutcome {
        state: "on".to_string(),
        profile: label,
        mode: String::new(),
        provider: after.provider,
        model: after.model,
        base_url: after.base_url,
        backup: backup_path.display().to_string(),
        diff,
        message,
    })
}

/// Status at an explicit Hermes root (testable).
pub fn status_at(hermes_root: &Path, profile: Option<&str>) -> Result<TokenStatus, String> {
    let marker = read_marker_at(hermes_root)?;
    let label = if profile.is_none() && !marker.profile.is_empty() && marker.state == "off" {
        marker.profile.clone()
    } else {
        profile_label(profile)
    };
    let ph = profile_home_at(
        hermes_root,
        if label == "default" {
            None
        } else {
            Some(label.as_str())
        },
    )?;
    let summary = read_model_summary(&ph);
    let rec = marker.records.get(&label);
    let state = if rec.is_some() { "off" } else { "on" }.to_string();
    let mut off_profiles: Vec<String> = marker.records.keys().cloned().collect();
    off_profiles.sort();
    Ok(TokenStatus {
        state,
        at: rec
            .map(|r| r.at.clone())
            .unwrap_or_else(|| marker.at.clone()),
        profile: label,
        mode: rec.map(|r| r.mode.clone()),
        backup: rec.map(|r| r.backup.clone()),
        provider: summary.provider,
        model: summary.model,
        base_url: summary.base_url,
        off_profiles,
        marker_path: tilde_path(&marker_path_at(hermes_root), &home()),
    })
}

/// `tokens off` at the real Hermes home.
pub fn off(
    profile: Option<&str>,
    mode: Option<&str>,
    local_override: Option<LocalEndpoint>,
) -> Result<TokenOutcome, String> {
    off_at(&hermes_home(), profile, mode, local_override)
}

/// `tokens on` at the real Hermes home.
pub fn on(profile: Option<&str>) -> Result<TokenOutcome, String> {
    on_at(&hermes_home(), profile)
}

/// `tokens status` at the real Hermes home.
pub fn status(profile: Option<&str>) -> Result<TokenStatus, String> {
    status_at(&hermes_home(), profile)
}

/// Render a status as lines (shared by CLI and GUI log).
pub fn format_status(st: &TokenStatus) -> Vec<String> {
    let mut out = vec![format!(
        "Token usage: {} (profile: {}, current provider: {}, model: {}{})",
        st.state.to_uppercase(),
        st.profile,
        empty_dash(&st.provider),
        empty_dash(&st.model),
        if st.base_url.is_empty() {
            String::new()
        } else {
            format!(", base_url: {}", st.base_url)
        }
    )];
    if let Some(mode) = &st.mode {
        out.push(format!(
            "  mode: {mode} · backup: {}",
            st.backup.as_deref().unwrap_or("-")
        ));
    }
    if !st.off_profiles.is_empty() {
        out.push(format!(
            "  profiles switched OFF: {}",
            st.off_profiles.join(", ")
        ));
    }
    out.push(format!("  marker: {}", st.marker_path));
    out.push(
        "  budget key: none — Hermes has no native token/spend cap; use `tokens off` to stop metered calls"
            .to_string(),
    );
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn temp_root(tag: &str) -> PathBuf {
        let p = std::env::temp_dir().join(format!(
            "pk-tokens-{tag}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&p).unwrap();
        p
    }

    const ORIGINAL: &str = r#"_config_version: 56
model:
  default: vendor/model-a
  provider: openrouter
  base_url: https://openrouter.ai/api/v1
  api_mode: chat_completions
fallback_providers:
- provider: openai-codex
  model: gpt-6-sol
delegation:
  provider: openrouter
  model: vendor/model-b
  max_iterations: 250
auxiliary:
  vision:
    provider: openrouter
    model: vendor/model-v
  title_generation:
    provider: auto
    model: ""
compression:
  threshold: 0.55
"#;

    fn write_original(root: &Path, profile: &str) -> PathBuf {
        let ph = if profile == "default" {
            root.to_path_buf()
        } else {
            root.join("profiles").join(profile)
        };
        fs::create_dir_all(&ph).unwrap();
        fs::write(ph.join("config.yaml"), ORIGINAL).unwrap();
        ph
    }

    #[test]
    fn off_local_backs_up_and_restores_exactly() {
        let root = temp_root("local");
        let ph = write_original(&root, "default");
        let ep = LocalEndpoint {
            base_url: "http://127.0.0.1:8081/v1".to_string(),
            model: "local-model".to_string(),
            api_key: "local".to_string(),
            source: "test".to_string(),
        };
        let out = off_at(&root, None, Some("local"), Some(ep)).unwrap();
        assert_eq!(out.state, "off");
        assert_eq!(out.provider, "custom");
        assert_eq!(out.model, "local-model");
        assert!(out.backup.ends_with(".json"));
        assert!(Path::new(&out.backup).exists());
        let marker = read_marker_at(&root).unwrap();
        assert_eq!(marker.state, "off");
        assert!(!marker.at.is_empty());
        assert_eq!(marker.records.get("default").unwrap().mode, "local");

        let cfg_text = fs::read_to_string(ph.join("config.yaml")).unwrap();
        let cfg: Value = serde_yaml::from_str(&cfg_text).unwrap();
        let Value::Mapping(m) = &cfg else {
            panic!("mapping")
        };
        let model = match map_get(m, "model").unwrap() {
            Value::Mapping(v) => v,
            _ => panic!("model mapping"),
        };
        assert_eq!(
            map_get(model, "provider").and_then(|v| v.as_str()),
            Some("custom")
        );
        assert_eq!(
            map_get(model, "base_url").and_then(|v| v.as_str()),
            Some("http://127.0.0.1:8081/v1")
        );
        assert_eq!(
            map_get(model, "api_key").and_then(|v| v.as_str()),
            Some("local")
        );
        assert_eq!(
            map_get(m, "fallback_providers"),
            Some(&Value::Sequence(vec![]))
        );
        let del = match map_get(m, "delegation").unwrap() {
            Value::Mapping(v) => v,
            _ => panic!("delegation mapping"),
        };
        assert_eq!(
            map_get(del, "provider").and_then(|v| v.as_str()),
            Some("custom")
        );
        // untouched delegation settings survive
        assert_eq!(
            map_get(del, "max_iterations").and_then(|v| v.as_i64()),
            Some(250)
        );
        let aux = match map_get(m, "auxiliary").unwrap() {
            Value::Mapping(v) => v,
            _ => panic!("aux mapping"),
        };
        let vision = match map_get(aux, "vision").unwrap() {
            Value::Mapping(v) => v,
            _ => panic!("vision mapping"),
        };
        assert_eq!(
            map_get(vision, "provider").and_then(|v| v.as_str()),
            Some("auto")
        );
        let title = match map_get(aux, "title_generation").unwrap() {
            Value::Mapping(v) => v,
            _ => panic!("title mapping"),
        };
        assert_eq!(
            map_get(title, "provider").and_then(|v| v.as_str()),
            Some("auto")
        );

        // Switching off twice must reuse the original backup, not snapshot the switched config.
        let backup_before = fs::read_to_string(&out.backup).unwrap();
        let _again = off_at(&root, None, Some("local"), None).unwrap();
        assert_eq!(fs::read_to_string(&out.backup).unwrap(), backup_before);

        let restored = on_at(&root, None).unwrap();
        assert_eq!(restored.state, "on");
        assert_eq!(restored.provider, "openrouter");
        assert_eq!(restored.model, "vendor/model-a");
        let final_text = fs::read_to_string(ph.join("config.yaml")).unwrap();
        let final_val: Value = serde_yaml::from_str(&final_text).unwrap();
        let orig_val: Value = serde_yaml::from_str(ORIGINAL).unwrap();
        assert_eq!(final_val, orig_val);
        let marker_after = read_marker_at(&root).unwrap();
        assert_eq!(marker_after.state, "on");
        assert!(marker_after.records.is_empty());
        // config permission is owner-only
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(ph.join("config.yaml"))
                .unwrap()
                .permissions()
                .mode();
            assert_eq!(mode & 0o777, 0o600);
        }
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn off_mode_points_at_dead_loopback_and_restores() {
        let root = temp_root("off");
        let ph = write_original(&root, "default");
        let out = off_at(&root, None, Some("off"), None).unwrap();
        assert_eq!(out.mode, "off");
        assert_eq!(out.provider, "custom");
        assert_eq!(out.model, "tokens-off");
        assert_eq!(out.base_url, DEAD_BASE_URL);
        on_at(&root, None).unwrap();
        let final_val: Value =
            serde_yaml::from_str(&fs::read_to_string(ph.join("config.yaml")).unwrap()).unwrap();
        let orig_val: Value = serde_yaml::from_str(ORIGINAL).unwrap();
        assert_eq!(final_val, orig_val);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn profile_named_switch_uses_profile_config_and_restores() {
        let root = temp_root("named");
        let ph = write_original(&root, "work");
        let ep = LocalEndpoint {
            base_url: "http://127.0.0.1:8081/v1".to_string(),
            model: "local-model".to_string(),
            api_key: "local".to_string(),
            source: "test".to_string(),
        };
        let out = off_at(&root, Some("work"), Some("local"), Some(ep)).unwrap();
        assert_eq!(out.profile, "work");
        assert!(out.backup.contains("model-backup-work-"));
        let st = status_at(&root, Some("work")).unwrap();
        assert_eq!(st.state, "off");
        assert_eq!(st.model, "local-model");
        on_at(&root, Some("work")).unwrap();
        let final_val: Value =
            serde_yaml::from_str(&fs::read_to_string(ph.join("config.yaml")).unwrap()).unwrap();
        let orig_val: Value = serde_yaml::from_str(ORIGINAL).unwrap();
        assert_eq!(final_val, orig_val);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn discovers_local_alias_from_any_profile() {
        let root = temp_root("alias");
        let target = write_original(&root, "default");
        let other = root.join("profiles").join("seat");
        fs::create_dir_all(&other).unwrap();
        fs::write(
            other.join("config.yaml"),
            r#"model:
  default: vendor/cloud
  provider: openrouter
  aliases:
    local:
      model: tiny-local
      provider: custom
      base_url: http://127.0.0.1:8081/v1
      api_key: local
"#,
        )
        .unwrap();
        let home_dir = temp_root("alias-home");
        let ep = find_local_endpoint(&root, &target, &home_dir).unwrap();
        assert_eq!(ep.base_url, "http://127.0.0.1:8081/v1");
        assert_eq!(ep.model, "tiny-local");
        assert_eq!(ep.api_key, "local");
        let _ = fs::remove_dir_all(&root);
        let _ = fs::remove_dir_all(&home_dir);
    }

    #[test]
    fn status_reports_on_when_no_marker() {
        let root = temp_root("status");
        write_original(&root, "default");
        let st = status_at(&root, None).unwrap();
        assert_eq!(st.state, "on");
        assert_eq!(st.provider, "openrouter");
        assert_eq!(st.model, "vendor/model-a");
        assert!(st.off_profiles.is_empty());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn on_without_marker_is_an_error() {
        let root = temp_root("onerr");
        write_original(&root, "default");
        assert!(on_at(&root, None).is_err());
        let _ = fs::remove_dir_all(&root);
    }
}
