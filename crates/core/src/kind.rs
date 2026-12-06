//! Source-agnostic identity kind — agents and tasks as peers.
//! No zellij-tile dependency.

use crate::status::GlyphSet;

/// Define `Kind` and everything that varies per variant from one table.
///
/// Each row is `Variant => "wire-source", plain_mark, nerd_mark`. The macro
/// expands the table into the `Kind` enum plus `from_source` / `as_source` /
/// `mark` / `ALL`, so the variant list, the wire vocabulary, and the two glyph
/// sets are a *single source of truth* — they cannot drift, and adding an agent
/// or task type is one new row. The generated `as_source` / `mark` use
/// exhaustive `match self`, so a row that omits a variant fails to compile
/// rather than silently falling back.
macro_rules! kinds {
    ( $( $variant:ident => $source:literal, $plain:literal, $nerd:literal );+ $(;)? ) => {
        /// What kind of process owns a pane. Agents (Claude, Codex, Opencode, Pi, Omp,
        /// Agy, Gemini) and task types (Test, Build, Deploy, Server, Remote) are peers — only
        /// the mark glyph differs; the renderer and sorter treat all variants
        /// identically.
        ///
        /// Generated from the `kinds!` table below — see it for each variant's
        /// wire token and marks.
        #[derive(Clone, Copy, PartialEq, Eq, Debug)]
        pub enum Kind {
            $( $variant ),+
        }

        impl Kind {
            /// Every `Kind`, in table order. Lets callers and exhaustiveness
            /// tests iterate the variants without re-typing the list.
            pub const ALL: &'static [Kind] = &[ $( Kind::$variant ),+ ];

            /// Derive a `Kind` from the payload `source` field. Expects the
            /// lowercase wire token; matching is case-sensitive by design
            /// (pinned by `from_source_unknown_is_other`), so an unknown,
            /// empty, or wrong-case source falls back to `Other`.
            pub fn from_source(s: &str) -> Kind {
                match s {
                    $( $source => Kind::$variant, )+
                    _ => Kind::Other,
                }
            }

            /// The wire `source` token for this kind — the exact inverse of
            /// `from_source` for every known variant
            /// (`Kind::from_source(k.as_source()) == k`).
            pub fn as_source(self) -> &'static str {
                match self {
                    $( Kind::$variant => $source, )+
                }
            }

            /// Single-character identity mark shown before the activity. Glyph-set
            /// aware: the Nerd set upgrades the three *agent* marks (thin
            /// asterisk-family glyphs in Plain) to heavier font-native MDI icons;
            /// task marks already read well, so most rows repeat one glyph.
            pub fn mark(self, set: GlyphSet) -> char {
                match self {
                    $( Kind::$variant => match set {
                        GlyphSet::Plain => $plain,
                        GlyphSet::Nerd => $nerd,
                    }, )+
                }
            }
        }
    };
}

kinds! {
    Claude   => "claude",   '✳', '\u{f06a9}'; // nf-md-robot
    Codex    => "codex",    '❉', '\u{f167a}'; // nf-md-robot-outline
    Opencode => "opencode", '✺', '\u{f0169}'; // nf-md-code-braces
    Pi       => "pi",       '✴', '\u{f03ff}'; // nf-md-pi
    Omp      => "omp",      '✷', '\u{f0400}'; // nf-md-pi-box
    Agy      => "agy",      '✶', '\u{f0463}'; // nf-md-rocket
    Gemini   => "gemini",   '✦', '\u{f0eb9}'; // nf-md-star-four-points (sparkle)
    Command  => "command",  '$', '$';
    Other    => "other",    '⦿', '⦿';
    Test     => "test",     '⚗', '⚗';
    Build    => "build",    '⚙', '⚙';
    Deploy   => "deploy",   '⇡', '⇡';
    Server   => "server",   '❯', '❯';
    Remote   => "remote",   '⇄', '⇄';
}

impl Kind {
    /// Whether this kind is an *agent* identity (a program that owns its pane
    /// outright) rather than a task classification. The command observer uses
    /// it to classify an exe by identity: `Kind::from_source(exe).is_agent()`
    /// is THE test for "this exe is an agent", so the agent exe vocabulary
    /// lives only in the `kinds!` table. Exhaustive on purpose — a new variant
    /// must declare which side it is here before it compiles.
    pub fn is_agent(self) -> bool {
        match self {
            Kind::Claude | Kind::Codex | Kind::Opencode | Kind::Pi | Kind::Omp | Kind::Agy | Kind::Gemini => true,
            Kind::Command | Kind::Other | Kind::Test | Kind::Build | Kind::Deploy | Kind::Server | Kind::Remote => {
                false
            }
        }
    }

