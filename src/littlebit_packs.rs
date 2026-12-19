//! Local-model packs from Hermes profiles.
//!
//! Every profile kept in the Powerkit setup (the `default` profile and every named profile)
//! becomes a LittleBit business pack: `littlebit --root <root> packs from-profile <name>` reads
//! the profile's SOUL role, description and focused `skills/` tree and writes a verified pack
//! (`<root>/packs/<slug>.json` + `<root>/packs/<slug>/skills/`). The default profile has no
//! directory under `~/.hermes/profiles`, so it is staged from `~/.hermes/SOUL.md`, its
//! description and the shared skill library.

use std::fs;
use std::path::{Path, PathBuf};

use serde::Deserialize;

use crate::util::{home, Step};

pub const DEFAULT_ROOT_REL: &str = ".local/share/littlebit";

#[derive(Default, Clone, Debug, Deserialize)]
pub struct VerifyReportJson {
    #[serde(default)]
    pub ok: bool,
    #[serde(default)]
    pub pack_count: usize,
    #[serde(default)]
    pub reports: Vec<PackReportJson>,
}

#[derive(Default, Clone, Debug, Deserialize)]
pub struct PackReportJson {
    #[serde(default)]
    pub pack_id: String,
    #[serde(default)]
    pub ok: bool,
    #[serde(default)]
    pub skills: u64,
    #[serde(default)]
    pub issues: Vec<String>,
}

#[derive(Default, Clone, Debug, Deserialize)]
pub struct PackListJson {
    #[serde(default)]
    pub packs: Vec<PackListEntryJson>,
}

#[derive(Default, Clone, Debug, Deserialize)]
pub struct PackListEntryJson {
    #[serde(default)]
    pub pack_id: String,
    #[serde(default)]
    pub skill_count: u64,
}

/// Parse `littlebit --root <root> packs verify` JSON output.
pub fn parse_verify_json(text: &str) -> Result<VerifyReportJson, String> {
    serde_json::from_str::<VerifyReportJson>(text.trim())
        .map_err(|e| format!("littlebit packs verify output is not JSON: {e}"))
}

/// Parse `littlebit --root <root> packs list` JSON output.
pub fn parse_list_json(text: &str) -> Result<PackListJson, String> {
    serde_json::from_str::<PackListJson>(text.trim())
        .map_err(|e| format!("littlebit packs list output is not JSON: {e}"))
}

/// A verify report is green only when its top-level `ok` and every per-pack report are true.
pub fn verify_report_ok(rep: &VerifyReportJson) -> bool {
    rep.ok && rep.reports.iter().all(|r| r.ok)
}

/// Per-profile pack listing (`pack_id (N skills)`), preferring `packs list` entries and falling
/// back to the verify reports when the list could not be parsed.
pub fn format_pack_listing(list: Option<&PackListJson>, verify: &VerifyReportJson) -> String {
    let entries: Vec<String> = match list {
        Some(l) if !l.packs.is_empty() => l
            .packs
            .iter()
            .map(|p| format!("{} ({} skills)", p.pack_id, p.skill_count))
            .collect(),
        _ => verify
            .reports
            .iter()
            .map(|r| format!("{} ({} skills)", r.pack_id, r.skills))
            .collect(),
    };
    entries.join(", ")
}

#[derive(Default, Clone, Debug)]
pub struct PacksReport {
    pub built: Vec<String>,
    pub skipped: Vec<String>,
    pub errors: Vec<String>,
    pub verified: bool,
    pub verify_detail: String,
}

/// Directory where LittleBit packs for the saved profiles live.
pub fn default_root() -> PathBuf {
    home().join(DEFAULT_ROOT_REL)
}

