use super::*;

fn argv(parts: &[&str]) -> Vec<String> {
    parts.iter().map(|part| part.to_string()).collect()
}

#[test]
fn is_shell_prompt_detects_return_to_prompt_not_agents_or_commands() {
    // Shell identity alone is the prompt signal (Zellij's foreground flag
    // only encodes "root has a child", so it carries no evidence here).
    assert!(is_shell_prompt(&argv(&["zsh"])));
    assert!(is_shell_prompt(&argv(&["/bin/bash"])));
    assert!(is_shell_prompt(&argv(&["fish"])));
    // A non-shell argv is never the prompt, whatever the flag said:
    // wrapper/child transitions report during a live agent turn, so they
    // must never start the pushed Running grace clock.
    assert!(!is_shell_prompt(&argv(&["anything"])));
    // An agent still owns the pane — NOT the prompt.
    assert!(!is_shell_prompt(&argv(&["claude"])));
    assert!(!is_shell_prompt(&argv(&["codex"])));
    // A real command is not the prompt.
    assert!(!is_shell_prompt(&argv(&["cargo", "test"])));
    // Env/wrapper prefixes are peeled before classifying.
    assert!(is_shell_prompt(&argv(&["env", "FOO=1", "zsh"])));
    assert!(!is_shell_prompt(&argv(&["sudo", "make"])));
}

#[test]
fn is_shell_prompt_covers_non_posix_shells_and_login_argv0() {
    // Regression: missing shells here made the shell itself track as a
    // perpetual Running command AND broke the agent exit-clear (the two
    // degradations documented on IGNORE_NAMES).
    for shell in ["nu", "nushell", "pwsh", "tcsh", "csh", "ksh", "mksh", "ash", "elvish", "xonsh"] {
        assert!(is_shell_prompt(&argv(&[shell])), "{shell} is a prompt");
    }
    // A login shell's argv0 carries a leading dash.
    assert!(is_shell_prompt(&argv(&["-zsh"])));
    assert!(is_shell_prompt(&argv(&["-bash"])));
    // The dash-strip must not misread ordinary dashed commands as shells:
    // there is no binary named e.g. `-nu` in practice, but a real command
    // with a dashed basename stays a command.
    assert!(!is_shell_prompt(&argv(&["my-tool"])));
}

#[test]
fn is_agent_command_detects_a_live_agent() {
    // The agent's own exe as the pane's command vouches for the pushed
    // status — whether a foreground child under a shell root or the
    // childless pane root itself (`zellij run -- claude` between tool
    // children); Zellij's foreground flag distinguishes only those two
    // shapes, so it carries no evidence and is not a parameter.
    assert!(is_agent_command(&argv(&["claude"])));
    assert!(is_agent_command(&argv(&["codex"])));
    assert!(is_agent_command(&argv(&["opencode"])));
    assert!(is_agent_command(&argv(&["pi"])));
    assert!(is_agent_command(&argv(&["omp"])));
    assert!(is_agent_command(&argv(&["agy"])));
    // Env/wrapper prefixes are peeled, mirroring is_shell_prompt.
    assert!(is_agent_command(&argv(&["env", "FOO=1", "claude"])));
    // Shells, ordinary commands, and nothing don't vouch.
    assert!(!is_agent_command(&argv(&["zsh"])));
    assert!(!is_agent_command(&argv(&["vim"])));
    assert!(!is_agent_command(&argv(&[])));
}

/// Test shorthand for the display half of `classify`.
fn display(command: &[String]) -> String {
    classify(command).0
}

#[test]
fn classify_display_keeps_useful_subcommands_and_drops_flags() {
    assert_eq!(
        display(&argv(&["cargo", "test", "render::tests", "--features", "cli", "--", "--nocapture"])),
        "cargo test render::tests"
    );
    assert_eq!(display(&argv(&["codex", "--dangerously-bypass-approvals-and-sandbox", "--model", "gpt-5"])), "codex");
    assert_eq!(display(&argv(&["npm", "run", "build", "--", "--watch"])), "npm run build");
    assert_eq!(
        display(&argv(&["python", "-m", "pytest", "-q", "tests/render.rs"])),
        "python -m pytest tests/render.rs"
    );
    assert_eq!(display(&argv(&["sleep", "5"])), "sleep 5");
}

#[test]
fn display_remote_parses_ssh_argv_shapes() {
    // Separated value option consumes the next token…
    assert_eq!(display(&argv(&["ssh", "-p", "2222", "prod-db"])), "ssh prod-db");
    // …but the attached forms (short value baked in, `-o` long-option-value)
    // do not — this is exactly the shape `first_non_option` gets wrong.
    assert_eq!(display(&argv(&["ssh", "-p2222", "prod-db"])), "ssh prod-db");
    assert_eq!(display(&argv(&["ssh", "-oProxyJump=x", "prod-db"])), "ssh prod-db");
    // user@host is stripped to the host.
    assert_eq!(display(&argv(&["ssh", "user@prod-db"])), "ssh prod-db");
    // -J takes a separated value (the jump host), not the destination.
    assert_eq!(display(&argv(&["ssh", "-J", "jump", "prod-db"])), "ssh prod-db");
    // ssh:// URI form keeps only the host.
    assert_eq!(display(&argv(&["ssh", "ssh://user@prod-db:2222/"])), "ssh prod-db");
    // A `-N -L` tunnel has no destination-following command — still Remote.
    assert_eq!(classify(&argv(&["ssh", "-N", "-L", "8080:localhost:80", "prod-db"])).1, Kind::Remote);
    // Bare ssh / flags-only ssh has no destination at all → ordinary command.
    assert_eq!(display(&argv(&["ssh"])), "ssh");
    assert_eq!(classify(&argv(&["ssh"])).1, Kind::Command);
    assert_eq!(display(&argv(&["ssh", "-V"])), "ssh");
    assert_eq!(classify(&argv(&["ssh", "-V"])).1, Kind::Command);
    // mosh long options taking a separated value are skipped like ssh's.
    assert_eq!(display(&argv(&["mosh", "--predict", "adaptive", "prod-db"])), "mosh prod-db");
    // `mosh-client <ip> <port>`: the port is never a trailing remote command.
    assert_eq!(display(&argv(&["mosh-client", "1.2.3.4", "60001"])), "mosh-client 1.2.3.4");
    assert_eq!(classify(&argv(&["mosh-client", "1.2.3.4", "60001"])).1, Kind::Remote);
}

#[test]
fn classify_routes_remote_launchers_by_trailing_command() {
    // A bare session (no remote command) is the Remote class.
    assert_eq!(classify(&argv(&["ssh", "box"])).1, Kind::Remote);
    // A trailing remote command is bounded work — a Job, still Kind::Command.
    assert_eq!(classify(&argv(&["ssh", "box", "cargo", "build"])).1, Kind::Command);
    assert_eq!(display(&argv(&["ssh", "box", "cargo", "build"])), "ssh box");
}

/// Pin the display half of `classify` across every branch of the table-driven
/// model: each `ToolRule` shape (`subcommands: Some` known-sub lookup vs
/// `None` first-arg), in/out of `target_verbs`, the `FIRST_ARG_RULE`
/// fallback (proving the former pytest|ruff|make|just arm still resolves
/// natively), the `python -m` path, agents, and the unknown/bare-exe
/// collapse. One case per code path so the refactor's equivalence is
/// verifiable, not merely asserted.
#[test]
fn classify_display_covers_every_tool_rule_path() {
    let cases: &[(&[&str], &str)] = &[
        // cargo: known-subcommand lookup; target appended only for target_verbs.
        (&["cargo", "build"], "cargo build"),            // sub, not a target verb
        (&["cargo", "clippy", "--fix"], "cargo clippy"), // flags dropped
        (&["cargo", "test", "auth::cases"], "cargo test auth::cases"), // target verb + target
        (&["cargo", "run", "--release"], "cargo run"),   // target verb, target is an option → none
        (&["cargo", "nextest", "run"], "cargo nextest run"), // nextest is a target verb
        (&["cargo", "frobnicate"], "cargo"),             // unknown sub → bare exe
        (&["cargo"], "cargo"),                           // no args → bare exe
        // go: same family as cargo, narrower sub/target sets.
        (&["go", "test", "./..."], "go test ./..."), // target verb + target
        (&["go", "build", "./cmd/app"], "go build"), // sub, not a target verb
        (&["go", "mod", "tidy"], "go mod"),          // sub, not a target verb
        // npm family: first-arg verb; only `run` takes a target.
        (&["yarn", "run", "dev"], "yarn run dev"),          // run + script
        (&["npm", "ci"], "npm ci"),                         // first-arg, not `run`
        (&["pnpm", "install", "left-pad"], "pnpm install"), // first-arg keeps verb only
        (&["bun"], "bun"),                                  // no args → bare exe
        // FIRST_ARG_RULE fallback — the former pytest|ruff|make|just arm.
        (&["make", "deploy"], "make deploy"),
        (&["make"], "make"),
        (&["just", "serve"], "just serve"),
        (&["ruff", "check", "."], "ruff check"), // target_verbs empty → no target
        (&["pytest", "tests/unit.py"], "pytest tests/unit.py"),
        (&["pytest", "-q"], "pytest"),                // only options → bare exe
        (&["tail", "-f", "app.log"], "tail app.log"), // first NON-option is the verb
        (&["htop"], "htop"),                          // truly unknown, no args
        // Agents: bare name regardless of args (push-owned panes).
        (&["claude", "--model", "opus"], "claude"),
        (&["agy", "--mode", "plan"], "agy"),
        (&["gemini", "chat"], "gemini"),
        // python: dedicated `-m` shape with a pytest sub-target.
        (&["python", "-m", "pytest", "-q", "t.py"], "python -m pytest t.py"),
        (&["python", "-m", "http.server"], "python -m http.server"),
        (&["python", "-m"], "python"), // `-m` with no module → bare exe
        (&["python", "path/to/app.py", "--v"], "python app.py"), // script basename
        (&["python3"], "python3"),     // no args → bare exe
        // Versioned interpreter basenames route to the python shape too —
        // `python3.12 app.py` must not fall to FIRST_ARG_RULE and show the
        // un-basenamed script path.
        (&["python3.12", "-m", "pytest", "-q", "t.py"], "python3.12 -m pytest t.py"),
        (&["python3.12", "path/to/app.py"], "python3.12 app.py"),
        (&["python2", "path/to/app.py"], "python2 app.py"),
        (&["/usr/bin/python3.12", "serve.py"], "python3.12 serve.py"),
        // …but a python-*tool* is not an interpreter: only a digits/dots
        // suffix counts, so `python-config` keeps the first-arg treatment
        // (its arg is NOT basenamed like a script would be).
        (&["python-config", "a/b"], "python-config a/b"),
        // Deliberate post-refactor behavior: `first_non_option` skips a
        // bare "-" stdin marker and keeps scanning (old cargo nextest /
        // go test displayed it), so a real target after it still shows.
        (&["go", "test", "-"], "go test"),
        (&["cargo", "nextest", "-"], "cargo nextest"),
        (&["go", "test", "-", "./..."], "go test ./..."),
        (&["cat", "-", "notes.txt"], "cat notes.txt"),
    ];
    for (args, want) in cases {
        assert_eq!(&display(&argv(args)), want, "display for {args:?}");
    }
}

