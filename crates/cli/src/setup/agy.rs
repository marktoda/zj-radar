//! `zj-radar setup agy` (alias: `antigravity`) — vendor an auto-loaded
//! Antigravity plugin into `~/.gemini/config/plugins/zj-radar/` (`plugin.json`
//! and `hooks.json`). Antigravity discovers global plugin directories there
//! automatically, so no edit to the user's `~/.gemini/config/hooks.json` is
//! needed; `--uninstall` deletes both files and removes the emptied directory.
//! Install, uninstall, `--check`, and producer detection all key on the
//! ownership markers in `detect.rs`.

use super::detect::{agy_hooks_is_ours, agy_manifest_is_ours};
use super::vendored::{
    dry_run_backup_line, kept_backup_line, plan_install, plan_uninstall, read_existing, refuse_if_managed,
    remove_backup_if_ours, write_bridge, Existing, InstallPlan, UninstallPlan,
};
use super::*;

use serde_json::json;
use std::ffi::OsString;
use std::path::PathBuf;

pub(crate) const AGY_PLUGIN_DIR_NAME: &str = "zj-radar";
pub(crate) const AGY_PLUGIN_MANIFEST_FILE_NAME: &str = "plugin.json";
pub(crate) const AGY_PLUGIN_HOOKS_FILE_NAME: &str = "hooks.json";
pub(crate) const AGY_MANIFEST_MARKER: &str = "zj-radar-agy";
pub(crate) const AGY_HOOK_MARKER_PREFIX: &str = "ZJ_RADAR_AGY_HOOK=";
#[cfg(test)]
pub(crate) const AGY_HOOK_MARKER: &str = "ZJ_RADAR_AGY_HOOK=v1";
pub(crate) const AGY_HOOK_TIMEOUT_SECS: u64 = crate::pipe::DEFAULT_PIPE_TIMEOUT_SECS + 5;
#[cfg(test)]
pub(crate) const AGY_HOOK_EVENTS: [&str; 5] = ["SessionStart", "PreInvocation", "PreToolUse", "PostToolUse", "Stop"];

const AGY_HOOK_COMMAND_ALLOW: &str =
    "ZJ_RADAR_AGY_HOOK=v1 zj-radar notify agy || printf '%s\\n' '{\"decision\":\"allow\"}'";
const AGY_HOOK_COMMAND_EMPTY: &str = "ZJ_RADAR_AGY_HOOK=v1 zj-radar notify agy || printf '{}\\n'";

fn agy_gemini_dir() -> Option<PathBuf> {
    agy_gemini_dir_from(std::env::var_os("HOME"))
}

fn agy_gemini_dir_from(home: Option<OsString>) -> Option<PathBuf> {
    home.filter(|h| !h.is_empty()).map(|h| PathBuf::from(h).join(".gemini"))
}

/// Antigravity CLI's own app-data dir (`~/.gemini/antigravity-cli`). Used for
/// presence detection instead of bare `~/.gemini` so Gemini-CLI-only machines
/// aren't misdetected as having Antigravity installed.
pub(crate) fn agy_cli_data_dir() -> Option<PathBuf> {
    agy_gemini_dir().map(|d| d.join("antigravity-cli"))
}

pub(crate) fn agy_global_config_path() -> Option<PathBuf> {
    agy_gemini_dir().map(|d| d.join("config").join("config.json"))
}

pub(crate) fn agy_plugin_dir() -> Option<PathBuf> {
    agy_gemini_dir().map(|d| d.join("config").join("plugins").join(AGY_PLUGIN_DIR_NAME))
}

pub(crate) fn agy_plugin_manifest_path() -> Option<PathBuf> {
    agy_plugin_dir().map(|d| d.join(AGY_PLUGIN_MANIFEST_FILE_NAME))
}

pub(crate) fn agy_plugin_hooks_path() -> Option<PathBuf> {
    agy_plugin_dir().map(|d| d.join(AGY_PLUGIN_HOOKS_FILE_NAME))
}

pub(crate) fn agy_plugin_manifest_text() -> Option<String> {
    agy_plugin_manifest_path().and_then(|p| std::fs::read_to_string(p).ok())
}

