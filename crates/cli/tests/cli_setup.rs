//! Integration tests for `zj-radar setup` — codex hooks.json wiring, the
//! zellij install/uninstall/doctor flows, and the claude plugin-CLI flow.
//!
//! Codex tests isolate via CODEX_HOME pointing to a tempdir. The
//! `codex_installed()` guard inside setup accepts a pre-existing hooks.json, so
//! we seed the tempdir with an empty `{}` to satisfy it without needing a fake
//! binary on PATH.

mod support;

use assert_cmd::Command;
use std::fs;
use support::{ShimDir, HOOK_MARKER};
use tempfile::TempDir;

/// Returns a fresh tempdir with an empty hooks.json pre-created so that
/// `codex_installed()` returns true (it accepts an existing hooks.json).
fn isolated_codex_home() -> TempDir {
    let dir = TempDir::new().unwrap();
    // seed an empty JSON object — codex_installed() checks hooks_path().exists()
    fs::write(dir.path().join("hooks.json"), "{}\n").unwrap();
    dir
}

// ── real run installs hooks without touching a foreign notify slot ──────────

#[test]
fn setup_codex_installs_hooks_without_touching_foreign_notify() {
    let codex_home = TempDir::new().unwrap();
    let config = codex_home.path().join("config.toml");
    fs::write(&config, "notify = [\"/other/notifier\", \"turn-ended\"]\n").unwrap();

    Command::cargo_bin("zj-radar")
        .unwrap()
        .args(["setup", "codex", "--yes"])
        .env("CODEX_HOME", codex_home.path())
        .assert()
        .success();

    let config_after = fs::read_to_string(config).unwrap();
    assert_eq!(config_after, "notify = [\"/other/notifier\", \"turn-ended\"]\n");
    let hooks = fs::read_to_string(codex_home.path().join("hooks.json")).unwrap();
    assert!(hooks.contains(HOOK_MARKER));
    assert!(hooks.contains("\"PermissionRequest\""));
    assert!(hooks.contains("\"Stop\""));
}

// ── Test: dry-run does not write; positive control confirms it would have ──

#[test]
fn setup_dry_run_does_not_write_hooks_json() {
    let codex_home = isolated_codex_home();
    let hooks_path = codex_home.path().join("hooks.json");

    // dry-run must leave hooks.json unchanged (still the empty `{}` seed)
    Command::cargo_bin("zj-radar")
        .unwrap()
        .args(["setup", "codex", "--dry-run", "--yes"])
        .env("CODEX_HOME", codex_home.path())
        .assert()
        .success();

    let after_dry_run = fs::read_to_string(&hooks_path).unwrap();
    assert_eq!(after_dry_run.trim(), "{}", "dry-run must not modify hooks.json; got: {after_dry_run:?}");

    // Positive control: the same CODEX_HOME without --dry-run MUST install our hooks.
    Command::cargo_bin("zj-radar")
        .unwrap()
        .args(["setup", "codex", "--yes"])
        .env("CODEX_HOME", codex_home.path())
        .assert()
        .success();

    let after_real = fs::read_to_string(&hooks_path).unwrap();
    assert!(after_real.contains(HOOK_MARKER), "real run must have written our hook command; got: {after_real:?}");
    // Verify the file has the expected shape: our marker appears for multiple events
    assert!(after_real.contains("\"Stop\""), "hooks.json must contain the Stop event");
    assert!(after_real.contains("\"PermissionRequest\""), "hooks.json must contain the PermissionRequest event");
}

// ── idempotency ─────────────────────────────────────────────────────────────

#[test]
fn setup_codex_hooks_is_idempotent() {
    let codex_home = isolated_codex_home();
    let hooks_path = codex_home.path().join("hooks.json");

    let run = || {
        Command::cargo_bin("zj-radar")
            .unwrap()
            .args(["setup", "codex", "--yes"])
            .env("CODEX_HOME", codex_home.path())
            .assert()
            .success();
    };

    // First run installs
    run();
    let after_first = fs::read_to_string(&hooks_path).unwrap();

    // Non-vacuous: first run actually wrote our hook
    assert!(after_first.contains(HOOK_MARKER), "first run must have written our hook command; got: {after_first:?}");

    // Second run must not change the file
    run();
    let after_second = fs::read_to_string(&hooks_path).unwrap();

    assert_eq!(after_first, after_second, "second setup must be a no-op (idempotent)");
}

// ── codex hook guidance mentions disabled hooks when config says so ───────────
//
// `print_codex_hook_guidance` writes the `hooks appear disabled` warning to
// STDERR (it's a warning) and the `run \`/hooks\`` line to STDOUT — always,
// disabled or not. Both cases reach it via the same `--yes` install (a fresh
// hooks.json install still lands on the guidance-printing tail).

#[test]
fn setup_codex_guidance_warns_when_hooks_feature_disabled() {
    let codex_home = isolated_codex_home();
    fs::write(codex_home.path().join("config.toml"), "[features]\nhooks = false\n").unwrap();

    let output = Command::cargo_bin("zj-radar")
        .unwrap()
        .args(["setup", "codex", "--yes"])
        .env("CODEX_HOME", codex_home.path())
        .assert()
        .success()
        .get_output()
        .clone();

    let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
    let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
    assert!(
        stderr.contains("hooks appear disabled"),
        "config.toml with [features]\\nhooks = false must warn on stderr; got stderr: {stderr:?}"
    );
    assert!(
        stdout.contains("run `/hooks`"),
        "guidance must still print the /hooks reminder on stdout; got stdout: {stdout:?}"
    );
}

#[test]
fn setup_codex_guidance_silent_on_disabled_warning_when_hooks_enabled() {
    // No config.toml at all: `[features].hooks` is unset, so hooks are
    // enabled-or-unset — the disabled warning must not appear, but the
    // `/hooks` reminder still must.
    let codex_home = isolated_codex_home();

    let output = Command::cargo_bin("zj-radar")
        .unwrap()
        .args(["setup", "codex", "--yes"])
        .env("CODEX_HOME", codex_home.path())
        .assert()
        .success()
        .get_output()
        .clone();

    let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
    let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
    assert!(
        !stderr.contains("hooks appear disabled"),
        "no config.toml means hooks are not disabled; got stderr: {stderr:?}"
    );
    assert!(
        stdout.contains("run `/hooks`"),
        "guidance must print the /hooks reminder on stdout; got stdout: {stdout:?}"
    );
}

// ── `--wasm` and `--download` are mutually exclusive ─────────────────────────
// The guard must short-circuit before any download or config write.

#[test]
fn setup_zellij_refuses_wasm_and_download_together() {
    let config_dir = TempDir::new().unwrap();
    let config_path = config_dir.path().join("config.kdl");

    let assert = Command::cargo_bin("zj-radar")
        .unwrap()
        .args(["setup", "zellij", "--wasm", "/tmp/x.wasm", "--download", "--yes"])
        .env("ZELLIJ_CONFIG_DIR", config_dir.path())
        .assert();
    let stderr = String::from_utf8_lossy(&assert.get_output().stderr).into_owned();
    assert!(stderr.contains("not both"), "expected a mutual-exclusion refusal; got stderr: {stderr:?}");

    assert!(!config_path.exists(), "the conflict guard must not write config.kdl");
}

// ── Test: an interrupted download never leaves a partial wasm behind ─────────
// curl/wget write the destination incrementally, so a killed transfer used to
// leave a partial file that the exists()/up-to-date gates then treated as a
// valid wasm forever after (and Zellij would load it with permissions). The
// download must stage to a `.part` sibling and clean it up on failure.

#[test]
fn interrupted_download_leaves_no_partial_wasm() {
    let fakebin = TempDir::new().unwrap();
    let config_dir = TempDir::new().unwrap();
    let tmp = TempDir::new().unwrap();

    // A fake `curl` that mimics an interrupted transfer: writes partial bytes
    // to the `-o` target, then fails.
    let curl = fakebin.path().join("curl");
    fs::write(
        &curl,
        "#!/bin/sh\nprev=\"\"\nfor a in \"$@\"; do\n  [ \"$prev\" = \"-o\" ] && printf 'PARTIAL' > \"$a\"\n  prev=\"$a\"\ndone\nexit 1\n",
    )
    .unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&curl, fs::Permissions::from_mode(0o755)).unwrap();
    }

    Command::cargo_bin("zj-radar")
        .unwrap()
        .args(["setup", "zellij", "--download", "--yes"])
        .env("ZELLIJ_CONFIG_DIR", config_dir.path())
        .env("PATH", fakebin.path()) // only the fake curl is resolvable
        .env("TMPDIR", tmp.path()) // std::env::temp_dir() lands here
        .assert()
        .failure();

    // Downloads stage in a per-user `zj-radar-<user>/` subdir of the temp root;
    // sweep the whole tree so a leftover wasm/.part/.sha256 anywhere is caught.
    let mut leftovers = Vec::new();
    sweep_files(tmp.path(), &mut leftovers);
    assert!(
        leftovers.is_empty(),
        "a failed download must leave neither the wasm nor a .part behind, found {leftovers:?}"
    );
}

/// Collect every file path under `dir`, recursively. Shared by the download
/// tests that assert a failed/rejected fetch stages nothing durable.
fn sweep_files(dir: &std::path::Path, hits: &mut Vec<String>) {
    for entry in fs::read_dir(dir).unwrap().filter_map(|e| e.ok()) {
        let path = entry.path();
        if path.is_dir() {
            sweep_files(&path, hits);
        } else {
            hits.push(path.display().to_string());
        }
    }
}

// A downloaded wasm whose bytes do not match the release's published `.sha256`
// must be refused, not installed — Zellij loads the wasm with permissions, so a
// payload that fails its digest is the security boundary of the whole download
// path. The generalization to `download_verified_asset` shipped without a test
// for this branch; this pins it.

#[test]
fn checksum_mismatch_refuses_to_install_the_wasm() {
    let fakebin = TempDir::new().unwrap();
    let config_dir = TempDir::new().unwrap();
    let tmp = TempDir::new().unwrap();

    // A fake `curl` that serves BOTH fetches this flow makes: real-looking wasm
    // bytes for the `.wasm` URL, and a digest that cannot match those bytes
    // (all zeros) for the `.sha256` sidecar. Distinguished by the URL suffix.
    let curl = fakebin.path().join("curl");
    fs::write(
        &curl,
        "#!/bin/sh\nurl=\"\"; out=\"\"; prev=\"\"\n\
         for a in \"$@\"; do\n\
         \x20 case \"$a\" in *github.com*) url=\"$a\";; esac\n\
         \x20 [ \"$prev\" = \"-o\" ] && out=\"$a\"\n\
         \x20 prev=\"$a\"\n\
         done\n\
         case \"$url\" in\n\
         \x20 *.sha256) printf '%s' 0000000000000000000000000000000000000000000000000000000000000000 > \"$out\";;\n\
         \x20 *) printf 'not-the-real-wasm' > \"$out\";;\n\
         esac\n\
         exit 0\n",
    )
    .unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&curl, fs::Permissions::from_mode(0o755)).unwrap();
    }

    // Prepend the fake curl but keep the inherited PATH, so `sha256sum`/`shasum`
    // still resolve — without a hash tool the code degrades to a TLS-only
    // warning and the mismatch would never be caught (a different path).
    let path = format!("{}:{}", fakebin.path().display(), std::env::var("PATH").unwrap_or_default());

    Command::cargo_bin("zj-radar")
        .unwrap()
        .args(["setup", "zellij", "--download", "--yes"])
        .env("ZELLIJ_CONFIG_DIR", config_dir.path())
        .env("PATH", path)
        .env("TMPDIR", tmp.path())
        .assert()
        .failure();

    // Nothing installed at the destination, and no staged bytes left behind.
    assert!(
        !config_dir.path().join("plugins").join("zj_radar.wasm").exists(),
        "a checksum mismatch must not leave an installed wasm"
    );
    // Keep only download artifacts: `zellij --version` (real zellij is on PATH
    // here) writes its own log under TMPDIR, which is not our concern.
    let mut swept = Vec::new();
    sweep_files(tmp.path(), &mut swept);
    let staged: Vec<_> = swept
        .into_iter()
        .filter(|p| p.contains("zj_radar") || p.ends_with(".part") || p.ends_with(".sha256"))
        .collect();
    assert!(staged.is_empty(), "a rejected download must leave no wasm/.part/.sha256 behind, found {staged:?}");
}

// ── Test: setup/check operate on the layout Zellij actually loads ────────────
// The layout name resolves --layout → config's `default_layout` → "default".
// Before this, both hardcoded default.kdl: a `default_layout "main"` user got
// the rail injected into a file Zellij never reads, and --check contradicted a
// successful `--inject --layout my` install.

#[test]
fn check_inspects_the_configs_default_layout_and_honors_layout_flag() {
    let config_dir = TempDir::new().unwrap();
    fs::write(config_dir.path().join("config.kdl"), "default_layout \"main\"\n").unwrap();
    let layouts = config_dir.path().join("layouts");
    fs::create_dir_all(&layouts).unwrap();
    // main.kdl HAS the rail; other.kdl does not.
    fs::write(layouts.join("main.kdl"), "layout {\n    pane\n    // zj-radar:wrap begin\n}\n").unwrap();
    fs::write(layouts.join("other.kdl"), "layout {\n    pane\n}\n").unwrap();

    let check = |extra: &[&str]| {
        let mut args = vec!["setup", "zellij", "--check"];
        args.extend_from_slice(extra);
        // No `.success()`: the doctor exits non-zero when anything is Missing,
        // and this fixture has no wasm — the layout item is the subject here.
        let output = Command::cargo_bin("zj-radar")
            .unwrap()
            .args(&args)
            .env("ZELLIJ_CONFIG_DIR", config_dir.path())
            .output()
            .unwrap();
        String::from_utf8_lossy(&output.stdout).into_owned()
    };

    // No --layout: the doctor must inspect main.kdl (the default_layout), which
    // has the rail — not default.kdl (absent, would report missing).
    let out = check(&[]);
    assert!(
        out.contains("ok layout"),
        "check must inspect the config's default_layout (main.kdl, has rail); got:\n{out}"
    );

    // --layout other: the doctor must inspect other.kdl, which lacks the rail.
    let out = check(&["--layout", "other"]);
    assert!(!out.contains("ok layout"), "check --layout other must inspect other.kdl (no rail); got:\n{out}");
}

// ── Test: the doctor is scriptable ───────────────────────────────────────────
// Missing items set the exit code (`setup --check && zj-radar run` can gate),
// and a bare `setup --check` covers the zellij half (instead of silently
// skipping it the way a bare install, which needs a wasm source, does) plus
// every DETECTED agent — and only those.

/// A bare `setup --check` in a hermetic env: PATH is `path`, HOME is `home`,
/// and every agent-location override is scrubbed so the host's own installs
/// can't leak in.
fn bare_check(home: &TempDir, path: &std::ffi::OsStr) -> std::process::Output {
    let config_dir = TempDir::new().unwrap(); // empty: the zellij half is all Missing
    Command::cargo_bin("zj-radar")
        .unwrap()
        .args(["setup", "--check"])
        .env("ZELLIJ_CONFIG_DIR", config_dir.path())
        .env("HOME", home.path())
        .env("PATH", path)
        .env_remove("CODEX_HOME")
        .env_remove("CLAUDE_CONFIG_DIR")
        .env_remove("XDG_CONFIG_HOME")
        .env_remove("PI_CODING_AGENT_DIR")
        .env_remove("PI_CONFIG_DIR")
        .env_remove("OMP_PROFILE")
        .env_remove("PI_PROFILE")
        .env_remove("ZELLIJ_CONFIG_FILE")
        .output()
        .unwrap()
}

