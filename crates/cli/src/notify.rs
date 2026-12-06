//! `zj-radar notify <agent>` — the host shell: read the hook payload, derive an
//! update behind the agent-intake seam, resolve repo/branch, broadcast.
//! All agent-specific decisions live in `agents/`; this file is agent-agnostic
//! plumbing plus the genuinely host-bound helpers (env, stdin). Repo/branch
//! resolution is `git.rs`; the last-sent dedup is `dedup.rs`.

use super::agents::{bg_agents_relevant, Agent, AgentUpdate, BgAgents, Intake};
use crate::dedup::{LastSent, SentKey};
use crate::payload::{to_wire, StatusPayload};
use crate::status::Status;
use std::io::Read;
use std::process::Command;

/// Terminal pane id from `$ZELLIJ_PANE_ID` (strip a `terminal_` prefix), or None
/// when not running under Zellij or the id is non-numeric.
fn pane_id_from_env() -> Option<u32> {
    std::env::var_os("ZELLIJ")?; // not under Zellij → no-op
    let raw = std::env::var("ZELLIJ_PANE_ID").ok()?;
    raw.strip_prefix("terminal_").unwrap_or(&raw).parse::<u32>().ok()
}

/// The pane id, with a stderr hint under `--dry-run` when there isn't one.
/// Live hooks stay silent outside Zellij (fire-and-forget must never break
/// the calling hook), but a dry run is explicitly a debugging tool — its
/// least debuggable outcome would be silently printing nothing.
fn pane_id_or_dry_run_hint(dry_run: bool) -> Option<u32> {
    let pane_id = pane_id_from_env();
    if pane_id.is_none() && dry_run {
        eprintln!("zj-radar: not inside Zellij (no ZELLIJ/ZELLIJ_PANE_ID) — nothing would be broadcast");
    }
    pane_id
}

fn read_stdin() -> String {
    use std::io::IsTerminal;
    let stdin = std::io::stdin();
    // Hooks always pipe their payload; a TTY on stdin means a human invoked
    // this directly (typically `--dry-run`), where a silent read-until-Ctrl-D
    // presents as a hang. Skip the read and say so — one line, stderr, so a
    // `--dry-run | jq` pipeline's stdout stays machine-readable.
    if stdin.is_terminal() {
        eprintln!("zj-radar: no piped stdin; using empty payload");
        return String::new();
    }
    read_capped(stdin.lock(), crate::pipe::MAX_STDIN_BYTES)
}

/// Read up to `cap` bytes as UTF-8, ignoring IO/UTF-8 errors (the caller derives
/// from whatever parses; a truncated or non-UTF-8 payload just fails to parse and
/// no-ops — the safe degradation for a fire-and-forget hook). Split out so the
/// bound is unit-tested without a real stdin.
fn read_capped<R: Read>(reader: R, cap: u64) -> String {
    let mut s = String::new();
    let _ = reader.take(cap).read_to_string(&mut s);
    s
}

/// `zj-radar notify exit` — the shell hook's report that the command it just
/// ran exited non-zero. Sent on its own pipe (`zj_radar.exit.v1`), never the
/// status pipe: the plugin applies it to the pane's observed command row
/// (`core::exit`). A zero or missing code, an empty command line, or no pane
/// sends nothing. Like every `notify`, it never fails the calling hook.
pub fn run_exit(pane: Option<&str>, code: Option<i32>, cmd: Option<&str>, dry_run: bool) {
    let Some(report) = exit_report(pane, code, cmd, pane_id_from_env) else {
        if dry_run {
            eprintln!(
                "zj-radar: notify exit needs a pane (--pane or $ZELLIJ_PANE_ID), a non-zero --code \
                 and a --cmd — nothing would be sent"
            );
        }
        return;
    };
    let payload = report.to_wire();
    if dry_run {
        println!("{payload}");
        return;
    }
    let timeout =
        parse_pipe_timeout(std::env::var("ZJ_RADAR_PIPE_TIMEOUT").ok(), crate::pipe::DEFAULT_PIPE_TIMEOUT_SECS);
    let argv = crate::pipe::self_limiting_pipe_argv_to(crate::exit_pipe::EXIT_PIPE_NAME, &payload, timeout.as_secs());
    send_argv(&argv, timeout, None);
}

