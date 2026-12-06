use super::*;

use crate::agents::Agent;
use crate::producers::ProducerTexts;
use crate::setup::detect::{
    agy_hooks_is_ours, agy_manifest_is_ours, agy_plugin_disabled_in_config, codex_hook_handler_is_ours,
    has_unmanaged_radar_alias, is_unmanaged_radar_alias_line, notify_is_ours, omp_extension_is_ours,
    opencode_plugin_is_ours, pi_extension_is_ours, strip_managed_zellij_alias,
};

use std::path::{Path, PathBuf};
use toml_edit::{DocumentMut, Item};

/// Raw, already-read environment for Zellij setup. The ONLY layer that touched
/// the filesystem — `analyze_zellij` is pure over this struct.
pub(crate) struct ZellijEnv {
    pub config_text: Option<String>,
    pub layout_text: Option<String>,
    pub permissions_text: Option<String>,
    /// Every producer's wiring evidence (`crate::producers`).
    pub producers: ProducerTexts,
    pub wasm_present: bool,
    pub config_managed: bool,
    pub wasm_path: String,
    /// `zellij --version` stdout; `None` when the binary is absent/unrunnable.
    pub zellij_version: Option<String>,
}

/// The paths [`read_zellij_env`] resolved along the way. Callers splice/copy
/// against these, so resolving them once keeps the reader and the writers
/// aimed at the same files.
pub(crate) struct ZellijPaths {
    pub config_path: PathBuf,
    pub wasm_dest: PathBuf,
    pub layout_path: PathBuf,
    /// The layout NAME `layout_path` was resolved from (`resolve_layout_name`),
    /// carried so reports name exactly the layout the read inspected.
    pub layout_name: String,
}

/// The one IO gathering point behind [`ZellijEnv`]: read every input
/// `analyze_zellij` grades, resolved against `config_dir`. Shared by the
/// installer (`setup_zellij`) and the doctor (`check_zellij`) so "what state
/// is this machine in?" cannot diverge between them.
pub(crate) fn read_zellij_env(config_dir: &Path, layout_name: Option<&str>) -> (ZellijEnv, ZellijPaths) {
    let config_path = zellij_config_path(config_dir);
    let wasm_dest = zellij_wasm_dest(config_dir);
    let config_text = std::fs::read_to_string(&config_path).ok();
    // A relative PATH given as `--layout` resolves against the current dir,
    // like Zellij's own `--layout`; relative paths from `config.kdl` resolve
    // against the config dir (`resolve_layout_path_from`).
    let cli_layout = layout_name.map(|name| {
        let relative_path = name.contains('/') && !name.starts_with('~') && !Path::new(name).is_absolute();
        match std::env::current_dir() {
            Ok(cwd) if relative_path => cwd.join(name).to_string_lossy().into_owned(),
            _ => name.to_string(),
        }
    });
    let layout_name = crate::setup::detect::resolve_layout_name(cli_layout.as_deref(), config_text.as_deref());
    let layout_path = crate::setup::detect::resolve_layout_path(config_dir, &layout_name, config_text.as_deref());
    let env = ZellijEnv {
        layout_text: std::fs::read_to_string(&layout_path).ok(),
        permissions_text: crate::run::zellij_permissions_text(),
        producers: ProducerTexts::read(),
        wasm_present: wasm_dest.is_file(),
        config_managed: path_is_managed(&config_path),
        wasm_path: wasm_dest.to_string_lossy().into_owned(),
        zellij_version: zellij_version_output(),
        config_text,
    };
    (env, ZellijPaths { config_path, wasm_dest, layout_path, layout_name })
}

/// Every derived fact about the current Zellij setup state, in one place. Both
/// `check` (renders) and `install` (gates) read these; the derivation is here so
/// "is our alias present?" has exactly one definition.
pub(crate) struct ZellijFacts {
    pub managed_alias_present: bool,
    pub unmanaged_alias_present: bool,
    pub alias_is_store_path: bool,
    pub wasm_present: bool,
    pub has_rail: Option<bool>,
    /// Body-less `tab` nodes in the inspected layout (`layout::empty_tab_bodies`),
    /// by name or ordinal. Meaningful only alongside `has_rail == Some(true)`:
    /// inside the rail's split such a tab opens with the rail alone.
    pub empty_tab_bodies: Vec<String>,
    pub granted: Option<bool>,
    /// The wired producers, in `Agent::ALL` order — empty means none, which
    /// is what the doctor's pass/fail and `setup zellij`'s hint gate on; the
    /// list lets them SAY which ones.
    pub producers: Vec<Agent>,
    pub config_managed: bool,
    pub zellij_version: Option<String>,
}