#[test]
fn check_exit_code_gates_and_bare_check_covers_zellij_and_detected_codex() {
    let home = TempDir::new().unwrap();
    let shim = ShimDir::new();
    shim.add_recorder("codex");
    let output = bare_check(&home, shim.dir.path().as_os_str());
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("zellij:"), "bare --check must report the zellij half; got:\n{stdout}");
    assert!(stdout.contains("codex:"), "codex is on PATH, so bare --check must report it; got:\n{stdout}");
    assert!(!output.status.success(), "missing items must exit non-zero so scripts can gate on the doctor");
}

#[test]
fn bare_check_skips_agents_that_are_not_present() {
    // No codex/claude/opencode/pi/omp binary, config, or bridge: the bare doctor
    // (which `update` also runs) must not fail the machine over agents it
    // doesn't have. The exit code still reflects the (empty) zellij half.
    let home = TempDir::new().unwrap();
    let empty_path = TempDir::new().unwrap();
    let output = bare_check(&home, empty_path.path().as_os_str());
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("zellij:"), "{stdout}");
    for agent in ["codex:", "claude:", "opencode:", "pi:", "omp:"] {
        assert!(!stdout.contains(agent), "absent agent reported ({agent}); got:\n{stdout}");
    }
    assert!(!stdout.contains("missing codex binary"), "{stdout}");
}

#[test]
fn bare_check_includes_a_path_less_pi_whose_bridge_is_installed() {
    // `setup pi` accepts a bun/Nix-run pi with no `pi` on PATH; once our
    // extension is there, the bare doctor must look at it, and the missing
    // binary is advice (warn), not a failure.
    let home = TempDir::new().unwrap();
    let empty_path = TempDir::new().unwrap();
    fs::create_dir_all(home.path().join(".pi/agent")).unwrap();
    Command::cargo_bin("zj-radar")
        .unwrap()
        .args(["setup", "pi", "--yes"])
        .env("HOME", home.path())
        .env_remove("PI_CODING_AGENT_DIR")
        .env("PATH", empty_path.path())
        .assert()
        .success();
    let output = bare_check(&home, empty_path.path().as_os_str());
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("pi:"), "{stdout}");
    assert!(stdout.contains("warn pi binary: not found on PATH"), "{stdout}");
    assert!(stdout.contains("ok extension"), "{stdout}");
}

#[test]
fn bare_check_warns_not_fails_for_a_path_less_codex_whose_hooks_are_installed() {
    // `setup codex` accepts a Codex with no binary on PATH (its hooks.json on
    // disk is the signal); the doctor must then warn about the binary, like
    // the pi/opencode bridges, instead of reporting it Missing.
    let home = TempDir::new().unwrap();
    let empty_path = TempDir::new().unwrap();
    fs::create_dir_all(home.path().join(".codex")).unwrap();
    fs::write(home.path().join(".codex/hooks.json"), "{}").unwrap();
    Command::cargo_bin("zj-radar")
        .unwrap()
        .args(["setup", "codex", "--yes"])
        .env("HOME", home.path())
        .env_remove("CODEX_HOME")
        .env("PATH", empty_path.path())
        .assert()
        .success();
    let output = bare_check(&home, empty_path.path().as_os_str());
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("codex:"), "{stdout}");
    assert!(stdout.contains("warn codex binary: not found on PATH"), "{stdout}");
    assert!(!stdout.contains("missing codex binary"), "{stdout}");
}

// ── Codex --legacy-notify: detection, backup, and restore ─────────────────────

fn codex_cmd(codex_home: &TempDir, args: &[&str]) -> assert_cmd::assert::Assert {
    Command::cargo_bin("zj-radar").unwrap().args(args).env("CODEX_HOME", codex_home.path()).assert()
}

#[test]
fn bare_check_counts_a_legacy_notify_codex_as_a_wired_producer() {
    // `--legacy-notify` writes no hooks.json; the doctor must still see Codex
    // as wired (the zellij `producer` item) and grade the notify route instead
    // of reporting hooks.json missing.
    let home = TempDir::new().unwrap();
    let shim = ShimDir::new();
    shim.add_recorder("codex");
    shim.add_recorder("zj-radar");
    fs::create_dir_all(home.path().join(".codex")).unwrap();
    fs::write(home.path().join(".codex/config.toml"), "model = \"x\"\n").unwrap();
    Command::cargo_bin("zj-radar")
        .unwrap()
        .args(["setup", "codex", "--legacy-notify", "-y"])
        .env("HOME", home.path())
        .env_remove("CODEX_HOME")
        .env("PATH", shim.dir.path())
        .assert()
        .success();
    let output = bare_check(&home, shim.dir.path().as_os_str());
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("ok producer: wired: codex"), "{stdout}");
    assert!(stdout.contains("ok legacy notify: zj-radar owns Codex notify"), "{stdout}");
    assert!(!stdout.contains("hooks.json"), "{stdout}");
}

#[test]
fn legacy_notify_uninstall_restores_the_notifier_force_replaced() {
    let codex_home = TempDir::new().unwrap();
    let config = codex_home.path().join("config.toml");
    let bak = codex_home.path().join("config.toml.zj-radar.bak");
    let original = "notify = [\"my-notifier\", \"--flag\"]\nmodel = \"x\"\n";
    fs::write(&config, original).unwrap();

    codex_cmd(&codex_home, &["setup", "codex", "--legacy-notify", "--force", "-y"]).success();
    assert!(fs::read_to_string(&config).unwrap().contains("\"zj-radar\", \"notify\", \"codex\""));
    assert_eq!(fs::read_to_string(&bak).unwrap(), original);

    let out = codex_cmd(&codex_home, &["setup", "codex", "--legacy-notify", "--uninstall", "-y"]).success();
    let stdout = String::from_utf8_lossy(&out.get_output().stdout).into_owned();
    assert!(stdout.contains("previous notify restored"), "{stdout}");
    assert_eq!(fs::read_to_string(&config).unwrap(), original, "the user's notifier is back in the slot");
    assert_eq!(fs::read_to_string(&bak).unwrap(), original, "the .bak must never be overwritten with our line");
}

#[test]
fn legacy_notify_rewrite_never_clobbers_a_foreign_backup() {
    // The .bak holds the user's notifier; replacing our own slot (a hand-edit
    // of another key, then re-running --force) must not copy ours over it.
    let codex_home = TempDir::new().unwrap();
    let config = codex_home.path().join("config.toml");
    let bak = codex_home.path().join("config.toml.zj-radar.bak");
    let original = "notify = [\"my-notifier\"]\n";
    fs::write(&config, original).unwrap();
    codex_cmd(&codex_home, &["setup", "codex", "--legacy-notify", "--force", "-y"]).success();
    // Our slot now, but uninstall + reinstall churn must keep the .bak theirs.
    fs::write(&config, "notify = [\"zj-radar\", \"notify\", \"codex\"]\nmodel = \"y\"\n").unwrap();
    codex_cmd(&codex_home, &["setup", "codex", "--legacy-notify", "--uninstall", "-y"]).success();
    assert_eq!(fs::read_to_string(&bak).unwrap(), original);
    assert_eq!(fs::read_to_string(&config).unwrap(), "notify = [\"my-notifier\"]\nmodel = \"y\"\n");
}

#[test]
fn setup_codex_refuses_an_unreadable_config_instead_of_treating_it_as_empty() {
    // A directory where the file should be: present, unreadable. Treating it
    // as empty (the old `unwrap_or_default`) would write ours over it.
    let codex_home = isolated_codex_home();
    fs::create_dir(codex_home.path().join("config.toml")).unwrap();
    let out = codex_cmd(&codex_home, &["setup", "codex", "--legacy-notify", "-y"]).failure();
    assert!(String::from_utf8_lossy(&out.get_output().stderr).contains("could not be read"));
    assert!(codex_home.path().join("config.toml").is_dir());

    let codex_home = TempDir::new().unwrap();
    fs::write(codex_home.path().join("config.toml"), "model = \"x\"\n").unwrap();
    fs::create_dir(codex_home.path().join("hooks.json")).unwrap();
    let out = codex_cmd(&codex_home, &["setup", "codex", "-y"]).failure();
    assert!(String::from_utf8_lossy(&out.get_output().stderr).contains("could not be read"));
}

// ── Layout injection tests ────────────────────────────────────────────────────
//
// `setup zellij --inject` (no --wasm / --download) takes the inject-only path:
// it skips the wasm/alias step and operates directly on the target layout.
//
// The fixture layout uses bare booleans (`borderless=true`, `focus=true`) exactly
// as real Zellij layouts are written, which exercises the KDL v1-fallback parser.

const FIXTURE_LAYOUT: &str = "\
layout {
    default_tab_template {
        pane size=1 borderless=true {
            plugin location=\"zellij:tab-bar\"
        }
        children
        pane size=2 borderless=true {
            plugin location=\"zellij:status-bar\"
        }
    }
    tab focus=true {
        pane
    }
}
";

/// Set up a temp config dir with a `layouts/default.kdl` fixture.
fn isolated_zellij_config(layout_text: &str) -> TempDir {
    let dir = TempDir::new().unwrap();
    let layouts_dir = dir.path().join("layouts");
    fs::create_dir_all(&layouts_dir).unwrap();
    fs::write(layouts_dir.join("default.kdl"), layout_text).unwrap();
    dir
}

// ── --inject with NO layout file creates the full layout ─────────────────────
// A stock Zellij ships no layout file at all — this is most first installs.
// The old behavior printed a fragment snippet with nothing to paste it into
// (a dead end); with --inject consent, the full known-good layout is created.

#[test]
fn setup_zellij_inject_creates_full_layout_when_none_exists() {
    let config_dir = TempDir::new().unwrap(); // no layouts/ at all
    let layout_path = config_dir.path().join("layouts").join("default.kdl");

    Command::cargo_bin("zj-radar")
        .unwrap()
        .args(["setup", "zellij", "--inject"])
        .env("ZELLIJ_CONFIG_DIR", config_dir.path())
        .assert()
        .success();

    let created = fs::read_to_string(&layout_path).unwrap();
    assert!(created.contains("plugin location=\"radar\""), "created layout must carry the rail; got:\n{created}");
    assert!(created.contains("swap_tiled_layout"), "created layout must carry the swap layouts; got:\n{created}");
    assert!(
        !layout_path.with_file_name("default.kdl.zj-radar.bak").exists(),
        "a freshly created layout has no original to back up"
    );
}

#[test]
fn setup_zellij_yes_never_creates_a_layout_file() {
    // --yes takes the safe non-mutating default: snippet + guidance only.
    let config_dir = TempDir::new().unwrap();
    let layout_path = config_dir.path().join("layouts").join("default.kdl");

    let output = Command::cargo_bin("zj-radar")
        .unwrap()
        .args(["setup", "zellij", "--yes"])
        .env("ZELLIJ_CONFIG_DIR", config_dir.path())
        .output()
        .unwrap();

    assert!(!layout_path.exists(), "--yes must not create files");
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("--inject"), "the no-layout fallback must point at the create route; got:\n{stdout}");
}

// ── --inject writes the rail into the layout and creates a .bak ───────────────

#[test]
fn setup_zellij_inject_writes_rail_and_bak() {
    let config_dir = isolated_zellij_config(FIXTURE_LAYOUT);
    let layout_path = config_dir.path().join("layouts").join("default.kdl");
    let bak_path = config_dir.path().join("layouts").join("default.kdl.zj-radar.bak");

    Command::cargo_bin("zj-radar")
        .unwrap()
        .args(["setup", "zellij", "--inject"])
        .env("ZELLIJ_CONFIG_DIR", config_dir.path())
        .assert()
        .success();

    let injected = fs::read_to_string(&layout_path).unwrap();
    assert!(injected.contains("// zj-radar:wrap begin"), "--inject must add the wrap begin marker; got:\n{injected}");
    assert!(injected.contains("plugin location=\"radar\""), "--inject must add the radar plugin; got:\n{injected}");
    assert!(injected.contains("swap_tiled_layout"), "--inject must add swap layouts; got:\n{injected}");
    assert!(bak_path.exists(), "--inject must create a .zj-radar.bak backup at {}", bak_path.display());

    // The backup must be the original fixture.
    let bak = fs::read_to_string(&bak_path).unwrap();
    assert_eq!(bak, FIXTURE_LAYOUT, ".bak must contain the original layout");
}

// ── --inject with existing swaps skips swap blocks, prints advisory ────────────

#[test]
fn setup_zellij_inject_with_existing_swaps_skips_swaps_and_advises() {
    // A layout that already declares its own swap_tiled_layout: inject must
    // wrap the rail and add the `ui` template, but never append our swap
    // blocks next to the user's — and it must SAY so, or the first Alt+]
    // silently swaps the rail away.
    let layout_with_swaps = "\
layout {
    default_tab_template {
        children
    }
    swap_tiled_layout name=\"vertical\" {
        tab_template {
            pane split_direction=\"vertical\" {
                pane
                pane
            }
        }
    }
    tab focus=true {
        pane
    }
}
";
    let config_dir = isolated_zellij_config(layout_with_swaps);
    let layout_path = config_dir.path().join("layouts").join("default.kdl");

    let output = Command::cargo_bin("zj-radar")
        .unwrap()
        .args(["setup", "zellij", "--inject"])
        .env("ZELLIJ_CONFIG_DIR", config_dir.path())
        .assert()
        .success()
        .get_output()
        .clone();

    let injected = fs::read_to_string(&layout_path).unwrap();
    assert!(injected.contains("plugin location=\"radar\""), "--inject must add the radar plugin; got:\n{injected}");
    assert!(injected.contains("tab_template name=\"ui\""), "--inject must add the ui template; got:\n{injected}");
    assert_eq!(
        injected.matches("swap_tiled_layout").count(),
        1,
        "the user's lone swap block must remain the only one; got:\n{injected}"
    );

    let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
    assert!(
        stdout.contains("swap_tiled_layout blocks, which were left untouched"),
        "must print the swap advisory; stdout:\n{stdout}"
    );
}

// ── --yes without --inject → Snippet: layout unchanged, prints snippet ──────────

#[test]
fn setup_zellij_yes_without_inject_prints_snippet_and_does_not_modify() {
    let config_dir = isolated_zellij_config(FIXTURE_LAYOUT);
    let layout_path = config_dir.path().join("layouts").join("default.kdl");

    // --yes without --inject: inject_mode → Snippet (safe default, never mutate).
    // Since there is no --wasm/--download, this takes the layout_only_install path.
    let output = Command::cargo_bin("zj-radar")
        .unwrap()
        .args(["setup", "zellij", "--yes"])
        .env("ZELLIJ_CONFIG_DIR", config_dir.path())
        .assert()
        .success()
        .get_output()
        .clone();

    let stdout = String::from_utf8_lossy(&output.stdout).into_owned();

    // Layout must be unmodified.
    let after = fs::read_to_string(&layout_path).unwrap();
    assert_eq!(after, FIXTURE_LAYOUT, "--yes without --inject must not modify the layout (Snippet mode)");
    // The tailored snippet must be printed.
    assert!(
        stdout.contains("default_tab_template") || stdout.contains("Add the sidebar"),
        "must print the tailored snippet; stdout:\n{stdout}"
    );
}

// ── --uninstall reverses injection ─────────────────────────────────────────────