/// The pure half of [`run_exit`]: the report to send, or `None`. `--pane`
/// (with or without the `terminal_` prefix) wins over the environment.
fn exit_report(
    pane: Option<&str>,
    code: Option<i32>,
    cmd: Option<&str>,
    env_pane: impl FnOnce() -> Option<u32>,
) -> Option<crate::exit_pipe::ExitReport> {
    let exit = code.filter(|&c| c != 0)?;
    let programs = crate::exit_pipe::programs_of_command_line(cmd?);
    if programs.is_empty() {
        return None;
    }
    let pane_id = match pane {
        Some(raw) => raw.strip_prefix("terminal_").unwrap_or(raw).parse::<u32>().ok()?,
        None => env_pane()?,
    };
    Some(crate::exit_pipe::ExitReport { pane_id, exit, programs })
}

/// Thin IO wrapper: source the payload, derive behind the agent seam, then
/// broadcast. Never panics; any failure is a silent no-op so the calling hook is
/// never broken.
pub fn run(agent: &str, input: Option<&str>, status_arg: Option<&str>, dry_run: bool) {
    let Some(agent) = Agent::from_cli(agent) else {
        if pane_id_or_dry_run_hint(dry_run).is_some() {
            let expected = Agent::ALL.iter().map(|a| a.source()).collect::<Vec<_>>().join(" | ");
            eprintln!("zj-radar: unknown agent '{agent}' (expected: {expected} — or `notify generic` for scripts)");
        }
        return;
    };

    let Some(pane_id) = pane_id_or_dry_run_hint(dry_run) else {
        // Antigravity requires every command hook to emit valid JSON on stdout
        // even outside Zellij (e.g., Antigravity App / IDE sharing the global
        // plugins dir), and draining stdin avoids EPIPE on large payloads.
        if agent == Agent::Agy && !dry_run {
            let raw = input.map(str::to_owned).unwrap_or_else(read_stdin);
            println!("{}", crate::agents::agy::host::hook_stdout(&raw));
        }
        return;
    };

    // An explicit `--status` must be in the wire vocabulary. Without this
    // guard a typo lenient-parses to `idle` inside the adapter and silently
    // ERASES the row it meant to update — the same failure `notify generic`
    // hints on. Hint-and-no-op keeps the calling hook unbroken.
    if let Some(token) = status_arg {
        if Status::try_from_wire(token).is_none() {
            eprintln!("zj-radar: unknown --status '{token}' (expected: {})", wire_vocabulary());
            if agent == Agent::Agy && !dry_run {
                println!("{{}}");
            }
            return;
        }
    }

    // Uniform input sourcing: argv `input` if present (Codex's legacy notify),
    // else stdin (Claude, modern Codex, and Antigravity hooks). The adapter parses it.
    let raw = input.map(str::to_owned).unwrap_or_else(read_stdin);
    let agy_reply = (agent == Agent::Agy && !dry_run).then(|| crate::agents::agy::host::hook_stdout(&raw));
    // A background subagent's own hooks send nothing (they would clobber the
    // parent's row); the only per-pane state an adapter needs, so it lives
    // out here and derive stays pure. See `agents::BgAgents` and `agy::host::FgConv`.
    if agent == Agent::Claude
        && !dry_run
        && bg_agents_relevant(&raw)
        && BgAgents::from_env(pane_id).is_some_and(|t| t.intake(&raw, crate::dedup::unix_now()))
    {
        return;
    }
    if agent == Agent::Agy
        && !dry_run
        && crate::agents::agy::host::FgConv::from_env(pane_id)
            .is_some_and(|t| t.should_suppress(&raw, crate::dedup::unix_now()))
    {
        if let Some(reply) = agy_reply {
            println!("{reply}");
        }
        return;
    }
    let enriched = if agent == Agent::Agy { crate::agents::agy::host::enrich_stop_from_transcript(&raw) } else { None };
    let derive_raw = enriched.as_deref().unwrap_or(&raw);
    let Some(update) = agent.derive(&Intake { raw: derive_raw, status_arg }) else {
        if let Some(reply) = agy_reply {
            println!("{reply}");
        }
        return;
    };
    // A hook run by Codex's shared app-server daemon carries the env of
    // whichever pane started the daemon, so `pane_id` names the wrong pane.
    // Drop it: a dark row beats a stranger's status (`codex_daemon`). Checked
    // after derive so hooks that send nothing never walk the process tree.
    if agent == Agent::Codex && crate::codex_daemon::hook_runs_in_app_server() {
        if dry_run {
            eprintln!(
                "zj-radar: this hook runs in Codex's shared app-server daemon, whose pane env is stale — \
                 nothing would be broadcast (launch codex with --no-daemon; see docs/troubleshooting.md)"
            );
        }
        return;
    }

    broadcast(pane_id, update, agent.source(), dry_run);
    if let Some(reply) = agy_reply {
        println!("{reply}");
    }
}