/// The oldest Zellij the rail works on — a floor, not a pinned minor: Zellij
/// keeps compiled plugins working on newer releases (protobuf-serialized
/// plugin API since 0.38), so later versions pass the gate. The floor is
/// behavioral — 0.44.3 carries the swap-layout pinning fix; on 0.44.0-.2 the
/// plugin loads fine but the sidebar pops out during layout cycling — a green
/// doctor on a broken rail. Bump alongside the `zellij-tile` pin in
/// crates/plugin/Cargo.toml and the version claims in README/docs; the plugin
/// crate's `doctor_version_gate_matches_the_zellij_tile_pin` guard test welds
/// this triple to that Cargo pin.
///
/// Zellij internals we parse, with no compatibility promise — re-verify each
/// when a new Zellij minor lands:
/// - `run.rs::wasm_is_granted` — `permissions.kdl` grant-block grammar
///   (quoted wasm path as block header, one permission per line).
/// - `run.rs::permissions_path_in` — the macOS cache sub-folder name
///   `org.Zellij-Contributors.Zellij` (Linux uses plain `zellij`).
/// - `run.rs::session_is_running` / `line_is_running_session` —
///   `zellij list-sessions --no-formatting` line grammar (`<name> [Created …]`,
///   dead sessions tagged `EXITED` after the name).
/// - `run.rs::cached_session_layout` — the resurrection-cache path shape
///   `<cache>/<contract dir>/session_info/<session>/session-layout.kdl`.
pub(crate) const MIN_SUPPORTED_ZELLIJ: (u32, u32, u32) = (0, 44, 3);

/// The floor as user-facing messages spell it, e.g. `0.44.3`.
pub(crate) fn min_supported_zellij_display() -> String {
    let (major, minor, patch) = MIN_SUPPORTED_ZELLIJ;
    format!("{major}.{minor}.{patch}")
}

/// The one "no zellij binary" diagnostic — shared by the doctor, the grant
/// launcher, and `run`, so the floor and the install URL can't drift between
/// them.
pub(crate) fn zellij_missing_message() -> String {
    format!(
        "zellij not found on PATH — install Zellij {}+ first \
         (https://zellij.dev/documentation/installation)",
        min_supported_zellij_display()
    )
}

/// Lenient version-floor gate: warn only on a definitely-too-old version.
/// `zellij --version` prints e.g. `zellij 0.44.3`; if that shape ever changes
/// and no version-like token is found (or its digits don't parse), err on the
/// side of "supported" — a fragile parse must not fail a working install.
pub(crate) fn zellij_version_is_supported(version_output: &str) -> bool {
    let Some(v) = version_output.split_whitespace().find(|w| w.chars().next().is_some_and(|c| c.is_ascii_digit()))
    else {
        return true;
    };
    let mut nums = v.split('.').map(|part| {
        let digits: String = part.chars().take_while(|c| c.is_ascii_digit()).collect();
        digits.parse::<u32>().ok()
    });
    let (Some(Some(major)), Some(Some(minor))) = (nums.next(), nums.next()) else {
        return true;
    };
    let (floor_major, floor_minor, floor_patch) = MIN_SUPPORTED_ZELLIJ;
    match (major, minor).cmp(&(floor_major, floor_minor)) {
        std::cmp::Ordering::Greater => true,
        std::cmp::Ordering::Less => false,
        // On the floor minor the patch decides; a missing/unparseable patch
        // is lenient, like every other parse failure here.
        std::cmp::Ordering::Equal => nums.next().flatten().is_none_or(|p| p >= floor_patch),
    }
}

/// Pure: derive every Zellij setup fact from already-read inputs. No I/O.
/// `(managed, unmanaged)`: is our marked alias block in `config.kdl`, and is
/// a `radar` alias of the user's own there outside it?
fn alias_presence(lines: &[String]) -> (bool, bool) {
    let managed = lines.iter().any(|l| l.trim() == ZELLIJ_ALIAS_BEGIN);
    let mut lines_without_managed = lines.to_vec();
    strip_managed_zellij_alias(&mut lines_without_managed);
    (managed, has_unmanaged_radar_alias(&lines_without_managed))
}