    /// Whether this kind is a *service* — unending by design (a dev server, a
    /// watcher), the `Service` attention class in `docs/activity-model.md`.
    /// A Running service renders a steady mark instead of a spinner (nothing
    /// is completing, so nothing animates) and never arms the fast cadence.
    /// Exhaustive for the same reason as `is_agent`: a new variant must
    /// declare its side before it compiles.
    pub fn is_service(self) -> bool {
        match self {
            Kind::Server => true,
            Kind::Claude
            | Kind::Codex
            | Kind::Opencode
            | Kind::Pi
            | Kind::Omp
            | Kind::Agy
            | Kind::Gemini
            | Kind::Command
            | Kind::Other
            | Kind::Test
            | Kind::Build
            | Kind::Deploy
            | Kind::Remote => false,
        }
    }

    /// Whether this kind is a live connection to another machine — the `Remote`
    /// class in docs/activity-model.md §3. Its consumers are the tab marker, the
    /// disconnect phrasing in `notify_rules`, and the intake kind override for
    /// `remote_commands` extras.
    pub fn is_remote(self) -> bool {
        match self {
            Kind::Remote => true,
            Kind::Claude
            | Kind::Codex
            | Kind::Opencode
            | Kind::Pi
            | Kind::Omp
            | Kind::Agy
            | Kind::Gemini
            | Kind::Command
            | Kind::Other
            | Kind::Test
            | Kind::Build
            | Kind::Deploy
            | Kind::Server => false,
        }
    }

    /// Unending by design: a Running row renders a steady mark instead of a
    /// spinner and never arms the fast cadence. The union of the `Service` and
    /// `Remote` classes — a dev server is up, an ssh session is connected, and
    /// neither is progressing toward a completion the user is waiting on.
    pub fn is_steady(self) -> bool {
        self.is_service() || self.is_remote()
    }
}