/// Profile names to build packs for: the `default` profile plus every complete directory under
/// the Hermes profiles home (has SOUL.md/profile.yaml and its own `skills/`; hidden and
/// incomplete dirs skipped).
pub fn profile_names(hermes_dir: &Path) -> Vec<String> {
    let mut names = vec!["default".to_string()];
    if let Ok(rd) = fs::read_dir(hermes_dir.join("profiles")) {
        let mut dirs: Vec<PathBuf> = rd
            .flatten()
            .filter(|e| e.file_type().map(|t| t.is_dir()).unwrap_or(false))
            .map(|e| e.path())
            .collect();
        dirs.sort();
        for d in dirs {
            let n = d
                .file_name()
                .map(|x| x.to_string_lossy().to_string())
                .unwrap_or_default();
            // Only complete profiles are packable: a SOUL or profile metadata and its own
            // `skills/` directory containing at least one SKILL.md. Incomplete/transient
            // profile dirs are skipped.
            if !n.is_empty()
                && !n.starts_with('.')
                && !d.join("SOUL.md").exists()
                && !d.join("profile.yaml").exists()
            {
                continue;
            }
            let skills_dir = d.join("skills");
            if !skills_dir.is_dir() || crate::profiles::find_skill_dirs(&skills_dir).is_empty() {
                continue;
            }
            if !n.is_empty() && !n.starts_with('.') {
                names.push(n);
            }
        }
    }
    names
}

/// Stage a fake profile directory for `default` so `packs from-profile default` can read it:
/// SOUL.md from `~/.hermes/SOUL.md`, a profile.yaml description, and `skills` symlinked to the
/// shared library (`~/.agents/skills`).
fn stage_default_profile(hermes_dir: &Path, staging: &Path) -> Result<(), String> {
    let dir = staging.join("default");
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).map_err(|e| format!("mkdir {}: {e}", dir.display()))?;
    let soul = hermes_dir.join("SOUL.md");
    if soul.is_file() {
        let _ = fs::copy(&soul, dir.join("SOUL.md"));
    }
    let desc = "Default Hermes profile -- every skill in the shared library, full build rules and default SOUL.";
    let _ = fs::write(
        dir.join("profile.yaml"),
        format!("name: default\ndescription: {desc}\n"),
    );
    let shared = home().join(".agents/skills");
    let link = dir.join("skills");
    #[cfg(unix)]
    {
        if shared.is_dir() {
            let _ = std::os::unix::fs::symlink(&shared, &link);
        }
    }
    #[cfg(not(unix))]
    {
        // Windows has no symlink without extra privilege: copy the tree so the staged
        // default profile still carries its skills.
        if shared.is_dir() {
            let _ = copy_dir_all(&shared, &link);
        }
    }
    Ok(())
}

#[cfg(not(unix))]
fn copy_dir_all(src: &Path, dst: &Path) -> std::io::Result<()> {
    fs::create_dir_all(dst)?;
    for entry in fs::read_dir(src)? {
        let entry = entry?;
        let to = dst.join(entry.file_name());
        if entry.file_type()?.is_dir() {
            copy_dir_all(&entry.path(), &to)?;
        } else {
            fs::copy(entry.path(), &to)?;
        }
    }
    Ok(())
}

/// True when the `littlebit` binary can be found on PATH or at `~/.local/bin/littlebit`.
pub fn available() -> bool {
    which_littlebit().is_some()
}

pub fn which_littlebit() -> Option<PathBuf> {
    crate::util::which("littlebit").or_else(|| {
        let p = home().join(".local/bin/littlebit");
        p.exists().then_some(p)
    })
}