/// Does `config.kdl` carry any `radar` alias, ours or the user's? The alias
/// half of [`analyze_zellij`], for a caller that needs only "has the sidebar
/// been set up at all" and not the doctor's full (spawning) read.
pub(crate) fn radar_alias_present(config_text: Option<&str>) -> bool {
    let lines: Vec<String> = config_text.map(split_lines).unwrap_or_default();
    let (managed, unmanaged) = alias_presence(&lines);
    managed || unmanaged
}

pub(crate) fn analyze_zellij(env: &ZellijEnv) -> ZellijFacts {
    let lines: Vec<String> = env.config_text.as_deref().map(split_lines).unwrap_or_default();
    let (managed_alias_present, unmanaged_alias_present) = alias_presence(&lines);
    // Scoped to radar alias lines inside a plugins block: other plugins
    // legitimately live in the store (e.g. `room location="file:/nix/store/…"`)
    // and must not trip the radar grant-persistence warning — nor should a
    // radar-shaped node in some non-plugins block.
    let plugins_mask = crate::setup::detect::in_plugins_block_mask(&lines);
    let alias_is_store_path = lines
        .iter()
        .zip(&plugins_mask)
        .any(|(l, in_plugins)| *in_plugins && is_unmanaged_radar_alias_line(l) && l.contains("/nix/store/"));
    let has_rail = env.layout_text.as_deref().map(|t| crate::layout::analyze(t).has_rail);
    let empty_tab_bodies = env.layout_text.as_deref().map(crate::layout::empty_tab_bodies).unwrap_or_default();
    let granted = env.permissions_text.as_deref().map(|t| crate::run::wasm_is_granted(t, &env.wasm_path));
    ZellijFacts {
        managed_alias_present,
        unmanaged_alias_present,
        alias_is_store_path,
        wasm_present: env.wasm_present,
        has_rail,
        empty_tab_bodies,
        granted,
        producers: env.producers.wired(),
        config_managed: env.config_managed,
        zellij_version: env.zellij_version.clone(),
    }
}

/// Derived state of Codex's `[features].hooks` switch.
pub(crate) enum CodexHooksFeature {
    EnabledOrUnset,
    Disabled,
    ConfigError(String),
}

/// Derived state of Codex's shared app-server daemon, whose hooks carry a
/// stale pane env and are therefore dropped by `notify codex` (issue #71).
#[derive(Debug, PartialEq)]
pub(crate) enum CodexDaemon {
    /// Live now: every hook runs there, so Codex rows stay dark.
    Running,
    /// `[features].daemon_auto_start = false` and none running: hooks run
    /// in each TUI with its own pane env.
    AutoStartOff,
    /// None running, auto-start not disabled: Codex 0.157+ starts one with
    /// the next session.
    NotRunning,
}

/// Derived state of the legacy `notify` slot in Codex `config.toml`.
pub(crate) enum CodexNotifyState {
    ConfigAbsent,
    NotInstalled,
    Ours,
    Foreign,
    ConfigError(String),
}

/// Raw, already-read environment for Codex setup. The only IO layer.
pub(crate) struct CodexEnv {
    pub codex_on_path: bool,
    pub zj_radar_on_path: bool,
    pub config_text: Option<String>,
    pub hooks_text: Option<String>,
    /// A Codex app-server daemon is live (`codex_daemon::daemon_running`).
    pub daemon_running: bool,
}

/// Every derived fact about Codex setup state. The legacy-vs-hooks choice is a
/// flag the consumer projects on — NOT a fact — so both surfaces are observed.
pub(crate) struct CodexFacts {
    pub codex_on_path: bool,
    pub zj_radar_on_path: bool,
    pub hooks_feature: CodexHooksFeature,
    pub notify: CodexNotifyState,
    /// `None` = hooks.json absent; `Some(Ok(n))` = n marker-owned events; `Some(Err)` = parse error.
    pub owned_hook_events: Option<Result<usize, String>>,
    pub daemon: CodexDaemon,
}