#[test]
fn setup_zellij_uninstall_reverses_injection() {
    // First inject the rail into the fixture layout.
    let config_dir = isolated_zellij_config(FIXTURE_LAYOUT);
    let layout_path = config_dir.path().join("layouts").join("default.kdl");

    Command::cargo_bin("zj-radar")
        .unwrap()
        .args(["setup", "zellij", "--inject"])
        .env("ZELLIJ_CONFIG_DIR", config_dir.path())
        .assert()
        .success();

    let injected = fs::read_to_string(&layout_path).unwrap();
    assert!(injected.contains("// zj-radar:wrap begin"), "prerequisite: inject must have written the rail");

    // Now uninstall (layout-only, no wasm config needed).
    Command::cargo_bin("zj-radar")
        .unwrap()
        .args(["setup", "zellij", "--uninstall"])
        .env("ZELLIJ_CONFIG_DIR", config_dir.path())
        .assert()
        .success();

    let after = fs::read_to_string(&layout_path).unwrap();
    assert!(
        !after.contains("// zj-radar:wrap begin") && !after.contains("// zj-radar:block begin"),
        "--uninstall must remove the begin markers"
    );
    assert!(!after.contains("plugin location=\"radar\""), "--uninstall must remove the radar plugin");
    // Must still be valid KDL with the original tab preserved.
    assert!(after.contains("default_tab_template"), "uninstall must preserve the rest of the layout");
}

// ── --uninstall deletes a layout that setup created whole ─────────────────────
// The no-layout `--inject` path writes `full_layout()` as a new file — no
// markers, but it references the `radar` alias. Uninstall strips the alias, so
// leaving that layout behind would strand the next plain Zellij launch on a
// dead alias. Byte-identical to the generated layout → it is entirely ours →
// delete it.

#[test]
fn setup_zellij_uninstall_deletes_layout_setup_created_whole() {
    let config_dir = TempDir::new().unwrap(); // no layouts/: --inject creates whole
    let layout_path = config_dir.path().join("layouts").join("default.kdl");

    Command::cargo_bin("zj-radar")
        .unwrap()
        .args(["setup", "zellij", "--inject"])
        .env("ZELLIJ_CONFIG_DIR", config_dir.path())
        .assert()
        .success();
    assert!(layout_path.exists(), "prerequisite: --inject must have created the layout");

    Command::cargo_bin("zj-radar")
        .unwrap()
        .args(["setup", "zellij", "--uninstall"])
        .env("ZELLIJ_CONFIG_DIR", config_dir.path())
        .assert()
        .success();

    assert!(
        !layout_path.exists(),
        "--uninstall must delete a layout setup created whole (it references the \
         removed `radar` alias and contains nothing of the user's)"
    );
}

// ── --uninstall never deletes an edited marker-less layout ────────────────────
// Same starting point, but the user has edited the file since: no longer
// byte-identical to `full_layout()`, so it must survive — with an advisory
// naming the dead `radar` alias reference instead of a silent strand.

#[test]
fn setup_zellij_uninstall_advises_on_edited_whole_created_layout() {
    let config_dir = TempDir::new().unwrap();
    let layout_path = config_dir.path().join("layouts").join("default.kdl");

    Command::cargo_bin("zj-radar")
        .unwrap()
        .args(["setup", "zellij", "--inject"])
        .env("ZELLIJ_CONFIG_DIR", config_dir.path())
        .assert()
        .success();

    // A user edit: the file is no longer provably ours.
    let mut edited = fs::read_to_string(&layout_path).unwrap();
    edited.push_str("// my customization\n");
    fs::write(&layout_path, &edited).unwrap();

    let output = Command::cargo_bin("zj-radar")
        .unwrap()
        .args(["setup", "zellij", "--uninstall"])
        .env("ZELLIJ_CONFIG_DIR", config_dir.path())
        .assert()
        .success()
        .get_output()
        .clone();

    assert!(layout_path.exists(), "an edited layout is the user's — uninstall must never delete it");
    assert_eq!(
        fs::read_to_string(&layout_path).unwrap(),
        edited,
        "uninstall must not rewrite a marker-less layout it can't prove it authored"
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        stdout.contains("still references the removed `radar` alias"),
        "must warn about the stranded alias reference; stdout:\n{stdout}"
    );
}

// ── --dry-run prints what would change, writes nothing ─────────────────────────

#[test]
fn setup_zellij_inject_dry_run_prints_and_does_not_write() {
    let config_dir = isolated_zellij_config(FIXTURE_LAYOUT);
    let layout_path = config_dir.path().join("layouts").join("default.kdl");
    let bak_path = config_dir.path().join("layouts").join("default.kdl.zj-radar.bak");

    let output = Command::cargo_bin("zj-radar")
        .unwrap()
        .args(["setup", "zellij", "--inject", "--dry-run"])
        .env("ZELLIJ_CONFIG_DIR", config_dir.path())
        .assert()
        .success()
        .get_output()
        .clone();

    let stdout = String::from_utf8_lossy(&output.stdout).into_owned();

    // Layout must be unchanged.
    let after = fs::read_to_string(&layout_path).unwrap();
    assert_eq!(after, FIXTURE_LAYOUT, "dry-run must not modify the layout");
    assert!(!bak_path.exists(), "dry-run must not create a .bak file");

    // stdout must show what would change.
    assert!(stdout.contains("dry-run"), "dry-run output must mention dry-run; stdout:\n{stdout}");
}

#[test]
fn setup_zellij_inject_honors_a_default_layout_given_as_a_path() {
    // Zellij takes a PATH in `default_layout`; the name rule appended a second
    // `.kdl` and offered to create a bogus `/…/mine.kdl.kdl`.
    let config_dir = TempDir::new().unwrap();
    let elsewhere = TempDir::new().unwrap();
    let mine = elsewhere.path().join("mine.kdl");
    fs::write(&mine, FIXTURE_LAYOUT).unwrap();
    fs::write(config_dir.path().join("config.kdl"), format!("default_layout \"{}\"\n", mine.display())).unwrap();
    let out = Command::cargo_bin("zj-radar")
        .unwrap()
        .args(["setup", "zellij", "--inject", "-y"])
        .env("ZELLIJ_CONFIG_DIR", config_dir.path())
        .assert()
        .success()
        .get_output()
        .clone();
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(!stdout.contains("mine.kdl.kdl"), "{stdout}");
    assert!(!elsewhere.path().join("mine.kdl.kdl").exists());
    assert!(fs::read_to_string(&mine).unwrap().contains("plugin location=\"radar\""), "rail injected into the path");
}

#[test]
fn setup_zellij_inject_honors_layout_dir_for_a_named_layout() {
    let config_dir = TempDir::new().unwrap();
    let layouts = TempDir::new().unwrap();
    let main = layouts.path().join("main.kdl");
    fs::write(&main, FIXTURE_LAYOUT).unwrap();
    fs::write(
        config_dir.path().join("config.kdl"),
        format!("layout_dir \"{}\"\ndefault_layout \"main\"\n", layouts.path().display()),
    )
    .unwrap();
    Command::cargo_bin("zj-radar")
        .unwrap()
        .args(["setup", "zellij", "--inject", "-y"])
        .env("ZELLIJ_CONFIG_DIR", config_dir.path())
        .assert()
        .success();
    assert!(fs::read_to_string(&main).unwrap().contains("plugin location=\"radar\""));
    assert!(!config_dir.path().join("layouts").join("main.kdl").exists(), "no bogus file under the config dir");
}

// ── zellij producer hint on the success tail ─────────────────────────────────
//
// `print_producer_hint_if_needed` runs at the tail of a successful `setup
// zellij` install, on both the `Outcome::Unchanged` arm (config already up to
// date) and the `Outcome::Changed` arm (fresh install). Reaching `Unchanged`
// by hand-authoring a byte-identical `config.kdl` fixture is delicate: the
// managed-alias location string embeds the absolute wasm destination path (or
// a `~/`-relative one when it falls under `HOME`), so any mismatch in that
// string flips `edit_zellij` from `Unchanged` to `Changed`. Rather than guess
// the exact rendering, we prime the `Unchanged` arm for real: run the same
// `setup zellij --wasm <dummy> --yes` invocation twice against the same
// `ZELLIJ_CONFIG_DIR` — the first run performs the real install (`Changed`),
// the second hits `Unchanged` because `edit_zellij` now compares against the
// config that install itself wrote. Both arms print the hint via the same
// `print_producer_hint_if_needed` call, so asserting on the second (`Unchanged`)
// run's output pins that arm specifically.

/// Seed a `ZELLIJ_CONFIG_DIR` tempdir and a dummy (empty, but existing) wasm
/// file so `setup zellij --wasm <path>` passes the `src.is_file()` gate.
fn isolated_zellij_install_env() -> (TempDir, TempDir) {
    let config_dir = TempDir::new().unwrap();
    let wasm_dir = TempDir::new().unwrap();
    fs::write(wasm_dir.path().join("zj_radar.wasm"), b"").unwrap();
    (config_dir, wasm_dir)
}

#[test]
fn setup_zellij_unchanged_arm_hints_producer_when_not_wired() {
    let (config_dir, wasm_dir) = isolated_zellij_install_env();
    let wasm_path = wasm_dir.path().join("zj_radar.wasm");
    let home = TempDir::new().unwrap(); // empty HOME: no producer files at all

    let run = || {
        Command::cargo_bin("zj-radar")
            .unwrap()
            .args(["setup", "zellij", "--wasm", wasm_path.to_str().unwrap(), "--yes"])
            .env("ZELLIJ_CONFIG_DIR", config_dir.path())
            .env("HOME", home.path())
            .assert()
            .success()
            .get_output()
            .clone()
    };

    // First run: real install (Changed arm) — establishes the config that the
    // second run will compare against.
    run();
    // Second run: config.kdl now matches what `edit_zellij` would produce ->
    // Unchanged arm, which still calls `print_producer_hint_if_needed`.
    let output = run();
    let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
    assert!(
        stdout.contains("zellij: config already up to date"),
        "second identical run must hit the Unchanged arm; stdout:\n{stdout}"
    );
    assert!(
        stdout.contains("Agent status off — no producer wired"),
        "no producer wired -> the hint must print; stdout:\n{stdout}"
    );
}