/// Build one profile's LittleBit pack and verify it. The returned step is named
/// `local-model-pack` and is `ok` only when both `packs from-profile` and `packs verify` pass.
/// When `littlebit` is not installed the step succeeds with a skip note.
pub fn build_for_profile(hermes_dir: &Path, root: &Path, name: &str, force: bool) -> Step {
    let Some(lb) = which_littlebit() else {
        return Step::new(
            "local-model-pack",
            true,
            format!("{name}: skipped (littlebit not installed)"),
        );
    };
    let _ = fs::create_dir_all(root.join("packs"));
    let lb_s = lb.to_string_lossy().to_string();
    let root_s = root.to_string_lossy().to_string();
    let profiles_home = hermes_dir.join("profiles");
    let profiles_home_s = profiles_home.to_string_lossy().to_string();
    let mut args: Vec<String> = vec![
        "--root".into(),
        root_s.clone(),
        "packs".into(),
        "from-profile".into(),
        name.to_string(),
        "--profile-home".into(),
        profiles_home_s,
    ];
    if force {
        args.push("--force".into());
    }
    let refs: Vec<&str> = args.iter().map(|s| s.as_str()).collect();
    let (ok_build, out_build) = crate::util::sh(&lb_s, &refs);
    if !ok_build {
        let msg = out_build
            .lines()
            .rev()
            .find(|l| !l.trim().is_empty())
            .unwrap_or("littlebit packs from-profile failed");
        return Step::new(
            "local-model-pack",
            false,
            format!("{name}: pack build failed — {msg}"),
        );
    }
    let (ok_verify, out_verify) = crate::util::sh(&lb_s, &["--root", &root_s, "packs", "verify"]);
    let rep = match parse_verify_json(&out_verify) {
        Ok(r) => r,
        Err(e) => {
            return Step::new(
                "local-model-pack",
                false,
                format!(
                    "{name}: pack built but verify unreadable — {e}{}",
                    if ok_verify {
                        ""
                    } else {
                        " (verify command failed)"
                    }
                ),
            );
        }
    };
    let pack_slug = slug(name);
    let pack_rep = rep.reports.iter().find(|r| r.pack_id == pack_slug);
    let ok = ok_verify && verify_report_ok(&rep) && pack_rep.map(|r| r.ok).unwrap_or(false);
    let detail = match pack_rep {
        Some(r) if ok => format!(
            "built pack {} from profile {name} under {} ({} skill(s)); pack verify ok",
            pack_slug,
            root.display(),
            r.skills
        ),
        Some(r) => format!(
            "built pack {} but verify FAILED: {}",
            pack_slug,
            if r.issues.is_empty() {
                "pack report not ok".to_string()
            } else {
                r.issues.join("; ")
            }
        ),
        None => format!(
            "pack {pack_slug} built but absent from `packs verify` report under {}",
            root.display()
        ),
    };
    Step::new("local-model-pack", ok, detail)
}

/// Audit gate for local models: run `littlebit --root <root> packs verify`, list every
/// per-profile pack, and fail when anything is not ok. Intended to run before any local model
/// is used (SOUL rule 26: ALWAYS AUDIT/TEST/FIX/SECURE).
pub fn verify_models(root: &Path) -> Step {
    let Some(lb) = which_littlebit() else {
        return Step::new("verify-models", false, "littlebit binary not found");
    };
    let lb_s = lb.to_string_lossy().to_string();
    let root_s = root.to_string_lossy().to_string();
    let (ok_cmd, out_v) = crate::util::sh(&lb_s, &["--root", &root_s, "packs", "verify"]);
    let verify = match parse_verify_json(&out_v) {
        Ok(v) => v,
        Err(e) => {
            return Step::new(
                "verify-models",
                false,
                if ok_cmd {
                    format!("verify output unreadable: {e}")
                } else {
                    format!(
                        "packs verify failed: {}",
                        out_v.lines().last().unwrap_or("littlebit error")
                    )
                },
            );
        }
    };
    let (_, out_l) = crate::util::sh(&lb_s, &["--root", &root_s, "packs", "list"]);
    let list = parse_list_json(&out_l).ok();
    let list_str = format_pack_listing(list.as_ref(), &verify);
    let all_ok = ok_cmd && verify_report_ok(&verify);
    let count = verify.pack_count.max(verify.reports.len());
    let tiny_s = crate::littlebit::summary_line(&crate::littlebit::collect_status());
    if all_ok {
        if count == 0 {
            return Step::new(
                "verify-models",
                true,
                format!(
                    "0 pack(s) under {} — run `hermes-powerkit littlebit-packs` to build them · {tiny_s}",
                    root.display()
                ),
            );
        }
        return Step::new(
            "verify-models",
            true,
            format!(
                "{count} pack(s) verified under {}: {list_str} · {tiny_s}",
                root.display()
            ),
        );
    }
    let failed: Vec<String> = verify
        .reports
        .iter()
        .filter(|r| !r.ok)
        .map(|r| {
            if r.issues.is_empty() {
                format!("{} (not ok)", r.pack_id)
            } else {
                format!("{} ({})", r.pack_id, r.issues.join("; "))
            }
        })
        .collect();
    let why = if failed.is_empty() {
        format!(
            "packs verify reported not ok ({} pack(s): {list_str})",
            count
        )
    } else {
        format!("pack(s) failed: {}", failed.join(", "))
    };
    Step::new(
        "verify-models",
        false,
        format!("{why} — under {} · {tiny_s}", root.display()),
    )
}