/// `zj-radar notify generic` — the producer for anything that isn't an
/// instrumented agent: deploy scripts, cron jobs, homegrown loops. No hook
/// payload, no adapter — status/msg/task arrive as explicit flags and the
/// broadcast is otherwise identical to an agent's. `source` picks the rail's
/// kind mark (`test`/`build`/`deploy`/`server`/…); anything unrecognized —
/// including the default `generic` — renders as the neutral `⦿ other` mark.
/// Same fire-and-forget contract as the hook path: a missing/unknown status
/// token prints a hint and exits 0; outside Zellij it exits 0 silently
/// (`--dry-run` adds the not-inside-Zellij hint).
pub fn run_generic(status: Option<&str>, msg: Option<&str>, task: Option<&str>, source: Option<&str>, dry_run: bool) {
    let Some(pane_id) = pane_id_or_dry_run_hint(dry_run) else {
        return;
    };
    let Some(update) = generic_update(status, msg, task) else {
        eprintln!(
            "zj-radar: notify generic needs --status <{}> (plus optional --msg, --task, --source)",
            wire_vocabulary()
        );
        return;
    };
    broadcast(pane_id, update, source.unwrap_or("generic"), dry_run);
}

/// The status tokens producers may pass, straight from the table (`Status::ALL`)
/// so a vocabulary change can't leave a stale hint behind.
fn wire_vocabulary() -> String {
    Status::ALL.iter().map(|s| s.as_wire()).collect::<Vec<_>>().join("|")
}

/// The pure half of [`run_generic`]: explicit flags → update. `None` (no
/// broadcast, hint printed by the caller) when the status token is absent or
/// not in the wire vocabulary — a typo'd status silently becoming `idle` would
/// erase the row it meant to update. Mirrors the adapters' conventions: a
/// running row with no message gets the `working` baseline; idle always
/// broadcasts blank; an empty task means "keep the stored label" (wire rule).
fn generic_update(status: Option<&str>, msg: Option<&str>, task: Option<&str>) -> Option<AgentUpdate> {
    let status = Status::try_from_wire(status?)?;
    let msg = crate::agents::baseline_msg(status, msg.unwrap_or(""));
    Some(AgentUpdate {
        status,
        msg,
        cwd: None,
        task: task.map(str::to_string).filter(|t| !t.trim().is_empty()),
        tasks: None,
    })
}

/// The shared broadcast tail, the choke point every producer path (`run`,
/// `run_generic`, hence claude/codex/opencode/pi/generic) funnels through: drop
/// a redundant `running` repeat, resolve cwd → repo/branch, build the wire
/// payload, `zellij pipe` it (or print it under `--dry-run`), and on a
/// confirmed delivery record it as this pane's last-sent.
fn broadcast(pane_id: u32, update: AgentUpdate, source: &str, dry_run: bool) {
    let task = update.task.unwrap_or_default();
    // A payload carrying background tasks is an edge whatever its status: a
    // task start or outcome, or a turn-end snapshot, is state the rail cannot
    // get again — never dedup-skipped, and sent on the full edge deadline.
    let edge = update.tasks.is_some();
    // Dedup BEFORE the git probes so a skipped send costs no spawn at all.
    // Repo/branch are therefore not in the key (see `dedup`). A dry run is a
    // debugging tool: it neither consults nor touches the record.
    let key = SentKey::new(update.status, source, &update.msg, &task);
    let now = crate::dedup::unix_now();
    let last_sent = if dry_run { None } else { LastSent::from_env(pane_id) };
    if !edge && last_sent.as_ref().is_some_and(|l| l.is_duplicate(&key, now)) {
        return;
    }

    let cwd =
        update.cwd.filter(|s| !s.is_empty()).or_else(|| std::env::var("PWD").ok()).unwrap_or_else(|| ".".to_string());
    let (repo, branch) = crate::git::repo_branch(&cwd);
    // No client-side length caps here: `to_wire` bounds every free-text field
    // at MAX_WIRE_FIELD_CHARS — the single seam every producer path (adapter
    // msg, `notify generic --task`, repo/branch) already flows through — so a
    // pathologically long input can't push the payload past the plugin's
    // MAX_PAYLOAD_BYTES cap or Linux's per-arg E2BIG limit.
    let payload = to_wire(&StatusPayload {
        pane_id,
        status: update.status,
        repo,
        branch,
        msg: update.msg,
        task,
        source: source.to_string(),
        ack: false,
        tasks: update.tasks,
    });

    if dry_run {
        // Machine-readable output goes to stdout (same rule as `run
        // --print-cmd`): `notify … --dry-run | jq` must capture the payload.
        println!("{payload}");
        return;
    }
    // Only a confirmed delivery is worth recording as this pane's last-sent
    // (the wrapper's status is `zellij pipe`'s — core::pipe).
    if send(&payload, update.status, edge) {
        if let Some(last_sent) = last_sent {
            last_sent.record(&key, now);
        }
    }
}