#[test]
fn setup_zellij_unchanged_arm_silent_when_producer_wired() {
    let (config_dir, wasm_dir) = isolated_zellij_install_env();
    let wasm_path = wasm_dir.path().join("zj_radar.wasm");
    let home = TempDir::new().unwrap();
    let plugins_dir = home.path().join(".claude/plugins");
    fs::create_dir_all(&plugins_dir).unwrap();
    fs::write(plugins_dir.join("installed_plugins.json"), r#"{"plugins":["zj-radar-claude"]}"#).unwrap();

    let run = || {
        Command::cargo_bin("zj-radar")
            .unwrap()
            .args(["setup", "zellij", "--wasm", wasm_path.to_str().unwrap(), "--yes"])
            .env("ZELLIJ_CONFIG_DIR", config_dir.path())
            .env("HOME", home.path())
            .assert()
            .success()
            .get_output()
            .clone()
    };

    run(); // first: real install (Changed arm)
    let output = run(); // second: Unchanged arm
    let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
    assert!(
        stdout.contains("zellij: config already up to date"),
        "second identical run must hit the Unchanged arm; stdout:\n{stdout}"
    );
    assert!(
        !stdout.contains("Agent status off — no producer wired"),
        "claude producer wired -> the hint must not print; stdout:\n{stdout}"
    );
}

// ── the grant hint is skipped when permissions.kdl already grants ─────────────
//
// The install path used to build its `ZellijFacts` with `permissions_text:
// None`, so `granted` was always None and the first-launch grant walkthrough
// printed even for a long-granted install. The probe now reads the same
// `zellij_permissions_path()` the doctor uses: the platform cache dir under
// HOME (macOS: `Library/Caches/org.Zellij-Contributors.Zellij`; elsewhere:
// `$XDG_CACHE_HOME/zellij`), keyed by the absolute wasm destination path.

#[test]
fn setup_zellij_skips_grant_hint_when_already_granted() {
    // Runs one full `setup zellij --wasm … --yes` install in an isolated HOME,
    // optionally pre-seeding a permissions.kdl granting the destination wasm.
    let install_stdout = |seed_grant: bool| -> String {
        let (config_dir, wasm_dir) = isolated_zellij_install_env();
        let wasm_path = wasm_dir.path().join("zj_radar.wasm");
        let home = TempDir::new().unwrap();
        if seed_grant {
            let wasm_dest = config_dir.path().join("plugins").join("zj_radar.wasm");
            #[cfg(target_os = "macos")]
            let perms_path = home.path().join("Library/Caches/org.Zellij-Contributors.Zellij/permissions.kdl");
            #[cfg(not(target_os = "macos"))]
            let perms_path = home.path().join(".cache/zellij/permissions.kdl");
            fs::create_dir_all(perms_path.parent().unwrap()).unwrap();
            // The FULL permission set the plugin requests — grant detection
            // deliberately rejects partial grants (a stale entry makes Zellij
            // re-prompt illegibly in the rail), so a partial seed here would
            // read as ungranted and the hint would print.
            fs::write(
                &perms_path,
                format!(
                    "\"{}\" {{\n    ReadApplicationState\n    ReadCliPipes\n    \
                     ChangeApplicationState\n    RunCommands\n}}\n",
                    wasm_dest.display()
                ),
            )
            .unwrap();
        }
        let output = Command::cargo_bin("zj-radar")
            .unwrap()
            .args(["setup", "zellij", "--wasm", wasm_path.to_str().unwrap(), "--yes"])
            .env("ZELLIJ_CONFIG_DIR", config_dir.path())
            .env("HOME", home.path())
            .env("XDG_CACHE_HOME", home.path().join(".cache"))
            .assert()
            .success()
            .get_output()
            .clone();
        String::from_utf8_lossy(&output.stdout).into_owned()
    };

    let stdout = install_stdout(true);
    assert!(stdout.contains("zellij: installed"), "granted install must still install; stdout:\n{stdout}");
    assert!(
        !stdout.contains("press y to"),
        "already-granted install must not print the first-launch grant hint; stdout:\n{stdout}"
    );

    // With no prior grant, a consented install now pre-seeds the grant itself
    // (see the pre-seed section below) — the first-launch hint is superseded.
    let stdout = install_stdout(false);
    assert!(stdout.contains("pre-authorized"), "ungranted install must pre-seed the grant; stdout:\n{stdout}");
    assert!(
        !stdout.contains("press y to"),
        "a pre-seeded install needs no first-launch walkthrough; stdout:\n{stdout}"
    );
}

// ── Pre-seeded permission grant ───────────────────────────────────────────────
//
// Zellij reads permissions.kdl fresh on every plugin load, so a grant written
// at install time auto-resolves the sidebar's first-run prompt — the user
// never meets Zellij's native y/n overlay, which is illegible at rail width
// (zellij#4749) and used to present as a silently blank sidebar. The merge is
// conservative: foreign entries survive byte-for-byte, malformed files are
// refused (Zellij silently resets an unparseable file on its next write), and
// dry-run announces without writing.

/// Zellij's permissions.kdl under an isolated HOME, matching
/// `run::permissions_path_in` per OS (tests set both HOME and XDG_CACHE_HOME).
fn permissions_path(home: &std::path::Path) -> std::path::PathBuf {
    #[cfg(target_os = "macos")]
    return home.join("Library/Caches/org.Zellij-Contributors.Zellij/permissions.kdl");
    #[cfg(not(target_os = "macos"))]
    return home.join(".cache/zellij/permissions.kdl");
}

/// One consented full install (`--wasm … --yes`) against isolated config,
/// HOME, and cache dirs. Returns (config_dir, home, stdout, stderr).
fn preseed_install(seed_permissions: Option<&str>) -> (TempDir, TempDir, String, String) {
    let (config_dir, wasm_dir) = isolated_zellij_install_env();
    let wasm_path = wasm_dir.path().join("zj_radar.wasm");
    let home = TempDir::new().unwrap();
    if let Some(seed) = seed_permissions {
        let perms = permissions_path(home.path());
        fs::create_dir_all(perms.parent().unwrap()).unwrap();
        fs::write(&perms, seed).unwrap();
    }
    let output = Command::cargo_bin("zj-radar")
        .unwrap()
        .args(["setup", "zellij", "--wasm", wasm_path.to_str().unwrap(), "--yes"])
        .env("ZELLIJ_CONFIG_DIR", config_dir.path())
        .env("HOME", home.path())
        .env("XDG_CACHE_HOME", home.path().join(".cache"))
        .assert()
        .success()
        .get_output()
        .clone();
    let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
    let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
    (config_dir, home, stdout, stderr)
}

const FULL_PERMISSION_SET: [&str; 4] =
    ["ReadApplicationState", "ReadCliPipes", "ChangeApplicationState", "RunCommands"];

#[test]
fn setup_zellij_preseeds_grant_on_install() {
    let (config_dir, home, stdout, _) = preseed_install(None);
    let wasm_dest = config_dir.path().join("plugins").join("zj_radar.wasm");

    let perms =
        fs::read_to_string(permissions_path(home.path())).expect("a consented install must write permissions.kdl");
    assert!(
        perms.contains(&format!("\"{}\"", wasm_dest.display())),
        "grant must be keyed by the absolute wasm destination:\n{perms}"
    );
    for perm in FULL_PERMISSION_SET {
        assert!(perms.contains(perm), "{perm} missing from the grant:\n{perms}");
    }
    assert!(
        stdout.contains("pre-authorized"),
        "the install epilogue must say the grant was written; stdout:\n{stdout}"
    );

    // The doctor reads the same file the same way: grant must now be ok.
    let output = Command::cargo_bin("zj-radar")
        .unwrap()
        .args(["setup", "zellij", "--check"])
        .env("ZELLIJ_CONFIG_DIR", config_dir.path())
        .env("HOME", home.path())
        .env("XDG_CACHE_HOME", home.path().join(".cache"))
        .assert()
        .get_output()
        .clone();
    let check = String::from_utf8_lossy(&output.stdout).into_owned();
    assert!(check.contains("ok grant"), "the doctor must see the pre-seeded grant; check output:\n{check}");
}

#[test]
fn setup_zellij_preseed_preserves_foreign_entries() {
    let foreign = "\"/nix/store/abc-room.wasm\" {\n    ReadApplicationState\n    ChangeApplicationState\n}\n";
    let (config_dir, home, _, _) = preseed_install(Some(foreign));
    let wasm_dest = config_dir.path().join("plugins").join("zj_radar.wasm");

    let perms = fs::read_to_string(permissions_path(home.path())).unwrap();
    assert!(perms.starts_with(foreign), "another plugin's grant must survive byte-for-byte:\n{perms}");
    assert!(perms.contains(&format!("\"{}\"", wasm_dest.display())), "our grant must be appended alongside:\n{perms}");
    // Zellij owns this file: the standard .bak restore point must exist.
    let bak = permissions_path(home.path()).with_file_name("permissions.kdl.zj-radar.bak");
    assert_eq!(
        fs::read_to_string(&bak).expect(".bak must be written before we touch the file"),
        foreign,
        ".bak must hold the pre-edit contents"
    );
}

#[test]
fn setup_zellij_preseed_refuses_malformed_permissions_kdl() {
    // An unclosed block: Zellij would treat the whole file as empty and reset
    // it on its next write — we must not touch it, and the install must still
    // succeed with the manual first-launch hint as the fallback.
    let malformed = "\"/a.wasm\" {\n    ReadApplicationState\n";
    let (_config_dir, home, stdout, stderr) = preseed_install(Some(malformed));

    assert_eq!(
        fs::read_to_string(permissions_path(home.path())).unwrap(),
        malformed,
        "a malformed permissions.kdl must be left untouched"
    );
    assert!(stderr.contains("refusing"), "the refusal must be reported; stderr:\n{stderr}");
    assert!(stdout.contains("press y to"), "with no pre-seed the first-launch hint must return; stdout:\n{stdout}");
}

#[test]
fn setup_zellij_dry_run_would_preseed_but_writes_nothing() {
    let (config_dir, wasm_dir) = isolated_zellij_install_env();
    let wasm_path = wasm_dir.path().join("zj_radar.wasm");
    let home = TempDir::new().unwrap();
    let output = Command::cargo_bin("zj-radar")
        .unwrap()
        .args(["setup", "zellij", "--wasm", wasm_path.to_str().unwrap(), "--dry-run"])
        .env("ZELLIJ_CONFIG_DIR", config_dir.path())
        .env("HOME", home.path())
        .env("XDG_CACHE_HOME", home.path().join(".cache"))
        .assert()
        .success()
        .get_output()
        .clone();
    let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
    assert!(stdout.contains("would pre-authorize"), "dry-run must announce the pre-seed; stdout:\n{stdout}");
    assert!(!permissions_path(home.path()).exists(), "dry-run must not create permissions.kdl");
}

#[test]
fn setup_zellij_preseed_skipped_without_tty_falls_back_to_hint() {
    // `confirm()` takes the safe "no" when stdin is not a tty (as in tests),
    // so a promptable step can no longer be consented to non-interactively.
    // Prime the config with a consented install, drop the grant, then re-run
    // WITHOUT --yes: the Unchanged arm still offers the pre-seed, the no-tty
    // confirm skips it out loud, and the first-launch hint returns.
    let (config_dir, wasm_dir) = isolated_zellij_install_env();
    let wasm_path = wasm_dir.path().join("zj_radar.wasm");
    let home = TempDir::new().unwrap();
    let run = |yes: bool| {
        let mut args = vec!["setup", "zellij", "--wasm", wasm_path.to_str().unwrap()];
        if yes {
            args.push("--yes");
        }
        Command::cargo_bin("zj-radar")
            .unwrap()
            .args(&args)
            .env("ZELLIJ_CONFIG_DIR", config_dir.path())
            .env("HOME", home.path())
            .env("XDG_CACHE_HOME", home.path().join(".cache"))
            .assert()
            .success()
            .get_output()
            .clone()
    };
    run(true); // consented install: config written, grant pre-seeded
    fs::remove_file(permissions_path(home.path())).unwrap(); // grant lost again

    let output = run(false); // no --yes, piped stdin: nothing can be consented
    let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
    assert!(!permissions_path(home.path()).exists(), "a skipped pre-authorization must write nothing");
    assert!(
        stdout.contains("no tty — re-run with -y"),
        "the non-tty skip must say why and name the -y escape; stdout:\n{stdout}"
    );
    assert!(
        stdout.contains("press y to"),
        "skipping the pre-seed must fall back to the first-launch hint; stdout:\n{stdout}"
    );
}

// ── Test: a symlinked layout is managed — never rewritten, never deleted ──────
// `path_is_managed` (the Nix / home-manager symlink test) used to gate only
// config.kdl; the layout was written via atomic rename, which silently replaces
// a symlink with a regular file — the next `home-manager switch` reverts it and
// the rail "mysteriously vanishes". Both inject and uninstall must refuse.

#[test]
#[cfg(unix)]
fn setup_zellij_never_writes_a_symlinked_layout() {
    let config_dir = isolated_zellij_config(FIXTURE_LAYOUT);
    let layouts = config_dir.path().join("layouts");
    // Move the real layout aside and symlink default.kdl at it (home-manager style).
    let real = config_dir.path().join("hm-source.kdl");
    fs::rename(layouts.join("default.kdl"), &real).unwrap();
    std::os::unix::fs::symlink(&real, layouts.join("default.kdl")).unwrap();

    // Inject: refusal + snippet, symlink and target intact.
    let output = Command::cargo_bin("zj-radar")
        .unwrap()
        .args(["setup", "zellij", "--inject"])
        .env("ZELLIJ_CONFIG_DIR", config_dir.path())
        .assert()
        .success() // guidance, not a failure — mirrors the managed-config path
        .get_output()
        .clone();
    let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
    let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
    assert!(stderr.contains("symlink"), "must say WHY it refused (symlink / Nix); stderr:\n{stderr}");
    assert!(
        stdout.contains("Add the sidebar"),
        "must still print the tailored snippet for the Nix config; stdout:\n{stdout}"
    );
    let link = layouts.join("default.kdl");
    assert!(
        fs::symlink_metadata(&link).unwrap().file_type().is_symlink(),
        "--inject must not replace the symlink with a regular file"
    );
    assert_eq!(fs::read_to_string(&real).unwrap(), FIXTURE_LAYOUT, "the symlink target must be untouched");

    // Uninstall: same guard (no config.kdl → the layout-only uninstall path).
    let output = Command::cargo_bin("zj-radar")
        .unwrap()
        .args(["setup", "zellij", "--uninstall"])
        .env("ZELLIJ_CONFIG_DIR", config_dir.path())
        .assert()
        .success()
        .get_output()
        .clone();
    let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
    assert!(stderr.contains("symlink"), "--uninstall must refuse a symlinked layout out loud; stderr:\n{stderr}");
    assert!(
        fs::symlink_metadata(&link).unwrap().file_type().is_symlink(),
        "--uninstall must leave the symlink in place"
    );
    assert_eq!(
        fs::read_to_string(&real).unwrap(),
        FIXTURE_LAYOUT,
        "--uninstall must leave the symlink target untouched"
    );
}

// ── Test: an unreadable layout is not an absent one ───────────────────────────
// A layout that exists but fails read_to_string (EACCES, non-UTF8) used to take
// the "No layout at {path} — create it?" path: consenting replaced the user's
// file under a prompt that lied. The error kinds must be discriminated —
// NotFound creates, everything else refuses and leaves the file alone.

#[test]
fn setup_zellij_refuses_an_unreadable_layout_instead_of_recreating_it() {
    let non_utf8: &[u8] = &[0xFF, 0xFE, b'l', b'a', b'y', b'o', b'u', b't'];
    let config_dir = TempDir::new().unwrap();
    let layouts = config_dir.path().join("layouts");
    fs::create_dir_all(&layouts).unwrap();
    let layout_path = layouts.join("default.kdl");
    fs::write(&layout_path, non_utf8).unwrap();

    // Inject: must NOT take the create path (which would replace the file).
    let output = Command::cargo_bin("zj-radar")
        .unwrap()
        .args(["setup", "zellij", "--inject"])
        .env("ZELLIJ_CONFIG_DIR", config_dir.path())
        .assert()
        .failure() // a real error, unlike the guidance-only symlink refusal
        .get_output()
        .clone();
    let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
    assert!(
        stderr.contains("could not read layout"),
        "must report the read error, not claim the layout is absent; stderr:\n{stderr}"
    );
    assert_eq!(fs::read(&layout_path).unwrap(), non_utf8, "--inject must leave an unreadable layout byte-identical");

    // Uninstall: same discrimination (unreadable != nothing to uninstall).
    let output = Command::cargo_bin("zj-radar")
        .unwrap()
        .args(["setup", "zellij", "--uninstall"])
        .env("ZELLIJ_CONFIG_DIR", config_dir.path())
        .assert()
        .failure()
        .get_output()
        .clone();
    let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
    assert!(stderr.contains("could not read layout"), "--uninstall must report the read error; stderr:\n{stderr}");
    assert_eq!(fs::read(&layout_path).unwrap(), non_utf8, "--uninstall must leave an unreadable layout byte-identical");
}

// ── Test: --dry-run --download never touches the network ─────────────────────
// --dry-run is documented "Show what would change; write nothing", yet it used
// to fetch the release wasm first — and hard-fail offline. The config splice
// needs only the destination path, so the fetch must be skipped and announced.

#[test]
fn setup_zellij_dry_run_download_skips_the_fetch_and_writes_nothing() {
    let config_dir = TempDir::new().unwrap();
    let emptybin = TempDir::new().unwrap(); // no curl/wget: a fetch attempt would fail

    let output = Command::cargo_bin("zj-radar")
        .unwrap()
        .args(["setup", "zellij", "--download", "--dry-run"])
        .env("ZELLIJ_CONFIG_DIR", config_dir.path())
        .env("PATH", emptybin.path()) // offline-equivalent: success proves no fetch
        .assert()
        .success()
        .get_output()
        .clone();

    let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
    assert!(stdout.contains("would download"), "dry-run must announce the download it skipped; stdout:\n{stdout}");
    assert!(stdout.contains("dry-run"), "the config preview must still print; stdout:\n{stdout}");
    assert!(
        !config_dir.path().join("config.kdl").exists() && !config_dir.path().join("plugins").exists(),
        "--dry-run --download must write nothing"
    );
}

// ── Test: --check conflicts with --uninstall at the CLI boundary ──────────────
// `setup --check --uninstall` used to silently run the doctor and never
// uninstall — reading as "uninstalled". Clap now hard-errors, matching --grant.

#[test]
fn setup_check_conflicts_with_uninstall() {
    let output = Command::cargo_bin("zj-radar")
        .unwrap()
        .args(["setup", "--check", "--uninstall"])
        .assert()
        .failure()
        .get_output()
        .clone();
    let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
    assert!(
        stderr.contains("cannot be used with"),
        "clap must reject --check --uninstall as a hard conflict; stderr:\n{stderr}"
    );
}

// ── Test: the doctor flags a ZELLIJ_CONFIG_FILE override ─────────────────────
// Zellij's config precedence puts $ZELLIJ_CONFIG_FILE above --config-dir
// resolution; setup's resolver honors ZELLIJ_CONFIG_DIR/XDG but not this var,
// so setup can edit a config.kdl Zellij never reads while --check reports
// healthy. The doctor must name both paths when they diverge.

#[test]
fn check_warns_when_zellij_config_file_points_elsewhere() {
    let config_dir = TempDir::new().unwrap();
    let resolved = config_dir.path().join("config.kdl");

    let check = |config_file: Option<&std::path::Path>| -> String {
        let mut cmd = Command::cargo_bin("zj-radar").unwrap();
        cmd.args(["setup", "zellij", "--check"])
            .env("ZELLIJ_CONFIG_DIR", config_dir.path())
            .env_remove("ZELLIJ_CONFIG_FILE");
        if let Some(f) = config_file {
            cmd.env("ZELLIJ_CONFIG_FILE", f);
        }
        // No `.success()`: the empty fixture has Missing items by design.
        let output = cmd.output().unwrap();
        String::from_utf8_lossy(&output.stdout).into_owned()
    };

    // Override pointing elsewhere: warn, naming both paths.
    let elsewhere = config_dir.path().join("other.kdl");
    let out = check(Some(&elsewhere));
    assert!(
        out.contains("warn config env") && out.contains("$ZELLIJ_CONFIG_FILE"),
        "a diverging ZELLIJ_CONFIG_FILE must produce the config env warning; got:\n{out}"
    );
    assert!(
        out.contains(elsewhere.to_str().unwrap()) && out.contains(resolved.to_str().unwrap()),
        "the warning must name both the override and the resolved path; got:\n{out}"
    );

    // Unset, or pointing at the resolved path: no warning.
    let out = check(None);
    assert!(!out.contains("config env"), "no override -> no config env item; got:\n{out}");
    let out = check(Some(&resolved));
    assert!(!out.contains("config env"), "an override that matches the resolved path is consistent; got:\n{out}");
}

// ── setup claude: drives Claude Code's real plugin CLI ───────────────────────
//
// Symmetry with `setup codex`, but through the agent's NATIVE mechanism: the
// `claude plugin` CLI (marketplace add + install), never by editing Claude
// Code's files directly — the marketplace owns the plugin's update channel,
// and a second hand-written wiring would double-fire events.

fn claude_home(wired: bool) -> TempDir {
    let home = TempDir::new().unwrap();
    if wired {
        let plugins = home.path().join(".claude/plugins");
        fs::create_dir_all(&plugins).unwrap();
        fs::write(plugins.join("installed_plugins.json"), r#"{"plugins":["zj-radar-claude"]}"#).unwrap();
    }
    home
}

fn claude_args(shim: &ShimDir) -> Vec<String> {
    shim.recorded("claude").into_iter().map(|r| r.args.join(" ")).collect()
}

#[test]
fn setup_claude_installs_via_the_plugin_cli() {
    let shim = ShimDir::new();
    shim.add_recorder("claude");
    let home = claude_home(false);
    let output = Command::cargo_bin("zj-radar")
        .unwrap()
        .args(["setup", "claude", "--yes"])
        .env("PATH", shim.path_env())
        .env("HOME", home.path())
        .assert()
        .success()
        .get_output()
        .clone();
    let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
    assert_eq!(
        claude_args(&shim),
        vec![
            "plugin marketplace add marktoda/zj-radar".to_string(),
            "plugin install zj-radar-claude@zj-radar".to_string(),
        ],
        "must add the marketplace, then install the plugin; stdout:\n{stdout}"
    );
    assert!(stdout.contains("claude: installed"), "stdout:\n{stdout}");
}

#[test]
fn setup_claude_already_wired_is_a_no_op() {
    let shim = ShimDir::new();
    shim.add_recorder("claude");
    let home = claude_home(true);
    let output = Command::cargo_bin("zj-radar")
        .unwrap()
        .args(["setup", "claude", "--yes"])
        .env("PATH", shim.path_env())
        .env("HOME", home.path())
        .assert()
        .success()
        .get_output()
        .clone();
    let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
    assert!(claude_args(&shim).is_empty(), "no plugin CLI calls when already wired");
    assert!(stdout.contains("already wired"), "stdout:\n{stdout}");
}

#[test]
fn setup_claude_dry_run_runs_nothing() {
    let shim = ShimDir::new();
    shim.add_recorder("claude");
    let home = claude_home(false);
    let output = Command::cargo_bin("zj-radar")
        .unwrap()
        .args(["setup", "claude", "--dry-run"])
        .env("PATH", shim.path_env())
        .env("HOME", home.path())
        .assert()
        .success()
        .get_output()
        .clone();
    let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
    assert!(claude_args(&shim).is_empty(), "dry-run must not invoke the plugin CLI");
    assert!(
        stdout.contains("plugin marketplace add") && stdout.contains("plugin install"),
        "dry-run must announce both commands; stdout:\n{stdout}"
    );
}

#[test]
fn setup_claude_uninstall_runs_plugin_uninstall() {
    let shim = ShimDir::new();
    shim.add_recorder("claude");
    let home = claude_home(true);
    Command::cargo_bin("zj-radar")
        .unwrap()
        .args(["setup", "claude", "--uninstall", "--yes"])
        .env("PATH", shim.path_env())
        .env("HOME", home.path())
        .assert()
        .success();
    assert_eq!(
        claude_args(&shim),
        vec!["plugin uninstall zj-radar-claude@zj-radar".to_string()],
        "uninstall must go through the plugin CLI too"
    );
}

#[test]
fn claude_check_passes_a_path_less_claude_whose_plugin_is_installed() {
    // Claude Code's local install is an alias to ~/.claude/local/claude,
    // never on PATH: with the plugin installed, `setup claude --check` must
    // warn (exit 0), and the bare doctor must include Claude at all.
    let home = claude_home(true);
    let shim = ShimDir::new();
    shim.add_recorder("zj-radar");
    let out = Command::cargo_bin("zj-radar")
        .unwrap()
        .args(["setup", "claude", "--check"])
        .env("HOME", home.path())
        .env_remove("CLAUDE_CONFIG_DIR")
        .env("PATH", shim.dir.path())
        .assert()
        .success()
        .get_output()
        .clone();
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("warn claude binary: not found on PATH"), "{stdout}");
    let output = bare_check(&home, shim.dir.path().as_os_str());
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("claude:"), "{stdout}");
    assert!(!stdout.contains("missing claude binary"), "{stdout}");
}