/// Representative `(argv, expected display, expected Kind)` covering every
/// `Kind` that `classify` can emit. Shared by the classification test and
/// the Kind-round-trip guard so both exercise exactly the same set. The
/// display column is ASSERTED, not passed in — `classify` owns the
/// display↔kind pairing, so a hand-written display here can no longer
/// silently diverge from what production computes.
fn kind_classification_cases() -> Vec<(Vec<String>, &'static str, Kind)> {
    use crate::kind::Kind;
    vec![
        // Agents, by basename.
        (argv(&["claude"]), "claude", Kind::Claude),
        (argv(&["codex", "--dangerously-bypass-sandbox"]), "codex", Kind::Codex),
        (argv(&["opencode", "run", "hi"]), "opencode", Kind::Opencode),
        (argv(&["gemini"]), "gemini", Kind::Gemini),
        // Test runners across ecosystems.
        // The `--features` VALUE reads as a target ("cargo test cli") — a
        // pre-existing display wart (value-taking flags aren't modeled),
        // surfaced the moment this column became asserted instead of
        // hand-written. Pinned as-is; the Kind is what this case is about.
        (argv(&["cargo", "test", "--features", "cli"]), "cargo test cli", Kind::Test),
        (argv(&["pytest"]), "pytest", Kind::Test),
        // `python -m pytest` routes through the python display path but
        // must classify like bare pytest (PYTHON_RULE's word scan), not
        // fall to FIRST_ARG_RULE's empty kind columns.
        (argv(&["python", "-m", "pytest", "-q", "t.py"]), "python -m pytest t.py", Kind::Test),
        (argv(&["go", "test", "./..."]), "go test ./...", Kind::Test),
        (argv(&["npm", "run", "test"]), "npm run test", Kind::Test),
        // Build.
        (argv(&["cargo", "build"]), "cargo build", Kind::Build),
        (argv(&["npm", "run", "build"]), "npm run build", Kind::Build),
        // Server and deploy (npm dev-server; make/just verb routing).
        (argv(&["npm", "run", "dev"]), "npm run dev", Kind::Server),
        (argv(&["just", "serve"]), "just serve", Kind::Server),
        (argv(&["make", "deploy"]), "make deploy", Kind::Deploy),
        // Closed vs open verb vocabularies: cargo classifies by its known
        // subcommand only, so a *target* named test-server is not a test —
        // while npm scripts are the user's own words, so the word-bounded
        // scan reads test-watch as a test.
        (argv(&["cargo", "run", "test-server"]), "cargo run test-server", Kind::Command),
        (argv(&["npm", "run", "test-watch"]), "npm run test-watch", Kind::Test),
        // Anything unrecognized is a plain command.
        (argv(&["sleep", "5"]), "sleep 5", Kind::Command),
        // A bare remote session (no trailing command) is the Remote class.
        (argv(&["ssh", "prod-db"]), "ssh prod-db", Kind::Remote),
    ]
}

#[test]
fn wrappers_and_env_prefixes_are_peeled_before_classification() {
    // Real Zellij argv routinely carries env assignments and launcher
    // wrappers. The observer must classify the *wrapped* command, not the
    // wrapper, for both the display string and the Kind.
    let cases: &[(&[&str], &str, Kind)] = &[
        (&["RUST_LOG=debug", "cargo", "test", "render"], "cargo test render", Kind::Test),
        (&["sudo", "cargo", "build"], "cargo build", Kind::Build),
        (&["env", "FOO=1", "BAR=2", "pytest"], "pytest", Kind::Test),
        (&["time", "npm", "run", "build"], "npm run build", Kind::Build),
    ];
    for (args, want_msg, want_kind) in cases {
        let mut store = CommandStore::default();
        store.on_command_changed(1, &argv(args), true, Some("/work/repo"), 1);
        store.on_timer(Tick(1 + DEBOUNCE_TICKS), EpochSecs(0));
        let s = store.get(1).unwrap_or_else(|| panic!("{args:?} should be tracked"));
        assert_eq!(&s.msg, want_msg, "display for {args:?}");
        assert_eq!(s.kind, *want_kind, "kind for {args:?}");
    }
}

#[test]
fn a_wrapped_agent_is_still_suppressed() {
    // `sudo claude` is still claude — a push-owned agent — so it must not
    // open a command lifecycle even behind a wrapper.
    let mut store = CommandStore::default();
    store.on_command_changed(1, &argv(&["sudo", "claude"]), true, Some("/work/repo"), 1);
    store.on_timer(Tick(2), EpochSecs(0));
    assert!(store.get(1).is_none(), "wrapped agent must stay suppressed");
}

#[test]
fn unknown_wrapper_options_are_left_alone() {
    // `sudo -u user make` carries a value-taking option we don't model;
    // rather than mis-parse it, peeling bails and leaves the command as-is
    // (no regression vs. not peeling). It still tracks as a generic command.
    let mut store = CommandStore::default();
    store.on_command_changed(1, &argv(&["sudo", "-u", "user", "make"]), true, Some("/r"), 1);
    store.on_timer(Tick(1 + DEBOUNCE_TICKS), EpochSecs(0));
    let s = store.get(1).expect("should still be tracked");
    assert_eq!(s.kind, Kind::Command);
}

#[test]
fn classify_emits_every_kind_with_its_paired_display() {
    for (cmd, want_display, want_kind) in kind_classification_cases() {
        let (display, kind) = classify(&cmd);
        assert_eq!(kind, want_kind, "kind for {want_display:?}");
        assert_eq!(display, want_display, "display for {cmd:?}");
    }
}

#[test]
fn classify_is_case_insensitive_over_verbs() {
    // `contains_word` requires a lowercased haystack; classify owns the
    // lowering, so uppercase targets/scripts must still classify.
    let cases: &[(&[&str], Kind)] = &[
        (&["make", "TEST"], Kind::Test),
        (&["npm", "run", "BUILD"], Kind::Build),
        (&["just", "Serve"], Kind::Server),
        (&["make", "Deploy-Prod"], Kind::Deploy),
    ];
    for (cmd, expected) in cases {
        assert_eq!(classify(&argv(cmd)).1, *expected, "classify {cmd:?}");
    }
}

#[test]
fn contains_word_matches_whole_words_only() {
    // The shared lexical primitive (core home for the rule the bash producer
    // and the CLI agent adapters also ride). Matches on non-`[a-z0-9]`
    // boundaries and string edges; a keyword inside a larger token does not.
    assert!(contains_word("make test", "test"));
    assert!(contains_word("test", "test")); // both edges
    assert!(contains_word("build-all", "build")); // `-` is a boundary
    assert!(contains_word("run_test", "test")); // `_` is a boundary
    assert!(contains_word("git push origin", "git push")); // phrase; inner space is a boundary
    assert!(!contains_word("latest", "test")); // embedded → no match
    assert!(!contains_word("rebuild", "build"));
    assert!(!contains_word("tests", "test")); // trailing `s` is alphanumeric
    assert!(!contains_word("observer", "serve"));
    assert!(!contains_word("", "test")); // empty haystack
}

#[test]
fn make_and_npm_classification_is_word_bounded() {
    use crate::kind::Kind;
    // A keyword embedded in a larger target token must NOT classify: these
    // are the false positives an unanchored `contains` produced.
    let plain: &[&[&str]] = &[
        &["make", "latest"],   // not `test`
        &["make", "rebuild"],  // not `build`
        &["make", "observer"], // not `serve`/`server`
        &["just", "codev"],    // not `dev`
        &["npm", "run", "latest"],
    ];
    for argv_ in plain {
        assert_eq!(classify(&argv(argv_)).1, Kind::Command, "classify {argv_:?}");
    }
    // A keyword as a whole token — including across `-`/`_` boundaries —
    // still classifies.
    let routed: &[(&[&str], Kind)] = &[
        (&["make", "build-all"], Kind::Build),
        (&["make", "deploy-prod"], Kind::Deploy),
        (&["just", "unit-test"], Kind::Test),
        (&["make", "server"], Kind::Server),
    ];
    for (argv_, want) in routed {
        assert_eq!(classify(&argv(argv_)).1, *want, "classify {argv_:?}");
    }
}

#[test]
fn classify_source_round_trips_through_kind() {
    // Twin of the agent-side `source_round_trips_through_kind` (see
    // CONTEXT.md "Information source"). The command path stores
    // `classify(..).1.as_source()` and the roll-up reads it back via
    // `Kind::from_source`, so every classified command must survive that
    // round-trip to the SAME kind — and never degrade to `Kind::Other`,
    // the reserved sentinel for a genuinely-unknown source. (Kind's own
    // universal round-trip is guarded in `kind.rs`; this pins that the
    // command boundary actually rides that seam.)
    use crate::kind::Kind;
    for (cmd, display, _) in kind_classification_cases() {
        let (_, kind) = classify(&cmd);
        assert_ne!(kind, Kind::Other, "{display:?} classified as the Other sentinel");
        assert_eq!(
            Kind::from_source(kind.as_source()),
            kind,
            "{display:?} source {:?} must round-trip to its kind",
            kind.as_source(),
        );
    }
}

#[test]
fn resolved_source_round_trips_through_kind() {
    // End-to-end twin: drive a command through the store and confirm the
    // *persisted* observation `source` (not just the classifier output)
    // round-trips to the kind the classifier picked. Guards the wiring in
    // `on_command_changed` → `on_timer`, not only `classify` in
    // isolation.
    use crate::kind::Kind;
    let mut store = CommandStore::default();
    let cmd = argv(&["cargo", "test", "--features", "cli"]);
    store.on_command_changed(1, &cmd, true, Some("/home/u/repo"), 1);
    store.on_timer(Tick(1 + DEBOUNCE_TICKS), EpochSecs(0));
    let obs = store.get(1).expect("fg command promoted to resolved");
    assert_eq!(obs.kind, Kind::Test);
}

// ── Test 1: fg real command → pending, NOT Running until on_timer past DEBOUNCE_TICKS

#[test]
fn fg_command_stays_pending_until_debounce() {
    let mut store = CommandStore::default();
    let cmd = vec!["sleep".to_string(), "5".to_string()];

    // t=1: fg command arrives → pending, not yet Running
    store.on_command_changed(1, &cmd, true, Some("/home/user/myrepo"), 1);
    assert!(store.get(1).is_none(), "must not be Running yet — still pending");
    assert!(store.pending.contains_key(&1), "must be in pending");

    // t=1: timer fires at same tick → not past debounce (0 < DEBOUNCE_TICKS)
    store.on_timer(Tick(1), EpochSecs(0));
    assert!(store.get(1).is_none(), "still pending at same tick");

    // One tick short of the debounce window → still pending. Only exercises
    // something when the floor is above 1.
    if DEBOUNCE_TICKS > 1 {
        store.on_timer(Tick(DEBOUNCE_TICKS), EpochSecs(0));
        assert!(store.get(1).is_none(), "still pending one tick short of debounce");
    }

    // t = 1 + DEBOUNCE_TICKS: timer fires past debounce → promote
    store.on_timer(Tick(1 + DEBOUNCE_TICKS), EpochSecs(0));
    let s = store.get(1).expect("must be Running after debounce");
    assert_eq!(s.status, Status::Running);
    assert_eq!(s.msg, "sleep 5");
    assert_eq!(s.kind, Kind::Command);
    assert_eq!(s.repo, "myrepo");
    assert!(!store.pending.contains_key(&1), "pending cleared after promotion");
}

