use super::*;

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum CheckLevel {
    Ok,
    Warn,
    Missing,
    /// Advice about state the doctor cannot observe (e.g. Codex hook trust).
    /// Prints as `note`; never counts toward the Missing exit code, and unlike
    /// `Warn` doesn't imply anything is off — a healthy install may carry one.
    Note,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct CheckItem {
    level: CheckLevel,
    name: &'static str,
    detail: String,
}

impl CheckItem {
    fn ok(name: &'static str, detail: impl Into<String>) -> Self {
        Self { level: CheckLevel::Ok, name, detail: detail.into() }
    }

    fn warn(name: &'static str, detail: impl Into<String>) -> Self {
        Self { level: CheckLevel::Warn, name, detail: detail.into() }
    }

    fn missing(name: &'static str, detail: impl Into<String>) -> Self {
        Self { level: CheckLevel::Missing, name, detail: detail.into() }
    }

    fn note(name: &'static str, detail: impl Into<String>) -> Self {
        Self { level: CheckLevel::Note, name, detail: detail.into() }
    }
}

/// Returns true when any item is `Missing` — the doctor's contribution to the
/// process exit code, so `zj-radar setup --check && zj-radar run` can gate.
/// Warns don't fail: they're advice, not a broken install.
pub(crate) fn check_codex(legacy_notify: bool) -> bool {
    let env = CodexEnv {
        codex_on_path: which("codex"),
        zj_radar_on_path: which("zj-radar"),
        config_text: codex_config_path().and_then(|p| std::fs::read_to_string(p).ok()),
        hooks_text: codex_hooks_path().and_then(|p| std::fs::read_to_string(p).ok()),
        daemon_running: codex_config_path()
            .and_then(|p| p.parent().map(crate::codex_daemon::daemon_running))
            .unwrap_or(false),
    };
    let items = codex_check_items(&analyze_codex(&env), legacy_notify);
    println!("codex:");
    print_check_items(&items)
}

/// `CheckItem`s for `zj-radar setup zellij --check`. Pure over fully-derived
/// `ZellijFacts` plus the NAME of the layout those facts were read for
/// (`--layout NAME`, else the config's `default_layout`, else `default`);
/// the derivation lives in `analyze_zellij` / `read_zellij_env`.
pub(crate) fn zellij_check_items(f: &ZellijFacts, layout_name: &str) -> Vec<CheckItem> {
    let mut items = Vec::new();

    // 0. the zellij binary itself — every other item is moot without it, and
    // an all-ok report on a zellij-less machine would be a --check lie.
    let floor = min_supported_zellij_display();
    items.push(match &f.zellij_version {
        None => CheckItem::missing("zellij binary", zellij_missing_message()),
        Some(v) if !zellij_version_is_supported(v) => CheckItem::warn(
            "zellij binary",
            format!(
                "found `{v}` — the sidebar needs Zellij {floor}+ (newer is fine; older \
                 versions predate the plugin API this build targets, and 0.44 patches \
                 before .3 let the sidebar pop out during layout swaps)"
            ),
        ),
        Some(v) => CheckItem::ok("zellij binary", format!("found on PATH ({v})")),
    });

    // 1. alias — "present" means managed marker OR an unmanaged alias line.
    let alias_present = f.managed_alias_present || f.unmanaged_alias_present;
    items.push(match (alias_present, f.alias_is_store_path) {
        (false, _) => CheckItem::missing("alias", "radar plugin alias not found in config.kdl"),
        (true, true) => CheckItem::warn(
            "alias",
            "alias points at /nix/store/ path — grant won't persist across rebuilds; run `setup zellij` after each rebuild",
        ),
        (true, false) => CheckItem::ok("alias", "radar plugin alias present in config.kdl"),
    });

    // 2. wasm
    items.push(if f.wasm_present {
        CheckItem::ok("wasm", "wasm plugin file present")
    } else {
        CheckItem::missing(
            "wasm",
            "wasm plugin file not found — run `zj-radar setup zellij --wasm <path>` or `--download`",
        )
    });

    // 3. layout (rail) — name the layout actually inspected: "default layout"
    // was a lie under `--check --layout mine`.
    items.push(match f.has_rail {
        None => CheckItem::warn(
            "layout",
            format!(
                "no `{layout_name}` layout file found — the rail won't appear; run `zj-radar setup zellij --inject` to create one"
            ),
        ),
        Some(true) => CheckItem::ok("layout", format!("`{layout_name}` layout has the radar rail")),
        Some(false) => CheckItem::missing(
            "layout",
            format!(
                "`{layout_name}` layout does not have the radar rail — run `zj-radar setup zellij` or paste the snippet"
            ),
        ),
    });

    // 3b. tab bodies — only meaningful with the rail present: its split nests
    // `children`, and Zellij spawns no terminal for a nested placeholder with
    // nothing to fill it (zellij#5618), so a body-less `tab` opens with the
    // rail alone. The rail keeps that tab alive (it stays selectable until a
    // terminal joins — issue #46), but the user still has to open a pane.
    if f.has_rail == Some(true) && !f.empty_tab_bodies.is_empty() {
        items.push(CheckItem::warn(
            "tab bodies",
            format!(
                "`{layout_name}` declares {} {} with no pane in the body ({}) — Zellij spawns no \
                 terminal for an empty tab inside the rail's split, so it opens with only the \
                 rail; add `pane` to each body (docs/troubleshooting.md → \"Tab opens with only the rail\")",
                f.empty_tab_bodies.len(),
                if f.empty_tab_bodies.len() == 1 { "tab" } else { "tabs" },
                f.empty_tab_bodies.join(", "),
            ),
        ));
    }

    // 4. grant
    items.push(match f.granted {
        None => CheckItem::warn("grant", "no permissions.kdl found — run `zj-radar setup zellij -y` to pre-authorize"),
        Some(true) => CheckItem::ok("grant", "wasm is granted in permissions.kdl"),
        Some(false) => CheckItem::missing(
            "grant",
            "wasm not granted — run `zj-radar setup zellij -y` to pre-authorize (or `--grant` from inside Zellij)",
        ),
    });

    // 5. producer — diagnosis, not a guess: say WHICH producers the doctor saw.
    items.push(if f.producers.is_empty() {
        let routes: Vec<String> =
            crate::agents::Agent::ALL.iter().map(|a| format!("`zj-radar setup {}`", a.source())).collect();
        CheckItem::missing("producer", format!("no producer detected — run one of {}", routes.join(", ")))
    } else {
        CheckItem::ok("producer", format!("wired: {}", crate::producers::names(&f.producers)))
    });

    // 6. managed config (only emit when true)
    if f.config_managed {
        items.push(CheckItem::warn("managed config", "config.kdl is managed (symlink); edits may be overwritten"));
    }

    items
}

/// Zellij's config precedence puts the `ZELLIJ_CONFIG_FILE` env var above
/// config-dir resolution, and setup's resolver honors `ZELLIJ_CONFIG_DIR`/XDG
/// but not this var — so setup can edit a config.kdl Zellij never reads while
/// the doctor reports healthy. Warn when the var points somewhere other than
/// the resolved config path. Pure (env read by the caller), mirroring
/// `resolve_config_dir`.
pub(crate) fn zellij_config_file_item(
    zellij_config_file: Option<std::ffi::OsString>,
    resolved: &std::path::Path,
) -> Option<CheckItem> {
    let file = std::path::PathBuf::from(zellij_config_file.filter(|v| !v.is_empty())?);
    if file == resolved {
        return None;
    }
    Some(CheckItem::warn(
        "config env",
        format!(
            "Zellij will read $ZELLIJ_CONFIG_FILE={}, not {} — unset it or point setup at it",
            file.display(),
            resolved.display()
        ),
    ))
}

/// Returns true when any item is `Missing` — see [`check_codex`]. The claude
/// producer is wired through Claude Code's plugin marketplace, so the doctor
/// has exactly two facts to verify: the binary and the installed plugin.
pub(crate) fn check_claude() -> bool {
    let wired = crate::producers::ProducerTexts::read().is_wired(crate::agents::Agent::Claude);
    let items = claude_check_items(which("claude"), wired);
    println!("claude:");
    print_check_items(&items)
}

pub(crate) fn claude_check_items(on_path: bool, wired: bool) -> Vec<CheckItem> {
    vec![
        // Claude Code's local install is a shell alias to
        // `~/.claude/local/claude`, never on PATH — so with the plugin
        // installed, a PATH-less binary is advice, like the bridge agents.
        agent_binary_item(
            "claude binary",
            on_path,
            wired,
            "the plugin is installed (a local install runs via a shell alias)",
        ),
        if wired {
            CheckItem::ok("plugin", format!("{CLAUDE_PLUGIN} plugin installed"))
        } else {
            CheckItem::missing("plugin", format!("{CLAUDE_PLUGIN} not installed — run `zj-radar setup claude`"))
        },
    ]
}

/// Returns true when any item is `Missing` — see [`check_codex`]. The opencode
/// producer is a vendored JS bridge plugin in opencode's auto-loaded plugins
/// dir; the doctor has two facts: the binary and our marker in the plugin file.
pub(crate) fn check_opencode() -> bool {
    let env = OpencodeEnv {
        opencode_on_path: which("opencode"),
        zj_radar_on_path: which("zj-radar"),
        plugin_text: opencode_plugin_text(),
        tui_plugin_text: opencode_tui_plugin_text(),
    };
    let items = opencode_check_items(&analyze_opencode(&env));
    println!("opencode:");
    print_check_items(&items)
}

pub(crate) fn opencode_check_items(f: &OpencodeFacts) -> Vec<CheckItem> {
    vec![
        agent_binary_item(
            "opencode binary",
            f.opencode_on_path,
            f.plugin_is_ours == Some(true) || f.tui_plugin_is_ours == Some(true),
            "the bridge is installed",
        ),
        if f.zj_radar_on_path {
            CheckItem::ok("zj-radar binary", "found on PATH")
        } else {
            CheckItem::missing("zj-radar binary", "not found on PATH")
        },
        // One item per bridge: opencode 1.x loads the plugin file, 2.x the TUI
        // plugin directory. Both are installed together, so a missing one
        // means a stale install (a release before the 2.x bridge existed).
        opencode_bridge_item("plugin (opencode 1.x)", f.plugin_is_ours),
        opencode_bridge_item("plugin (opencode 2.x)", f.tui_plugin_is_ours),
    ]
}

fn opencode_bridge_item(name: &'static str, is_ours: Option<bool>) -> CheckItem {
    match is_ours {
        // `opencode` is in `AGENT_NAMES`, so an uninstrumented pane is
        // suppressed from command-tracking: without the bridge its row is
        // dark, not merely un-enriched — say so, it's the reason to act.
        None => CheckItem::missing(
            name,
            "zj-radar bridge plugin not installed — opencode panes stay dark until it is; run `zj-radar setup opencode` and restart opencode",
        ),
        Some(true) => CheckItem::ok(name, "zj-radar bridge plugin installed"),
        Some(false) => CheckItem::warn(
            name,
            "plugin file present but not ours (no marker) — re-run `zj-radar setup opencode --force` to replace it",
        ),
    }
}

/// Returns true when any item is `Missing` — see [`check_codex`].
pub(crate) fn check_pi() -> bool {
    let pi_on_path = which("pi");
    let pi_version = pi_on_path.then(|| version_output_bounded("pi", std::time::Duration::from_secs(5))).flatten();
    let env =
        PiEnv { pi_on_path, zj_radar_on_path: which("zj-radar"), extension_text: pi_extension_text(), pi_version };
    let items = pi_check_items(&analyze_pi(&env));
    println!("pi:");
    print_check_items(&items)
}

/// Returns true when any item is `Missing` — see [`check_codex`].
pub(crate) fn check_omp() -> bool {
    let env =
        OmpEnv { omp_on_path: which("omp"), zj_radar_on_path: which("zj-radar"), extension_text: omp_extension_text() };
    let items = omp_check_items(&analyze_omp(&env));
    println!("omp:");
    print_check_items(&items)
}

pub(crate) fn omp_check_items(f: &OmpFacts) -> Vec<CheckItem> {
    vec![
        agent_binary_item("omp binary", f.omp_on_path, f.extension_is_ours == Some(true), "the bridge is installed"),
        if f.zj_radar_on_path {
            CheckItem::ok("zj-radar binary", "found on PATH")
        } else {
            CheckItem::missing("zj-radar binary", "not found on PATH")
        },
        match f.extension_is_ours {
            // `omp` is in `AGENT_NAMES`: without the bridge its pane is dark.
            None => CheckItem::missing(
                "extension",
                "zj-radar bridge extension not installed — omp panes stay dark until it is; run `zj-radar setup omp` and restart omp",
            ),
            Some(true) => CheckItem::ok("extension", "zj-radar bridge extension installed"),
            Some(false) => CheckItem::warn(
                "extension",
                "zj-radar-omp.js present but not ours (no marker) — re-run `zj-radar setup omp --force` to replace it",
            ),
        },
    ]
}

/// Returns true when any item is `Missing` — see [`check_codex`].
pub(crate) fn check_agy() -> bool {
    let env = AgyEnv {
        agy_on_path: which("agy"),
        zj_radar_on_path: which("zj-radar"),
        manifest_text: agy_plugin_manifest_text(),
        hooks_text: agy_plugin_hooks_text(),
        config_text: agy_global_config_text(),
    };
    let items = agy_check_items(&analyze_agy(&env));
    println!("agy:");
    print_check_items(&items)
}

pub(crate) fn agy_check_items(f: &AgyFacts) -> Vec<CheckItem> {
    let wired = f.manifest_is_ours == Some(true) && f.hooks_is_ours == Some(true);
    let mut items = vec![
        agent_binary_item("agy binary", f.agy_on_path, wired, "the Antigravity plugin is installed"),
        if f.zj_radar_on_path {
            CheckItem::ok("zj-radar binary", "found on PATH")
        } else {
            CheckItem::missing("zj-radar binary", "not found on PATH")
        },
        agy_plugin_file_item("plugin (plugin.json)", f.manifest_is_ours),
        agy_plugin_file_item("plugin (hooks.json)", f.hooks_is_ours),
    ];
    match &f.plugin_enabled {
        AgyPluginEnabled::EnabledOrUnset => {}
        AgyPluginEnabled::Disabled => items.push(CheckItem::warn(
            "plugin enabled",
            "`zj-radar` plugin is disabled in ~/.gemini/config/config.json — run `agy plugin enable zj-radar`",
        )),
        AgyPluginEnabled::ConfigError(e) => items.push(CheckItem::warn("config.json", e.clone())),
    }
    items
}

fn agy_plugin_file_item(name: &'static str, is_ours: Option<bool>) -> CheckItem {
    match is_ours {
        // `agy` is in `AGENT_NAMES`: without the plugin its pane stays dark.
        None => CheckItem::missing(
            name,
            "zj-radar Antigravity plugin not installed — agy panes stay dark until it is; run `zj-radar setup agy` and restart agy",
        ),
        Some(true) => CheckItem::ok(name, "zj-radar Antigravity plugin installed"),
        Some(false) => CheckItem::warn(
            name,
            "file present but not ours (no marker) — re-run `zj-radar setup agy --force` to replace it",
        ),
    }
}

/// The agent-binary item for an instrumented agent. Missing from PATH is
/// only `Missing` when our wiring (bridge, hooks, notify slot) isn't installed
/// either: `setup` accepts a PATH-less (bun/Nix-run) agent, so with our wiring
/// in place a missing binary is advice, not a broken install —
/// `setup <agent> --check` must not exit 1 for a working setup. `wired_detail`
/// names what is installed, for the warn line.
fn agent_binary_item(name: &'static str, on_path: bool, wired: bool, wired_detail: &str) -> CheckItem {
    match (on_path, wired) {
        (true, _) => CheckItem::ok(name, "found on PATH"),
        (false, true) => CheckItem::warn(
            name,
            format!("not found on PATH — fine if you launch it another way (bun, Nix); {wired_detail}"),
        ),
        (false, false) => CheckItem::missing(name, "not found on PATH"),
    }
}

pub(crate) fn pi_check_items(f: &PiFacts) -> Vec<CheckItem> {
    let mut items = vec![
        agent_binary_item("pi binary", f.pi_on_path, f.extension_is_ours == Some(true), "the bridge is installed"),
        if f.zj_radar_on_path {
            CheckItem::ok("zj-radar binary", "found on PATH")
        } else {
            CheckItem::missing("zj-radar binary", "not found on PATH")
        },
        match f.extension_is_ours {
            // `pi` is in `AGENT_NAMES`: without the bridge its pane is dark.
            None => CheckItem::missing(
                "extension",
                "zj-radar bridge extension not installed — pi panes stay dark until it is; run `zj-radar setup pi` and restart pi",
            ),
            Some(true) => CheckItem::ok("extension", "zj-radar bridge extension installed"),
            Some(false) => CheckItem::warn(
                "extension",
                "zj-radar.js present but not ours (no marker) — re-run `zj-radar setup pi --force` to replace it",
            ),
        },
    ];
    if let Some(v) = f.pi_version {
        if v < PI_MIN_VERSION {
            items.push(CheckItem::warn(
                "pi version",
                format!(
                    "pi {} is older than {} — the rail never shows Done; upgrade pi",
                    semver_display(v),
                    semver_display(PI_MIN_VERSION)
                ),
            ));
        }
        if v < PI_DIALOG_MIN_VERSION {
            items.push(CheckItem::warn(
                "pi version",
                format!(
                    "pi {} is older than {} — extension dialogs won't surface as \"needs you\"; upgrade pi",
                    semver_display(v),
                    semver_display(PI_DIALOG_MIN_VERSION)
                ),
            ));
        }
    }
    items
}

fn semver_display((major, minor, patch): (u32, u32, u32)) -> String {
    format!("{major}.{minor}.{patch}")
}

/// `bin --version`'s stdout, with a bounded wait: the doctor must not hang on
/// an agent binary that blocks at startup (a wedged wrapper, a first-run
/// prompt). `None` on spawn failure, non-zero exit, or timeout (the child is
/// killed and reaped).
fn version_output_bounded(bin: &str, timeout: std::time::Duration) -> Option<String> {
    use std::io::Read;
    use wait_timeout::ChildExt;
    let mut child = std::process::Command::new(bin)
        .arg("--version")
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .spawn()
        .ok()?;
    match child.wait_timeout(timeout) {
        Ok(Some(status)) if status.success() => {
            let mut out = String::new();
            child.stdout.take()?.read_to_string(&mut out).ok()?;
            Some(out)
        }
        Ok(Some(_)) => None,
        Ok(None) | Err(_) => {
            let _ = child.kill();
            let _ = child.wait();
            None
        }
    }
}

/// Returns true when any item is `Missing` — see [`check_codex`].
pub(crate) fn check_zellij(layout_name: Option<&str>) -> bool {
    // No resolvable config dir = nothing to inspect; the refusal is the report.
    let Some(config_dir) = zellij_config_dir_or_report() else { return true };
    let (env, paths) = read_zellij_env(&config_dir, layout_name);
    // The inspected layout's NAME comes back on `paths` — the same resolution
    // the read used, so the report and the read can't name different layouts.
    let mut items = zellij_check_items(&analyze_zellij(&env), &paths.layout_name);
    if let Some(item) = zellij_config_file_item(std::env::var_os("ZELLIJ_CONFIG_FILE"), &paths.config_path) {
        items.push(item);
    }
    println!("zellij:");
    print_check_items(&items)
}

/// Print the items; report whether any is `Missing`.
fn print_check_items(items: &[CheckItem]) -> bool {
    for item in items {
        let status = match item.level {
            CheckLevel::Ok => "ok",
            CheckLevel::Warn => "warn",
            CheckLevel::Missing => "missing",
            CheckLevel::Note => "note",
        };
        println!("  {status} {}: {}", item.name, item.detail);
    }
    items.iter().any(|i| i.level == CheckLevel::Missing)
}

pub(crate) fn codex_check_items(f: &CodexFacts, legacy_notify: bool) -> Vec<CheckItem> {
    let mut items = Vec::new();
    // `setup codex` accepts a PATH-less Codex (its config/hooks on disk), so
    // with our wiring in place — every owned hook event, or our notify slot —
    // the missing binary is a warn, the same rule as the bridge agents.
    let wired = matches!(f.owned_hook_events, Some(Ok(n)) if n == CODEX_HOOK_EVENTS.len())
        || matches!(f.notify, CodexNotifyState::Ours);
    items.push(agent_binary_item("codex binary", f.codex_on_path, wired, "zj-radar is wired into Codex"));
    // A `--legacy-notify` install has no hooks to grade: with our notify slot
    // in place and none of our hooks, report the notify route even when the
    // check didn't pass the flag (the bare doctor never does), so a working
    // notify-only setup doesn't read "hooks.json missing".
    let legacy_notify = legacy_notify
        || (matches!(f.notify, CodexNotifyState::Ours) && !matches!(f.owned_hook_events, Some(Ok(n)) if n > 0));
    items.push(if f.zj_radar_on_path {
        CheckItem::ok("zj-radar binary", "found on PATH")
    } else {
        CheckItem::missing("zj-radar binary", "not found on PATH")
    });

    items.push(match &f.hooks_feature {
        CodexHooksFeature::Disabled => {
            CheckItem::warn("hooks feature", "`[features].hooks = false` disables Codex hooks")
        }
        CodexHooksFeature::EnabledOrUnset => CheckItem::ok("hooks feature", "enabled or unset in config.toml"),
        CodexHooksFeature::ConfigError(e) => CheckItem::warn("config.toml", e.clone()),
    });

    if legacy_notify {
        items.push(match &f.notify {
            CodexNotifyState::ConfigAbsent => CheckItem::missing("legacy notify", "config.toml not found"),
            CodexNotifyState::Ours => CheckItem::ok("legacy notify", "zj-radar owns Codex notify"),
            CodexNotifyState::Foreign => CheckItem::warn("legacy notify", "another command owns Codex notify"),
            CodexNotifyState::NotInstalled => CheckItem::missing("legacy notify", "Codex notify is not installed"),
            CodexNotifyState::ConfigError(e) => {
                CheckItem::warn("config.toml", format!("config.toml is not valid TOML: {e}"))
            }
        });
    } else {
        items.push(match &f.owned_hook_events {
            None => CheckItem::missing("hooks.json", "zj-radar Codex hooks are not installed"),
            Some(Ok(count)) if *count == CODEX_HOOK_EVENTS.len() => {
                CheckItem::ok("hooks.json", "all zj-radar Codex hooks installed")
            }
            Some(Ok(count)) if *count > 0 => CheckItem::warn(
                "hooks.json",
                format!("partial zj-radar hook install ({count}/{})", CODEX_HOOK_EVENTS.len()),
            ),
            Some(Ok(_)) => CheckItem::missing("hooks.json", "zj-radar Codex hooks are not installed"),
            Some(Err(e)) => CheckItem::warn("hooks.json", e.clone()),
        });
        if matches!(f.notify, CodexNotifyState::Foreign) {
            items.push(CheckItem::ok("legacy notify", "foreign notify is preserved; hooks do not use the notify slot"));
        }
        // The one-time reminder hook mode carries: Codex only runs hooks the
        // user has trusted via `/hooks`. A Note, not a warn — the doctor can't
        // observe trust state, and an unconditional warn made every healthy
        // install read perma-Warn. (Legacy notify mode has no hooks to trust.)
        items.push(CheckItem::note("hook trust", CODEX_HOOK_TRUST_ADVICE));
    }
    // Hooks AND legacy notify both run in the daemon when one is up.
    match f.daemon {
        CodexDaemon::Running => items.push(CheckItem::warn("app-server daemon", CODEX_DAEMON_RUNNING_ADVICE)),
        CodexDaemon::AutoStartOff => {
            items.push(CheckItem::ok("app-server daemon", "auto-start disabled; hooks run in each Codex pane"))
        }
        CodexDaemon::NotRunning => items.push(CheckItem::note("app-server daemon", CODEX_DAEMON_ADVICE)),
    }
    items
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codex_check_reports_hook_setup_ready_with_trust_reminder() {
        let hooks = match edit_codex_hooks("", true).unwrap() {
            Outcome::Changed(s) => s,
            o => panic!("{o:?}"),
        };
        let facts = analyze_codex(&CodexEnv {
            codex_on_path: true,
            zj_radar_on_path: true,
            config_text: Some("model = \"x\"\n".to_string()),
            hooks_text: Some(hooks.to_string()),
            daemon_running: false,
        });
        let items = codex_check_items(&facts, false);
        assert!(items.contains(&CheckItem::ok("codex binary", "found on PATH")));
        assert!(items.contains(&CheckItem::ok("zj-radar binary", "found on PATH")));
        assert!(items.contains(&CheckItem::ok("hooks feature", "enabled or unset in config.toml")));
        assert!(items.contains(&CheckItem::ok("hooks.json", "all zj-radar Codex hooks installed")));
        // The trust reminder is a Note item, never a warn — an unconditional
        // warn made every healthy install read perma-Warn, and Notes are
        // ignored by the Missing exit-code logic.
        let trust = items.iter().find(|item| item.name == "hook trust").expect("hook trust note");
        assert_eq!(trust.level, CheckLevel::Note);
        assert!(trust.detail.contains("/hooks"), "must point at `/hooks`: {}", trust.detail);
    }

    #[test]
    fn codex_binary_off_path_is_a_warn_only_once_wired() {
        let hooks = match edit_codex_hooks("", true).unwrap() {
            Outcome::Changed(s) => s,
            o => panic!("{o:?}"),
        };
        let binary = |hooks_text: Option<String>, config_text: Option<String>, legacy: bool| {
            let facts = analyze_codex(&CodexEnv {
                codex_on_path: false,
                zj_radar_on_path: true,
                config_text,
                hooks_text,
                daemon_running: false,
            });
            codex_check_items(&facts, legacy).into_iter().find(|i| i.name == "codex binary").unwrap().level
        };
        // All owned hook events installed → a PATH-less Codex is advice.
        assert_eq!(binary(Some(hooks.to_string()), None, false), CheckLevel::Warn);
        // Our legacy notify slot counts as wired too.
        let notify = "notify = [\"zj-radar\", \"notify\", \"codex\"]\n".to_string();
        assert_eq!(binary(None, Some(notify), true), CheckLevel::Warn);
        // Nothing of ours (or only a config.toml) → still Missing.
        assert_eq!(binary(None, Some("model = \"x\"\n".to_string()), false), CheckLevel::Missing);
        assert_eq!(binary(Some("{}".to_string()), None, false), CheckLevel::Missing);
    }

    #[test]
    fn codex_check_grades_a_notify_only_install_without_the_flag() {
        // The bare doctor never passes --legacy-notify: our notify slot and no
        // hooks of ours must still grade as the notify route, not "missing".
        let facts = analyze_codex(&CodexEnv {
            codex_on_path: true,
            zj_radar_on_path: true,
            config_text: Some("notify = [\"zj-radar\", \"notify\", \"codex\"]\n".to_string()),
            hooks_text: None,
            daemon_running: false,
        });
        let items = codex_check_items(&facts, false);
        assert!(items.contains(&CheckItem::ok("legacy notify", "zj-radar owns Codex notify")), "{items:?}");
        assert!(items.iter().all(|i| i.level != CheckLevel::Missing), "{items:?}");
        assert!(items.iter().all(|i| i.name != "hooks.json"), "{items:?}");
    }

    #[test]
    fn codex_check_grades_the_shared_app_server_daemon() {
        let daemon_item = |config: Option<&str>, running: bool| {
            let facts = analyze_codex(&CodexEnv {
                codex_on_path: true,
                zj_radar_on_path: true,
                config_text: config.map(str::to_string),
                hooks_text: None,
                daemon_running: running,
            });
            let items = codex_check_items(&facts, false);
            items.into_iter().find(|i| i.name == "app-server daemon").expect("always graded")
        };
        let off = "[features]\ndaemon_auto_start = false\n";
        // Running beats the config switch: the TUI attaches to a live daemon
        // whatever auto-start says.
        assert_eq!(daemon_item(Some(off), true).level, CheckLevel::Warn);
        assert_eq!(daemon_item(None, true).level, CheckLevel::Warn);
        assert_eq!(daemon_item(Some(off), false).level, CheckLevel::Ok);
        assert_eq!(daemon_item(Some("[features]\ndaemon_auto_start = true\n"), false).level, CheckLevel::Note);
        assert_eq!(daemon_item(None, false).level, CheckLevel::Note, "a Note never fails the doctor");
        assert_eq!(daemon_item(Some("not = [toml"), false).level, CheckLevel::Note);
    }

    #[test]
    fn codex_check_warns_when_hooks_feature_is_disabled() {
        let hooks = match edit_codex_hooks("", true).unwrap() {
            Outcome::Changed(s) => s,
            o => panic!("{o:?}"),
        };
        let facts = analyze_codex(&CodexEnv {
            codex_on_path: true,
            zj_radar_on_path: true,
            config_text: Some("[features]\nhooks = false\n".to_string()),
            hooks_text: Some(hooks.to_string()),
            daemon_running: false,
        });
        let items = codex_check_items(&facts, false);
        assert!(items.iter().any(|item| item.name == "hooks feature"
            && item.level == CheckLevel::Warn
            && item.detail.contains("hooks = false")));
    }

    #[test]
    fn codex_check_reports_partial_or_malformed_hooks() {
        let partial = r#"{
          "hooks": {
            "Stop": [
              {
                "hooks": [
                  {
                    "type": "command",
                    "command": "ZJ_RADAR_CODEX_HOOK=v1 zj-radar notify codex"
                  }
                ]
              }
            ]
          }
        }"#;
        let facts = analyze_codex(&CodexEnv {
            codex_on_path: true,
            zj_radar_on_path: true,
            config_text: None,
            hooks_text: Some(partial.to_string()),
            daemon_running: false,
        });
        let items = codex_check_items(&facts, false);
        assert!(items.iter().any(|item| item.name == "hooks.json"
            && item.level == CheckLevel::Warn
            && item.detail.contains("partial")));

        let facts = analyze_codex(&CodexEnv {
            codex_on_path: true,
            zj_radar_on_path: true,
            config_text: None,
            hooks_text: Some("not json".to_string()),
            daemon_running: false,
        });
        let items = codex_check_items(&facts, false);
        assert!(items.iter().any(|item| item.name == "hooks.json"
            && item.level == CheckLevel::Warn
            && item.detail.contains("not valid JSON")));
    }

    #[test]
    fn codex_check_notes_foreign_notify_is_preserved_for_hooks() {
        let hooks = match edit_codex_hooks("", true).unwrap() {
            Outcome::Changed(s) => s,
            o => panic!("{o:?}"),
        };
        let config = "notify = [\"/other\", \"turn-ended\"]\n";
        let facts = analyze_codex(&CodexEnv {
            codex_on_path: true,
            zj_radar_on_path: true,
            config_text: Some(config.to_string()),
            hooks_text: Some(hooks.to_string()),
            daemon_running: false,
        });
        let items = codex_check_items(&facts, false);
        assert!(items.iter().any(|item| item.name == "legacy notify"
            && item.level == CheckLevel::Ok
            && item.detail.contains("preserved")));
    }

    #[test]
    fn codex_check_legacy_notify_mode_reports_notify_slot() {
        let facts = analyze_codex(&CodexEnv {
            codex_on_path: true,
            zj_radar_on_path: true,
            config_text: Some("notify = [\"zj-radar\", \"notify\", \"codex\"]\n".to_string()),
            hooks_text: None,
            daemon_running: false,
        });
        let items = codex_check_items(&facts, true);
        assert!(items.contains(&CheckItem::ok("legacy notify", "zj-radar owns Codex notify")));

        let facts = analyze_codex(&CodexEnv {
            codex_on_path: true,
            zj_radar_on_path: true,
            config_text: Some("notify = [\"/other\"]\n".to_string()),
            hooks_text: None,
            daemon_running: false,
        });
        let items = codex_check_items(&facts, true);
        assert!(items.iter().any(|item| item.name == "legacy notify"
            && item.level == CheckLevel::Warn
            && item.detail.contains("another command")));
        assert!(
            !items.iter().any(|item| item.name == "hook trust"),
            "legacy notify mode should not ask users to trust hooks"
        );
    }

    /// Helper: all-good `ZellijFacts` so tests override only the dimension they
    /// care about. (The raw-text→fact derivation is tested in `analyze_zellij_*`.)
    fn all_good_facts() -> ZellijFacts {
        ZellijFacts {
            managed_alias_present: false,
            unmanaged_alias_present: true,
            alias_is_store_path: false,
            wasm_present: true,
            has_rail: Some(true),
            empty_tab_bodies: vec![],
            granted: Some(true),
            producers: vec![crate::agents::Agent::Codex],
            config_managed: false,
            zellij_version: Some("zellij 0.44.3".to_string()),
        }
    }

    fn all_good_check_items() -> Vec<CheckItem> {
        zellij_check_items(&all_good_facts(), "default")
    }

    #[test]
    fn zellij_check_items_all_ok() {
        let items = all_good_check_items();
        assert!(items.iter().any(|i| i.name == "zellij binary" && i.level == CheckLevel::Ok));
        assert!(items.iter().any(|i| i.name == "alias" && i.level == CheckLevel::Ok));
        assert!(items.iter().any(|i| i.name == "wasm" && i.level == CheckLevel::Ok));
        assert!(items.iter().any(|i| i.name == "layout" && i.level == CheckLevel::Ok));
        assert!(items.iter().any(|i| i.name == "grant" && i.level == CheckLevel::Ok));
        assert!(items.iter().any(|i| i.name == "producer" && i.level == CheckLevel::Ok));
        // managed config not emitted when false
        assert!(!items.iter().any(|i| i.name == "managed config"));
    }

    #[test]
    fn zellij_check_flags_a_missing_or_mismatched_binary() {
        // No zellij on PATH: every other item is moot, and an all-ok report
        // on a zellij-less machine would be a --check lie.
        let absent = ZellijFacts { zellij_version: None, ..all_good_facts() };
        assert!(zellij_check_items(&absent, "default")
            .iter()
            .any(|i| i.name == "zellij binary" && i.level == CheckLevel::Missing));
        // Below the floor: warn (advice), not missing — version parsing is
        // best-effort and a working install must not be failed by it.
        let old = ZellijFacts { zellij_version: Some("zellij 0.43.1".to_string()), ..all_good_facts() };
        assert!(zellij_check_items(&old, "default")
            .iter()
            .any(|i| i.name == "zellij binary" && i.level == CheckLevel::Warn));
    }

    #[test]
    fn zellij_version_gate_is_lenient_on_unparseable_output() {
        assert!(zellij_version_is_supported("zellij 0.44.3"));
        assert!(zellij_version_is_supported("0.44.10"));
        // Same minor but predates the swap-layout pinning fix: the plugin
        // loads, the sidebar pops out during layout cycling — must warn.
        assert!(!zellij_version_is_supported("zellij 0.44.1"));
        assert!(!zellij_version_is_supported("0.44.0"));
        assert!(!zellij_version_is_supported("zellij 0.43.1"));
        // Newer releases keep compiled plugins working — the gate is a floor,
        // not a pinned minor, so later versions must pass.
        assert!(zellij_version_is_supported("zellij 0.45.0"));
        assert!(zellij_version_is_supported("zellij 1.0.0"));
        // Numeric comparison, not a starts_with-style prefix check: 0.440 is
        // genuinely above the floor, 0.4.4 genuinely below it.
        assert!(zellij_version_is_supported("zellij 0.440.1"));
        assert!(!zellij_version_is_supported("zellij 0.4.4"));
        // No version-like token at all: err on the side of supported.
        assert!(zellij_version_is_supported("zellij (unknown build)"));
        // Floor minor with unparseable patch digits: likewise lenient.
        assert!(zellij_version_is_supported("zellij 0.44.x"));
    }

    #[test]
    fn zellij_check_items_nix_store_alias_warns() {
        let mut f = all_good_facts();
        f.alias_is_store_path = true;
        let items = zellij_check_items(&f, "default");
        let alias = items.iter().find(|i| i.name == "alias").expect("alias item");
        assert_eq!(alias.level, CheckLevel::Warn, "nix-store alias must warn");
        assert!(alias.detail.contains("nix/store"), "warn detail must mention nix/store");
        assert!(alias.detail.contains("rebuild"), "warn detail must mention rebuild");
    }

    #[test]
    fn zellij_check_items_rail_less_layout_is_missing() {
        let mut f = all_good_facts();
        f.has_rail = Some(false);
        let items = zellij_check_items(&f, "default");
        let layout_item = items.iter().find(|i| i.name == "layout").expect("layout item");
        assert_eq!(layout_item.level, CheckLevel::Missing, "layout without rail must be missing");
        assert!(layout_item.detail.contains("setup zellij"), "hint must mention setup zellij");
    }

    #[test]
    fn zellij_check_items_ungranted_wasm_is_missing() {
        let mut f = all_good_facts();
        f.granted = Some(false);
        let items = zellij_check_items(&f, "default");
        let grant = items.iter().find(|i| i.name == "grant").expect("grant item");
        assert_eq!(grant.level, CheckLevel::Missing, "ungranted wasm must be missing");
        assert!(grant.detail.contains("--grant"), "hint must mention --grant");
    }

    #[test]
    fn zellij_check_items_managed_config_warns() {
        let mut f = all_good_facts();
        f.config_managed = true;
        let items = zellij_check_items(&f, "default");
        let managed = items.iter().find(|i| i.name == "managed config").expect("managed config item");
        assert_eq!(managed.level, CheckLevel::Warn, "managed config must warn");
        assert!(managed.detail.contains("symlink"), "warn detail must mention symlink");
    }

    #[test]
    fn zellij_check_items_missing_alias_is_missing() {
        let mut f = all_good_facts();
        f.unmanaged_alias_present = false;
        let items = zellij_check_items(&f, "default");
        let alias = items.iter().find(|i| i.name == "alias").expect("alias item");
        assert_eq!(alias.level, CheckLevel::Missing);
    }

    #[test]
    fn zellij_check_items_no_layout_warns() {
        let mut f = all_good_facts();
        f.has_rail = None;
        let items = zellij_check_items(&f, "default");
        let layout_item = items.iter().find(|i| i.name == "layout").expect("layout item");
        assert_eq!(layout_item.level, CheckLevel::Warn, "missing layout file should warn");
    }

    #[test]
    fn zellij_check_items_no_permissions_warns() {
        let mut f = all_good_facts();
        f.granted = None;
        let items = zellij_check_items(&f, "default");
        let grant = items.iter().find(|i| i.name == "grant").expect("grant item");
        assert_eq!(grant.level, CheckLevel::Warn, "no permissions.kdl should warn");
    }

    #[test]
    fn zellij_check_items_no_producer_is_missing() {
        let f = ZellijFacts { producers: vec![], ..all_good_facts() };
        let items = zellij_check_items(&f, "default");
        let producer = items.iter().find(|i| i.name == "producer").expect("producer item");
        assert_eq!(producer.level, CheckLevel::Missing);
        for agent in crate::agents::Agent::ALL {
            let route = format!("`zj-radar setup {}`", agent.source());
            assert!(producer.detail.contains(&route), "hint must name the {route} route: {}", producer.detail);
        }
    }

    #[test]
    fn zellij_check_items_names_every_wired_producer() {
        use crate::agents::Agent;
        let f = ZellijFacts { producers: vec![Agent::Claude, Agent::Opencode], ..all_good_facts() };
        let items = zellij_check_items(&f, "default");
        let producer = items.iter().find(|i| i.name == "producer").expect("producer item");
        assert_eq!(producer.level, CheckLevel::Ok);
        assert_eq!(producer.detail, "wired: claude, opencode");
    }

    #[test]
    fn zellij_config_file_item_warns_only_on_a_mismatched_override() {
        use std::ffi::OsString;
        let resolved = std::path::Path::new("/home/u/.config/zellij/config.kdl");
        // Unset or empty: no override in play, no item.
        assert_eq!(zellij_config_file_item(None, resolved), None);
        assert_eq!(zellij_config_file_item(Some(OsString::new()), resolved), None);
        // Pointing at the resolved path: consistent, no item.
        assert_eq!(zellij_config_file_item(Some(OsString::from("/home/u/.config/zellij/config.kdl")), resolved,), None);
        // Pointing elsewhere: Zellij reads a file setup never edits — warn,
        // naming both paths so the fix is actionable.
        let item = zellij_config_file_item(Some(OsString::from("/etc/zellij/config.kdl")), resolved)
            .expect("mismatched override must produce an item");
        assert_eq!(item.level, CheckLevel::Warn, "advice, not a broken install");
        assert!(item.detail.contains("/etc/zellij/config.kdl"), "must name the override");
        assert!(item.detail.contains("/home/u/.config/zellij/config.kdl"), "must name the resolved path");
        assert!(item.detail.contains("unset it"), "must say how to fix it");
    }

    #[test]
    fn zellij_check_items_order_is_stable() {
        let items = all_good_check_items();
        let names: Vec<&str> = items.iter().map(|i| i.name).collect();
        assert_eq!(names, &["zellij binary", "alias", "wasm", "layout", "grant", "producer"]);
    }

    #[test]
    fn zellij_check_layout_item_names_the_inspected_layout() {
        // `--layout mine` used to report on "default layout" regardless — the
        // item must name the layout the doctor actually read, in every arm.
        for has_rail in [Some(true), Some(false), None] {
            let f = ZellijFacts { has_rail, ..all_good_facts() };
            let items = zellij_check_items(&f, "mine");
            let layout_item = items.iter().find(|i| i.name == "layout").expect("layout item");
            assert!(
                layout_item.detail.contains("`mine`"),
                "has_rail={has_rail:?}: detail must name the layout: {}",
                layout_item.detail
            );
        }
    }

    #[test]
    fn zellij_check_warns_on_body_less_tabs_only_when_the_rail_is_present() {
        // Issue #46's layout: a rail split plus `tab focus=true` with no body.
        // Zellij spawns no terminal for that tab, so the doctor must say which
        // tab (by the label `layout::empty_tab_bodies` produced) — as a warn,
        // not a failure: the rail keeps the tab alive, the user opens a pane.
        let f = ZellijFacts { empty_tab_bodies: vec!["tab #1".into()], ..all_good_facts() };
        let items = zellij_check_items(&f, "mine");
        let item = items.iter().find(|i| i.name == "tab bodies").expect("tab bodies item");
        assert_eq!(item.level, CheckLevel::Warn);
        assert!(item.detail.contains("`mine` declares 1 tab") && item.detail.contains("tab #1"), "{}", item.detail);

        let two = ZellijFacts { empty_tab_bodies: vec!["\"a\"".into(), "tab #2".into()], ..all_good_facts() };
        let items = zellij_check_items(&two, "mine");
        let detail = &items.iter().find(|i| i.name == "tab bodies").unwrap().detail;
        assert!(detail.contains("2 tabs") && detail.contains("\"a\", tab #2"), "{detail}");

        // Without the rail a body-less tab is fine — a top-level `children`
        // fills it — so the item must not appear at all.
        for has_rail in [Some(false), None] {
            let f = ZellijFacts { has_rail, empty_tab_bodies: vec!["tab #1".into()], ..all_good_facts() };
            assert!(zellij_check_items(&f, "mine").iter().all(|i| i.name != "tab bodies"));
        }
        assert!(all_good_check_items().iter().all(|i| i.name != "tab bodies"));
    }

    #[test]
    fn claude_check_items_cover_binary_and_plugin() {
        // Mirrors the codex item tests: both facts good → both ok. The plugin
        // detail interpolates the shared CLAUDE_PLUGIN const, so assert against
        // it rather than re-pinning the literal here.
        let items = claude_check_items(true, true);
        assert!(items.contains(&CheckItem::ok("claude binary", "found on PATH")));
        let plugin = items.iter().find(|i| i.name == "plugin").expect("plugin item");
        assert_eq!(plugin.level, CheckLevel::Ok);
        assert!(plugin.detail.contains(CLAUDE_PLUGIN), "plugin item must name the plugin: {}", plugin.detail);

        // Binary absent but the plugin installed → a warn (Claude Code's
        // local install is an alias, never on PATH); absent and unwired →
        // missing.
        let items = claude_check_items(false, true);
        let binary = items.iter().find(|i| i.name == "claude binary").unwrap();
        assert_eq!(binary.level, CheckLevel::Warn, "{binary:?}");
        let items = claude_check_items(false, false);
        assert!(items.contains(&CheckItem::missing("claude binary", "not found on PATH")));

        // Plugin absent → missing, with the remedy pinned so the hint the
        // doctor prints stays a real invocation.
        let items = claude_check_items(true, false);
        let plugin = items.iter().find(|i| i.name == "plugin").expect("plugin item");
        assert_eq!(plugin.level, CheckLevel::Missing);
        assert!(
            plugin.detail.contains("run `zj-radar setup claude`"),
            "remedy wording must name the setup command: {}",
            plugin.detail
        );
    }

    fn opencode_facts(on_path: bool, plugin_text: Option<&str>, tui_plugin_text: Option<&str>) -> OpencodeFacts {
        analyze_opencode(&OpencodeEnv {
            opencode_on_path: on_path,
            zj_radar_on_path: true,
            plugin_text: plugin_text.map(str::to_string),
            tui_plugin_text: tui_plugin_text.map(str::to_string),
        })
    }

    #[test]
    fn opencode_check_reports_ready_when_both_bridges_are_ours() {
        let items = opencode_check_items(&opencode_facts(true, Some(OPENCODE_PLUGIN_JS), Some(OPENCODE_TUI_PLUGIN_JS)));
        assert!(items.contains(&CheckItem::ok("opencode binary", "found on PATH")));
        assert!(items.contains(&CheckItem::ok("zj-radar binary", "found on PATH")));
        assert!(items.contains(&CheckItem::ok("plugin (opencode 1.x)", "zj-radar bridge plugin installed")));
        assert!(items.contains(&CheckItem::ok("plugin (opencode 2.x)", "zj-radar bridge plugin installed")));
        assert!(items.iter().all(|i| i.level == CheckLevel::Ok), "{items:?}");
    }

    #[test]
    fn opencode_check_flags_missing_bridge_as_dark_pane() {
        // `opencode` is in AGENT_NAMES, so an uninstrumented pane is suppressed
        // from command-tracking: the doctor must say the row goes dark, not
        // merely "not installed" — that consequence is the whole reason to act.
        let items = opencode_check_items(&opencode_facts(true, None, None));
        for name in ["plugin (opencode 1.x)", "plugin (opencode 2.x)"] {
            let plugin = items.iter().find(|i| i.name == name).expect("plugin item");
            assert_eq!(plugin.level, CheckLevel::Missing);
            assert!(plugin.detail.contains("dark"), "must name the dark-row consequence: {}", plugin.detail);
            assert!(plugin.detail.contains("`zj-radar setup opencode`"), "{}", plugin.detail);
        }
    }

    #[test]
    fn opencode_check_flags_a_pre_2x_install_as_missing_the_tui_bridge() {
        // An install from a release before the 2.x bridge: 1.x file ours, no
        // TUI dir. The doctor must point at re-running setup, per bridge.
        let items = opencode_check_items(&opencode_facts(true, Some(OPENCODE_PLUGIN_JS), None));
        assert!(items.contains(&CheckItem::ok("plugin (opencode 1.x)", "zj-radar bridge plugin installed")));
        let tui = items.iter().find(|i| i.name == "plugin (opencode 2.x)").expect("tui item");
        assert_eq!(tui.level, CheckLevel::Missing);
    }

    #[test]
    fn opencode_check_warns_on_foreign_plugin_file() {
        let items = opencode_check_items(&opencode_facts(true, Some("// not ours\n"), Some("// not ours\n")));
        for name in ["plugin (opencode 1.x)", "plugin (opencode 2.x)"] {
            let plugin = items.iter().find(|i| i.name == name).expect("plugin item");
            assert_eq!(plugin.level, CheckLevel::Warn);
            assert!(plugin.detail.contains("--force"), "{}", plugin.detail);
        }
        assert!(!items.iter().any(|i| i.level == CheckLevel::Missing), "a foreign file is a warn, not a fail");
    }

    #[test]
    fn pi_check_warns_below_the_version_floor_only() {
        let facts =
            |v| PiFacts { pi_on_path: true, zj_radar_on_path: true, extension_is_ours: Some(true), pi_version: v };
        assert_eq!(pi_check_items(&facts(Some((0, 87, 1)))).len(), 3);
        assert_eq!(pi_check_items(&facts(None)).len(), 3);
        assert_eq!(pi_check_items(&facts(Some(PI_DIALOG_MIN_VERSION))).len(), 3);
        // Below the hard floor: both warns (no Done, and no dialog "needs you").
        let old = pi_check_items(&facts(Some((0, 79, 0))));
        assert_eq!(old.len(), 5);
        assert!(old[3..].iter().all(|i| i.level == CheckLevel::Warn && i.name == "pi version"));
        assert!(old[3].detail.contains("older than 0.80.4"), "{}", old[3].detail);
        // Between the floors: only the dialog warn, its version formatted from the constant.
        let mid = pi_check_items(&facts(Some((0, 84, 3))));
        assert_eq!(mid.len(), 4);
        assert_eq!(mid[3].level, CheckLevel::Warn);
        assert!(
            mid[3].detail.contains("older than 0.84.4") && mid[3].detail.contains("needs you"),
            "{}",
            mid[3].detail
        );
    }

    #[test]
    fn bridge_agent_binary_off_path_is_a_warn_once_the_bridge_is_ours() {
        // `setup pi|omp|opencode` accept a PATH-less (bun/Nix) agent, so a working
        // install without the binary on PATH must not fail `--check`.
        let pi = |ext: Option<&str>| {
            pi_check_items(&analyze_pi(&PiEnv {
                pi_on_path: false,
                zj_radar_on_path: true,
                extension_text: ext.map(str::to_string),
                pi_version: None,
            }))
        };
        assert_eq!(pi(Some(PI_EXTENSION_JS))[0].level, CheckLevel::Warn);
        assert!(!pi(Some(PI_EXTENSION_JS)).iter().any(|i| i.level == CheckLevel::Missing));
        assert_eq!(pi(None)[0].level, CheckLevel::Missing, "no binary AND no bridge is still Missing");
        assert_eq!(pi(Some("// theirs\n"))[0].level, CheckLevel::Missing, "a foreign file isn't our install");

        let omp = |ext: Option<&str>| {
            omp_check_items(&analyze_omp(&OmpEnv {
                omp_on_path: false,
                zj_radar_on_path: true,
                extension_text: ext.map(str::to_string),
            }))
        };
        assert_eq!(omp(Some(OMP_EXTENSION_JS))[0].level, CheckLevel::Warn);
        assert!(!omp(Some(OMP_EXTENSION_JS)).iter().any(|i| i.level == CheckLevel::Missing));
        assert_eq!(omp(None)[0].level, CheckLevel::Missing, "no binary AND no bridge is still Missing");
        assert_eq!(omp(Some(PI_EXTENSION_JS))[0].level, CheckLevel::Missing, "pi's bridge isn't omp's install");
        assert_eq!(omp(Some(PI_EXTENSION_JS))[2].level, CheckLevel::Warn, "pi's bridge under our name is foreign");

        let oc = |plugin: Option<&str>, tui: Option<&str>| {
            opencode_check_items(&analyze_opencode(&OpencodeEnv {
                opencode_on_path: false,
                zj_radar_on_path: true,
                plugin_text: plugin.map(str::to_string),
                tui_plugin_text: tui.map(str::to_string),
            }))
        };
        assert_eq!(oc(Some(OPENCODE_PLUGIN_JS), Some(OPENCODE_TUI_PLUGIN_JS))[0].level, CheckLevel::Warn);
        assert_eq!(oc(None, None)[0].level, CheckLevel::Missing);
    }

    /// Every backtick-quoted `zj-radar …` invocation the doctor prints as a
    /// remedy must parse as a real CLI invocation — a hint that clap rejects
    /// sends the user into a usage error instead of a fix.
    #[test]
    fn remedy_hints_parse_as_real_invocations() {
        use clap::Parser;
        let all_missing = || ZellijFacts {
            unmanaged_alias_present: false,
            wasm_present: false,
            has_rail: Some(false),
            granted: Some(false),
            producers: vec![],
            zellij_version: None,
            ..all_good_facts()
        };
        let warn_variants = ZellijFacts { has_rail: None, granted: None, ..all_missing() };

        let mut details: Vec<String> = Vec::new();
        for items in [
            zellij_check_items(&all_missing(), "default"),
            zellij_check_items(&warn_variants, "default"),
            claude_check_items(false, false),
            codex_check_items(
                &analyze_codex(&CodexEnv {
                    codex_on_path: false,
                    zj_radar_on_path: false,
                    config_text: None,
                    hooks_text: None,
                    daemon_running: false,
                }),
                false,
            ),
            opencode_check_items(&analyze_opencode(&OpencodeEnv {
                opencode_on_path: false,
                zj_radar_on_path: false,
                plugin_text: None,
                tui_plugin_text: None,
            })),
            opencode_check_items(&analyze_opencode(&OpencodeEnv {
                opencode_on_path: true,
                zj_radar_on_path: true,
                plugin_text: Some("// someone else's plugin\n".to_string()),
                tui_plugin_text: Some("// someone else's plugin\n".to_string()),
            })),
            pi_check_items(&analyze_pi(&PiEnv {
                pi_on_path: false,
                zj_radar_on_path: false,
                extension_text: None,
                pi_version: None,
            })),
            pi_check_items(&analyze_pi(&PiEnv {
                pi_on_path: true,
                zj_radar_on_path: true,
                extension_text: Some("// someone else's extension\n".to_string()),
                pi_version: None,
            })),
        ] {
            details.extend(items.into_iter().map(|i| i.detail));
        }

        let invocations: Vec<&str> = details
            .iter()
            .flat_map(|d| d.split('`').skip(1).step_by(2)) // backticked spans
            .filter(|s| s.starts_with("zj-radar "))
            .collect();
        assert!(
            invocations.contains(&"zj-radar setup zellij -y"),
            "the grant remedy must be among the extracted hints: {invocations:?}"
        );
        for invocation in invocations {
            let argv: Vec<&str> = invocation.split_whitespace().collect();
            assert!(
                crate::Cli::try_parse_from(&argv).is_ok(),
                "remedy hint `{invocation}` must parse as a real CLI invocation"
            );
        }
    }
}