#[test]
fn setup_claude_fails_when_named_and_binary_missing() {
    let empty_path = TempDir::new().unwrap();
    let home = claude_home(false);
    let output = Command::cargo_bin("zj-radar")
        .unwrap()
        .args(["setup", "claude", "--yes"])
        .env("PATH", empty_path.path())
        .env("HOME", home.path())
        .assert()
        .failure()
        .get_output()
        .clone();
    let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
    assert!(
        stderr.contains("claude: skipped (binary not found)"),
        "a named target that wires nothing fails with the reason; stderr:\n{stderr}"
    );
}

#[test]
fn claude_detection_honors_claude_config_dir() {
    // The plugin manifest lives under `$CLAUDE_CONFIG_DIR` when set, not
    // `~/.claude` — the doctor must read it there.
    let shim = ShimDir::new();
    shim.add_recorder("claude");
    let home = claude_home(false); // nothing under ~/.claude
    let config = TempDir::new().unwrap();
    fs::create_dir_all(config.path().join("plugins")).unwrap();
    fs::write(config.path().join("plugins/installed_plugins.json"), r#"{"plugins":["zj-radar-claude"]}"#).unwrap();
    let output = Command::cargo_bin("zj-radar")
        .unwrap()
        .args(["setup", "claude", "--check"])
        .env("PATH", shim.path_env())
        .env("HOME", home.path())
        .env("CLAUDE_CONFIG_DIR", config.path())
        .assert()
        .success()
        .get_output()
        .clone();
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("ok plugin: zj-radar-claude plugin installed"), "stdout:\n{stdout}");
}

#[test]
fn setup_claude_without_consent_runs_nothing() {
    // Piped stdin means no tty at the boundary probe, so `confirm` takes the
    // safe "no" without reading (answered-y/-n and EOF-decline live in
    // `consented`'s unit tests) — the invariant here is that the unmet
    // prompt never lets the plugin CLI run, and says how to consent (-y).
    let shim = ShimDir::new();
    shim.add_recorder("claude");
    let home = claude_home(false);
    let output = Command::cargo_bin("zj-radar")
        .unwrap()
        .args(["setup", "claude"])
        .env("PATH", shim.path_env())
        .env("HOME", home.path())
        .write_stdin("")
        .assert()
        .failure()
        .get_output()
        .clone();
    let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
    let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
    assert!(claude_args(&shim).is_empty(), "unconfirmed consent must not invoke the plugin CLI");
    assert!(stdout.contains("no tty"), "the skip must say how to consent non-interactively; stdout:\n{stdout}");
    // Nobody was asked, so the named target is undone: a failure, not a decline.
    assert!(stderr.contains("claude: skipped (no tty to confirm — re-run with -y)"), "stderr:\n{stderr}");
}

// ── Review fixes: cross-version uninstall, grant recovery path, dry-run copy ──

#[test]
fn setup_zellij_uninstall_deletes_a_v013_authored_layout() {
    // v0.1.3's create_full_layout named the starter tab "shell"; 0.1.4 removed
    // the name. Uninstall must still recognize the OLD byte-shape as
    // setup-authored, or every 0.1.3-created layout is stranded on a dead
    // alias after the alias strip.
    let (config_dir, wasm_dir) = isolated_zellij_install_env();
    let wasm_path = wasm_dir.path().join("zj_radar.wasm");
    let home = TempDir::new().unwrap();
    let run = |args: &[&str]| {
        Command::cargo_bin("zj-radar")
            .unwrap()
            .args(args)
            .env("ZELLIJ_CONFIG_DIR", config_dir.path())
            .env("HOME", home.path())
            .env("XDG_CACHE_HOME", home.path().join(".cache"))
            .assert()
            .success();
    };
    run(&["setup", "zellij", "--wasm", wasm_path.to_str().unwrap(), "--inject", "--yes"]);
    let layout_path = config_dir.path().join("layouts/default.kdl");
    let current = fs::read_to_string(&layout_path).unwrap();
    let legacy = current.replace("    tab focus=true {", "    tab name=\"shell\" focus=true {");
    assert_ne!(current, legacy, "fixture must actually differ (tab line drifted?)");
    fs::write(&layout_path, &legacy).unwrap();

    run(&["setup", "zellij", "--uninstall", "--yes"]);
    assert!(!layout_path.exists(), "a layout authored whole by v0.1.3 setup must still be deleted on uninstall");
}

#[test]
fn setup_zellij_yes_preseeds_when_wasm_already_installed() {
    // The doctor's grant remedy says to re-run setup: with the wasm already at
    // the stable path, `setup zellij -y` (no wasm source) must be able to
    // pre-authorize — the grant is keyed by the destination path, which
    // exists. This used to dead-end in RefuseNoWasm/LayoutOnlyInstall.
    let (config_dir, wasm_dir) = isolated_zellij_install_env();
    let wasm_path = wasm_dir.path().join("zj_radar.wasm");
    let home = TempDir::new().unwrap();
    let run = |args: &[&str]| {
        Command::cargo_bin("zj-radar")
            .unwrap()
            .args(args)
            .env("ZELLIJ_CONFIG_DIR", config_dir.path())
            .env("HOME", home.path())
            .env("XDG_CACHE_HOME", home.path().join(".cache"))
            .assert()
            .success();
    };
    run(&["setup", "zellij", "--wasm", wasm_path.to_str().unwrap(), "--inject", "--yes"]);
    fs::remove_file(permissions_path(home.path())).unwrap(); // grant lost (e.g. answered n once)

    run(&["setup", "zellij", "--yes"]); // the doctor's advertised recovery
    assert!(
        permissions_path(home.path()).exists(),
        "wasm-less re-run must restore the grant when the wasm is already installed"
    );
}

#[test]
fn setup_zellij_dry_run_never_contradicts_itself_about_the_grant() {
    // Unchanged arm + --dry-run: "would pre-authorize" and "permissions not
    // pre-authorized — the rail will look BLANK" must not both print.
    let (config_dir, wasm_dir) = isolated_zellij_install_env();
    let wasm_path = wasm_dir.path().join("zj_radar.wasm");
    let home = TempDir::new().unwrap();
    let run = |extra: &[&str]| {
        let mut args = vec!["setup", "zellij", "--wasm", wasm_path.to_str().unwrap(), "--yes"];
        args.extend_from_slice(extra);
        Command::cargo_bin("zj-radar")
            .unwrap()
            .args(&args)
            .env("ZELLIJ_CONFIG_DIR", config_dir.path())
            .env("HOME", home.path())
            .env("XDG_CACHE_HOME", home.path().join(".cache"))
            .assert()
            .success()
            .get_output()
            .clone()
    };
    run(&[]); // real install -> config now up to date
    fs::remove_file(permissions_path(home.path())).unwrap(); // grant gone again
    let output = run(&["--dry-run"]); // Unchanged arm under dry-run
    let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
    assert!(stdout.contains("would pre-authorize"), "dry-run must announce the pre-seed; stdout:\n{stdout}");
    assert!(
        !stdout.contains("permissions not pre-authorized"),
        "the BLANK-rail warning contradicts the would-pre-authorize line; stdout:\n{stdout}"
    );
}

// ── opencode: the vendored bridge plugins under $XDG_CONFIG_HOME/opencode ────
//
// `opencode_installed()` accepts a populated config dir, so an empty
// `<xdg>/opencode/` stands in for the binary. The marker family
// (`ZJ_RADAR_OPENCODE_PLUGIN=<v>`) is the header line the CLI keys
// idempotency / --uninstall / --check on. Two bridges install together: the
// 1.x server plugin FILE `plugins/zj-radar.js` and the 2.x TUI plugin
// DIRECTORY `plugins/zj-radar/` (opencode 2.x's TUI discovers directories
// only; 1.x ignores them).

const OPENCODE_MARKER: &str = "ZJ_RADAR_OPENCODE_PLUGIN=v1";
const OPENCODE_TUI_MARKER: &str = "ZJ_RADAR_OPENCODE_PLUGIN=v2";

fn isolated_opencode_xdg() -> (TempDir, std::path::PathBuf) {
    let xdg = TempDir::new().unwrap();
    fs::create_dir_all(xdg.path().join("opencode")).unwrap();
    let plugin = xdg.path().join("opencode/plugins/zj-radar.js");
    (xdg, plugin)
}

fn opencode_tui_plugin(xdg: &TempDir) -> std::path::PathBuf {
    xdg.path().join("opencode/plugins/zj-radar/tui.js")
}

fn opencode_cmd(xdg: &TempDir, args: &[&str]) -> assert_cmd::assert::Assert {
    // Scrub PATH like `setup_claude_skips_when_binary_missing` does: a real
    // `opencode` (or `zj-radar`) on the host PATH would flip check_opencode's
    // binary items from Missing to Ok, which these tests assume won't happen.
    let empty_path = TempDir::new().unwrap();
    Command::cargo_bin("zj-radar")
        .unwrap()
        .args(["setup", "opencode"])
        .args(args)
        .env("XDG_CONFIG_HOME", xdg.path())
        .env("HOME", xdg.path())
        .env("PATH", empty_path.path())
        .assert()
}

#[test]
fn setup_opencode_installs_both_marked_bridges_and_is_idempotent() {
    let (xdg, plugin) = isolated_opencode_xdg();
    let tui = opencode_tui_plugin(&xdg);
    let bak = plugin.with_file_name("zj-radar.js.zj-radar.bak");

    opencode_cmd(&xdg, &["--yes"]).success();
    let first = fs::read_to_string(&plugin).unwrap();
    assert!(first.contains(OPENCODE_MARKER), "install must write the marked 1.x bridge: {first:?}");
    let first_tui = fs::read_to_string(&tui).unwrap();
    assert!(first_tui.contains(OPENCODE_TUI_MARKER), "install must write the marked 2.x TUI bridge: {first_tui:?}");
    assert!(!bak.exists(), "a fresh install has nothing to back up");

    let out = opencode_cmd(&xdg, &["--yes"]).success().get_output().clone();
    assert_eq!(fs::read_to_string(&plugin).unwrap(), first, "second run must be a no-op");
    assert_eq!(fs::read_to_string(&tui).unwrap(), first_tui, "second run must be a no-op");
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("already up to date"), "stdout:\n{stdout}");
    assert!(!stdout.contains("restart opencode"), "nothing was written, so no restart hint:\n{stdout}");
}

#[test]
fn setup_opencode_upgrades_a_pre_2x_install_by_adding_the_tui_bridge() {
    // A machine that ran an older release has only the 1.x file (byte-identical
    // to today's embed here): re-running setup must add the 2.x directory and
    // leave the up-to-date file alone (no rewrite, no .bak).
    let (xdg, plugin) = isolated_opencode_xdg();
    let tui = opencode_tui_plugin(&xdg);
    opencode_cmd(&xdg, &["--yes"]).success();
    fs::remove_file(&tui).unwrap();
    fs::remove_dir(tui.parent().unwrap()).unwrap();

    let out = opencode_cmd(&xdg, &["--yes"]).success().get_output().clone();
    assert!(fs::read_to_string(&tui).unwrap().contains(OPENCODE_TUI_MARKER));
    assert!(!plugin.with_file_name("zj-radar.js.zj-radar.bak").exists(), "the current 1.x file was not rewritten");
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("opencode 2.x"), "the install line names the bridge it added:\n{stdout}");
    assert!(stdout.contains("restart opencode"), "stdout:\n{stdout}");
}