#[test]
fn on_timer_reports_observation_changes_for_snapshot_persistence() {
    // The return value drives snapshot persistence in the plugin runtime:
    // true exactly when an observation mutated (promotion or Done-flip),
    // false on a quiet tick — so late-spawned instances converge without
    // per-tick snapshot churn.
    let mut store = CommandStore::default();
    let cmd = vec!["cargo".to_string(), "test".to_string()];

    assert!(!store.on_timer(Tick(1), EpochSecs(0)).changed, "empty store: quiet tick");

    store.on_command_changed(1, &cmd, true, Some("/w/repo"), 1);
    let promote_tick = 1 + DEBOUNCE_TICKS;
    assert!(store.on_timer(Tick(promote_tick), EpochSecs(0)).changed, "debounced promotion mutates the store");
    assert!(!store.on_timer(Tick(promote_tick + 1), EpochSecs(0)).changed, "already Running: quiet tick");

    let leave_tick = promote_tick + 2;
    store.on_command_changed(1, &[], false, None, leave_tick); // leaves foreground
    let done_tick = leave_tick + DEBOUNCE_TICKS;
    assert!(store.on_timer(Tick(done_tick), EpochSecs(0)).changed, "confirmed Done-flip mutates the store");
    assert!(!store.on_timer(Tick(done_tick + 1), EpochSecs(0)).changed, "terminal Done: quiet tick");
}

// ── Test 2: fg blip filtered (real command then is_foreground=false before timer)

#[test]
fn fg_blip_cleared_before_timer_never_becomes_running() {
    let mut store = CommandStore::default();
    let cmd = vec!["cargo".to_string(), "build".to_string()];

    // t=1: fg real command → pending
    store.on_command_changed(1, &cmd, true, None, 1);
    assert!(store.pending.contains_key(&1));

    // t=1: is_foreground=false (e.g. zellij reports bg) → clear pending
    store.on_command_changed(1, &[], false, None, 1);
    assert!(!store.pending.contains_key(&1), "pending cleared on return-to-shell");

    // t=5: timer fires — nothing to promote
    store.on_timer(Tick(5), EpochSecs(0));
    assert!(store.get(1).is_none(), "must never become Running");
}

// starship's ignore-set behavior (no pending, no Done) is pinned alongside
// the other shells in `ignore_set_covers_all_shells` below.

// direnv's per-prompt `direnv export <shell>` hook is back-to-the-prompt
// machinery (like starship), not a tracked command: it must neither open its
// own lifecycle nor clobber the real command that just finished on the pane.
#[test]
fn direnv_export_hook_is_ignored_like_a_prompt() {
    let mut store = CommandStore::default();

    // A real command runs and is promoted to Running.
    store.on_command_changed(1, &argv(&["cargo", "test"]), true, Some("/repo"), 1);
    let promote_tick = 1 + DEBOUNCE_TICKS;
    store.on_timer(Tick(promote_tick), EpochSecs(0));
    assert_eq!(store.get(1).unwrap().status, Status::Running);
    assert_eq!(store.get(1).unwrap().msg, "cargo test");

    // The shell prompt hook fires `direnv export zsh` as the next foreground
    // command. Being prompt machinery, it must confirm the prior command's
    // completion — NOT open a fresh "direnv" lifecycle that clobbers it.
    let direnv_tick = promote_tick + 1;
    store.on_command_changed(1, &argv(&["direnv", "export", "zsh"]), true, Some("/repo"), direnv_tick);
    assert!(!store.pending.contains_key(&1), "direnv export must not open a new command lifecycle");

    // Debounce → Done, still identified as the cargo test, not direnv.
    store.on_timer(Tick(direnv_tick + DEBOUNCE_TICKS), EpochSecs(0));
    let s = store.get(1).unwrap();
    assert_eq!(s.status, Status::Done);
    assert_eq!(s.msg, "cargo test", "the finished command is cargo test, not direnv");
}

// ── Test 4: Running → return-to-shell → Done

#[test]
fn running_to_return_to_shell_sets_done() {
    let mut store = CommandStore::default();
    let cmd = vec!["make".to_string()];

    // t=1: fg real command
    store.on_command_changed(1, &cmd, true, Some("/repo"), 1);
    // promote to Running after the debounce floor
    let promote_tick = 1 + DEBOUNCE_TICKS;
    store.on_timer(Tick(promote_tick), EpochSecs(0));
    assert_eq!(store.get(1).unwrap().status, Status::Running);

    // return-to-shell (is_foreground=false) → tentative, still Running
    let leave_tick = promote_tick + 1;
    store.on_command_changed(1, &[], false, None, leave_tick);
    assert_eq!(store.get(1).unwrap().status, Status::Running);
    // timer past debounce → Done
    let done_tick = leave_tick + DEBOUNCE_TICKS;
    store.on_timer(Tick(done_tick), EpochSecs(0));
    let s = store.get(1).unwrap();
    assert_eq!(s.status, Status::Done);
    assert_eq!(s.last_change_tick, done_tick);
}

// ── Test 5: on_exit(Some(0)) → Done; on_exit(Some(3)) → Error; dedupe

#[test]
fn on_exit_sets_status_and_dedupes() {
    let mut store = CommandStore::default();

    // Exit 0 → Done
    store.on_exit(1, Some(0), Tick(5), EpochSecs(0));
    let s = store.get(1).unwrap();
    assert_eq!(s.status, Status::Done);

    // Repeated identical exit → no-op (tick unchanged)
    store.on_exit(1, Some(0), Tick(10), EpochSecs(0));
    let s = store.get(1).unwrap();
    assert_eq!(s.last_change_tick, 5, "repeated identical exit must be a no-op");

    // Pane 2: nonzero exit → Error
    store.on_exit(2, Some(3), Tick(6), EpochSecs(0));
    let s = store.get(2).unwrap();
    assert_eq!(s.status, Status::Error);

    // Repeated identical exit for pane 2 → no-op
    store.on_exit(2, Some(3), Tick(99), EpochSecs(0));
    assert_eq!(store.get(2).unwrap().last_change_tick, 6, "repeated identical exit must be a no-op");
}

#[test]
fn rerun_with_same_exit_code_is_not_swallowed_by_dedup() {
    // A held-open command pane (e.g. `zellij run`, or "rerun command pane")
    // keeps its id and stays live, so its `exited` dedup entry survives. When
    // the pane is RE-RUN and exits with the SAME code, the second exit must
    // still resolve to Done — otherwise the row is stuck Running forever and
    // `needs_ticks` keeps the timer armed (poll/CPU drain).
    let mut store = CommandStore::default();

    // First run: promote to Running, then exit 0 → Done.
    store.on_command_changed(7, &argv(&["sleep", "5"]), true, Some("/r"), 1);
    let promote1 = 1 + DEBOUNCE_TICKS;
    store.on_timer(Tick(promote1), EpochSecs(0));
    assert_eq!(store.get(7).unwrap().status, Status::Running);
    store.on_exit(7, Some(0), Tick(promote1 + 1), EpochSecs(0));
    assert_eq!(store.get(7).unwrap().status, Status::Done);

    // Re-run in the same (still-live) pane: back to Running.
    let rerun_tick = promote1 + 2;
    store.on_command_changed(7, &argv(&["sleep", "5"]), true, Some("/r"), rerun_tick);
    let promote2 = rerun_tick + DEBOUNCE_TICKS;
    store.on_timer(Tick(promote2), EpochSecs(0));
    assert_eq!(store.get(7).unwrap().status, Status::Running);

    // Second run exits with the SAME code — must resolve to Done, not stay Running.
    store.on_exit(7, Some(0), Tick(promote2 + 1), EpochSecs(0));
    assert_eq!(
        store.get(7).unwrap().status,
        Status::Done,
        "a re-run's exit must apply even when its code matches the prior run"
    );
    assert!(!store.needs_ticks(), "a finished re-run must not keep the timer armed");
}

// ── Test 6: basename of an absolute argv[0] path

#[test]
fn absolute_argv0_path_basename_used_for_command_and_repo() {
    let mut store = CommandStore::default();
    // Nix store path for cargo
    let cmd = vec!["/nix/store/abc123-cargo-1.0/bin/cargo".to_string(), "build".to_string()];

    store.on_command_changed(1, &cmd, true, Some("/home/user/myproject"), 1);
    store.on_timer(Tick(1 + DEBOUNCE_TICKS), EpochSecs(0));
    let s = store.get(1).expect("must be Running");
    assert_eq!(s.msg, "cargo build", "basename of nix path must be used");
    assert_eq!(s.kind, Kind::Build);
    assert_eq!(s.repo, "myproject", "repo must be basename of cwd");
}

// ── Test 7: prune drops dead panes from all maps

#[test]
fn prune_drops_dead_panes_from_all_maps() {
    let mut store = CommandStore::default();

    // Set up pane 1: pending (quiet — vim is interactive; prune must see it too)
    store.on_command_changed(1, &["vim".to_string()], true, None, 1);
    // Set up pane 2: resolved Running
    store.on_command_changed(2, &["cargo".to_string()], true, None, 1);
    store.on_timer(Tick(1 + DEBOUNCE_TICKS), EpochSecs(0));
    // Set up pane 3: has exit record
    store.on_exit(3, Some(0), Tick(1), EpochSecs(0));

    // Keep only pane 2
    let live: HashSet<u32> = [2].into_iter().collect();
    store.prune(&live);

    assert!(store.get(1).is_none(), "pane 1 resolved must be pruned");
    assert!(!store.pending.contains_key(&1), "pane 1 pending must be pruned");
    assert!(store.get(2).is_some(), "pane 2 must survive");
    assert!(store.get(3).is_none(), "pane 3 resolved must be pruned");
    assert!(!store.exited.contains_key(&3), "pane 3 exited must be pruned");
}

// ── Test 8: needs_ticks

#[test]
fn needs_ticks_reflects_state() {
    let mut store = CommandStore::default();
    assert!(!store.needs_ticks(), "empty store → false");

    // Add a pending entry (a promotable job — an interactive command like
    // vim records only a QUIET pending, which must never arm the timer).
    store.on_command_changed(1, &["sleep".to_string(), "30".to_string()], true, None, 1);
    assert!(store.needs_ticks(), "true while pending");

    // Promote to Running
    let promote_tick = 1 + DEBOUNCE_TICKS;
    store.on_timer(Tick(promote_tick), EpochSecs(0));
    assert!(store.needs_ticks(), "true while Running");

    // Return to shell → tentative; still active (Running) until debounce.
    let leave_tick = promote_tick + 1;
    store.on_command_changed(1, &[], false, None, leave_tick);
    assert!(store.needs_ticks(), "still active until the debounce window flips it to Done");

    // Timer past debounce → Done (no pending, no Running).
    store.on_timer(Tick(leave_tick + DEBOUNCE_TICKS), EpochSecs(0));
    assert!(!store.needs_ticks(), "false once Done (no pending, no Running)");
}

// ── Additional edge cases ──

#[test]
fn return_to_shell_on_idle_pane_leaves_no_done() {
    // A starship blip on an idle prompt must NOT create a Done entry.
    let mut store = CommandStore::default();

    // Pane is idle (no resolved entry yet); return-to-shell arrives
    store.on_command_changed(1, &[], false, None, 1);
    assert!(store.get(1).is_none(), "idle + return-to-shell must not create Done");
}

#[test]
fn ignore_set_covers_all_shells() {
    let mut store = CommandStore::default();
    // All shell/prompt names in IGNORE_NAMES must be filtered. "starship" is
    // included because it fires a CommandChanged event before the real shell
    // prompt reappears — treating it as a command would cause a spurious Done.
    for shell in &["zsh", "bash", "fish", "sh", "dash", "starship"] {
        let cmd = vec![shell.to_string()];
        store.on_command_changed(1, &cmd, true, None, 1);
        assert!(!store.pending.contains_key(&1), "{} must not enter pending", shell);
        assert!(store.get(1).is_none(), "{} must leave no resolved state", shell);
    }
}

// ── Test: on_exit(None) → Done, ever_active=true

#[test]
fn on_exit_none_yields_done_and_ever_active() {
    let mut store = CommandStore::default();

    // A pane that exited without a recorded code (e.g. killed by signal)
    // → Done (not Error).
    store.on_exit(1, None, Tick(5), EpochSecs(0));
    let s = store.get(1).expect("must have a resolved entry after on_exit(None)");
    assert_eq!(s.status, Status::Done, "None exit_status must yield Done");
    // A fast `zellij run -- false` that never reached Running must still
    // render as active (✗), so ever_active must be true even for a pane
    // with no prior resolved entry.
    assert!(s.ever_active, "ever_active must be true for a pane with no prior resolved entry");
}