/// Pure: derive every Codex setup fact from already-read inputs. No I/O.
pub(crate) fn analyze_codex(env: &CodexEnv) -> CodexFacts {
    let hooks_feature = match env.config_text.as_deref().map(codex_hooks_disabled_in_config) {
        Some(Ok(true)) => CodexHooksFeature::Disabled,
        Some(Ok(false)) | None => CodexHooksFeature::EnabledOrUnset,
        Some(Err(e)) => CodexHooksFeature::ConfigError(e),
    };
    let notify = match env.config_text.as_deref() {
        None => CodexNotifyState::ConfigAbsent,
        Some(text) => match text.parse::<DocumentMut>() {
            Ok(doc) if notify_is_ours(doc.get("notify")) => CodexNotifyState::Ours,
            Ok(doc) if doc.get("notify").is_some() => CodexNotifyState::Foreign,
            Ok(_) => CodexNotifyState::NotInstalled,
            Err(e) => CodexNotifyState::ConfigError(e.to_string()),
        },
    };
    let owned_hook_events = env.hooks_text.as_deref().map(codex_owned_hook_event_count);
    let daemon = if env.daemon_running {
        CodexDaemon::Running
    } else if env.config_text.as_deref().is_some_and(codex_daemon_auto_start_off) {
        CodexDaemon::AutoStartOff
    } else {
        CodexDaemon::NotRunning
    };
    CodexFacts {
        codex_on_path: env.codex_on_path,
        zj_radar_on_path: env.zj_radar_on_path,
        hooks_feature,
        notify,
        owned_hook_events,
        daemon,
    }
}

fn codex_owned_hook_event_count(existing: &str) -> Result<usize, String> {
    let file = parse_hooks_file(existing)?;
    Ok(CODEX_HOOK_EVENTS
        .iter()
        .filter(|event| {
            file.hooks.get(**event).is_some_and(|groups| {
                groups.iter().filter_map(|group| group.hooks.as_ref()).flatten().any(codex_hook_handler_is_ours)
            })
        })
        .count())
}

fn codex_hooks_disabled_in_config(existing: &str) -> Result<bool, String> {
    let doc = existing.parse::<DocumentMut>().map_err(|e| format!("config.toml is not valid TOML: {e}"))?;
    Ok(doc
        .get("features")
        .and_then(Item::as_table_like)
        .and_then(|features| features.get("hooks").or_else(|| features.get("codex_hooks")).and_then(Item::as_bool))
        == Some(false))
}

/// `[features].daemon_auto_start = false`? Unparseable TOML reads as not set
/// (the hooks-feature item already reports the parse error).
fn codex_daemon_auto_start_off(existing: &str) -> bool {
    existing.parse::<DocumentMut>().ok().is_some_and(|doc| {
        doc.get("features")
            .and_then(Item::as_table_like)
            .and_then(|features| features.get("daemon_auto_start"))
            .and_then(Item::as_bool)
            == Some(false)
    })
}

/// Raw, already-read environment for opencode setup. The only IO layer.
/// Two bridge files: `plugin_text` is the 1.x server plugin
/// (`plugins/zj-radar.js`), `tui_plugin_text` the 2.x TUI plugin
/// (`plugins/zj-radar/tui.js`). `None` = absent.
pub(crate) struct OpencodeEnv {
    pub opencode_on_path: bool,
    pub zj_radar_on_path: bool,
    pub plugin_text: Option<String>,
    pub tui_plugin_text: Option<String>,
}

/// Every derived fact about opencode setup state. The two `*_is_ours` are the
/// single home for "is the installed bridge ours?" — read by the install/
/// uninstall gating, the doctor, and `run`'s detection (via
/// `opencode_plugin_is_ours` in `detect.rs`).
pub(crate) struct OpencodeFacts {
    pub opencode_on_path: bool,
    pub zj_radar_on_path: bool,
    /// The 1.x bridge file. `None` = absent; `Some(true)` = ours (marker
    /// present); `Some(false)` = foreign (file present, marker absent).
    pub plugin_is_ours: Option<bool>,
    /// The 2.x TUI bridge file, same three states.
    pub tui_plugin_is_ours: Option<bool>,
}