/// Build a pack per profile under `<root>/packs` (default root `~/.local/share/littlebit`).
/// Existing packs are left alone unless `force`; the result is verified with
/// `littlebit --root <root> packs verify`. Never deletes: `--force` lets littlebit archive the old
/// pack under `<root>/attic/`.
pub fn run(hermes_dir: &Path, root: &Path, apply: bool, force: bool) -> Step {
    let packs_dir = root.join("packs");
    let _ = fs::create_dir_all(&packs_dir);
    let names = profile_names(hermes_dir);
    let Some(lb) = which_littlebit() else {
        return Step::new(
            "littlebit-packs",
            false,
            format!(
                "littlebit binary not found ({} profile(s) to pack)",
                names.len()
            ),
        );
    };
    let lb_s = lb.to_string_lossy().to_string();
    let root_s = root.to_string_lossy().to_string();
    let profiles_home = hermes_dir.join("profiles");
    let profiles_home_s = profiles_home.to_string_lossy().to_string();
    let mut rep = PacksReport::default();
    let mut stages: Vec<PathBuf> = Vec::new();
    for name in &names {
        let pack_file = packs_dir.join(format!("{}.json", slug(name)));
        if pack_file.is_file() && !force {
            rep.skipped.push(name.clone());
            continue;
        }
        if !apply {
            rep.built.push(format!("{name} (would build)"));
            continue;
        }
        let (phome, pname) = if name == "default" {
            let staging =
                std::env::temp_dir().join(format!("pk-lb-default-{}", crate::util::now_ts()));
            let _ = fs::create_dir_all(&staging);
            if let Err(e) = stage_default_profile(hermes_dir, &staging) {
                rep.errors.push(e);
                continue;
            }
            stages.push(staging.clone());
            (staging.to_string_lossy().to_string(), "default".to_string())
        } else {
            (profiles_home_s.clone(), name.clone())
        };
        let mut args: Vec<String> = vec![
            "--root".into(),
            root_s.clone(),
            "packs".into(),
            "from-profile".into(),
            pname.clone(),
            "--profile-home".into(),
            phome,
        ];
        if force {
            args.push("--force".into());
        }
        let arg_refs: Vec<&str> = args.iter().map(|s| s.as_str()).collect();
        let (ok, out) = crate::util::sh(&lb_s, &arg_refs);
        if ok {
            rep.built.push(name.clone());
        } else {
            rep.errors.push(format!(
                "{name}: {}",
                out.lines()
                    .last()
                    .unwrap_or("littlebit from-profile failed")
            ));
        }
    }
    for st in &stages {
        let _ = fs::remove_dir_all(st);
    }
    if apply && rep.built.iter().any(|b| !b.ends_with("(would build)")) {
        let (ok, out) = crate::util::sh(&lb_s, &["--root", &root_s, "packs", "verify"]);
        rep.verified = ok;
        rep.verify_detail = out.lines().last().unwrap_or("").to_string();
    } else {
        rep.verified = true;
        rep.verify_detail = "not run (nothing built)".into();
    }
    let ok = rep.errors.is_empty() && rep.verified;
    let detail = format!(
        "root {} · {} pack(s) built, {} kept, {} error(s); verify: {}",
        root.display(),
        rep.built.len(),
        rep.skipped.len(),
        rep.errors.len(),
        if rep.verified { "ok" } else { "FAILED" }
    );
    let mut st = Step::new("littlebit-packs", ok, detail);
    if !rep.errors.is_empty() {
        st.detail.push_str(&format!(" — {}", rep.errors.join("; ")));
    }
    st
}