#[test]
fn on_exit_preserves_existing_repo_and_msg() {
    let mut store = CommandStore::default();
    // Set up Running state
    store.on_command_changed(1, &["cargo".to_string(), "test".to_string()], true, Some("/work/pinky"), 1);
    let promote_tick = 1 + DEBOUNCE_TICKS;
    store.on_timer(Tick(promote_tick), EpochSecs(0));
    assert_eq!(store.get(1).unwrap().status, Status::Running);
    assert_eq!(store.get(1).unwrap().repo, "pinky");
    assert_eq!(store.get(1).unwrap().msg, "cargo test");
    assert_eq!(store.get(1).unwrap().kind, Kind::Test);

    // Exit 0 → Done, but repo and msg preserved
    store.on_exit(1, Some(0), Tick(promote_tick + 1), EpochSecs(0));
    let s = store.get(1).unwrap();
    assert_eq!(s.status, Status::Done);
    assert_eq!(s.repo, "pinky", "repo must be preserved");
    assert_eq!(s.msg, "cargo test", "msg must be preserved");
}

// ── A: agent binaries are push-tracked, never command-tracked ──

#[test]
fn agent_foreground_commands_are_not_tracked() {
    // Push-instrumented agents report their status via the push pipe. Their
    // foreground command must leave NO command-store trace — otherwise
    // Zellij's CommandChanged churn (agent → tool subprocess → agent)
    // flickers the row between Running and Done and rewrites its message.
    // The set of suppressed agents is exactly the push adapters (see the
    // `agent_names_match_push_adapter_sources` guard); Gemini is NOT one —
    // see `gemini_foreground_command_is_tracked`.
    for agent in &["claude", "codex", "opencode", "pi", "omp"] {
        let mut store = CommandStore::default();
        store.on_command_changed(1, &[agent.to_string()], true, Some("/work/repo"), 1);
        assert!(!store.pending.contains_key(&1), "{agent} must not enter pending");
        store.on_timer(Tick(2), EpochSecs(0));
        assert!(store.get(1).is_none(), "{agent} must leave no resolved command state");
    }
}

#[test]
fn gemini_foreground_command_is_tracked() {
    // Gemini has no push adapter (the shipped scope is Claude, Codex,
    // Opencode, pi, and omp), so unlike them it is *observed* via command-tracking
    // rather than suppressed — otherwise its panes would show nothing at
    // all. It carries its own `Kind::Gemini` source so it renders with the
    // gemini mark.
    let mut store = CommandStore::default();
    store.on_command_changed(1, &["gemini".to_string()], true, Some("/work/repo"), 1);
    store.on_timer(Tick(1 + DEBOUNCE_TICKS), EpochSecs(0));
    let s = store.get(1).expect("gemini must leave a resolved command observation");
    assert_eq!(s.status, Status::Running);
    assert_eq!(s.kind, Kind::Gemini);
}

// ── B: leaving the foreground is debounced before flipping to Done ──

#[test]
fn leaving_foreground_debounces_before_marking_done() {
    let mut store = CommandStore::default();
    store.on_command_changed(1, &["make".to_string()], true, Some("/repo"), 1);
    let promote_tick = 1 + DEBOUNCE_TICKS;
    store.on_timer(Tick(promote_tick), EpochSecs(0));
    assert_eq!(store.get(1).unwrap().status, Status::Running);

    // Return-to-shell: tentative — must still read Running this instant.
    let leave_tick = promote_tick + 1;
    store.on_command_changed(1, &[], false, None, leave_tick);
    assert_eq!(store.get(1).unwrap().status, Status::Running, "leaving the foreground must not flip to Done instantly");

    // Timer past the debounce window → now Done.
    let done_tick = leave_tick + DEBOUNCE_TICKS;
    store.on_timer(Tick(done_tick), EpochSecs(0));
    let s = store.get(1).unwrap();
    assert_eq!(s.status, Status::Done);
    assert_eq!(s.last_change_tick, done_tick);
}

#[test]
fn brief_foreground_drop_replaced_by_command_never_shows_done() {
    // A pane that briefly drops out of the foreground then immediately runs
    // another real command (e.g. a wrapper spawning a child) must never show
    // a spurious Done in between.
    let mut store = CommandStore::default();
    store.on_command_changed(1, &["make".to_string()], true, Some("/repo"), 1);
    let promote_tick = 1 + DEBOUNCE_TICKS;
    store.on_timer(Tick(promote_tick), EpochSecs(0));
    assert_eq!(store.get(1).unwrap().status, Status::Running);

    let blip_tick = promote_tick + 1;
    store.on_command_changed(1, &[], false, None, blip_tick);
    store.on_command_changed(1, &["rg".to_string(), "needle".to_string()], true, Some("/repo"), blip_tick);

    store.on_timer(Tick(blip_tick + DEBOUNCE_TICKS), EpochSecs(0));
    assert_eq!(
        store.get(1).unwrap().status,
        Status::Running,
        "a brief fg drop replaced by a new command must never surface Done"
    );
}

// ── C: an empty/unknown foreground command never becomes a blank row ──

#[test]
fn empty_foreground_command_is_never_promoted() {
    let mut store = CommandStore::default();
    store.on_command_changed(1, &[], true, Some("/repo"), 1);
    assert!(!store.pending.contains_key(&1), "empty fg argv must not enter pending");
    store.on_timer(Tick(2), EpochSecs(0));
    assert!(store.get(1).is_none(), "empty fg command must leave no resolved state (no blank Running row)");
}

#[test]
fn unclassifiable_foreground_argv_touches_no_bookkeeping() {
    // An argv `classify` renders to nothing (here: control chars that
    // sanitize away) is no evidence about the pane. In particular it must
    // not cancel an armed Running→Done confirm: nothing would ever re-arm
    // it, and the row would stick Running forever.
    let mut store = CommandStore::default();
    store.on_command_changed(1, &argv(&["make"]), true, Some("/repo"), 1);
    let promote_tick = 1 + DEBOUNCE_TICKS;
    store.on_timer(Tick(promote_tick), EpochSecs(0));
    assert_eq!(store.get(1).unwrap().status, Status::Running);

    // The command leaves the foreground → tentative-done armed…
    store.on_command_changed(1, &[], false, None, promote_tick + 1);
    // …then an unclassifiable fg argv arrives. It must leave the armed
    // confirm alone.
    store.on_command_changed(1, &argv(&["\u{1b}"]), true, Some("/repo"), promote_tick + 1);
    store.on_timer(Tick(promote_tick + 1 + DEBOUNCE_TICKS), EpochSecs(0));
    assert_eq!(
        store.get(1).unwrap().status,
        Status::Done,
        "the armed Running→Done confirm must survive an unclassifiable fg argv"
    );
}

// ── Done TTL recede, epoch stamping, easing-safe promotion ──

#[test]
fn done_recedes_to_idle_after_ttl_and_reports_the_recede() {
    let mut s = CommandStore::default();
    s.on_command_changed(1, &argv(&["cargo", "build"]), true, None, 0);
    s.on_timer(Tick(DEBOUNCE_TICKS), EpochSecs(100)); // promote at debounce
    s.on_command_changed(1, &argv(&["zsh"]), true, None, 3); // back to prompt
    let done_tick = DEBOUNCE_TICKS + 3;
    s.on_timer(Tick(done_tick), EpochSecs(200)); // confirm Done
    assert_eq!(s.get(1).unwrap().status, Status::Done);
    assert_eq!(s.get(1).unwrap().completed_epoch_s, Some(200), "stamped at completion");

    let before = s.on_timer(Tick(done_tick + DONE_TTL_TICKS - 1), EpochSecs(300));
    assert!(before.receded.is_empty(), "still inside the TTL window");
    assert_eq!(s.get(1).unwrap().status, Status::Done);

    let after = s.on_timer(Tick(done_tick + DONE_TTL_TICKS), EpochSecs(301));
    assert_eq!(s.get(1).unwrap().status, Status::Idle, "receded");
    assert!(s.get(1).unwrap().ever_active, "idle row stays a muted row, not removed");
    assert!(after.changed);
    assert_eq!(after.receded.len(), 1);
    assert_eq!(after.receded[0].1.status, Status::Done, "the receded obs is the completion");
    assert_eq!(after.receded[0].1.completed_epoch_s, Some(200), "original stamp rides along");
}

#[test]
fn error_is_exempt_from_ttl_but_counts_nothing_toward_arming() {
    let mut s = CommandStore::default();
    s.on_exit(1, Some(2), Tick(5), EpochSecs(100));
    let r = s.on_timer(Tick(5 + DONE_TTL_TICKS + 10), EpochSecs(200));
    assert_eq!(s.get(1).unwrap().status, Status::Error, "errors persist");
    assert!(r.receded.is_empty());
    assert!(!s.has_done_awaiting_recede(), "Error must not pin the timer");
}

#[test]
fn done_awaiting_recede_arms_until_ttl_fires() {
    let mut s = CommandStore::default();
    s.on_exit(1, Some(0), Tick(5), EpochSecs(100));
    assert!(s.has_done_awaiting_recede());
    s.on_timer(Tick(5 + DONE_TTL_TICKS), EpochSecs(200));
    assert!(!s.has_done_awaiting_recede());
}

#[test]
fn promotion_preserves_running_since_for_same_command() {
    // Zellij re-reporting a still-foreground command must not reset the
    // "entered Running" tick, or a long-runner never eases (spec §8).
    let mut s = CommandStore::default();
    s.on_command_changed(1, &argv(&["cargo", "build"]), true, None, 0);
    s.on_timer(Tick(DEBOUNCE_TICKS), EpochSecs(100));
    let t0 = s.get(1).unwrap().last_change_tick;
    s.on_command_changed(1, &argv(&["cargo", "build"]), true, None, 50); // re-report
    let r = s.on_timer(Tick(50 + DEBOUNCE_TICKS), EpochSecs(150)); // re-promote
    assert_eq!(s.get(1).unwrap().last_change_tick, t0, "same command keeps its start tick");
    assert!(!r.changed, "identical re-promotion stores an identical observation — no snapshot write");
}

#[test]
fn promotion_over_a_done_reports_the_displaced_completion() {
    let mut s = CommandStore::default();
    s.on_exit(1, Some(0), Tick(5), EpochSecs(100)); // Done sitting on the pane
    s.on_command_changed(1, &argv(&["make"]), true, None, 6);
    let r = s.on_timer(Tick(6 + DEBOUNCE_TICKS), EpochSecs(200));
    assert_eq!(r.receded.len(), 1, "the old Done left the card via overwrite");
    assert_eq!(r.receded[0].1.status, Status::Done);
    assert_eq!(s.get(1).unwrap().status, Status::Running);
}

#[test]
fn bare_exit_replay_after_recede_never_resurrects() {
    // Level-triggered exits: every PaneUpdate re-delivers a held pane's exit.
    // After the TTL recede, those replays must be inert — no Done flap, no
    // fresh completion stamp.
    let mut s = CommandStore::default();
    s.on_exit(9, Some(0), Tick(5), EpochSecs(100));
    s.on_timer(Tick(5 + DONE_TTL_TICKS), EpochSecs(200)); // recede
    assert_eq!(s.get(9).unwrap().status, Status::Idle);
    s.on_exit(9, Some(0), Tick(5 + DONE_TTL_TICKS + 1), EpochSecs(300)); // manifest replay
    assert_eq!(s.get(9).unwrap().status, Status::Idle, "no resurrection");
    assert_eq!(s.get(9).unwrap().completed_epoch_s, None, "no fresh stamp");
}