/// Deliver one wire payload through the self-limiting `zellij pipe` subtree;
/// true iff the client confirmed delivery (exit 0).
///
/// `zellij pipe` blocks until every plugin instance consumes the message, so
/// a rail wedged at the permission prompt would hold it forever, and at hook
/// rate that leaks server FDs until the session crashes. The deadline lives
/// INSIDE the spawned subtree (`self_limiting_pipe_argv`'s watchdog) because
/// hook runners kill their hooks and a dying producer must not orphan a
/// blocked client. The parent only waits — `wait_timeout` (a SIGCHLD
/// self-pipe, no polling) with cap + 1 s as the backstop for the
/// watchdog-fork-failed corner, inside the runner's `timeout >= cap + 2`
/// headroom; `Child::kill` on a handle just reported alive makes the pid ours
/// by construction. Killing the wrapper cannot reach the client in that
/// corner (`core::pipe`'s accepted residual); it bounds the hook, which is
/// what the runner needs. Never panics.
fn send(payload: &str, status: Status, edge: bool) -> bool {
    send_with(payload, pipe_send_timeout(status, edge), None)
}

/// [`send`] with the deadline resolved and, for tests, the child's `PATH`
/// (`Some`) — passed per-`Command` rather than through the process-global
/// env, which a multi-threaded test binary cannot safely mutate.
fn send_with(payload: &str, timeout: std::time::Duration, path: Option<&std::ffi::OsStr>) -> bool {
    send_argv(&crate::pipe::self_limiting_pipe_argv(payload, timeout.as_secs()), timeout, path)
}

/// Spawn one self-limiting pipe argv and wait for it (see [`send`]).
fn send_argv(argv: &[String], timeout: std::time::Duration, path: Option<&std::ffi::OsStr>) -> bool {
    use wait_timeout::ChildExt;
    let mut cmd = Command::new(&argv[0]);
    if let Some(path) = path {
        // The program (`sh`) resolves through the child's PATH when set here.
        cmd.env("PATH", path);
    }
    let Ok(mut child) = cmd
        .args(&argv[1..])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
    else {
        return false; // sh missing/unspawnable — same silent no-op as before
    };
    match child.wait_timeout(timeout + std::time::Duration::from_secs(1)) {
        Ok(Some(status)) => status.success(),
        Ok(None) => {
            let _ = child.kill();
            let _ = child.wait(); // reap — a kill without a wait leaves a zombie per hook
            false
        }
        Err(_) => false,
    }
}

/// Send deadline for the status broadcast. `ZJ_RADAR_PIPE_TIMEOUT` (integer
/// seconds — shared with notify.sh's bash fallback, keep the two in sync)
/// overrides both defaults; absent that, the default is keyed on the status
/// being sent: `running` heartbeats ride the per-tool-call hot path and are
/// droppable (the next tool event replaces one), so they get the short
/// `RUNNING_PIPE_TIMEOUT_SECS`, while the once-per-turn edges keep the full
/// `DEFAULT_PIPE_TIMEOUT_SECS` — dropping an edge loses real state. Keying
/// the default here (instead of per-entry env prefixes in hooks.json) gives
/// every producer — claude, codex, opencode, pi, omp, generic — the policy from one seam.
/// Clamped to an hour so `timeout + 1 s` (the send's backstop) cannot
/// overflow `Duration` — this module promises the calling hook never sees
/// a panic.
fn pipe_send_timeout(status: Status, edge: bool) -> std::time::Duration {
    parse_pipe_timeout(std::env::var("ZJ_RADAR_PIPE_TIMEOUT").ok(), default_pipe_timeout_secs(status, edge))
}