/// Pure: derive every opencode setup fact from already-read inputs. No I/O.
pub(crate) fn analyze_opencode(env: &OpencodeEnv) -> OpencodeFacts {
    OpencodeFacts {
        opencode_on_path: env.opencode_on_path,
        zj_radar_on_path: env.zj_radar_on_path,
        plugin_is_ours: env.plugin_text.as_deref().map(opencode_plugin_is_ours),
        tui_plugin_is_ours: env.tui_plugin_text.as_deref().map(opencode_plugin_is_ours),
    }
}

/// Raw, already-read environment for pi setup. The only IO layer.
/// `pi_version` is `pi --version`'s stdout (doctor only; `None` elsewhere).
pub(crate) struct PiEnv {
    pub pi_on_path: bool,
    pub zj_radar_on_path: bool,
    pub extension_text: Option<String>,
    pub pi_version: Option<String>,
}

pub(crate) struct PiFacts {
    pub pi_on_path: bool,
    pub zj_radar_on_path: bool,
    /// `None` = absent; `Some(true)` = ours; `Some(false)` = foreign.
    pub extension_is_ours: Option<bool>,
    /// Parsed `major.minor.patch`, when `pi --version` ran and parsed.
    pub pi_version: Option<(u32, u32, u32)>,
}

/// The oldest pi whose events the bridge needs (`agent_settled`).
pub(crate) const PI_MIN_VERSION: (u32, u32, u32) = (0, 80, 4);
/// The oldest pi whose extension dialogs the bridge can see, so they surface
/// as "needs you" (docs/producers.md → pi). Older pis still work otherwise.
pub(crate) const PI_DIALOG_MIN_VERSION: (u32, u32, u32) = (0, 84, 4);

pub(crate) fn analyze_pi(env: &PiEnv) -> PiFacts {
    PiFacts {
        pi_on_path: env.pi_on_path,
        zj_radar_on_path: env.zj_radar_on_path,
        extension_is_ours: env.extension_text.as_deref().map(pi_extension_is_ours),
        pi_version: env.pi_version.as_deref().and_then(parse_semver),
    }
}

pub(crate) struct OmpEnv {
    pub omp_on_path: bool,
    pub zj_radar_on_path: bool,
    pub extension_text: Option<String>,
}

/// omp's doctor facts. No version floor: the bridge degrades on an older omp
/// (no subagent identity → all sessions read as main; no approval events →
/// approvals don't surface) rather than breaking.
pub(crate) struct OmpFacts {
    pub omp_on_path: bool,
    pub zj_radar_on_path: bool,
    /// `None` = absent; `Some(true)` = ours; `Some(false)` = foreign.
    pub extension_is_ours: Option<bool>,
}

pub(crate) fn analyze_omp(env: &OmpEnv) -> OmpFacts {
    OmpFacts {
        omp_on_path: env.omp_on_path,
        zj_radar_on_path: env.zj_radar_on_path,
        extension_is_ours: env.extension_text.as_deref().map(omp_extension_is_ours),
    }
}

pub(crate) enum AgyPluginEnabled {
    EnabledOrUnset,
    Disabled,
    ConfigError(String),
}

pub(crate) struct AgyEnv {
    pub agy_on_path: bool,
    pub zj_radar_on_path: bool,
    pub manifest_text: Option<String>,
    pub hooks_text: Option<String>,
    pub config_text: Option<String>,
}

pub(crate) struct AgyFacts {
    pub agy_on_path: bool,
    pub zj_radar_on_path: bool,
    /// `None` = absent; `Some(true)` = ours; `Some(false)` = foreign.
    pub manifest_is_ours: Option<bool>,
    /// `None` = absent; `Some(true)` = ours; `Some(false)` = foreign.
    pub hooks_is_ours: Option<bool>,
    pub plugin_enabled: AgyPluginEnabled,
}

pub(crate) fn analyze_agy(env: &AgyEnv) -> AgyFacts {
    let plugin_enabled = match env.config_text.as_deref().map(agy_plugin_disabled_in_config) {
        Some(Ok(true)) => AgyPluginEnabled::Disabled,
        Some(Ok(false)) | None => AgyPluginEnabled::EnabledOrUnset,
        Some(Err(e)) => AgyPluginEnabled::ConfigError(e),
    };
    AgyFacts {
        agy_on_path: env.agy_on_path,
        zj_radar_on_path: env.zj_radar_on_path,
        manifest_is_ours: env.manifest_text.as_deref().map(agy_manifest_is_ours),
        hooks_is_ours: env.hooks_text.as_deref().map(agy_hooks_is_ours),
        plugin_enabled,
    }
}