#[test]
fn fresh_instance_exit_replay_of_displayed_completion_is_inert() {
    // A freshly-spawned instance (empty `exited` dedup) receives the
    // level-triggered exit replay for a held pane whose completion it
    // already shows from the loaded snapshot. That replay is not news:
    // it must not push the still-displayed completion into `receded`
    // (a ghost ledger entry — the card never changed), must not re-stamp
    // `completed_epoch_s = now` (a duplicate surviving the nearest-
    // neighbor merge once the delta exceeds MERGE_WINDOW_S), and must not
    // bump `last_change_tick` (bumping would postpone the Done TTL
    // forever under repeated replays).
    for (code, status) in [(Some(0), Status::Done), (Some(2), Status::Error)] {
        let mut s = CommandStore::default();
        let obs = TrackedObservation {
            exit_code: code,
            completed_epoch_s: Some(100),
            ..TrackedObservation::command(status, "repo".into(), "make".into(), Kind::Command, 5)
        };
        s.insert_snapshot_observation(9, obs);

        let receded = s.on_exit(9, code, Tick(50), EpochSecs(999));
        assert!(receded.is_none(), "{status:?}: an identical replay must not ghost-ledger");
        let got = s.get(9).unwrap();
        assert_eq!(got.status, status, "{status:?}: unchanged");
        assert_eq!(got.completed_epoch_s, Some(100), "{status:?}: original stamp survives");
        assert_eq!(got.last_change_tick, 5, "{status:?}: no tick bump — the TTL clock must keep running");

        // The dedup map is primed: a second identical replay no-ops too.
        let receded = s.on_exit(9, code, Tick(51), EpochSecs(1000));
        assert!(receded.is_none(), "{status:?}: dedup primed after the first swallow");
        assert_eq!(s.get(9).unwrap().completed_epoch_s, Some(100));
    }
}

#[test]
fn different_exit_code_on_displayed_completion_still_displaces() {
    // Counter-case: a DIFFERENT exit code against a non-pending completion
    // is a genuine new outcome (a held run-pane re-run whose fresh
    // `CommandChanged` was missed or hasn't landed) — it must displace the
    // old completion (receding it to the ledger) and stamp the new one.
    let mut s = CommandStore::default();
    let obs = TrackedObservation {
        exit_code: Some(0),
        completed_epoch_s: Some(100),
        ..TrackedObservation::command(Status::Done, "repo".into(), "make".into(), Kind::Command, 5)
    };
    s.insert_snapshot_observation(9, obs);

    let receded = s.on_exit(9, Some(2), Tick(50), EpochSecs(999)).expect("the displayed Done leaves via displacement");
    assert_eq!(receded.status, Status::Done);
    assert_eq!(receded.completed_epoch_s, Some(100));
    let got = s.get(9).unwrap();
    assert_eq!(got.status, Status::Error);
    assert_eq!(got.exit_code, Some(2));
    assert_eq!(got.completed_epoch_s, Some(999), "the new outcome stamps fresh");
}

#[test]
fn exit_before_promotion_wears_the_pending_commands_label() {
    // A run-pane command can exit inside the debounce window (fast command,
    // or the manifest exit landing first) — before promotion ever inserted
    // an observation. The completion must wear the pending run's identity
    // (command, kind, cwd-derived repo — exactly what promotion would have
    // stamped), never a blank Kind::Command row.
    let mut s = CommandStore::default();
    s.on_command_changed(1, &argv(&["cargo", "build"]), true, Some("/work/myrepo"), 1);
    s.on_exit(1, Some(1), Tick(2), EpochSecs(100)); // beats the debounce promotion
    let got = s.get(1).unwrap();
    assert_eq!(got.status, Status::Error);
    assert_eq!(got.msg, "cargo build", "labeled with the run that exited");
    assert_eq!(got.kind, Kind::Build);
    assert_eq!(got.repo, "myrepo", "repo derived from the pending cwd, like promotion");
    assert_eq!(got.exit_code, Some(1));
    assert_eq!(got.completed_epoch_s, Some(100));
}

#[test]
fn rerun_exit_before_promotion_does_not_wear_the_previous_runs_label() {
    // First run finishes as `cargo test` (Done). A re-run of `cargo build`
    // in the same held pane exits before its debounce promotion: the
    // failure must read "cargo build", not resurrect "cargo test" — and
    // the displaced Done still hands off to the ledger under ITS label.
    let mut s = CommandStore::default();
    s.on_command_changed(1, &argv(&["cargo", "test"]), true, Some("/work/myrepo"), 1);
    let promote = 1 + DEBOUNCE_TICKS;
    s.on_timer(Tick(promote), EpochSecs(100));
    s.on_exit(1, Some(0), Tick(promote + 1), EpochSecs(200));
    assert_eq!(s.get(1).unwrap().status, Status::Done);
    assert_eq!(s.get(1).unwrap().msg, "cargo test");

    let rerun = promote + 2;
    s.on_command_changed(1, &argv(&["cargo", "build"]), true, Some("/work/myrepo"), rerun);
    let receded = s.on_exit(1, Some(101), Tick(rerun + 1), EpochSecs(300)).expect("the old Done is displaced");
    assert_eq!(receded.status, Status::Done);
    assert_eq!(receded.msg, "cargo test", "the ledgered completion is the OLD run");
    let got = s.get(1).unwrap();
    assert_eq!(got.status, Status::Error);
    assert_eq!(got.msg, "cargo build", "the failure wears the NEW run's label");
    assert_eq!(got.kind, Kind::Build);
    assert_eq!(got.completed_epoch_s, Some(300));
}

#[test]
fn rerun_with_command_changed_after_recede_applies_its_exit() {
    // A genuine new lifecycle (CommandChanged → pending) re-lights the pane
    // even if its exit lands before the debounce promotion.
    let mut s = CommandStore::default();
    s.on_exit(9, Some(0), Tick(5), EpochSecs(100));
    s.on_timer(Tick(5 + DONE_TTL_TICKS), EpochSecs(200)); // recede
    let t = 5 + DONE_TTL_TICKS + 2;
    s.on_command_changed(9, &argv(&["make"]), true, None, t); // new run opens
    s.on_exit(9, Some(0), Tick(t + 1), EpochSecs(300)); // exits pre-promotion
    assert_eq!(s.get(9).unwrap().status, Status::Done, "new run's completion applies");
    assert_eq!(s.get(9).unwrap().completed_epoch_s, Some(300));
}

// ── Debounce floor + the missed-exit-edge diagnosis ──

#[test]
fn sub_debounce_command_never_renders_running() {
    // Acceptance (spec §3.2): cd/ls-style instant commands never earn a line.
    let mut s = CommandStore::default();
    s.on_command_changed(1, &argv(&["cd"]), true, None, 0);
    s.on_command_changed(1, &argv(&["zsh"]), true, None, 0); // returns within the window
    let r = s.on_timer(Tick(DEBOUNCE_TICKS), EpochSecs(100));
    assert!(s.get(1).is_none(), "never promoted");
    assert!(!r.changed);
}

#[test]
fn missed_exit_edge_is_the_stale_running_path() {
    // DIAGNOSIS pin: if the back-to-shell CommandChanged never arrives, the
    // pending promotes and the row sticks Running forever — this is the
    // `running cd` screenshot. The floor bump narrows the window to ~2s; a
    // stuck row beyond that implies a missing Zellij edge, not a store bug.
    let mut s = CommandStore::default();
    s.on_command_changed(1, &argv(&["cd"]), true, None, 0);
    // no follow-up event at all
    s.on_timer(Tick(DEBOUNCE_TICKS), EpochSecs(100));
    assert_eq!(s.get(1).unwrap().status, Status::Running, "documented failure mode");
}

// ── Interactive commands: the Companion class (docs/activity-model.md) ──

#[test]
fn interactive_set_disjoint_from_prompt_and_agent_names() {
    // The four name lists carry four DIFFERENT contracts (prompt /
    // push-owned / quiet / remote), and a name drifting into two of them
    // silently re-creates the "opened nvim reads as returned-to-shell"
    // trap (issue #13).
    for name in DEFAULT_INTERACTIVE {
        assert!(!IGNORE_NAMES.contains(name), "{name} must not double as a shell-prompt name");
        assert!(!AGENT_NAMES.contains(name), "{name} must not double as a push-agent name");
        assert!(!DEFAULT_REMOTE.contains(name), "{name} must not double as a remote-session launcher");
    }
    for name in DEFAULT_REMOTE {
        assert!(!IGNORE_NAMES.contains(name), "{name} must not double as a shell-prompt name");
        assert!(!AGENT_NAMES.contains(name), "{name} must not double as a push-agent name");
    }
    // WRAPPERS is a different animal (a transparency list, not a
    // classification role) but must stay disjoint from ALL FOUR
    // membership lists: `effective_program` peels a wrapper away before
    // any membership check runs, so a name in both would be silently
    // invisible to its other list (a wrapped-away "interactive" name
    // would un-quiet; a wrapped-away shell would break the prompt).
    for name in WRAPPERS {
        assert!(
            !IGNORE_NAMES.contains(name)
                && !AGENT_NAMES.contains(name)
                && !DEFAULT_INTERACTIVE.contains(name)
                && !DEFAULT_REMOTE.contains(name),
            "{name} is peeled by effective_program — membership lists would never see it"
        );
    }
    for name in JS_RUNTIMES {
        assert!(
            !IGNORE_NAMES.contains(name)
                && !AGENT_NAMES.contains(name)
                && !DEFAULT_INTERACTIVE.contains(name)
                && !DEFAULT_REMOTE.contains(name),
            "{name} is a JS runtime host, not a membership-list name"
        );
    }
}

#[test]
fn display_first_token_is_the_exe_basename() {
    // The interactive sweep (`set_interactive_extras`) matches promoted
    // rows on the display's first whitespace token — sound only while
    // every display path leads with the peeled exe basename. Pin it
    // across every rule shape: table rules, python, the first-arg
    // fallback, and wrapper/env peeling.
    let cases: &[&[&str]] = &[
        &["cargo", "test", "core"],
        &["go", "build", "./..."],
        &["npm", "run", "dev"],
        &["pytest", "-q", "tests"],
        &["make", "deploy"],
        &["python", "-m", "pytest", "t.py"],
        &["python3.12", "app.py"],
        &["nvim", "README.md"],
        &["/usr/bin/htop"],
        &["sudo", "make", "install"],
        &["RUST_LOG=debug", "cargo", "build"],
        &["env", "FOO=1", "k9s"],
    ];
    for case in cases {
        let raw = argv(case);
        let (peeled, name) = effective_program(&raw);
        let (display, _) = classify(peeled);
        let first = display.split_whitespace().next().unwrap_or("");
        assert_eq!(first.trim_start_matches('-'), name, "display {display:?} must lead with the exe for {case:?}");
    }
}

#[test]
fn interactive_command_never_promotes_and_never_arms_the_timer() {
    let mut s = CommandStore::default();
    s.on_command_changed(1, &argv(&["nvim", "README.md"]), true, None, 0);
    assert!(!s.needs_ticks(), "a quiet pending must not pin the 1 Hz cadence");
    let r = s.on_timer(Tick(DEBOUNCE_TICKS * 10), EpochSecs(100));
    assert!(s.get(1).is_none(), "never promoted to a Running row");
    assert!(!r.changed);
    assert_eq!(
        s.quiet_identity(1),
        Some(("nvim README.md", Kind::Command)),
        "identity is recorded for the muted label and exit labeling"
    );
}