#[test]
fn setup_opencode_refuses_a_foreign_plugin_unless_forced() {
    let (xdg, plugin) = isolated_opencode_xdg();
    fs::create_dir_all(plugin.parent().unwrap()).unwrap();
    fs::write(&plugin, "export const Other = async () => ({});\n").unwrap();

    opencode_cmd(&xdg, &["--yes"]).failure();
    assert!(!fs::read_to_string(&plugin).unwrap().contains(OPENCODE_MARKER), "refused: file untouched");
    assert!(!opencode_tui_plugin(&xdg).exists(), "a refusal is all-or-nothing: the 2.x bridge is not written either");

    opencode_cmd(&xdg, &["--yes", "--force"]).success();
    assert!(fs::read_to_string(&plugin).unwrap().contains(OPENCODE_MARKER));
    let bak = plugin.with_file_name("zj-radar.js.zj-radar.bak");
    assert!(bak.exists(), "--force over a foreign file keeps a restore point");
    assert!(opencode_tui_plugin(&xdg).exists());

    // The dry run already names the backup it would leave.
    let out = opencode_cmd(&xdg, &["--uninstall", "--dry-run"]).success().get_output().clone();
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains(&format!("would leave {}", bak.display())), "stdout:\n{stdout}");

    // Uninstall removes our bridges, but that restore point is the user's only
    // copy of their plugin — it must survive, and be mentioned with its
    // restore command.
    let out = opencode_cmd(&xdg, &["--uninstall", "--yes"]).success().get_output().clone();
    assert!(!plugin.exists());
    assert_eq!(fs::read_to_string(&bak).unwrap(), "export const Other = async () => ({});\n");
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains(&format!("left {}", bak.display())), "stdout:\n{stdout}");
    assert!(
        stdout.contains(&format!("`mv {} {}` to restore it", bak.display(), plugin.display())),
        "stdout:\n{stdout}"
    );
}

#[test]
fn setup_opencode_refuses_a_foreign_tui_plugin_unless_forced() {
    // Someone else's 2.x plugin directory named `zj-radar` is refused the same
    // way a foreign 1.x file is — and the refusal names the offending path.
    let (xdg, plugin) = isolated_opencode_xdg();
    let tui = opencode_tui_plugin(&xdg);
    fs::create_dir_all(tui.parent().unwrap()).unwrap();
    fs::write(&tui, "export default { id: \"other\", setup() {} };\n").unwrap();

    let out = opencode_cmd(&xdg, &["--yes"]).failure().get_output().clone();
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("zj-radar/tui.js"), "stderr:\n{stderr}");
    assert!(!plugin.exists(), "a refusal is all-or-nothing: the 1.x bridge is not written either");

    opencode_cmd(&xdg, &["--yes", "--force"]).success();
    assert!(fs::read_to_string(&tui).unwrap().contains(OPENCODE_TUI_MARKER));
    assert!(tui.with_file_name("tui.js.zj-radar.bak").exists(), "--force over a foreign file keeps a restore point");
}

#[test]
fn setup_opencode_uninstall_removes_both_bridges_their_backups_and_the_dir() {
    let (xdg, plugin) = isolated_opencode_xdg();
    let tui = opencode_tui_plugin(&xdg);
    fs::create_dir_all(plugin.parent().unwrap()).unwrap();
    fs::write(&plugin, format!("// {OPENCODE_MARKER}\n// stale ours\n")).unwrap();
    opencode_cmd(&xdg, &["--yes"]).success(); // stale-ours rewrite leaves a .bak
    let bak = plugin.with_file_name("zj-radar.js.zj-radar.bak");
    assert!(bak.exists(), "precondition: the rewrite backed up the stale bridge");
    assert!(tui.exists());

    opencode_cmd(&xdg, &["--uninstall", "--yes"]).success();
    assert!(!plugin.exists(), "uninstall removes the 1.x bridge");
    assert!(!bak.exists(), "uninstall removes its backup too — a clean uninstall leaves nothing of ours");
    assert!(!tui.exists(), "uninstall removes the 2.x bridge");
    assert!(!tui.parent().unwrap().exists(), "and its now-empty plugin directory");
    assert!(plugin.parent().unwrap().exists(), "opencode's own plugins dir is not ours to remove");
}

#[test]
fn setup_opencode_uninstall_leaves_a_shared_plugin_dir_with_foreign_files() {
    let (xdg, _plugin) = isolated_opencode_xdg();
    let tui = opencode_tui_plugin(&xdg);
    opencode_cmd(&xdg, &["--yes"]).success();
    let theirs = tui.with_file_name("theme.json");
    fs::write(&theirs, "{}").unwrap();

    opencode_cmd(&xdg, &["--uninstall", "--yes"]).success();
    assert!(!tui.exists());
    assert!(theirs.exists(), "a file we didn't write is left alone");
    assert!(tui.parent().unwrap().exists(), "so the directory holding it stays too");
}

#[test]
fn setup_opencode_uninstall_without_consent_leaves_the_bridge() {
    let (xdg, plugin) = isolated_opencode_xdg();
    opencode_cmd(&xdg, &["--yes"]).success();

    // Non-tty, no -y: same skip as every other setup write/remove — and a
    // named target left undone fails, so a script can't read it as success.
    let out = opencode_cmd(&xdg, &["--uninstall"]).failure().get_output().clone();
    assert!(plugin.exists(), "declined uninstall must not delete");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("opencode: skipped (no tty to confirm — re-run with -y)"), "stderr:\n{stderr}");
}

#[test]
fn setup_opencode_dry_run_writes_nothing() {
    let (xdg, plugin) = isolated_opencode_xdg();
    let out = opencode_cmd(&xdg, &["--dry-run"]).success().get_output().clone();
    assert!(!plugin.exists());
    assert!(!plugin.parent().unwrap().exists(), "dry-run must not create the plugins dir either");
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains(OPENCODE_MARKER), "dry-run prints the 1.x bridge:\n{stdout}");
    assert!(stdout.contains(OPENCODE_TUI_MARKER), "dry-run prints the 2.x bridge:\n{stdout}");
}

#[test]
fn setup_opencode_check_reports_the_bridge_state() {
    // No `zj-radar` on the test PATH keeps the doctor non-zero throughout (the
    // `opencode` binary item drops to a warn once our bridge is installed —
    // setup accepts a PATH-less opencode); the plugin items are what flip.
    let (xdg, _plugin) = isolated_opencode_xdg();
    let out = opencode_cmd(&xdg, &["--check"]).failure().get_output().clone();
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("missing plugin (opencode 1.x):"), "stdout:\n{stdout}");
    assert!(stdout.contains("missing plugin (opencode 2.x):"), "stdout:\n{stdout}");
    assert!(stdout.contains("`zj-radar setup opencode`"), "the remedy must be named:\n{stdout}");

    opencode_cmd(&xdg, &["--yes"]).success();
    let out = opencode_cmd(&xdg, &["--check"]).failure().get_output().clone();
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("ok plugin (opencode 1.x): zj-radar bridge plugin installed"), "stdout:\n{stdout}");
    assert!(stdout.contains("ok plugin (opencode 2.x): zj-radar bridge plugin installed"), "stdout:\n{stdout}");
}

// ── pi: the vendored bridge extension under $PI_CODING_AGENT_DIR/extensions ──
//
// `pi_installed()` accepts an existing agent dir, so an empty
// `<home>/.pi/agent/` stands in for the binary.

const PI_MARKER: &str = "ZJ_RADAR_PI_EXTENSION=v1";

fn isolated_pi_home() -> (TempDir, std::path::PathBuf) {
    let home = TempDir::new().unwrap();
    fs::create_dir_all(home.path().join(".pi/agent")).unwrap();
    let ext = home.path().join(".pi/agent/extensions/zj-radar.js");
    (home, ext)
}

fn pi_cmd(home: &TempDir, args: &[&str]) -> assert_cmd::assert::Assert {
    let empty_path = TempDir::new().unwrap();
    Command::cargo_bin("zj-radar")
        .unwrap()
        .args(["setup", "pi"])
        .args(args)
        .env("HOME", home.path())
        .env_remove("PI_CODING_AGENT_DIR")
        .env("PATH", empty_path.path())
        .assert()
}

#[test]
fn setup_pi_installs_the_marked_extension_and_is_idempotent() {
    let (home, ext) = isolated_pi_home();
    pi_cmd(&home, &["--yes"]).success();
    let first = fs::read_to_string(&ext).unwrap();
    assert!(first.lines().next().unwrap().contains(PI_MARKER), "{first:?}");

    let out = pi_cmd(&home, &["--yes"]).success().get_output().clone();
    assert_eq!(fs::read_to_string(&ext).unwrap(), first, "second run must be a no-op");
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("already up to date"), "stdout:\n{stdout}");
    assert!(!stdout.contains("restart pi"), "nothing written, so no restart hint:\n{stdout}");
}

#[test]
fn setup_pi_honors_pi_coding_agent_dir_with_tilde() {
    let (home, default_ext) = isolated_pi_home();
    let empty_path = TempDir::new().unwrap();
    Command::cargo_bin("zj-radar")
        .unwrap()
        .args(["setup", "pi", "--yes"])
        .env("HOME", home.path())
        .env("PI_CODING_AGENT_DIR", "~/custom-pi")
        .env("PATH", empty_path.path())
        .assert()
        .success();
    assert!(home.path().join("custom-pi/extensions/zj-radar.js").exists());
    assert!(!default_ext.exists(), "the override replaces the default dir");
}

#[test]
fn setup_pi_honors_an_explicit_override_before_its_dir_exists() {
    // No ~/.pi/agent, no `pi` on PATH, and the override points at a directory
    // that doesn't exist yet — the explicit env var itself is the "pi is
    // present" signal, so this must still install rather than skip.
    let home = TempDir::new().unwrap();
    let empty_path = TempDir::new().unwrap();
    let fresh = home.path().join("fresh-pi");
    Command::cargo_bin("zj-radar")
        .unwrap()
        .args(["setup", "pi", "--yes"])
        .env("HOME", home.path())
        .env("PI_CODING_AGENT_DIR", &fresh)
        .env("PATH", empty_path.path())
        .assert()
        .success();
    assert!(fresh.join("extensions/zj-radar.js").exists());
}

#[test]
fn setup_pi_fails_when_named_and_pi_is_absent() {
    let home = TempDir::new().unwrap(); // no ~/.pi/agent, no pi on PATH
    let out = pi_cmd(&home, &["--yes"]).failure().get_output().clone();
    assert!(String::from_utf8_lossy(&out.stderr).contains("pi: skipped (binary/agent dir not found)"));
    assert!(!home.path().join(".pi").exists());
}

#[test]
fn setup_pi_refuses_a_foreign_file_unless_forced() {
    let (home, ext) = isolated_pi_home();
    fs::create_dir_all(ext.parent().unwrap()).unwrap();
    fs::write(&ext, "export default function (pi) {}\n").unwrap();

    pi_cmd(&home, &["--yes"]).failure();
    assert!(!fs::read_to_string(&ext).unwrap().contains(PI_MARKER), "refused: file untouched");

    pi_cmd(&home, &["--yes", "--force"]).success();
    assert!(fs::read_to_string(&ext).unwrap().contains(PI_MARKER));
    assert!(ext.with_file_name("zj-radar.js.zj-radar.bak").exists(), "--force keeps a restore point");
}

#[test]
fn setup_pi_uninstall_removes_only_ours_and_its_backup() {
    let (home, ext) = isolated_pi_home();
    fs::create_dir_all(ext.parent().unwrap()).unwrap();
    fs::write(&ext, format!("// {PI_MARKER}\n// stale ours\n")).unwrap();
    pi_cmd(&home, &["--yes"]).success(); // stale-ours rewrite leaves a .bak
    let bak = ext.with_file_name("zj-radar.js.zj-radar.bak");
    assert!(bak.exists());

    pi_cmd(&home, &["--uninstall", "--yes"]).success();
    assert!(!ext.exists());
    assert!(!bak.exists());
    assert!(ext.parent().unwrap().exists(), "pi's own extensions dir is not ours to remove");

    fs::write(&ext, "export default function (pi) {}\n").unwrap();
    pi_cmd(&home, &["--uninstall", "--yes"]).success();
    assert!(ext.exists(), "a foreign file is never removed");
}

#[test]
fn setup_pi_uninstall_keeps_the_backup_of_a_forced_over_foreign_file() {
    // After `--force` over someone else's extension, the .bak is the user's
    // only copy of it — uninstall removes our bridge but must leave that.
    let (home, ext) = isolated_pi_home();
    fs::create_dir_all(ext.parent().unwrap()).unwrap();
    let theirs = "export default function (pi) {}\n";
    fs::write(&ext, theirs).unwrap();
    pi_cmd(&home, &["--yes", "--force"]).success();
    let bak = ext.with_file_name("zj-radar.js.zj-radar.bak");

    // The dry run names the backup it would leave, and how to restore it.
    let out = pi_cmd(&home, &["--uninstall", "--dry-run"]).success().get_output().clone();
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains(&format!("would leave {}", bak.display())), "stdout:\n{stdout}");
    assert!(ext.exists(), "dry-run removes nothing");

    let out = pi_cmd(&home, &["--uninstall", "--yes"]).success().get_output().clone();
    assert!(!ext.exists(), "our bridge is removed");
    assert_eq!(fs::read_to_string(&bak).unwrap(), theirs, "the foreign backup survives");
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains(&format!("left {}", bak.display())), "the kept backup is mentioned:\n{stdout}");
    let restore = format!("`mv {} {}` to restore it", bak.display(), ext.display());
    assert!(stdout.contains(&restore), "the restore command is spelled out:\n{stdout}");
}

#[test]
fn setup_pi_uninstall_dry_run_names_our_backup_it_would_remove() {
    let (home, ext) = isolated_pi_home();
    fs::create_dir_all(ext.parent().unwrap()).unwrap();
    fs::write(&ext, format!("// {PI_MARKER}\n// stale ours\n")).unwrap();
    pi_cmd(&home, &["--yes"]).success(); // stale-ours rewrite leaves our .bak
    let bak = ext.with_file_name("zj-radar.js.zj-radar.bak");

    let out = pi_cmd(&home, &["--uninstall", "--dry-run"]).success().get_output().clone();
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains(&format!("would remove {} (dry-run)", bak.display())), "stdout:\n{stdout}");
    assert!(bak.exists(), "dry-run removes nothing");
}