/// The status-keyed half of `pipe_send_timeout`, split out (like
/// `parse_pipe_timeout`) so it is testable without racing on process-global
/// env. `edge` promotes a `running` that carries real state (a background-
/// task batch, see `broadcast`) to the edge deadline.
fn default_pipe_timeout_secs(status: Status, edge: bool) -> u64 {
    match status {
        Status::Running if !edge => crate::pipe::RUNNING_PIPE_TIMEOUT_SECS,
        _ => crate::pipe::DEFAULT_PIPE_TIMEOUT_SECS,
    }
}

/// The parse half of `pipe_send_timeout`, split out so the fallback and the
/// overflow clamp are unit-testable without racing on process-global env.
fn parse_pipe_timeout(raw: Option<String>, default_secs: u64) -> std::time::Duration {
    raw.and_then(|s| s.parse::<u64>().ok())
        .map(|secs| std::time::Duration::from_secs(secs.min(3600)))
        .unwrap_or(std::time::Duration::from_secs(default_secs))
}

#[cfg(test)]
mod tests {
    use super::*;

    // --- parse_pipe_timeout tests ---

    #[test]
    fn pipe_timeout_defaults_and_falls_back_on_garbage() {
        // Unset, non-numeric, negative, and suffixed forms all take the given
        // default — fail closed, matching notify.sh's regex guard. Pinned to
        // the core constant so the CLI's watchdog and parent deadline can
        // never drift from what the plugin and docs/producers.md advertise.
        for raw in [None, Some("abc"), Some("-3"), Some("10s"), Some("")] {
            assert_eq!(
                parse_pipe_timeout(raw.map(String::from), crate::pipe::DEFAULT_PIPE_TIMEOUT_SECS).as_secs(),
                crate::pipe::DEFAULT_PIPE_TIMEOUT_SECS,
                "raw={raw:?}"
            );
        }
        assert_eq!(parse_pipe_timeout(Some("2".into()), crate::pipe::DEFAULT_PIPE_TIMEOUT_SECS).as_secs(), 2);
    }

    #[test]
    fn pipe_timeout_default_is_keyed_on_status() {
        // `running` heartbeats are droppable → short cap; edges keep the full
        // default. The env override (tested above via parse_pipe_timeout)
        // beats both. Pinned to the core constants so notify.sh's mirrored
        // literals and the hooks.json headroom guard share one source.
        assert_eq!(default_pipe_timeout_secs(Status::Running, false), crate::pipe::RUNNING_PIPE_TIMEOUT_SECS);
        for edge in [Status::Done, Status::Pending, Status::Idle] {
            assert_eq!(
                default_pipe_timeout_secs(edge, false),
                crate::pipe::DEFAULT_PIPE_TIMEOUT_SECS,
                "status={edge:?}"
            );
        }
        // A running that carries background tasks is real state, not a
        // heartbeat: it gets the edge deadline.
        assert_eq!(default_pipe_timeout_secs(Status::Running, true), crate::pipe::DEFAULT_PIPE_TIMEOUT_SECS);
    }

    #[test]
    fn pipe_timeout_clamps_so_instant_addition_cannot_panic() {
        // u64::MAX seconds would overflow `Instant + Duration` and panic —
        // this module promises the calling hook never sees a panic.
        let d = parse_pipe_timeout(Some(u64::MAX.to_string()), crate::pipe::DEFAULT_PIPE_TIMEOUT_SECS);
        assert_eq!(d.as_secs(), 3600);
        let _ = d + std::time::Duration::from_secs(1); // the backstop's add must not overflow
    }

    // --- send backstop ---