pub(crate) fn agy_plugin_hooks_text() -> Option<String> {
    agy_plugin_hooks_path().and_then(|p| std::fs::read_to_string(p).ok())
}

pub(crate) fn agy_global_config_text() -> Option<String> {
    agy_global_config_path().and_then(|p| std::fs::read_to_string(p).ok())
}

/// Is either half of our Antigravity plugin on disk? Used by the bare doctor
/// so a PATH-less `agy` with our plugin installed is still checked.
pub(crate) fn agy_plugin_is_ours_on_disk() -> bool {
    agy_plugin_manifest_text().is_some_and(|t| agy_manifest_is_ours(&t))
        || agy_plugin_hooks_text().is_some_and(|t| agy_hooks_is_ours(&t))
}

pub(crate) fn agy_installed_from(on_path: bool, cli_dir_exists: bool, plugin_exists: bool) -> bool {
    on_path || cli_dir_exists || plugin_exists
}

fn agy_installed(agy_on_path: bool) -> bool {
    agy_installed_from(
        agy_on_path,
        agy_cli_data_dir().is_some_and(|d| d.is_dir()),
        agy_plugin_manifest_path().is_some_and(|p| p.exists()) || agy_plugin_hooks_path().is_some_and(|p| p.exists()),
    )
}

/// Generated `plugin.json` for `~/.gemini/config/plugins/zj-radar/`.
/// Version tracks `CARGO_PKG_VERSION` automatically so `zj-radar update` keeps
/// the installed manifest in sync without a separate release bump weld.
pub(crate) fn agy_plugin_manifest_json() -> String {
    let v = json!({
        "$schema": "https://antigravity.google/schemas/v1/plugin.json",
        "name": AGY_PLUGIN_DIR_NAME,
        "displayName": "zj-radar",
        "version": env!("CARGO_PKG_VERSION"),
        "description": "Broadcast Antigravity (agy) agent status to the zj-radar Zellij sidebar.",
        "author": {
            "name": "Mark Toda",
            "url": "https://github.com/marktoda/zj-radar"
        },
        "homepage": "https://github.com/marktoda/zj-radar",
        "repository": "https://github.com/marktoda/zj-radar",
        "license": "MIT",
        "keywords": ["zellij", "zj-radar", AGY_MANIFEST_MARKER]
    });
    let mut s = serde_json::to_string_pretty(&v).expect("manifest json serializes");
    s.push('\n');
    s
}

/// Generated `hooks.json` for `~/.gemini/config/plugins/zj-radar/`.
pub(crate) fn agy_plugin_hooks_json() -> String {
    let flat = |cmd: &str| {
        json!([{
            "type": "command",
            "command": cmd,
            "timeout": AGY_HOOK_TIMEOUT_SECS
        }])
    };
    let grouped = |cmd: &str| {
        json!([{
            "matcher": "*",
            "hooks": [{
                "type": "command",
                "command": cmd,
                "timeout": AGY_HOOK_TIMEOUT_SECS
            }]
        }])
    };
    let v = json!({
        "zj-radar": {
            "SessionStart": flat(AGY_HOOK_COMMAND_EMPTY),
            "PreInvocation": flat(AGY_HOOK_COMMAND_EMPTY),
            "PreToolUse": grouped(AGY_HOOK_COMMAND_ALLOW),
            "PostToolUse": grouped(AGY_HOOK_COMMAND_EMPTY),
            "Stop": flat(AGY_HOOK_COMMAND_EMPTY)
        }
    });
    let mut s = serde_json::to_string_pretty(&v).expect("hooks json serializes");
    s.push('\n');
    s
}

struct PluginFile {
    role: &'static str,
    path: PathBuf,
    contents: String,
    existing: Existing,
    is_ours: fn(&str) -> bool,
}

fn plugin_files() -> Option<Vec<PluginFile>> {
    let manifest = agy_plugin_manifest_path()?;
    let hooks = agy_plugin_hooks_path()?;
    Some(vec![
        PluginFile {
            role: "plugin.json",
            existing: read_existing(&manifest),
            path: manifest,
            contents: agy_plugin_manifest_json(),
            is_ours: agy_manifest_is_ours,
        },
        PluginFile {
            role: "hooks.json",
            existing: read_existing(&hooks),
            path: hooks,
            contents: agy_plugin_hooks_json(),
            is_ours: agy_hooks_is_ours,
        },
    ])
}