/// The first whitespace token of `text` that reads as `[v]X.Y.Z[-pre]`.
///
/// Deliberately looser than `update.rs`'s `parse_version`: this reads a
/// third-party tool's free-form `--version` banner ("pi v0.80.4", a prerelease
/// suffix) to grade a floor, where a best-effort parse is right; that one
/// compares zj-radar's own release tags before replacing a binary, so it
/// accepts only a bare `MAJOR.MINOR.PATCH` and fails closed.
fn parse_semver(text: &str) -> Option<(u32, u32, u32)> {
    text.split_whitespace().find_map(|tok| {
        let tok = tok.trim_start_matches('v');
        let core = tok.split(['-', '+']).next()?;
        let mut parts = core.split('.').map(|p| p.parse::<u32>().ok());
        Some((parts.next()??, parts.next()??, parts.next()??))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn analyze_zellij_derives_managed_and_unmanaged_alias_separately() {
        // Managed alias block present, no unmanaged line.
        let managed =
            format!("plugins {{\n{ZELLIJ_ALIAS_BEGIN}\n    radar location=\"file:/x.wasm\"\n{ZELLIJ_ALIAS_END}\n}}\n");
        let env = ZellijEnv {
            config_text: Some(managed),
            layout_text: None,
            permissions_text: None,
            producers: ProducerTexts::default(),
            wasm_present: false,
            config_managed: false,
            wasm_path: "/x.wasm".to_string(),
            zellij_version: Some("zellij 0.44.3".to_string()),
        };
        let f = analyze_zellij(&env);
        assert!(f.managed_alias_present, "managed marker must be detected");
        assert!(!f.unmanaged_alias_present, "no unmanaged alias here");
    }

    #[test]
    fn analyze_zellij_store_path_warn_is_scoped_to_the_radar_alias() {
        // Another plugin living in the store (room, zjstatus, …) must not trip
        // the radar grant-persistence warning; only the radar alias itself
        // pointing into /nix/store/ counts.
        let other_plugin_in_store = concat!(
            "plugins {\n",
            "    room location=\"file:/nix/store/abc-room/bin/room.wasm\"\n",
            "    radar location=\"file:~/.config/zellij/plugins/zj_radar.wasm\"\n",
            "}\n",
        );
        let radar_in_store =
            concat!("plugins {\n", "    radar location=\"file:/nix/store/abc-zj-radar/bin/zj_radar.wasm\"\n", "}\n",);
        let env_for = |config: &str| ZellijEnv {
            config_text: Some(config.to_string()),
            layout_text: None,
            permissions_text: None,
            producers: ProducerTexts::default(),
            wasm_present: false,
            config_managed: false,
            wasm_path: "/x.wasm".to_string(),
            zellij_version: Some("zellij 0.44.3".to_string()),
        };
        assert!(
            !analyze_zellij(&env_for(other_plugin_in_store)).alias_is_store_path,
            "a different plugin's store path must not warn"
        );
        assert!(
            analyze_zellij(&env_for(radar_in_store)).alias_is_store_path,
            "the radar alias in the store must still warn"
        );
    }

    #[test]
    fn analyze_zellij_derives_has_rail_and_grant_from_text() {
        let wasm_path = "/home/user/.config/zellij/plugins/zj_radar.wasm";
        // The body-less `tab` rides along so the derivation of
        // `empty_tab_bodies` (the doctor's "tab bodies" input) is pinned here
        // too — `layout::empty_tab_bodies` itself is tested in `layout.rs`.
        let layout = "layout {\n    plugin location=\"radar\"\n    tab focus=true\n}\n";
        let perms = format!(
            "\"{wasm_path}\" {{\n    ReadApplicationState\n    ReadCliPipes\n    ChangeApplicationState\n    RunCommands\n}}\n"
        );
        let env = ZellijEnv {
            config_text: None,
            layout_text: Some(layout.to_string()),
            permissions_text: Some(perms),
            producers: ProducerTexts::default(),
            wasm_present: true,
            config_managed: false,
            wasm_path: wasm_path.to_string(),
            zellij_version: Some("zellij 0.44.3".to_string()),
        };
        let f = analyze_zellij(&env);
        assert_eq!(f.has_rail, Some(true), "layout text with radar plugin has rail");
        assert_eq!(f.empty_tab_bodies, vec!["tab #1"], "body-less tab is named for the doctor");
        assert_eq!(f.granted, Some(true), "permissions naming the wasm path is granted");
        assert!(f.wasm_present);
    }

    #[test]
    fn analyze_zellij_absent_files_are_none_not_false() {
        let env = ZellijEnv {
            config_text: None,
            layout_text: None,
            permissions_text: None,
            producers: ProducerTexts::default(),
            wasm_present: false,
            config_managed: false,
            wasm_path: "/x.wasm".to_string(),
            zellij_version: Some("zellij 0.44.3".to_string()),
        };
        let f = analyze_zellij(&env);
        assert_eq!(f.has_rail, None, "no layout file -> None, distinct from Some(false)");
        assert_eq!(f.granted, None, "no permissions file -> None");
        assert!(f.producers.is_empty(), "no codex hooks and no claude plugin -> not wired");
    }

    #[test]
    fn analyze_zellij_producer_wired_when_claude_plugin_present() {
        let env = ZellijEnv {
            config_text: None,
            layout_text: None,
            permissions_text: None,
            producers: ProducerTexts {
                claude_plugins: Some(r#"{"plugins":["zj-radar-claude"]}"#.to_string()),
                ..ProducerTexts::default()
            },
            wasm_present: false,
            config_managed: false,
            wasm_path: "/x.wasm".to_string(),
            zellij_version: Some("zellij 0.44.3".to_string()),
        };
        let f = analyze_zellij(&env);
        assert_eq!(f.producers, vec![Agent::Claude], "claude producer plugin present -> wired");
    }

    #[test]
    fn analyze_zellij_producer_wired_when_codex_hooks_marked() {
        let env = ZellijEnv {
            config_text: None,
            layout_text: None,
            permissions_text: None,
            producers: ProducerTexts {
                codex_hooks: Some(format!("{{\"command\": \"{CODEX_HOOK_MARKER} zj-radar notify codex\"}}")),
                ..ProducerTexts::default()
            },
            wasm_present: false,
            config_managed: false,
            wasm_path: "/x.wasm".to_string(),
            zellij_version: Some("zellij 0.44.3".to_string()),
        };
        let f = analyze_zellij(&env);
        assert_eq!(f.producers, vec![Agent::Codex], "codex hooks text containing the marker -> wired");
    }

    #[test]
    fn analyze_codex_classifies_notify_states() {
        let ours = "notify = [\"zj-radar\", \"notify\", \"codex\"]\n";
        let foreign = "notify = [\"other\"]\n";
        let mk = |cfg: Option<&str>| {
            analyze_codex(&CodexEnv {
                codex_on_path: true,
                zj_radar_on_path: true,
                config_text: cfg.map(str::to_string),
                hooks_text: None,
                daemon_running: false,
            })
        };
        assert!(matches!(mk(Some(ours)).notify, CodexNotifyState::Ours));
        assert!(matches!(mk(Some(foreign)).notify, CodexNotifyState::Foreign));
        assert!(matches!(mk(Some("a = 1\n")).notify, CodexNotifyState::NotInstalled));
        assert!(matches!(mk(None).notify, CodexNotifyState::ConfigAbsent));
    }

    #[test]
    fn analyze_codex_hooks_feature_and_event_count() {
        let cfg_disabled = "[features]\nhooks = false\n";
        let f = analyze_codex(&CodexEnv {
            codex_on_path: true,
            zj_radar_on_path: true,
            config_text: Some(cfg_disabled.to_string()),
            hooks_text: None,
            daemon_running: false,
        });
        assert!(matches!(f.hooks_feature, CodexHooksFeature::Disabled));
        assert!(f.owned_hook_events.is_none(), "no hooks.json -> None");
    }

    #[test]
    fn parse_semver_reads_pi_version_output() {
        assert_eq!(parse_semver("0.87.1\n"), Some((0, 87, 1)));
        assert_eq!(parse_semver("pi v0.80.4"), Some((0, 80, 4)));
        assert_eq!(parse_semver("0.88.0-beta.1"), Some((0, 88, 0)));
        assert_eq!(parse_semver("unknown"), None);
    }
}