#[test]
fn setup_pi_rewrite_after_force_never_clobbers_the_foreign_backup() {
    // `--force` over the user's own zj-radar.js leaves THEIR file as the .bak.
    // A later rewrite of our (now stale) bridge — e.g. via `zj-radar update` —
    // must not copy our file over it, or `--uninstall` would read the .bak as
    // ours and delete the user's only copy.
    let (home, ext) = isolated_pi_home();
    fs::create_dir_all(ext.parent().unwrap()).unwrap();
    let theirs = "// my own extension\n";
    fs::write(&ext, theirs).unwrap();
    pi_cmd(&home, &["--yes", "--force"]).success();
    let bak = ext.with_file_name("zj-radar.js.zj-radar.bak");
    assert_eq!(fs::read_to_string(&bak).unwrap(), theirs);

    let mut stale = fs::read_to_string(&ext).unwrap();
    stale.push_str("// stale\n");
    fs::write(&ext, stale).unwrap();
    pi_cmd(&home, &["--yes"]).success();
    assert!(!fs::read_to_string(&ext).unwrap().contains("// stale"), "the stale bridge was rewritten");
    assert_eq!(fs::read_to_string(&bak).unwrap(), theirs, "the rewrite must not clobber the foreign backup");

    pi_cmd(&home, &["--uninstall", "--yes"]).success();
    assert_eq!(fs::read_to_string(&bak).unwrap(), theirs, "uninstall keeps the user's only copy");
}

#[test]
fn setup_opencode_rewrite_after_force_never_clobbers_the_foreign_backup() {
    let (xdg, plugin) = isolated_opencode_xdg();
    fs::create_dir_all(plugin.parent().unwrap()).unwrap();
    let theirs = "export const Mine = async () => ({});\n";
    fs::write(&plugin, theirs).unwrap();
    opencode_cmd(&xdg, &["--yes", "--force"]).success();
    let bak = plugin.with_file_name("zj-radar.js.zj-radar.bak");

    let mut stale = fs::read_to_string(&plugin).unwrap();
    stale.push_str("// stale\n");
    fs::write(&plugin, stale).unwrap();
    opencode_cmd(&xdg, &["--yes"]).success();
    assert_eq!(fs::read_to_string(&bak).unwrap(), theirs, "the rewrite must not clobber the foreign backup");

    opencode_cmd(&xdg, &["--uninstall", "--yes"]).success();
    assert_eq!(fs::read_to_string(&bak).unwrap(), theirs, "uninstall keeps the user's only copy");
}

#[test]
fn setup_pi_check_reports_missing_then_ok() {
    let (home, _ext) = isolated_pi_home();
    let out = pi_cmd(&home, &["--check"]).failure().get_output().clone();
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("pi:"), "{stdout}");
    assert!(stdout.contains("bridge extension not installed"), "{stdout}");
    pi_cmd(&home, &["--yes"]).success();
    let out = pi_cmd(&home, &["--check"]).get_output().clone();
    assert!(String::from_utf8_lossy(&out.stdout).contains("zj-radar bridge extension installed"));
}

// ── re-running setup zellij with a new wasm refreshes the installed file ────
//
// The alias in config.kdl is already managed on every machine that ran setup
// once, so the second run lands in the "config already up to date" arm. That
// arm must still install a NEW wasm — `zj-radar update` relies on exactly this
// re-run to move the sidebar, and until it did, "re-run setup zellij
// --download" upgraded nothing.

fn setup_zellij_wasm(config_dir: &TempDir, wasm: &std::path::Path) -> assert_cmd::assert::Assert {
    Command::cargo_bin("zj-radar")
        .unwrap()
        .args(["setup", "zellij", "--wasm"])
        .arg(wasm)
        .arg("--yes")
        .env("ZELLIJ_CONFIG_DIR", config_dir.path())
        // Consented installs pre-seed permissions.kdl: keep it out of the
        // real user cache.
        .env("HOME", config_dir.path().join("home"))
        .env("XDG_CACHE_HOME", config_dir.path().join("home/.cache"))
        .assert()
}

#[test]
fn setup_zellij_rerun_with_a_different_wasm_replaces_the_installed_one() {
    let config_dir = TempDir::new().unwrap();
    let src = TempDir::new().unwrap();
    let a = src.path().join("a.wasm");
    let b = src.path().join("b.wasm");
    fs::write(&a, b"\0asm-A").unwrap();
    fs::write(&b, b"\0asm-B").unwrap();
    let dest = config_dir.path().join("plugins").join("zj_radar.wasm");

    setup_zellij_wasm(&config_dir, &a).success();
    assert_eq!(fs::read(&dest).unwrap(), b"\0asm-A");

    let out = setup_zellij_wasm(&config_dir, &b).success().get_output().clone();
    assert_eq!(fs::read(&dest).unwrap(), b"\0asm-B", "second run must install the new wasm");
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("wasm updated"), "should say the wasm was refreshed: {stdout}");
}

#[test]
fn setup_zellij_rerun_with_the_same_wasm_does_not_rewrite() {
    let config_dir = TempDir::new().unwrap();
    let src = TempDir::new().unwrap();
    let a = src.path().join("a.wasm");
    fs::write(&a, b"\0asm-A").unwrap();
    let dest = config_dir.path().join("plugins").join("zj_radar.wasm");

    setup_zellij_wasm(&config_dir, &a).success();
    let before = fs::metadata(&dest).unwrap().modified().unwrap();
    let out = setup_zellij_wasm(&config_dir, &a).success().get_output().clone();
    assert_eq!(fs::metadata(&dest).unwrap().modified().unwrap(), before, "identical bytes must not rewrite");
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(!stdout.contains("wasm updated"), "{stdout}");
}

#[test]
fn setup_zellij_refreshes_the_wasm_behind_a_hand_owned_alias() {
    // #96: a hand-owned `radar` alias at the stable wasm path is a supported
    // setup (docs/install.md "Manual setup"). `update` re-runs this install,
    // which used to refuse it as a conflict and never refresh the wasm.
    let config_dir = TempDir::new().unwrap();
    let src = TempDir::new().unwrap();
    let b = src.path().join("b.wasm");
    fs::write(&b, b"\0asm-B").unwrap();
    let dest = config_dir.path().join("plugins").join("zj_radar.wasm");
    fs::create_dir_all(dest.parent().unwrap()).unwrap();
    fs::write(&dest, b"\0asm-A").unwrap();
    let config = config_dir.path().join("config.kdl");
    let text = format!(
        "plugins {{\n    radar location=\"file:{}\" {{\n        naming \"managed\"\n        custom \"mine\"\n    }}\n}}\n",
        dest.display()
    );
    fs::write(&config, &text).unwrap();

    let out = setup_zellij_wasm(&config_dir, &b).success().get_output().clone();
    assert_eq!(fs::read(&dest).unwrap(), b"\0asm-B", "the wasm must be refreshed");
    assert_eq!(fs::read_to_string(&config).unwrap(), text, "the user's alias is left as it is");
    assert!(!config_dir.path().join("config.kdl.zj-radar.bak").exists(), "no config write, so no backup");
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("wasm updated"), "{stdout}");
}

#[test]
fn setup_zellij_hand_owned_alias_elsewhere_still_conflicts() {
    let config_dir = TempDir::new().unwrap();
    let src = TempDir::new().unwrap();
    let b = src.path().join("b.wasm");
    fs::write(&b, b"\0asm-B").unwrap();
    let config = config_dir.path().join("config.kdl");
    let text = "plugins {\n    radar location=\"file:/opt/other/zj_radar.wasm\"\n}\n";
    fs::write(&config, text).unwrap();

    let out = setup_zellij_wasm(&config_dir, &b).failure().get_output().clone();
    assert_eq!(fs::read_to_string(&config).unwrap(), text);
    assert!(!config_dir.path().join("plugins").join("zj_radar.wasm").exists(), "nothing installed");
    assert!(String::from_utf8_lossy(&out.stderr).contains("unmanaged `radar` plugin alias"));
}

#[cfg(unix)]
#[test]
fn setup_zellij_rerun_never_writes_through_a_symlinked_wasm() {
    // home-manager installs the wasm as a symlink into /nix/store. Writing
    // through (or renaming over) it would either fail or replace the link with
    // a file the next `home-manager switch` reverts — same guard as config.kdl.
    let config_dir = TempDir::new().unwrap();
    let src = TempDir::new().unwrap();
    let a = src.path().join("a.wasm");
    let b = src.path().join("b.wasm");
    fs::write(&a, b"\0asm-A").unwrap();
    fs::write(&b, b"\0asm-B").unwrap();
    setup_zellij_wasm(&config_dir, &a).success();

    // Swap the installed file for a symlink to a "store" copy.
    let dest = config_dir.path().join("plugins").join("zj_radar.wasm");
    let store = src.path().join("store.wasm");
    fs::write(&store, b"\0asm-STORE").unwrap();
    fs::remove_file(&dest).unwrap();
    std::os::unix::fs::symlink(&store, &dest).unwrap();

    let out = setup_zellij_wasm(&config_dir, &b).success().get_output().clone();
    assert!(fs::symlink_metadata(&dest).unwrap().file_type().is_symlink(), "symlink must survive");
    assert_eq!(fs::read(&store).unwrap(), b"\0asm-STORE", "store target must be untouched");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("Nix"), "should explain why the wasm was skipped: {stderr}");
}

#[cfg(unix)]
#[test]
fn setup_zellij_refreshes_the_wasm_beside_a_symlinked_config() {
    // home-manager owns config.kdl (a symlink), but the wasm at the stable
    // path is a plain file (curl-installed): the managed config must not stop
    // the wasm refresh, or `update` reads "stale" forever and promises a
    // restart that loads nothing new.
    let config_dir = TempDir::new().unwrap();
    let src = TempDir::new().unwrap();
    let managed = src.path().join("hm-config.kdl");
    fs::write(&managed, "// generated by home-manager\n").unwrap();
    std::os::unix::fs::symlink(&managed, config_dir.path().join("config.kdl")).unwrap();
    let dest = config_dir.path().join("plugins").join("zj_radar.wasm");
    fs::create_dir_all(dest.parent().unwrap()).unwrap();
    fs::write(&dest, b"\0asm-OLD").unwrap();
    let b = src.path().join("b.wasm");
    fs::write(&b, b"\0asm-B").unwrap();

    let out = setup_zellij_wasm(&config_dir, &b).success().get_output().clone();
    assert_eq!(fs::read(&dest).unwrap(), b"\0asm-B", "the wasm is not the managed file");
    assert_eq!(fs::read_to_string(&managed).unwrap(), "// generated by home-manager\n", "config untouched");
    assert!(String::from_utf8_lossy(&out.stdout).contains("wasm updated"));

    // A symlinked wasm beside the symlinked config stays Nix's to move.
    let store = src.path().join("store.wasm");
    fs::write(&store, b"\0asm-STORE").unwrap();
    fs::remove_file(&dest).unwrap();
    std::os::unix::fs::symlink(&store, &dest).unwrap();
    let out = setup_zellij_wasm(&config_dir, &b).success().get_output().clone();
    assert_eq!(fs::read(&store).unwrap(), b"\0asm-STORE");
    assert!(fs::symlink_metadata(&dest).unwrap().file_type().is_symlink());
    assert!(String::from_utf8_lossy(&out.stderr).contains("wasm at"), "should name the skipped wasm");
}

#[cfg(unix)]
#[test]
fn setup_zellij_yes_preseeds_the_grant_beside_a_symlinked_config() {
    // #82: on home-manager, `--check` sends users to `setup zellij -y` for the
    // grant, but the managed-config arm used to return before the preseed.
    // permissions.kdl is Zellij's cache, not the managed file, so seed it.
    let config_dir = TempDir::new().unwrap();
    let src = TempDir::new().unwrap();
    let managed = src.path().join("hm-config.kdl");
    fs::write(&managed, "// generated by home-manager\n").unwrap();
    std::os::unix::fs::symlink(&managed, config_dir.path().join("config.kdl")).unwrap();
    // The home-manager snippet links the wasm to the stable path.
    let store = src.path().join("store.wasm");
    fs::write(&store, b"\0asm-STORE").unwrap();
    let dest = config_dir.path().join("plugins").join("zj_radar.wasm");
    fs::create_dir_all(dest.parent().unwrap()).unwrap();
    std::os::unix::fs::symlink(&store, &dest).unwrap();
    let home = TempDir::new().unwrap();

    let out = Command::cargo_bin("zj-radar")
        .unwrap()
        .args(["setup", "zellij", "--yes"])
        .env("ZELLIJ_CONFIG_DIR", config_dir.path())
        .env("HOME", home.path())
        .env("XDG_CACHE_HOME", home.path().join(".cache"))
        .assert()
        .success()
        .get_output()
        .clone();
    assert!(String::from_utf8_lossy(&out.stderr).contains("managed by Nix / home-manager"));
    assert_eq!(fs::read_to_string(&managed).unwrap(), "// generated by home-manager\n", "config untouched");
    let perms = fs::read_to_string(permissions_path(home.path())).expect("-y must write permissions.kdl");
    assert!(perms.contains(&dest.display().to_string()), "grant keyed by the stable path:\n{perms}");
    assert!(fs::symlink_metadata(&dest).unwrap().file_type().is_symlink(), "managed wasm untouched");
}

// ── omp: the vendored bridge extension under <omp agent dir>/extensions ──
//
// `omp_installed()` accepts an existing agent dir, so an empty
// `<home>/.omp/agent/` stands in for the binary.

const OMP_MARKER: &str = "ZJ_RADAR_OMP_EXTENSION=v1";

fn isolated_omp_home() -> (TempDir, std::path::PathBuf) {
    let home = TempDir::new().unwrap();
    fs::create_dir_all(home.path().join(".omp/agent")).unwrap();
    let ext = home.path().join(".omp/agent/extensions/zj-radar-omp.js");
    (home, ext)
}

fn omp_command(home: &TempDir, args: &[&str]) -> Command {
    let empty_path = TempDir::new().unwrap();
    let mut cmd = Command::cargo_bin("zj-radar").unwrap();
    cmd.args(["setup", "omp"])
        .args(args)
        .env("HOME", home.path())
        .env_remove("PI_CODING_AGENT_DIR")
        .env_remove("PI_CONFIG_DIR")
        .env_remove("OMP_PROFILE")
        .env_remove("PI_PROFILE")
        .env("PATH", empty_path.path());
    cmd
}

fn omp_cmd(home: &TempDir, args: &[&str]) -> assert_cmd::assert::Assert {
    omp_command(home, args).assert()
}

#[test]
fn setup_omp_installs_the_marked_extension_and_is_idempotent() {
    let (home, ext) = isolated_omp_home();
    let out = omp_cmd(&home, &["--yes"]).success().get_output().clone();
    let first = fs::read_to_string(&ext).unwrap();
    assert!(first.lines().next().unwrap().contains(OMP_MARKER), "{first:?}");
    assert!(String::from_utf8_lossy(&out.stdout).contains("omp: restart omp for the bridge to take effect."));

    let out = omp_cmd(&home, &["--yes"]).success().get_output().clone();
    assert_eq!(fs::read_to_string(&ext).unwrap(), first, "second run must be a no-op");
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("already up to date"), "stdout:\n{stdout}");
    assert!(!stdout.contains("restart omp"), "nothing written, so no restart hint:\n{stdout}");
}

#[test]
fn setup_omp_follows_the_active_profile() {
    let (home, default_ext) = isolated_omp_home();
    fs::create_dir_all(home.path().join(".omp/profiles/work/agent")).unwrap();
    omp_command(&home, &["--yes"]).env("OMP_PROFILE", "work").assert().success();
    assert!(home.path().join(".omp/profiles/work/agent/extensions/zj-radar-omp.js").exists());
    assert!(!default_ext.exists(), "a named profile has its own extensions dir");
}