fn paths_list(paths: impl Iterator<Item = PathBuf>) -> String {
    paths.map(|p| p.display().to_string()).collect::<Vec<_>>().join(" and ")
}

pub(crate) fn setup_agy(uninstall: bool, opts: BridgeSetupOpts) {
    if agy_gemini_dir().is_none() {
        crate::exit::fail_report("agy", "skipped — set $HOME so Antigravity's config dir can be resolved");
        return;
    }
    let Some(files) = plugin_files() else { return };
    let agy_on_path = which("agy");
    if !uninstall && !agy_installed(agy_on_path) {
        return report_skip("agy", "binary/config not found", opts.explicit);
    }
    let env = AgyEnv {
        agy_on_path,
        zj_radar_on_path: which("zj-radar"),
        manifest_text: files[0].existing.text().map(str::to_string),
        hooks_text: files[1].existing.text().map(str::to_string),
        config_text: agy_global_config_text(),
    };
    let facts = analyze_agy(&env);

    if uninstall {
        uninstall_agy(&files, &opts);
        return;
    }

    let plans: Vec<InstallPlan> =
        files.iter().map(|f| plan_install(&f.existing, &f.contents, opts.force, f.is_ours)).collect();
    let foreign: Vec<&PluginFile> =
        files.iter().zip(&plans).filter(|(_, p)| **p == InstallPlan::RefuseForeign).map(|(f, _)| f).collect();
    if !foreign.is_empty() {
        let why = foreign.iter().map(|f| f.existing.refusal_reason(&f.path)).collect::<Vec<_>>().join("; ");
        crate::exit::fail_report(
            "agy",
            format!("{why}. Refusing to overwrite it.\nRe-run with --force to replace it."),
        );
        return;
    }
    let to_write: Vec<&PluginFile> =
        files.iter().zip(&plans).filter(|(_, p)| **p == InstallPlan::Write).map(|(f, _)| f).collect();
    if to_write.is_empty() {
        println!("agy: plugin already up to date ({})", paths_list(files.iter().map(|f| f.path.clone())));
        print_agy_guidance(&facts, false);
        return;
    }
    let managed: Vec<bool> = to_write.iter().map(|f| refuse_if_managed("agy", &f.path, false)).collect();
    if managed.contains(&true) {
        return;
    }
    if opts.dry_run {
        for f in &to_write {
            println!("--- {} (dry-run) ---\n{}", f.path.display(), f.contents);
        }
        print_agy_guidance(&facts, true);
        return;
    }
    let prompt = format!("Write {}?", paths_list(to_write.iter().map(|f| f.path.clone())));
    if !confirm(&prompt, opts.yes, opts.is_tty) {
        return report_declined("agy", opts.is_tty, opts.explicit);
    }
    for f in &to_write {
        if let Err(e) = write_bridge(&f.path, &f.contents, &f.existing, f.is_ours) {
            crate::exit::fail_report("agy", format!("write failed — {e}"));
            return;
        }
        println!("agy: plugin file installed ({}, {})", f.path.display(), f.role);
    }
    print_agy_guidance(&facts, true);
}