#[test]
fn interactive_over_running_flips_prior_command_done() {
    // `cargo build` finished and nvim was opened in the same pane: the
    // build row must flip Done via the same tentative-done debounce the
    // shell-return path uses.
    let mut s = CommandStore::default();
    s.on_command_changed(1, &argv(&["cargo", "build"]), true, None, 0);
    s.on_timer(Tick(DEBOUNCE_TICKS), EpochSecs(100));
    assert_eq!(s.get(1).unwrap().status, Status::Running);
    s.on_command_changed(1, &argv(&["nvim"]), true, None, DEBOUNCE_TICKS + 1);
    s.on_timer(Tick(DEBOUNCE_TICKS * 2 + 1), EpochSecs(200));
    let obs = s.get(1).unwrap();
    assert_eq!(obs.status, Status::Done, "prior Running command completed");
    assert_eq!(obs.msg, "cargo build");
    assert_eq!(s.quiet_identity(1), Some(("nvim", Kind::Command)));
}

#[test]
fn held_pane_interactive_exit_labels_from_quiet_pending() {
    // `zellij run -- nvim`, editor closed: the manifest exit must wear the
    // quiet pending's identity — never a blank Done row.
    let mut s = CommandStore::default();
    s.on_command_changed(1, &argv(&["nvim"]), true, Some("/w/proj"), 0);
    s.on_exit(1, Some(0), Tick(50), EpochSecs(1000));
    let obs = s.get(1).unwrap();
    assert_eq!(obs.status, Status::Done);
    assert_eq!(obs.msg, "nvim", "completion labeled from the quiet pending");
    assert_eq!(obs.repo, "proj");
    assert_eq!(s.quiet_identity(1), None, "exit consumed the pending");
}

#[test]
fn childless_interactive_root_still_records_quiet_pending() {
    // `zellij run -- nvim`: the editor IS the pane root, and a childless
    // root reports `is_foreground=false` (the flag only encodes "the root
    // has a child" — see `is_shell_prompt`). That report is the editor
    // alive, not a return to the prompt: the quiet pending must form
    // anyway, or the held pane's exit inserts the blank Done row the
    // activity model promises never happens (`docs/activity-model.md` §5).
    let mut s = CommandStore::default();
    s.on_command_changed(1, &argv(&["nvim"]), false, Some("/w/proj"), 0);
    assert_eq!(
        s.quiet_identity(1),
        Some(("nvim", Kind::Command)),
        "muted label available while the run-pane editor is open"
    );
    assert!(!s.needs_ticks(), "an open editor never pins the timer");
    s.on_timer(Tick(DEBOUNCE_TICKS), EpochSecs(100));
    assert!(s.get(1).is_none(), "quiet pending never promotes to Running");

    s.on_exit(1, Some(0), Tick(50), EpochSecs(1000));
    let obs = s.get(1).unwrap();
    assert_eq!(obs.status, Status::Done);
    assert_eq!(obs.msg, "nvim", "exit labeled — never a blank row");
    assert_eq!(obs.repo, "proj");
}

#[test]
fn interactive_commands_are_not_prompts_and_not_agents() {
    // The prompt contract is untouched: opening an editor must not read
    // as "returned to shell" (which exit-clears pushed agent statuses) and
    // must not vouch for an agent (grace-clock cancel).
    for name in ["nvim", "less", "htop"] {
        assert!(!is_shell_prompt(&argv(&[name])));
        assert!(!is_agent_command(&argv(&[name])));
    }
}

#[test]
fn shell_return_discards_quiet_pending() {
    let mut s = CommandStore::default();
    s.on_command_changed(1, &argv(&["nvim"]), true, None, 0);
    s.on_command_changed(1, &argv(&["zsh"]), true, None, 5);
    assert_eq!(s.quiet_identity(1), None, "back at the prompt — label gone");
    assert!(s.get(1).is_none(), "no row was ever created");
}

#[test]
fn sweep_skips_a_row_already_leaving_the_foreground() {
    // gdb promoted to Running, then returned to the shell — its
    // tentative-done is armed. A config.v1 naming gdb interactive that
    // lands inside the debounce window must NOT sweep the row: the pane is
    // back at the prompt, so demoting to Idle and reconstructing a quiet
    // pending would ghost a muted `gdb` label that nothing ever clears
    // (the shell-return CommandChanged already fired — edge-triggered,
    // never replayed). Let the armed confirm flip Running→Done normally.
    let mut s = CommandStore::default();
    s.on_command_changed(1, &argv(&["gdb"]), true, None, 0);
    s.on_timer(Tick(DEBOUNCE_TICKS), EpochSecs(100));
    assert_eq!(s.get(1).unwrap().status, Status::Running);
    s.on_command_changed(1, &argv(&["zsh"]), true, None, DEBOUNCE_TICKS + 1);

    s.set_interactive_extras(["gdb"]);
    assert_eq!(s.quiet_identity(1), None, "no ghost label for a prompt pane");
    assert_eq!(s.get(1).unwrap().status, Status::Running, "left for the confirm");

    s.on_timer(Tick(DEBOUNCE_TICKS * 2 + 1), EpochSecs(200));
    assert_eq!(s.get(1).unwrap().status, Status::Done, "real completion lands");
}

#[test]
fn set_interactive_extras_sweeps_promoted_rows_level_triggered() {
    // gdb is not in the defaults: it promotes to Running. Adding it as an
    // extra must demote the row NOW — a TUI fires no further
    // CommandChanged until it exits, so the sweep is the only edge.
    let mut s = CommandStore::default();
    s.on_command_changed(1, &argv(&["gdb"]), true, None, 0);
    s.on_timer(Tick(DEBOUNCE_TICKS), EpochSecs(100));
    assert_eq!(s.get(1).unwrap().status, Status::Running);

    let changed = s.set_interactive_extras(["gdb"]);
    assert!(changed);
    assert_eq!(s.get(1).unwrap().status, Status::Idle, "demoted, not ledgered");
    assert!(!s.needs_ticks());
    // Promotion consumed the pending, so the sweep RECONSTRUCTS the quiet
    // pending from the observation — the swept state must be identical to
    // the intake state: muted label available, exits labeled.
    assert_eq!(s.quiet_identity(1), Some(("gdb", Kind::Command)), "demote reconstructs the quiet pending");
    // …and un-quieting is symmetric even for a swept row: the
    // reconstructed pending flips promotable and re-promotes.
    let changed = s.set_interactive_extras([]);
    assert!(changed);
    s.on_timer(Tick(DEBOUNCE_TICKS * 3), EpochSecs(300));
    assert_eq!(s.get(1).unwrap().status, Status::Running, "swept row re-promotes after the extra is removed");
    let changed = s.set_interactive_extras(["gdb"]);
    assert!(changed, "re-quieting demotes again");

    // Symmetric: clearing the extras un-quiets a pending, which then
    // promotes on the next tick.
    s.on_command_changed(2, &argv(&["gdb"]), true, None, 10);
    assert_eq!(s.quiet_identity(2), Some(("gdb", Kind::Command)));
    let changed = s.set_interactive_extras([]);
    assert!(changed, "pending flipped promotable");
    s.on_timer(Tick(10 + DEBOUNCE_TICKS), EpochSecs(200));
    assert_eq!(s.get(2).unwrap().status, Status::Running, "un-quieted and promoted");
}

#[test]
fn set_remote_extras_composes_defaults_and_extras() {
    // "distrobox" is not in DEFAULT_REMOTE: an ordinary command until it's
    // added as an extra, then it earns the Remote presentation — using
    // whatever display `classify` gave it (no host-extraction bonus).
    let mut s = CommandStore::default();
    s.on_command_changed(1, &argv(&["distrobox", "enter", "dev"]), true, None, 0);
    s.on_timer(Tick(DEBOUNCE_TICKS), EpochSecs(100));
    assert_eq!(s.get(1).unwrap().kind, Kind::Command);

    let changed = s.set_remote_extras(["distrobox"]);
    assert!(changed);
    assert_eq!(s.get(1).unwrap().kind, Kind::Remote, "already-promoted row re-kinds live");
    assert!(!s.needs_ticks(), "a steady remote row costs zero ticks");

    let changed = s.set_remote_extras([]);
    assert!(changed);
    assert_eq!(s.get(1).unwrap().kind, Kind::Command, "removing the extra reverts the kind");
}

#[test]
fn set_remote_extras_is_a_no_op_for_default_remote_names() {
    // A DEFAULT_REMOTE name already got its Kind from `classify`'s
    // dedicated branch (Remote or Command, by trailing-command shape) —
    // the extras sweep must never clobber that back to Remote.
    let mut s = CommandStore::default();
    s.on_command_changed(1, &argv(&["ssh", "box", "cargo", "build"]), true, None, 0);
    s.on_timer(Tick(DEBOUNCE_TICKS), EpochSecs(100));
    assert_eq!(s.get(1).unwrap().kind, Kind::Command, "trailing remote command stays a Job");
    s.set_remote_extras(["ssh"]);
    assert_eq!(s.get(1).unwrap().kind, Kind::Command, "ssh is a DEFAULT_REMOTE name — the sweep must not touch it");
}

#[test]
fn mosh_bootstrap_lands_on_the_client_label() {
    // Real mosh: a perl script whose bootstrap ssh carries a trailing
    // `-- mosh-server new …` (a Job, so the Remote pending is replaced),
    // then `mosh-client <ip> <port>`. There is no hostname to carry over —
    // the final label is honestly the client's IP, and it is Remote.
    let mut s = CommandStore::default();
    s.on_command_changed(1, &argv(&["mosh", "prod-db"]), true, None, 0);
    s.on_command_changed(
        1,
        &argv(&["ssh", "-n", "-tt", "prod-db", "--", "mosh-server", "new", "-c", "256"]),
        true,
        None,
        1,
    );
    s.on_command_changed(1, &argv(&["mosh-client", "1.2.3.4", "60001"]), true, None, 1);
    s.on_timer(Tick(1 + DEBOUNCE_TICKS), EpochSecs(100));
    let obs = s.get(1).unwrap();
    assert_eq!((obs.msg.as_str(), obs.kind), ("mosh-client 1.2.3.4", Kind::Remote));
}

#[test]
fn a_new_remote_session_never_inherits_the_previous_label() {
    // `ssh boxA` returns to the shell; `ssh boxB` starts inside the
    // tentative-Done window. boxB must wear its own name — label
    // inheritance across sessions would misattribute boxB's eventual
    // disconnect to boxA.
    let mut s = CommandStore::default();
    s.on_command_changed(1, &argv(&["ssh", "boxA"]), true, None, 0);
    s.on_timer(Tick(DEBOUNCE_TICKS), EpochSecs(100));
    s.on_command_changed(1, &argv(&["zsh"]), true, None, 3);
    s.on_command_changed(1, &argv(&["ssh", "boxB"]), true, None, 4);
    s.on_timer(Tick(4 + DEBOUNCE_TICKS), EpochSecs(100));
    assert_eq!(s.get(1).unwrap().msg, "ssh boxB");
}