    /// `send` against a hanging `zellij` shim returns at the backstop, not
    /// with the child, and reports the send as not delivered.
    #[test]
    fn send_returns_undelivered_at_the_backstop_when_the_wrapper_hangs() {
        let dir = tempfile::TempDir::new().unwrap();
        let shim = dir.path().join("sh");
        // A `sh` that ignores its argv and sleeps: models the wrapper whose
        // in-subtree watchdog failed to fork, so nothing else bounds it.
        std::fs::write(
            &shim, "#!/bin/sh
exec sleep 30
",
        )
        .unwrap();
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&shim, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        let mut path = dir.path().as_os_str().to_owned();
        path.push(":");
        path.push(std::env::var_os("PATH").unwrap_or_default());
        // `sh` resolves through the child's PATH (the argv's program is
        // `sh`), so a shim dir first on it intercepts. Cap 1 s → the
        // backstop fires at 2 s.
        let start = std::time::Instant::now();
        let delivered = send_with("{}", std::time::Duration::from_secs(1), Some(&path));
        assert!(!delivered, "a hung wrapper is not a delivery");
        // The backstop (cap + 1 s) fired: proof the per-Command PATH reached
        // the shim rather than a real `sh` that failed fast.
        assert!(
            start.elapsed() >= std::time::Duration::from_millis(1900),
            "returned before the backstop ({}ms) — the shim never ran",
            start.elapsed().as_millis()
        );
        assert!(
            start.elapsed() < std::time::Duration::from_secs(10),
            "send rode the child instead of the backstop ({}ms)",
            start.elapsed().as_millis()
        );
    }

    // --- generic producer ---

    #[test]
    fn generic_update_requires_a_known_status_token() {
        use crate::status::Status;
        assert!(generic_update(None, None, None).is_none());
        // A typo'd status must NOT lenient-parse to idle — that would silently
        // erase the row the script meant to update. Hint-and-no-op instead.
        assert!(generic_update(Some("runnign"), None, None).is_none());
        let u = generic_update(Some("done"), Some("deploy finished"), None).unwrap();
        assert_eq!(u.status, Status::Done);
        assert_eq!(u.msg, "deploy finished");
    }

    #[test]
    fn generic_update_mirrors_adapter_msg_and_task_conventions() {
        // Running with no msg → the "working" baseline (never a blank active row).
        assert_eq!(generic_update(Some("running"), None, None).unwrap().msg, "working");
        // Idle always broadcasts blank, dropping any msg passed alongside.
        assert_eq!(generic_update(Some("idle"), Some("stale"), None).unwrap().msg, "");
        // Task rides only when non-blank (wire rule: empty = keep stored label).
        let u = generic_update(Some("running"), Some("deploying"), Some("nightly deploy")).unwrap();
        assert_eq!(u.task.as_deref(), Some("nightly deploy"));
        assert_eq!(generic_update(Some("done"), None, Some("  ")).unwrap().task, None);
    }

    // --- bounded stdin read ---

    #[test]
    fn exit_report_needs_a_nonzero_code_a_program_and_a_pane() {
        let env = || Some(9);
        let r = exit_report(None, Some(2), Some("sudo cargo build"), env).unwrap();
        assert_eq!((r.pane_id, r.exit, r.programs.as_slice()), (9, 2, ["cargo".to_string()].as_slice()));
        let r = exit_report(None, Some(1), Some("cd crates/cli && cargo test"), env).unwrap();
        assert_eq!(r.programs, ["cd", "cargo"], "every segment of a compound line");
        let r = exit_report(Some("terminal_3"), Some(1), Some("make"), env).unwrap();
        assert_eq!(r.pane_id, 3, "--pane wins over the environment");
        assert!(exit_report(None, Some(0), Some("make"), env).is_none(), "a success sends nothing");
        assert!(exit_report(None, None, Some("make"), env).is_none());
        assert!(exit_report(None, Some(1), Some("   "), env).is_none());
        assert!(exit_report(None, Some(1), None, env).is_none());
        assert!(exit_report(None, Some(1), Some("make"), || None).is_none(), "outside Zellij");
        assert!(exit_report(Some("x"), Some(1), Some("make"), env).is_none());
    }

    #[test]
    fn read_capped_reads_small_input_whole() {
        assert_eq!(read_capped(std::io::Cursor::new(b"hello".to_vec()), 1024), "hello");
        assert_eq!(read_capped(std::io::Cursor::new(Vec::new()), 1024), "");
    }

    #[test]
    fn read_capped_bounds_oversized_input() {
        // A stream larger than the cap is truncated to the cap, never buffered
        // whole — the guard against a pathological producer.
        let big = vec![b'x'; 10_000];
        assert_eq!(read_capped(std::io::Cursor::new(big), 64).len(), 64);
    }
}