#[test]
fn setup_omp_and_pi_coexist_in_a_shared_agent_dir() {
    // omp honors $PI_CODING_AGENT_DIR too: one dir, two bridges, no clobber.
    let home = TempDir::new().unwrap();
    let shared = home.path().join("shared-agent");
    fs::create_dir_all(&shared).unwrap();
    omp_command(&home, &["--yes"]).env("PI_CODING_AGENT_DIR", &shared).assert().success();
    let empty_path = TempDir::new().unwrap();
    Command::cargo_bin("zj-radar")
        .unwrap()
        .args(["setup", "pi", "--yes"])
        .env("HOME", home.path())
        .env("PI_CODING_AGENT_DIR", &shared)
        .env("PATH", empty_path.path())
        .assert()
        .success();
    let omp = fs::read_to_string(shared.join("extensions/zj-radar-omp.js")).unwrap();
    let pi = fs::read_to_string(shared.join("extensions/zj-radar.js")).unwrap();
    assert!(omp.contains(OMP_MARKER) && pi.contains(PI_MARKER));

    omp_command(&home, &["--uninstall", "--yes"]).env("PI_CODING_AGENT_DIR", &shared).assert().success();
    assert!(!shared.join("extensions/zj-radar-omp.js").exists());
    assert!(shared.join("extensions/zj-radar.js").exists(), "omp's uninstall never touches pi's bridge");
}

#[test]
fn setup_omp_fails_when_named_and_omp_is_absent() {
    let home = TempDir::new().unwrap(); // no ~/.omp/agent, no omp on PATH
    let out = omp_cmd(&home, &["--yes"]).failure().get_output().clone();
    assert!(String::from_utf8_lossy(&out.stderr).contains("omp: skipped (binary/agent dir not found)"));
    assert!(!home.path().join(".omp").exists());
}

#[test]
fn setup_omp_refuses_a_foreign_file_and_uninstall_removes_only_ours() {
    let (home, ext) = isolated_omp_home();
    fs::create_dir_all(ext.parent().unwrap()).unwrap();
    fs::write(&ext, "export default function (pi) {}\n").unwrap();
    omp_cmd(&home, &["--yes"]).failure();
    assert!(!fs::read_to_string(&ext).unwrap().contains(OMP_MARKER), "refused: file untouched");
    omp_cmd(&home, &["--uninstall", "--yes"]).success();
    assert!(ext.exists(), "a foreign file is never removed");

    omp_cmd(&home, &["--yes", "--force"]).success();
    assert!(fs::read_to_string(&ext).unwrap().contains(OMP_MARKER));
    omp_cmd(&home, &["--uninstall", "--yes"]).success();
    assert!(!ext.exists());
    assert!(ext.with_file_name("zj-radar-omp.js.zj-radar.bak").exists(), "the foreign backup survives");
}

#[test]
fn bare_check_includes_a_path_less_omp_whose_bridge_is_installed() {
    let (home, _ext) = isolated_omp_home();
    omp_cmd(&home, &["--yes"]).success();
    let empty_path = TempDir::new().unwrap();
    let output = bare_check(&home, empty_path.path().as_os_str());
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("omp:"), "{stdout}");
    assert!(stdout.contains("warn omp binary: not found on PATH"), "{stdout}");
    assert!(stdout.contains("ok extension"), "{stdout}");
}

// ── named vs bare: an unwired NAMED target fails; bare `setup` skips quietly ──

/// A machine with no agents and no Zellij config: every agent env var points
/// into `home` (or is scrubbed) and PATH is empty, so no host install leaks in.
fn agentless_setup(home: &TempDir, args: &[&str]) -> assert_cmd::assert::Assert {
    let empty_path = TempDir::new().unwrap();
    Command::cargo_bin("zj-radar")
        .unwrap()
        .arg("setup")
        .args(args)
        .env("HOME", home.path())
        .env("XDG_CONFIG_HOME", home.path().join(".config"))
        .env("ZELLIJ_CONFIG_DIR", home.path().join("zellij"))
        .env("PATH", empty_path.path())
        .env_remove("CODEX_HOME")
        .env_remove("CLAUDE_CONFIG_DIR")
        .env_remove("PI_CODING_AGENT_DIR")
        .env_remove("PI_CONFIG_DIR")
        .env_remove("OMP_PROFILE")
        .env_remove("PI_PROFILE")
        .write_stdin("")
        .assert()
}

#[test]
fn named_agent_targets_that_find_no_agent_fail_with_the_reason() {
    for (target, reason) in [
        ("codex", "codex: skipped (binary/config not found)"),
        ("opencode", "opencode: skipped (binary/config not found)"),
        ("claude", "claude: skipped (binary not found)"),
        ("pi", "pi: skipped (binary/agent dir not found)"),
        ("omp", "omp: skipped (binary/agent dir not found)"),
        ("agy", "agy: skipped (binary/config not found)"),
        ("antigravity", "agy: skipped (binary/config not found)"),
    ] {
        let home = TempDir::new().unwrap();
        let out = agentless_setup(&home, &[target, "--yes"]).failure().get_output().clone();
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(stderr.contains(reason), "`setup {target}`; stderr:\n{stderr}");
    }
}

#[test]
fn bare_setup_skips_absent_agents_quietly_and_points_at_setup_zellij() {
    let home = TempDir::new().unwrap();
    let out = agentless_setup(&home, &["--yes"]).success().get_output().clone();
    let stdout = String::from_utf8_lossy(&out.stdout);
    for agent in ["codex", "claude", "opencode", "pi", "omp", "agy"] {
        assert!(stdout.contains(&format!("{agent}: skipped")), "bare setup skips {agent}; stdout:\n{stdout}");
    }
    assert!(
        stdout.contains("run `zj-radar setup zellij --download` next"),
        "no radar alias yet → name the sidebar step; stdout:\n{stdout}"
    );
}

#[test]
fn bare_setup_omits_the_zellij_hint_once_the_alias_is_in_config() {
    let home = TempDir::new().unwrap();
    let zellij = home.path().join("zellij");
    fs::create_dir_all(&zellij).unwrap();
    fs::write(zellij.join("config.kdl"), "plugins {\n    radar location=\"file:/x/zj_radar.wasm\"\n}\n").unwrap();
    let out = agentless_setup(&home, &["--yes"]).success().get_output().clone();
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("pi: skipped"), "positive control — the bare sweep ran; stdout:\n{stdout}");
    assert!(!stdout.contains("setup zellij"), "the sidebar is set up; stdout:\n{stdout}");
}

#[test]
fn named_bridge_target_without_tty_or_yes_fails_and_writes_nothing() {
    let (home, ext) = isolated_pi_home();
    let out = pi_cmd(&home, &[]).failure().get_output().clone();
    assert!(!ext.exists(), "nobody confirmed — nothing written");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("pi: skipped (no tty to confirm — re-run with -y)"), "stderr:\n{stderr}");
}

// ── a symlinked bridge is Nix / home-manager's: never replaced or removed ──

/// Plant `link` as a symlink to a real file holding `text` (outside the
/// extensions dir, as a Nix store path would be); returns that target.
#[cfg(unix)]
fn symlink_bridge(home: &TempDir, link: &std::path::Path, text: &str) -> std::path::PathBuf {
    let target = home.path().join("store-bridge.js");
    fs::write(&target, text).unwrap();
    fs::create_dir_all(link.parent().unwrap()).unwrap();
    std::os::unix::fs::symlink(&target, link).unwrap();
    target
}

#[cfg(unix)]
fn is_symlink(path: &std::path::Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|m| m.file_type().is_symlink())
}

#[cfg(unix)]
#[test]
fn setup_pi_leaves_a_symlinked_stale_bridge_alone() {
    let (home, ext) = isolated_pi_home();
    let stale = format!("// {PI_MARKER}\n// an older release\n");
    let target = symlink_bridge(&home, &ext, &stale);

    let out = pi_cmd(&home, &["--yes"]).success().get_output().clone();
    assert!(is_symlink(&ext), "the link must survive (the atomic rename would replace it)");
    assert_eq!(fs::read_to_string(&target).unwrap(), stale, "the managed target is untouched");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("managed by Nix / home-manager"), "stderr:\n{stderr}");

    let out = pi_cmd(&home, &["--uninstall", "--yes"]).success().get_output().clone();
    assert!(is_symlink(&ext), "uninstall leaves a managed link too");
    assert!(String::from_utf8_lossy(&out.stderr).contains("will not remove"));
}

#[cfg(unix)]
#[test]
fn setup_opencode_writes_neither_bridge_when_one_is_a_symlink() {
    let (xdg, plugin) = isolated_opencode_xdg();
    let tui = opencode_tui_plugin(&xdg);
    let stale = format!("// {OPENCODE_MARKER}\n// an older release\n");
    let target = symlink_bridge(&xdg, &plugin, &stale);

    let out = opencode_cmd(&xdg, &["--yes"]).success().get_output().clone();
    assert!(is_symlink(&plugin), "the link must survive");
    assert_eq!(fs::read_to_string(&target).unwrap(), stale);
    assert!(!tui.exists(), "refused as a unit — no half-installed pair");
    assert!(String::from_utf8_lossy(&out.stderr).contains("managed by Nix / home-manager"));
}

// ── Antigravity (`agy`) plugin setup, doctor, and notify stdout contract ────

fn isolated_agy_home() -> (TempDir, std::path::PathBuf, std::path::PathBuf) {
    let home = TempDir::new().unwrap();
    fs::create_dir_all(home.path().join(".gemini/antigravity-cli")).unwrap();
    let dir = home.path().join(".gemini/config/plugins/zj-radar");
    (home, dir.join("plugin.json"), dir.join("hooks.json"))
}

fn agy_cmd(home: &TempDir, target: &str, args: &[&str]) -> assert_cmd::assert::Assert {
    let empty_path = TempDir::new().unwrap();
    Command::cargo_bin("zj-radar")
        .unwrap()
        .arg("setup")
        .arg(target)
        .args(args)
        .env("HOME", home.path())
        .env("PATH", empty_path.path())
        .write_stdin("")
        .assert()
}

#[test]
fn setup_agy_installs_plugin_files_idempotently_and_accepts_antigravity_alias() {
    let (home, manifest, hooks) = isolated_agy_home();

    // --dry-run writes nothing
    agy_cmd(&home, "agy", &["--dry-run", "--yes"]).success();
    assert!(!manifest.exists() && !hooks.exists());

    // Install via `antigravity` alias
    agy_cmd(&home, "antigravity", &["--yes"]).success();
    let m1 = fs::read_to_string(&manifest).unwrap();
    let h1 = fs::read_to_string(&hooks).unwrap();
    assert!(m1.contains("\"zj-radar-agy\""), "{m1}");
    assert!(h1.contains("ZJ_RADAR_AGY_HOOK=v1"), "{h1}");

    // Second run via `agy` is idempotent
    let out = agy_cmd(&home, "agy", &["--yes"]).success().get_output().clone();
    assert!(String::from_utf8_lossy(&out.stdout).contains("already up to date"));
    assert_eq!(fs::read_to_string(&manifest).unwrap(), m1);
    assert_eq!(fs::read_to_string(&hooks).unwrap(), h1);

    // Uninstall removes both files and the emptied plugin dir
    agy_cmd(&home, "agy", &["--uninstall", "--yes"]).success();
    assert!(!manifest.exists() && !hooks.exists());
    assert!(!manifest.parent().unwrap().exists());
}

#[test]
fn setup_agy_refuses_foreign_file_without_force_and_preserves_foreign_backup() {
    let (home, manifest, hooks) = isolated_agy_home();
    fs::create_dir_all(manifest.parent().unwrap()).unwrap();
    fs::write(&manifest, "{\"name\":\"foreign\"}\n").unwrap();

    agy_cmd(&home, "agy", &["--yes"]).failure();
    assert!(!hooks.exists(), "refused as a unit");

    agy_cmd(&home, "agy", &["--yes", "--force"]).success();
    assert!(fs::read_to_string(&manifest).unwrap().contains("\"zj-radar-agy\""));
    assert!(fs::read_to_string(&hooks).unwrap().contains("ZJ_RADAR_AGY_HOOK=v1"));

    agy_cmd(&home, "agy", &["--uninstall", "--yes"]).success();
    assert!(!manifest.exists() && !hooks.exists());
    assert!(manifest.with_file_name("plugin.json.zj-radar.bak").exists(), "foreign backup survives");
}

#[test]
fn setup_agy_check_warns_when_disabled_in_config_json() {
    let (home, _manifest, _hooks) = isolated_agy_home();
    agy_cmd(&home, "agy", &["--yes"]).success();
    fs::write(home.path().join(".gemini/config/config.json"), r#"{"plugins":{"zj-radar":{"enabled":false}}}"#).unwrap();

    let empty_path = TempDir::new().unwrap();
    let out = bare_check(&home, empty_path.path().as_os_str());
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("agy:"), "{stdout}");
    assert!(stdout.contains("warn agy binary: not found on PATH"), "{stdout}");
    assert!(stdout.contains("ok plugin (plugin.json)"), "{stdout}");
    assert!(stdout.contains("ok plugin (hooks.json)"), "{stdout}");
    assert!(stdout.contains("warn plugin enabled:"), "{stdout}");
}

#[test]
fn notify_agy_emits_hook_json_outside_zellij_and_wire_payload_under_dry_run() {
    // Outside Zellij: must still emit valid Antigravity hook JSON on stdout.
    let pre = Command::cargo_bin("zj-radar")
        .unwrap()
        .args(["notify", "agy"])
        .env_remove("ZELLIJ")
        .env_remove("ZELLIJ_PANE_ID")
        .write_stdin(r#"{"hookEventName":"PreToolUse","toolCall":{"name":"read_file","args":{"Path":"/a.rs"}}}"#)
        .assert()
        .success()
        .get_output()
        .clone();
    assert_eq!(String::from_utf8_lossy(&pre.stdout).trim(), r#"{"decision":"allow"}"#);

    let stop = Command::cargo_bin("zj-radar")
        .unwrap()
        .args(["notify", "agy"])
        .env_remove("ZELLIJ")
        .env_remove("ZELLIJ_PANE_ID")
        .write_stdin(r#"{"hookEventName":"Stop","terminationReason":"NO_TOOL_CALL","fullyIdle":true}"#)
        .assert()
        .success()
        .get_output()
        .clone();
    assert_eq!(String::from_utf8_lossy(&stop.stdout).trim(), "{}");

    // Inside Zellij with --dry-run: prints wire payload and enriches Stop from transcriptPath.
    let dir = TempDir::new().unwrap();
    let transcript = dir.path().join("transcript.jsonl");
    fs::write(
        &transcript,
        concat!(
            r#"{"source":"USER_EXPLICIT","content":"review plan"}"#,
            "\n",
            r#"{"source":"MODEL","content":"Done.\n\nShould I deploy?"}"#,
            "\n"
        ),
    )
    .unwrap();
    let stop_payload = serde_json::json!({
        "hookEventName": "Stop",
        "terminationReason": "NO_TOOL_CALL",
        "fullyIdle": true,
        "cwd": dir.path(),
        "transcriptPath": transcript,
    })
    .to_string();

    let dry = Command::cargo_bin("zj-radar")
        .unwrap()
        .args(["notify", "agy", "--dry-run"])
        .env("ZELLIJ", "0")
        .env("ZELLIJ_PANE_ID", "terminal_12")
        .write_stdin(stop_payload)
        .assert()
        .success()
        .get_output()
        .clone();
    let wire: serde_json::Value = serde_json::from_str(&String::from_utf8_lossy(&dry.stdout)).unwrap();
    assert_eq!(wire["source"], "agy");
    assert_eq!(wire["status"], "pending");
    assert_eq!(wire["msg"], "Should I deploy?");
    assert_eq!(wire["pane"]["id"], 12);
}