// `Kind` crosses the persisted snapshot as its `source` wire token. Lenient,
// like `Status`: an unknown or empty token folds to `Other` rather than erroring,
// so an old or hand-edited snapshot still loads. Rides the shared `wire_serde!`
// generator with its domain-specific accessor pair (`as_source`/`from_source` —
// the wire field is literally `source`), so it can't drift from the lenient
// policy `Status` uses rather than being a hand-copied impl.
crate::wire::wire_serde!(lenient, Kind, as_source, from_source);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn from_source_agent_variants() {
        assert_eq!(Kind::from_source("claude"), Kind::Claude);
        assert_eq!(Kind::from_source("codex"), Kind::Codex);
        assert_eq!(Kind::from_source("opencode"), Kind::Opencode);
        assert_eq!(Kind::from_source("gemini"), Kind::Gemini);
        assert_eq!(Kind::from_source("command"), Kind::Command);
    }

    #[test]
    fn from_source_task_variants() {
        assert_eq!(Kind::from_source("test"), Kind::Test);
        assert_eq!(Kind::from_source("build"), Kind::Build);
        assert_eq!(Kind::from_source("deploy"), Kind::Deploy);
        assert_eq!(Kind::from_source("server"), Kind::Server);
        assert_eq!(Kind::from_source("remote"), Kind::Remote);
    }

    #[test]
    fn serde_serializes_as_source_token_and_is_lenient() {
        assert_eq!(serde_json::to_string(&Kind::Claude).unwrap(), r#""claude""#);
        for &k in Kind::ALL {
            let json = serde_json::to_string(&k).unwrap();
            assert_eq!(serde_json::from_str::<Kind>(&json).unwrap(), k);
        }
        // Unknown or empty tokens fold to Other (lenient), never error.
        assert_eq!(serde_json::from_str::<Kind>(r#""nonsense""#).unwrap(), Kind::Other);
    }

    #[test]
    fn from_source_unknown_is_other() {
        assert_eq!(Kind::from_source(""), Kind::Other);
        assert_eq!(Kind::from_source("unknown"), Kind::Other);
        assert_eq!(Kind::from_source("Claude"), Kind::Other); // case-sensitive
        assert_eq!(Kind::from_source("anything-else"), Kind::Other);
    }

    #[test]
    fn mark_per_variant() {
        use GlyphSet::Plain;
        assert_eq!(Kind::Claude.mark(Plain), '✳');
        assert_eq!(Kind::Codex.mark(Plain), '❉');
        assert_eq!(Kind::Opencode.mark(Plain), '✺');
        assert_eq!(Kind::Gemini.mark(Plain), '✦');
        assert_eq!(Kind::Command.mark(Plain), '$');
        assert_eq!(Kind::Other.mark(Plain), '⦿');
        assert_eq!(Kind::Test.mark(Plain), '⚗');
        assert_eq!(Kind::Build.mark(Plain), '⚙');
        assert_eq!(Kind::Deploy.mark(Plain), '⇡');
        assert_eq!(Kind::Server.mark(Plain), '❯');
        assert_eq!(Kind::Remote.mark(Plain), '⇄');
    }

    #[test]
    fn nerd_set_upgrades_agent_marks() {
        use GlyphSet::Nerd;
        // Agent marks become heavier font-native MDI glyphs in the Nerd set.
        assert_eq!(Kind::Claude.mark(Nerd), '\u{f06a9}');
        assert_eq!(Kind::Codex.mark(Nerd), '\u{f167a}');
        assert_eq!(Kind::Opencode.mark(Nerd), '\u{f0169}');
        assert_eq!(Kind::Gemini.mark(Nerd), '\u{f0eb9}');
        // Task marks are shared across sets.
        assert_eq!(Kind::Build.mark(Nerd), '⚙');
        assert_eq!(Kind::Command.mark(Nerd), '$');
    }

    #[test]
    fn pi_is_an_agent_kind_with_neutral_width_marks() {
        assert_eq!(Kind::from_source("pi"), Kind::Pi);
        assert!(Kind::Pi.is_agent());
        assert!(!Kind::Pi.is_service());
        assert!(!Kind::Pi.is_remote());
        // U+2734 is East-Asian-Width Neutral; `π` (U+03C0) is Ambiguous and
        // renders 2 columns in ambiguous-wide terminals — never use it.
        assert_eq!(Kind::Pi.mark(GlyphSet::Plain), '✴');
        assert_eq!(Kind::Pi.mark(GlyphSet::Nerd), '\u{f03ff}'); // nf-md-pi
    }

    #[test]
    fn omp_is_an_agent_kind_with_neutral_width_marks() {
        assert_eq!(Kind::from_source("omp"), Kind::Omp);
        assert!(Kind::Omp.is_agent());
        assert!(!Kind::Omp.is_service());
        assert!(!Kind::Omp.is_remote());
        // U+2737 is East-Asian-Width Neutral, like the other agent asterisks.
        assert_eq!(Kind::Omp.mark(GlyphSet::Plain), '✷');
        assert_eq!(Kind::Omp.mark(GlyphSet::Nerd), '\u{f0400}'); // nf-md-pi-box
    }

    #[test]
    fn agy_is_an_agent_kind_with_neutral_width_marks() {
        assert_eq!(Kind::from_source("agy"), Kind::Agy);
        assert!(Kind::Agy.is_agent());
        assert!(!Kind::Agy.is_service());
        assert!(!Kind::Agy.is_remote());
        // U+2736 is East-Asian-Width Neutral, like the other agent asterisks.
        assert_eq!(Kind::Agy.mark(GlyphSet::Plain), '✶');
        assert_eq!(Kind::Agy.mark(GlyphSet::Nerd), '\u{f0463}'); // nf-md-rocket
    }

    #[test]
    fn is_remote_only_for_remote() {
        for &k in Kind::ALL {
            assert_eq!(k.is_remote(), k == Kind::Remote, "{k:?}");
        }
        // Remote sits on neither the agent nor the service side of those
        // (unrelated) predicates — it is a third, distinct axis value.
        assert!(!Kind::Remote.is_agent());
        assert!(!Kind::Remote.is_service());
    }

    #[test]
    fn is_steady_is_service_or_remote() {
        for &k in Kind::ALL {
            assert_eq!(k.is_steady(), k.is_service() || k.is_remote(), "{k:?}");
        }
        assert!(Kind::Server.is_steady());
        assert!(Kind::Remote.is_steady());
        assert!(!Kind::Command.is_steady());
        assert!(!Kind::Claude.is_steady());
    }

    #[test]
    fn source_round_trips_for_every_kind() {
        // The table generates `from_source`/`as_source` from one row each, so the
        // inverse holds for every variant by construction — this guards it.
        for &k in Kind::ALL {
            assert_eq!(Kind::from_source(k.as_source()), k, "{k:?} must survive a source round-trip",);
        }
    }

    #[test]
    fn all_enumerates_every_variant() {
        // `ALL` drives the exhaustiveness of the other tests; pin its size so a
        // dropped table row is caught here instead of silently shrinking coverage.
        assert_eq!(Kind::ALL.len(), 14);
        assert_eq!(Kind::Other.as_source(), "other");
    }

    #[test]
    fn all_marks_distinct() {
        for set in [GlyphSet::Plain, GlyphSet::Nerd] {
            for (i, a) in Kind::ALL.iter().enumerate() {
                for b in &Kind::ALL[i + 1..] {
                    assert_ne!(
                        a.mark(set),
                        b.mark(set),
                        "{:?} and {:?} share the same mark '{}' in {:?}",
                        a,
                        b,
                        a.mark(set),
                        set
                    );
                }
            }
        }
    }
}