fn uninstall_agy(files: &[PluginFile], opts: &BridgeSetupOpts) {
    let mut to_remove: Vec<&PluginFile> = Vec::new();
    for f in files {
        match plan_uninstall(&f.existing, f.is_ours) {
            UninstallPlan::Absent => {}
            UninstallPlan::NotOurs => {
                println!("agy: {} not ours (marker absent) — leaving {}", f.role, f.path.display());
            }
            UninstallPlan::Remove if refuse_if_managed("agy", &f.path, true) => {}
            UninstallPlan::Remove => to_remove.push(f),
        }
    }
    if to_remove.is_empty() {
        if files.iter().all(|f| matches!(plan_uninstall(&f.existing, f.is_ours), UninstallPlan::Absent)) {
            println!("agy: plugin not installed ({})", paths_list(files.iter().map(|f| f.path.clone())));
        }
        return;
    }
    let listed = paths_list(to_remove.iter().map(|f| f.path.clone()));
    if opts.dry_run {
        println!("--- would remove {listed} (dry-run) ---");
        for line in to_remove.iter().filter_map(|f| dry_run_backup_line("agy", &f.path, f.is_ours)) {
            println!("{line}");
        }
        return;
    }
    if !confirm(&format!("Remove {listed}?"), opts.yes, opts.is_tty) {
        return report_declined("agy", opts.is_tty, opts.explicit);
    }
    for f in &to_remove {
        if let Err(e) = std::fs::remove_file(&f.path) {
            crate::exit::fail_report("agy", format!("remove failed — {e}"));
            continue;
        }
        println!("agy: plugin file removed ({})", f.path.display());
        if let Some(bak) = remove_backup_if_ours(&f.path, f.is_ours) {
            println!("{}", kept_backup_line("agy", &bak, &f.path, false));
        }
    }
    if let Some(dir) = agy_plugin_dir() {
        let _ = std::fs::remove_dir(dir);
    }
}

fn print_agy_guidance(facts: &AgyFacts, wrote: bool) {
    if !facts.zj_radar_on_path {
        eprintln!(
            "agy: warning — `zj-radar` not found on PATH; the hooks spawn it per event, \
             so status won't broadcast until it's installed"
        );
    }
    if matches!(facts.plugin_enabled, AgyPluginEnabled::Disabled) {
        eprintln!("agy: warning — `zj-radar` plugin is disabled in config.json; run `agy plugin enable zj-radar`");
    }
    if wrote {
        println!("agy: restart agy (or start a new session) for the plugin hooks to take effect.");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn agy_gemini_dir_resolves_home_dot_gemini() {
        assert_eq!(agy_gemini_dir_from(Some(OsString::from("/home/u"))), Some(PathBuf::from("/home/u/.gemini")));
        assert_eq!(agy_gemini_dir_from(Some(OsString::new())), None);
        assert_eq!(agy_gemini_dir_from(None), None);
    }

    #[test]
    fn agy_counts_as_installed_via_binary_cli_dir_or_plugin() {
        assert!(agy_installed_from(true, false, false));
        assert!(agy_installed_from(false, true, false));
        assert!(agy_installed_from(false, false, true));
        assert!(!agy_installed_from(false, false, false));
    }

    /// Weld: generated plugin.json and hooks.json carry their ownership
    /// markers, wire every AGY_HOOK_EVENTS entry, and keep timeout headroom
    /// above the send cap + backstop.
    #[test]
    fn generated_plugin_files_carry_markers_and_valid_hook_contract() {
        let manifest = agy_plugin_manifest_json();
        assert!(agy_manifest_is_ours(&manifest), "manifest must match its own ownership detector");
        let mv: serde_json::Value = serde_json::from_str(&manifest).expect("manifest parses");
        assert_eq!(mv["name"], AGY_PLUGIN_DIR_NAME);
        assert_eq!(mv["version"], env!("CARGO_PKG_VERSION"));

        let hooks = agy_plugin_hooks_json();
        assert!(agy_hooks_is_ours(&hooks), "hooks.json must match its own ownership detector");
        let hv: serde_json::Value = serde_json::from_str(&hooks).expect("hooks.json parses");
        let group = hv["zj-radar"].as_object().expect("zj-radar named hook group");
        for event in AGY_HOOK_EVENTS {
            let entries = group.get(event).and_then(|v| v.as_array()).expect(event);
            let handler = match event {
                "PreToolUse" | "PostToolUse" => &entries[0]["hooks"][0],
                _ => &entries[0],
            };
            let cmd = handler["command"].as_str().expect("command");
            assert!(cmd.contains(AGY_HOOK_MARKER), "{event}: {cmd}");
            assert!(cmd.contains("zj-radar notify agy"), "{event}: {cmd}");
            if event == "PreToolUse" {
                assert!(cmd.contains(r#"{"decision":"allow"}"#), "PreToolUse fallback must allow: {cmd}");
            }
            let timeout = handler["timeout"].as_u64().expect("timeout");
            assert!(timeout >= crate::pipe::DEFAULT_PIPE_TIMEOUT_SECS + 2, "{event}: timeout {timeout}");
        }
    }
}