#[test]
fn set_remote_extras_leaves_non_remote_kinds_alone() {
    // The sweep runs on every load and every config override, so it must
    // be a strict Remote↔non-Remote flip for names moving in or out of
    // the set — never a re-stamp of classify's Server/Test/Build kinds
    // (which would turn a steady dev-server row into a spinning Job).
    let mut s = CommandStore::default();
    s.on_command_changed(1, &argv(&["npm", "run", "dev"]), true, None, 0);
    s.on_command_changed(2, &argv(&["cargo", "test"]), true, None, 0);
    s.on_command_changed(3, &argv(&["cargo", "build"]), true, None, 0);
    s.on_command_changed(4, &argv(&["pytest"]), true, None, 0); // stays pending
    s.on_timer(Tick(DEBOUNCE_TICKS), EpochSecs(100));
    s.on_command_changed(4, &argv(&["pytest"]), true, None, DEBOUNCE_TICKS);
    assert!(!s.set_remote_extras([]), "empty extras: nothing observable changes");
    assert!(!s.set_remote_extras(["distrobox"]), "an extra no row uses: still nothing");
    assert_eq!(s.get(1).unwrap().kind, Kind::Server);
    assert_eq!(s.get(2).unwrap().kind, Kind::Test);
    assert_eq!(s.get(3).unwrap().kind, Kind::Build);
    assert!(!s.get(1).unwrap().animating(), "the dev server stays steady");
    s.on_timer(Tick(2 * DEBOUNCE_TICKS), EpochSecs(100));
    assert_eq!(s.get(4).unwrap().kind, Kind::Test, "a pending's kind survives the sweep");
}

#[test]
fn display_remote_keeps_scanning_options_after_the_destination() {
    // OpenSSH re-enters option parsing after the host, and mosh's
    // Getopt::Long accepts options anywhere — so post-destination options
    // are still a session, and only the first non-option token after the
    // destination starts a remote command.
    assert_eq!(classify(&argv(&["ssh", "prod-db", "-p", "2222"])), ("ssh prod-db".into(), Kind::Remote));
    assert_eq!(
        classify(&argv(&["ssh", "prod-db", "-N", "-L", "8080:localhost:80"])),
        ("ssh prod-db".into(), Kind::Remote)
    );
    assert_eq!(classify(&argv(&["mosh", "prod-db", "--predict", "adaptive"])), ("mosh prod-db".into(), Kind::Remote));
    assert_eq!(classify(&argv(&["ssh", "prod-db", "-t", "htop"])), ("ssh prod-db".into(), Kind::Command));
    // `--` ends options: what follows is the destination, then the command.
    assert_eq!(classify(&argv(&["ssh", "--", "prod-db"])), ("ssh prod-db".into(), Kind::Remote));
    assert_eq!(classify(&argv(&["ssh", "prod-db", "--", "cargo", "build"])), ("ssh prod-db".into(), Kind::Command));
    // getopt cluster semantics: the first value-taking letter either
    // owns the rest of the token or, when last, the next token.
    assert_eq!(display(&argv(&["ssh", "-4p", "2222", "prod-db"])), "ssh prod-db");
    assert_eq!(display(&argv(&["ssh", "-4C", "prod-db"])), "ssh prod-db");
    assert_eq!(display(&argv(&["ssh", "-lbob", "prod-db"])), "ssh prod-db", "attached value ending in a value letter");
    assert_eq!(display(&argv(&["ssh", "-Clbob", "prod-db"])), "ssh prod-db");
    assert_eq!(display(&argv(&["ssh", "-oBatchMode=yes", "prod-db"])), "ssh prod-db");
}

#[test]
fn remote_destination_keeps_ipv6_literals_whole() {
    // The `:port` strip belongs to the URI grammar only; a bare IPv6
    // literal has no port to strip and must survive intact.
    assert_eq!(classify(&argv(&["ssh", "::1"])), ("ssh ::1".into(), Kind::Remote));
    assert_eq!(display(&argv(&["ssh", "2001:db8::1"])), "ssh 2001:db8::1");
    assert_eq!(display(&argv(&["ssh", "user@[::1]"])), "ssh ::1");
    assert_eq!(display(&argv(&["ssh", "ssh://user@[::1]:2222/"])), "ssh ::1");
    assert_eq!(display(&argv(&["ssh", "ssh://prod-db:2222"])), "ssh prod-db");
    assert_eq!(classify(&argv(&["mosh-client", "::1", "60001"])), ("mosh-client ::1".into(), Kind::Remote));
    // et's non-URI `host:port` still strips (one colon), and a bracketed
    // IPv6 literal with a port unwraps outside the URI form too.
    assert_eq!(display(&argv(&["et", "user@prod-db:2022"])), "et prod-db");
    assert_eq!(display(&argv(&["et", "[::1]:2022"])), "et ::1");
}

#[test]
fn display_remote_uses_per_tool_option_tables() {
    // autossh's `-M <port>` is its defining option and takes a value; for
    // plain ssh `-M` is a bare flag — so the short-option table is per exe.
    assert_eq!(classify(&argv(&["autossh", "-M", "0", "prod-db"])), ("autossh prod-db".into(), Kind::Remote));
    assert_eq!(classify(&argv(&["ssh", "-M", "prod-db"])), ("ssh prod-db".into(), Kind::Remote));
    // et's and mosh's separated-value long options are skipped with their
    // value, so the real host is still the destination.
    assert_eq!(classify(&argv(&["et", "--jumphost", "bastion", "prod-db"])), ("et prod-db".into(), Kind::Remote));
    assert_eq!(display(&argv(&["et", "--jport", "2022", "prod-db:2022"])), "et prod-db");
    assert_eq!(classify(&argv(&["mosh", "--family", "inet", "prod-db"])), ("mosh prod-db".into(), Kind::Remote));
    // `--` alone, and `--` before both destination and command.
    assert_eq!(classify(&argv(&["ssh", "--"])), ("ssh".into(), Kind::Command));
    assert_eq!(classify(&argv(&["ssh", "--", "prod-db", "-p"])), ("ssh prod-db".into(), Kind::Command));
}

#[test]
fn remote_running_does_not_arm_the_timer() {
    // Mirrors `service_running_does_not_arm_the_timer`: a connected remote
    // session is steady — nothing animates, so it must not pin the 1 Hz
    // cadence (the whole point of `AGENTS.md`'s "never poll" rule).
    let mut s = CommandStore::default();
    s.on_command_changed(1, &argv(&["ssh", "prod-db"]), true, None, 0);
    assert!(s.needs_ticks(), "pending promotion still needs a tick");
    s.on_timer(Tick(DEBOUNCE_TICKS), EpochSecs(100));
    let obs = s.get(1).unwrap();
    assert_eq!((obs.status, obs.kind), (Status::Running, Kind::Remote));
    assert!(!s.needs_ticks(), "a steady remote session costs zero ticks");
    assert!(!obs.animating(), "a Running remote is not animating");
}

#[test]
fn service_running_does_not_arm_the_timer() {
    // A Running Server renders the steady mark — nothing animates, so it
    // must not pin the 1 Hz cadence (docs/activity-model.md §3). The
    // pending phase still arms (the promotion tick needs to fire).
    let mut s = CommandStore::default();
    s.on_command_changed(1, &argv(&["npm", "run", "dev"]), true, None, 0);
    assert!(s.needs_ticks(), "pending promotion still needs a tick");
    s.on_timer(Tick(DEBOUNCE_TICKS), EpochSecs(100));
    let obs = s.get(1).unwrap();
    assert_eq!((obs.status, obs.kind), (Status::Running, Kind::Server));
    assert!(!s.needs_ticks(), "a steady service costs zero ticks");
}

#[test]
fn service_done_confirm_still_arms_the_timer() {
    // The regression the service exclusion nearly shipped: `pending_done`
    // used to inherit its tick source from the Running row it debounces.
    // For a service that row no longer arms, so `pending_done` must count
    // in the predicate itself — a Ctrl-C'd dev server flips Done in ~2s,
    // not on the ≤60s Slow heartbeat.
    let mut s = CommandStore::default();
    s.on_command_changed(1, &argv(&["npm", "run", "dev"]), true, None, 0);
    s.on_timer(Tick(DEBOUNCE_TICKS), EpochSecs(100));
    assert!(!s.needs_ticks(), "steady while the server runs");

    // Ctrl-C: back to the shell arms the tentative-done…
    s.on_command_changed(1, &argv(&["zsh"]), true, None, DEBOUNCE_TICKS + 1);
    assert!(s.needs_ticks(), "the armed Done confirm is a scheduled one-shot — it needs ticks");
    // …which the debounce window then confirms, and the timer may disarm.
    s.on_timer(Tick(DEBOUNCE_TICKS * 2 + 1), EpochSecs(200));
    assert_eq!(s.get(1).unwrap().status, Status::Done, "a dead dev server is news");
    assert!(!s.needs_ticks());
}

#[test]
fn js_runtime_running_an_agent_script_is_that_agent() {
    // pi is `#!/usr/bin/env node`; before it retitles itself (and always
    // under bun, which never rewrites argv) the pane reads `node …/pi`.
    assert!(is_agent_command(&argv(&["node", "/usr/local/bin/pi"])));
    assert!(is_agent_command(&argv(&["node", "/home/u/.npm/bin/pi", "--model", "x"])));
    assert!(is_agent_command(&argv(&["bun", "--bun", "/home/u/.bun/bin/pi"])));
    // npm-installed Codex keeps a node wrapper alive as the pane's child.
    assert!(is_agent_command(&argv(&["node", "/usr/lib/node_modules/@openai/codex/bin/codex.js"])));
    assert!(is_agent_command(&argv(&["env", "FOO=1", "node", "/x/pi.mjs"])));
    // Anything not named after an agent classifies exactly as before.
    assert!(!is_agent_command(&argv(&["node", "server.js"])));
    assert!(!is_agent_command(&argv(&["node"])));
    // pnpm shims exec the bundle directly — a documented miss (the
    // process title still covers it once pi starts).
    assert!(!is_agent_command(&argv(&["node", "/x/dist/bundle/cli.js"])));
    // A value-taking option we don't model stays conservative: `x` is
    // read as the script, and it is not an agent.
    assert!(!is_agent_command(&argv(&["node", "-r", "x", "/x/bin/pi"])));
    assert!(!is_shell_prompt(&argv(&["node", "/x/bin/pi"])));
}

#[test]
fn js_runtime_agent_is_never_opened_as_a_command() {
    // Mirrors `a_wrapped_agent_is_still_suppressed`: past the debounce,
    // a node-hosted agent must still have no command lifecycle.
    let mut store = CommandStore::default();
    store.on_command_changed(1, &argv(&["node", "/usr/local/bin/pi"]), true, Some("/r"), 1);
    store.on_timer(Tick(1 + DEBOUNCE_TICKS), EpochSecs(0));
    assert!(store.get(1).is_none(), "a node-hosted agent must stay push-owned");
    // While `node server.js` is still tracked as an ordinary command.
    store.on_command_changed(2, &argv(&["node", "server.js"]), true, Some("/r"), 1);
    store.on_timer(Tick(2 + DEBOUNCE_TICKS), EpochSecs(0));
    assert!(store.get(2).is_some(), "a plain node script still opens a lifecycle");
}

#[test]
fn plain_node_script_still_classifies_as_a_command() {
    let cmd = argv(&["node", "server.js"]);
    let (peeled, name) = effective_program(&cmd);
    assert_eq!(name, "node");
    assert_eq!(peeled, &cmd[..]);
}

// ── Shell-hook exit reports (`zj_radar.exit.v1` → `on_exit_report`) ──

/// A pane whose `cargo build` was promoted to a Running row at tick 3.
fn store_running_cargo_build(pane: u32) -> CommandStore {
    let mut store = CommandStore::default();
    store.on_command_changed(pane, &argv(&["cargo", "build"]), true, Some("/w/repo"), 1);
    store.on_timer(Tick(1 + DEBOUNCE_TICKS), EpochSecs(0));
    assert_eq!(store.get(pane).unwrap().status, Status::Running);
    store
}

#[test]
fn exit_report_on_a_running_row_turns_it_error_with_the_code() {
    let mut store = store_running_cargo_build(1);
    assert!(store.on_exit_report(1, 101, &["cargo"], Tick(4), EpochSecs(50)));
    let s = store.get(1).unwrap();
    assert_eq!(s.status, Status::Error);
    assert_eq!(s.exit_code, Some(101));
    assert_eq!(s.completed_epoch_s, Some(50));
    assert_eq!(s.msg, "cargo build", "the row keeps the run's identity");
}