/// Pack slug from a profile name (lowercase alnum + dashes).
pub fn slug(name: &str) -> String {
    let mut out = String::new();
    let mut dash = false;
    for c in name.to_lowercase().chars() {
        if c.is_ascii_alphanumeric() {
            out.push(c);
            dash = false;
        } else if !dash && !out.is_empty() {
            out.push('-');
            dash = true;
        }
    }
    out.trim_matches('-').to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slugs_and_profile_names() {
        assert_eq!(slug("web-builder"), "web-builder");
        assert_eq!(slug("Arena Storefront"), "arena-storefront");
        let root = std::env::temp_dir().join(format!(
            "pk-lbp-{}-{}",
            std::process::id(),
            crate::util::now_ts()
        ));
        let hh = root.join("hermes");
        fs::create_dir_all(hh.join("profiles/web-builder")).unwrap();
        fs::create_dir_all(hh.join("profiles/.hidden")).unwrap();
        let wb_skill = hh.join("profiles/web-builder/skills/demo");
        fs::create_dir_all(&wb_skill).unwrap();
        fs::write(wb_skill.join("SKILL.md"), "x").unwrap();
        fs::write(hh.join("profiles/web-builder/SOUL.md"), "x").unwrap();
        fs::create_dir_all(hh.join("profiles/incomplete")).unwrap();
        fs::write(hh.join("profiles/incomplete/SOUL.md"), "x").unwrap();
        let names = profile_names(&hh);
        assert_eq!(names.first().map(|s| s.as_str()), Some("default"));
        assert!(names.contains(&"web-builder".to_string()));
        assert!(!names.iter().any(|n| n == "incomplete"));
        assert!(!names.iter().any(|n| n == ".hidden"));
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn parses_verify_and_list_reports() {
        let verify = r#"{"ok":true,"pack_count":2,"reports":[
            {"pack_id":"web-builder","name":"Web","skills":119,"ok":true,"issues":[]},
            {"pack_id":"researcher","name":"R","skills":30,"ok":true,"issues":[]}]}"#;
        let v = parse_verify_json(verify).unwrap();
        assert_eq!(v.pack_count, 2);
        assert!(verify_report_ok(&v));
        let list = r#"{"packs":[{"pack_id":"web-builder","skill_count":119,"path":"/x/web.json"},
                                 {"pack_id":"researcher","skill_count":30,"path":"/x/res.json"}]}"#;
        let l = parse_list_json(list).unwrap();
        assert_eq!(
            format_pack_listing(Some(&l), &v),
            "web-builder (119 skills), researcher (30 skills)"
        );
        // without a list, the verify reports supply the listing
        assert_eq!(
            format_pack_listing(None, &v),
            "web-builder (119 skills), researcher (30 skills)"
        );
        // one failing pack fails the report
        let bad = r#"{"ok":true,"pack_count":2,"reports":[
            {"pack_id":"web-builder","ok":true,"skills":119,"issues":[]},
            {"pack_id":"researcher","ok":false,"skills":30,"issues":["missing ABSTAIN"]}]}"#;
        let b = parse_verify_json(bad).unwrap();
        assert!(!verify_report_ok(&b));
        assert!(parse_verify_json("not json").is_err());
    }
}