#[test]
fn exit_report_during_the_done_confirm_cancels_it_and_wins() {
    let mut store = store_running_cargo_build(1);
    // Back at the prompt: the tentative-done is armed.
    store.on_command_changed(1, &argv(&["zsh"]), false, None, 4);
    assert!(store.on_exit_report(1, 2, &["cargo"], Tick(4), EpochSecs(0)));
    // The confirm would have flipped Running→Done; it must not touch the Error.
    store.on_timer(Tick(4 + DEBOUNCE_TICKS), EpochSecs(0));
    let s = store.get(1).unwrap();
    assert_eq!((s.status, s.exit_code), (Status::Error, Some(2)));
}

#[test]
fn exit_report_before_the_shell_returns_is_not_re_promoted() {
    let mut store = store_running_cargo_build(1);
    // Zellij re-reports the still-foreground run (a same-command pending)…
    store.on_command_changed(1, &argv(&["cargo", "build"]), true, Some("/w/repo"), 4);
    // …and the report beats the prompt-return CommandChanged.
    assert!(store.on_exit_report(1, 1, &["cargo"], Tick(5), EpochSecs(0)));
    store.on_timer(Tick(5 + DEBOUNCE_TICKS), EpochSecs(0));
    store.on_command_changed(1, &argv(&["zsh"]), false, None, 8);
    store.on_timer(Tick(8 + DEBOUNCE_TICKS), EpochSecs(0));
    assert_eq!(store.get(1).unwrap().status, Status::Error);
}

#[test]
fn exit_report_after_the_done_confirm_turns_the_done_red() {
    let mut store = store_running_cargo_build(1);
    store.on_command_changed(1, &argv(&["bash"]), false, None, 4);
    store.on_timer(Tick(4 + DEBOUNCE_TICKS), EpochSecs(7));
    assert_eq!(store.get(1).unwrap().status, Status::Done);
    assert!(store.on_exit_report(1, 1, &["cargo"], Tick(7), EpochSecs(9)));
    let s = store.get(1).unwrap();
    assert_eq!((s.status, s.exit_code), (Status::Error, Some(1)));
    assert_eq!(s.completed_epoch_s, Some(7), "the Done's completion stamp stands");
    // Error is exempt from the Done TTL: it stays until the next command.
    store.on_timer(Tick(7 + DONE_TTL_TICKS + 1), EpochSecs(0));
    assert_eq!(store.get(1).unwrap().status, Status::Error);
}

#[test]
fn exit_report_for_another_program_is_dropped() {
    let mut store = store_running_cargo_build(1);
    assert!(!store.on_exit_report(1, 1, &["make"], Tick(4), EpochSecs(0)));
    assert_eq!(store.get(1).unwrap().status, Status::Running);
}

#[test]
fn late_exit_report_after_a_newer_command_started_is_dropped() {
    let mut store = store_running_cargo_build(1);
    store.on_command_changed(1, &argv(&["bash"]), false, None, 4);
    store.on_timer(Tick(4 + DEBOUNCE_TICKS), EpochSecs(0));
    // The next command is pending (not yet promoted) when the old report lands.
    store.on_command_changed(1, &argv(&["cargo", "test"]), true, Some("/w/repo"), 7);
    assert!(!store.on_exit_report(1, 1, &["cargo"], Tick(7), EpochSecs(0)));
    assert_eq!(store.get(1).unwrap().status, Status::Done);
}

#[test]
fn exit_report_without_a_row_or_on_a_receded_row_is_ignored() {
    let mut store = CommandStore::default();
    // No row at all: a command that finished inside the debounce, or an agent.
    assert!(!store.on_exit_report(1, 1, &["grep"], Tick(1), EpochSecs(0)));
    store.on_command_changed(2, &argv(&["claude"]), true, None, 1);
    store.on_timer(Tick(1 + DEBOUNCE_TICKS), EpochSecs(0));
    assert!(!store.on_exit_report(2, 1, &["claude"], Tick(4), EpochSecs(0)));
    assert!(store.get(2).is_none());
    // A Done that receded to Idle.
    let mut store = store_running_cargo_build(3);
    store.on_command_changed(3, &argv(&["bash"]), false, None, 4);
    store.on_timer(Tick(4 + DEBOUNCE_TICKS), EpochSecs(0));
    store.on_timer(Tick(4 + DEBOUNCE_TICKS + DONE_TTL_TICKS), EpochSecs(0));
    assert_eq!(store.get(3).unwrap().status, Status::Idle);
    assert!(!store.on_exit_report(3, 1, &["cargo"], Tick(200), EpochSecs(0)));
    assert_eq!(store.get(3).unwrap().status, Status::Idle);
}

#[test]
fn exit_report_never_overrides_a_decided_exit_or_a_zero_code() {
    let mut store = store_running_cargo_build(1);
    assert!(!store.on_exit_report(1, 0, &["cargo"], Tick(4), EpochSecs(0)));
    // A held pane's own exit already decided the outcome.
    store.on_exit(1, Some(0), Tick(4), EpochSecs(0));
    assert!(!store.on_exit_report(1, 1, &["cargo"], Tick(5), EpochSecs(0)));
    assert_eq!(store.get(1).unwrap().status, Status::Done);
}

#[test]
fn the_next_command_takes_the_row_from_a_reported_error() {
    let mut store = store_running_cargo_build(1);
    assert!(store.on_exit_report(1, 1, &["cargo"], Tick(4), EpochSecs(0)));
    store.on_command_changed(1, &argv(&["bash"]), false, None, 4);
    store.on_command_changed(1, &argv(&["cargo", "test"]), true, Some("/w/repo"), 6);
    let report = store.on_timer(Tick(6 + DEBOUNCE_TICKS), EpochSecs(0));
    assert_eq!(store.get(1).unwrap().status, Status::Running);
    assert_eq!(store.get(1).unwrap().exit_code, None);
    assert!(report.receded.iter().any(|(id, o)| *id == 1 && o.status == Status::Error), "the Error goes to the ledger");
}

#[test]
fn exit_report_program_key_matches_the_row_display() {
    // The hook's command line, peeled, names the row's first token.
    for line in [
        "cargo build", "sudo cargo build", "RUST_LOG=1 cargo build", "/usr/bin/cargo build",
        "cd crates/cli && cargo build", "cargo build 2>&1 | tee log",
    ] {
        let mut store = store_running_cargo_build(1);
        let programs = crate::exit::programs_of_command_line(line);
        assert!(store.on_exit_report(1, 1, &programs, Tick(4), EpochSecs(0)), "{line}");
    }
}

#[test]
fn a_compound_report_naming_other_programs_only_is_dropped() {
    let mut store = store_running_cargo_build(1);
    let programs = crate::exit::programs_of_command_line("cd nope && make");
    assert!(!store.on_exit_report(1, 1, &programs, Tick(4), EpochSecs(0)));
    assert_eq!(store.get(1).unwrap().status, Status::Running);
}

#[test]
fn a_later_segment_failing_never_paints_the_earlier_successful_row() {
    // `cargo build && ./target/debug/app`: the build succeeds, then `app`
    // takes the foreground and fails before it can be promoted to a row.
    let mut store = store_running_cargo_build(1);
    store.on_command_changed(1, &argv(&["./target/debug/app"]), true, Some("/w/repo"), 4);
    store.on_command_changed(1, &argv(&["zsh"]), false, None, 4);
    let programs = crate::exit::programs_of_command_line("cargo build && ./target/debug/app");
    assert!(!store.on_exit_report(1, 1, &programs, Tick(4), EpochSecs(0)), "app ran last, not cargo");
    store.on_timer(Tick(4 + DEBOUNCE_TICKS), EpochSecs(0));
    let s = store.get(1).unwrap();
    assert_eq!((s.status, s.exit_code), (Status::Done, None), "the build row stays a success");
}

#[test]
fn a_compound_line_whose_last_foreground_command_is_the_row_turns_it_red() {
    // `cd crates/cli && cargo test`: `cd` is a builtin (never a foreground
    // command), so `cargo` is the last program Zellij saw.
    let mut store = CommandStore::default();
    store.on_command_changed(1, &argv(&["cargo", "test"]), true, Some("/w/repo"), 1);
    store.on_timer(Tick(1 + DEBOUNCE_TICKS), EpochSecs(0));
    store.on_command_changed(1, &argv(&["zsh"]), false, None, 5);
    let programs = crate::exit::programs_of_command_line("cd crates/cli && cargo test");
    assert!(store.on_exit_report(1, 101, &programs, Tick(5), EpochSecs(0)));
    let s = store.get(1).unwrap();
    assert_eq!((s.status, s.exit_code), (Status::Error, Some(101)));
}

#[test]
fn a_rail_with_no_foreground_history_for_the_pane_still_applies_a_matching_report() {
    // A rail loaded from the snapshot mid-run has the Running row but has
    // never seen the pane's foreground: the other rules decide alone.
    let mut store = CommandStore::default();
    store.insert_snapshot_observation(
        1,
        TrackedObservation::command(Status::Running, "repo".into(), "cargo build".into(), Kind::Command, 0),
    );
    assert!(store.on_exit_report(1, 1, &["cargo"], Tick(1), EpochSecs(0)));
    assert_eq!(store.get(1).unwrap().status, Status::Error);
}

#[test]
fn a_fast_same_program_failure_never_repaints_an_earlier_done() {
    // `cargo build` succeeds: its row confirms Done with no exit code.
    let mut store = store_running_cargo_build(1);
    store.on_command_changed(1, &argv(&["bash"]), false, None, 4);
    store.on_timer(Tick(4 + DEBOUNCE_TICKS), EpochSecs(0));
    assert_eq!(store.get(1).unwrap().status, Status::Done);
    // Later, `cargo fmt --check` fails inside the debounce and Zellij never
    // saw it: no row, nothing pending. Its report names `cargo` too.
    assert!(!store.on_exit_report(1, 1, &["cargo"], Tick(20), EpochSecs(0)));
    let s = store.get(1).unwrap();
    assert_eq!((s.status, s.exit_code), (Status::Done, None), "the successful build stays Done");
}

#[test]
fn a_fast_failure_zellij_saw_closes_the_done_to_reports_at_once() {
    let mut store = store_running_cargo_build(1);
    store.on_command_changed(1, &argv(&["bash"]), false, None, 4);
    store.on_timer(Tick(4 + DEBOUNCE_TICKS), EpochSecs(0));
    // Zellij saw the fast `cargo fmt --check` come and go: pending is cleared
    // again by the prompt return, but the report is still within the grace.
    store.on_command_changed(1, &argv(&["cargo", "fmt", "--check"]), true, Some("/w/repo"), 6);
    store.on_command_changed(1, &argv(&["bash"]), false, None, 6);
    assert!(!store.on_exit_report(1, 1, &["cargo"], Tick(7), EpochSecs(0)));
    assert_eq!(store.get(1).unwrap().status, Status::Done);
}

#[test]
fn a_done_takes_a_late_report_only_within_the_grace() {
    let left = 4;
    let last = left + DEBOUNCE_TICKS + EXIT_REPORT_GRACE_TICKS;
    for (at, applies) in [(last, true), (last + 1, false)] {
        let mut store = store_running_cargo_build(1);
        store.on_command_changed(1, &argv(&["bash"]), false, None, left);
        store.on_timer(Tick(left + DEBOUNCE_TICKS), EpochSecs(0));
        assert_eq!(store.on_exit_report(1, 1, &["cargo"], Tick(at), EpochSecs(0)), applies, "report at tick {at}");
    }
}
