//! Each rule against a hand-written snippet: what it must flag, and the near-misses it must not.
//! These pin the detectors themselves; the workspace tests above pin the tree.

use crate::scan::{self, Axis, FileFacts, Vocabulary};
use crate::walk::Source;

fn vocab() -> Vocabulary {
    Vocabulary {
        variants: ["ClaudeCode", "Codex", "Acp"].map(String::from).to_vec(),
        names: ["claude", "claude-code", "codex", "acp"]
            .map(String::from)
            .to_vec(),
        words: ["Claude", "Codex"].map(String::from).to_vec(),
    }
}

fn scan_with(src: &str, test_file: bool, row_file: bool) -> Vec<(Axis, &'static str)> {
    scan_at("x.rs", src, test_file, row_file)
}

fn scan_at(rel: &str, src: &str, test_file: bool, row_file: bool) -> Vec<(Axis, &'static str)> {
    let ast = syn::parse_file(src).expect("snippet parses");
    let secret_docs = crate::security::writes_secret_docs(&ast);
    let source = Source {
        rel: rel.to_string(),
        ast,
        test_file,
    };
    scan::scan(
        &source,
        &vocab(),
        FileFacts {
            row_file,
            secret_docs,
        },
    )
    .into_iter()
    .map(|f| (f.axis, f.rule))
    .collect()
}

fn rules(src: &str) -> Vec<&'static str> {
    scan_with(src, false, false)
        .into_iter()
        .map(|(_, r)| r)
        .collect()
}

// ---- generality -------------------------------------------------------------------------------

#[test]
fn a_harness_variant_pattern_is_flagged_in_match_if_let_and_matches() {
    assert!(
        rules("fn f(h: Harness) { match h { Harness::Codex => {}, _ => {} } }")
            .contains(&"harness-variant-pattern")
    );
    assert!(
        rules("fn f(h: Option<Harness>) { if let Some(Harness::Acp) = h {} }")
            .contains(&"harness-variant-pattern")
    );
    assert!(
        rules("fn f(h: Harness) -> bool { matches!(h, Harness::Codex | Harness::Acp) }")
            .contains(&"harness-variant-pattern")
    );
    assert!(
        rules("fn f(h: Harness) -> bool { marion_core::Harness::Codex == h }")
            .contains(&"harness-variant-compare")
    );
    assert!(
        rules("fn f(h: Harness) -> bool { [Harness::Codex].contains(&h) }")
            .contains(&"harness-variant-compare")
    );
}

#[test]
fn constructing_a_harness_or_matching_another_enum_is_not_flagged() {
    assert!(rules("fn f() -> Harness { Harness::Codex }").is_empty());
    assert!(rules("fn f(m: Mode) { match m { Mode::Plain => {}, _ => {} } }").is_empty());
    assert!(rules("fn f() { let all = Harness::ALL; }").is_empty());
}

#[test]
fn harness_name_literals_are_flagged_only_in_conditionals() {
    assert!(rules(r#"fn f(s: &str) -> bool { s == "codex" }"#).contains(&"harness-name-compare"));
    assert!(
        rules(r#"fn f(s: &str) { match s { "claude" => {}, _ => {} } }"#)
            .contains(&"harness-name-pattern")
    );
    assert!(
        rules(r#"fn f(s: &str) -> bool { s.starts_with("acp") }"#)
            .contains(&"harness-name-compare")
    );
    assert!(rules(r#"fn f() -> Command { Command::new("codex") }"#).is_empty());
    assert!(rules(r#"fn f(s: &str) -> bool { s == "coder" }"#).is_empty());
}

#[test]
fn agent_type_names_built_on_a_harness_are_flagged_anywhere() {
    assert!(rules(r#"fn f() -> &'static str { "codex-impl" }"#).contains(&"agent-type-literal"));
    assert!(rules(r#"fn f() -> &'static str { "claude-code" }"#).is_empty());
    assert!(rules(r#"fn f() -> &'static str { "codex impl" }"#).is_empty());
}

#[test]
fn harness_named_impls_variants_constants_and_env_are_flagged() {
    let r = rules(
        "impl HarnessAdapter for CodexAdapter { fn f(h: Harness) { match h { Harness::Codex => {} } } }",
    );
    assert_eq!(
        r,
        vec!["harness-impl-outside-row"],
        "one finding for the block, none inside"
    );
    assert!(
        rules("fn f(p: Push) { match p { Push::ClaudeChannel => {}, _ => {} } }")
            .contains(&"harness-named-variant")
    );
    assert!(
        rules("fn f(s: &str) -> bool { s.starts_with(ACP_COMMAND_PREFIX) }")
            .contains(&"harness-name-compare")
    );
    assert!(
        rules(r#"fn f() { env.push(("ANTHROPIC_AUTH_TOKEN", t)); }"#)
            .contains(&"vendor-env-literal")
    );
    // `Acp` is the shared protocol, `Codexy` is not at a word boundary, lower-case is a value.
    assert!(rules("impl HarnessAdapter for AcpAdapter {}").is_empty());
    assert!(rules("fn f(p: P) { match p { P::Codexy => {} } }").is_empty());
    assert!(rules("fn f(s: &str) -> bool { s == acp_prefix }").is_empty());
}

#[test]
fn row_files_and_test_code_are_exempt_from_generality() {
    let src = "fn f(h: Harness) { match h { Harness::Codex => {}, _ => {} } }";
    assert!(scan_with(src, false, true).is_empty());
    assert!(scan_with(src, true, false).is_empty());
    assert!(rules(&format!("#[cfg(test)] mod tests {{ {src} }}")).is_empty());
    assert!(!rules(&format!("#[cfg(not(test))] mod live {{ {src} }}")).is_empty());
}

#[test]
fn doc_comments_are_not_code() {
    assert!(
        rules("/// `Harness::Codex` and \"codex-impl\" and thread::sleep in a loop\nfn f() {}")
            .is_empty()
    );
}

// ---- efficiency -------------------------------------------------------------------------------

#[test]
fn sleep_and_polls_inside_loops_are_flagged() {
    assert!(rules("fn f() { loop { std::thread::sleep(D); } }").contains(&"sleep-in-loop"));
    assert!(rules("fn f() { while x { thread::sleep(D) } }").contains(&"sleep-in-loop"));
    assert!(rules("fn f() { for _ in 0..3 { rx.recv_timeout(POLL); } }").contains(&"poll-in-loop"));
    assert!(
        rules("fn f() { loop { rx.recv_timeout(left.min(Duration::from_millis(5))); } }")
            .contains(&"poll-in-loop")
    );
    assert!(
        rules("fn f() { loop { if c.try_wait().is_ok() { break } } }").contains(&"poll-in-loop")
    );
    assert!(rules("fn f() { loop { std::thread::yield_now(); } }").contains(&"busy-loop"));
}

#[test]
fn one_shot_waits_outside_loops_are_not_flagged() {
    assert!(rules("fn f() { std::thread::sleep(D); rx.recv_timeout(D); }").is_empty());
    // The condvar spurious-wakeup loop, waiting only for the time left, is a bounded wait.
    assert!(
        rules("fn f() { loop { let left = deadline - now(); cv.wait_timeout(g, left); } }")
            .is_empty()
    );
    // A loop in an enclosing fn does not reach a nested fn's body.
    assert!(rules("fn f() { loop { fn g() { std::thread::sleep(D) } } }").is_empty());
}

#[test]
fn read_timeouts_and_named_poll_periods_are_flagged() {
    assert!(rules("fn f(s: S) { s.set_read_timeout(Some(POLL)); }").contains(&"read-timeout-tick"));
    assert!(
        rules("fn f(s: S) { s.set_read_timeout(Some(Duration::from_millis(50))); }")
            .contains(&"read-timeout-tick")
    );
    assert!(rules("fn f(s: S) { s.set_read_timeout(None); }").is_empty());
    assert!(rules("fn f(s: S) { s.set_read_timeout(Some(deadline.remaining())); }").is_empty());
    assert!(
        rules("const PANE_POLL: Duration = Duration::from_millis(20);")
            .contains(&"named-poll-period")
    );
    assert!(rules("const GRACE: Duration = Duration::from_millis(20);").is_empty());
    assert!(rules("const POLLIN: i16 = 0x0001; const TICKET_ATTEMPTS: u32 = 8;").is_empty());
    assert!(rules("const DRAIN_POLL_MS: u64 = 20;").contains(&"named-poll-period"));
}

// ---- security ---------------------------------------------------------------------------------

#[test]
fn secret_types_and_fields_must_not_derive_debug() {
    assert!(rules("#[derive(Debug)] struct ApiKey(String);").contains(&"secret-debug"));
    assert!(
        rules("#[derive(Clone, Debug)] struct Endpoint { url: String, api_key: String }")
            .contains(&"secret-debug")
    );
    assert!(
        rules("#[derive(Debug)] enum Auth { Endpoint { token: String } }")
            .contains(&"secret-debug")
    );
    assert!(
        rules("struct Token(String); impl fmt::Display for Token { fn fmt(&self) {} }")
            .contains(&"secret-debug")
    );
    // Hand-written Debug is the fix; a key *event* holds no string; no Debug, no leak.
    assert!(
        rules("struct ApiKey(String); impl fmt::Debug for ApiKey { fn fmt(&self) {} }").is_empty()
    );
    assert!(rules("#[derive(Debug)] struct KeyEvent { code: u32 }").is_empty());
    assert!(rules("#[derive(Debug)] struct CredentialId { provider: String }").is_empty());
    assert!(rules("#[derive(Debug)] struct Env { key: String, value: String }").is_empty());
    assert!(rules("struct Endpoint { api_key: String }").is_empty());
}

#[test]
fn formatting_a_secret_is_flagged_but_its_presence_is_not() {
    assert!(rules(r#"fn f() { eprintln!("{}", e.api_key); }"#).contains(&"secret-format"));
    assert!(rules(r#"fn f() { let s = format!("key={token}"); }"#).contains(&"secret-format"));
    assert!(rules(r#"fn f() { tracing::info!(api_key = %k, "x"); }"#).contains(&"secret-format"));
    assert!(
        rules(r#"fn f() { let l = format!("-w {}", key.expose()); }"#).contains(&"secret-format")
    );
    // An environment variable's name is not its value.
    assert!(rules(r#"fn f() { eprintln!("{key} is unset"); }"#).is_empty());
    assert!(rules(r#"fn f() { eprintln!("{}", token.is_some()); }"#).is_empty());
    assert!(rules(r#"fn f() { eprintln!("token usage {n}"); }"#).is_empty());
    assert!(rules(r#"fn redact(t: &str) -> String { format!("{}…", &token[..4]) }"#).is_empty());
}

/// **A secret's plaintext stays one when it is bound to a local**: `let k = key.expose();` makes
/// `k` secret-named for the rest of the function, in a format macro (positional or captured) and
/// on argv. An unrelated local of the same function is not.
#[test]
fn a_local_bound_to_an_exposed_secret_is_still_a_secret() {
    assert!(
        rules(r#"fn f() { let k = key.expose(); eprintln!("{}", k); }"#).contains(&"secret-format")
    );
    assert!(
        rules(
            r#"fn f() { let raw = s.api_key.expose().to_string(); let m = format!("x {raw}"); }"#
        )
        .contains(&"secret-format")
    );
    assert!(rules(r#"fn f() { let k = key.expose(); cmd.arg(k); }"#).contains(&"secret-argv"));
    assert!(rules(r#"fn f() { let k = key.expose(); let n = 3; eprintln!("{n}"); }"#).is_empty());
}

#[test]
fn secrets_on_argv_are_flagged() {
    assert!(rules("fn f() { cmd.arg(api_key); }").contains(&"secret-argv"));
    assert!(rules(r#"fn f() { cmd.args(["--api-key", k]); }"#).contains(&"secret-argv"));
    assert!(rules(r#"fn f() { cmd.arg(format!("--token={}", t)); }"#).contains(&"secret-argv"));
    assert!(rules(r#"fn f() { cmd.arg("--model").env("API_KEY", k); }"#).is_empty());
}

/// The two shapes that once embedded the node token in an argv string: a whole bridge serialised
/// into an argv-bound field, and a row whose argv declaration names no withholding carrier.
#[test]
fn a_node_token_embedded_in_an_argv_string_is_flagged() {
    // A whole bridge, token included, into a row's `-c` pairs or an ACP agent's argv.
    assert!(
        rules("fn f() { f.pairs = overrides(&bridge_env(spec, ctx)); }").contains(&"secret-argv")
    );
    assert!(
        rules("fn f() { f.agent_args.push(json(&bridge_env(spec, ctx)).to_string()); }")
            .contains(&"secret-argv")
    );
    assert!(
        rules("fn f() { inv.args.extend([b.node_token.unwrap().expose().into()]); }")
            .contains(&"secret-argv")
    );
    // The carrier's view, a presence check, or a non-argv field is not.
    assert!(rules("fn f() { f.pairs = overrides(&declared_bridge(self, spec, ctx)); }").is_empty());
    assert!(rules("fn f() { f.extra_env = token_env(&bridge_env(spec, ctx)); }").is_empty());
    assert!(rules("fn f() { if b.node_token.is_some() { f.agent_args.push(x); } }").is_empty());

    // A row declaring on argv needs a carrier that withholds, in that mode.
    let row = |token: &str| {
        format!(
            "const SPEC: HarnessSpec = HarnessSpec {{ mcp: McpRoutes {{ canned: McpRoute::Document, \
             live: McpRoute::Argv(KEY) }}, {token} }};"
        )
    };
    assert!(
        rules(&row("")).contains(&"token-carrier"),
        "no carrier at all"
    );
    assert!(rules(&row("token: TokenCarriers::DECLARATION,")).contains(&"token-carrier"));
    assert!(
        rules(&row(
            "token: TokenCarriers { canned: TokenCarrier::InheritedEnv { note: \"n\" }, \
             live: TokenCarrier::Declaration },"
        ))
        .contains(&"token-carrier"),
        "withholding in the wrong mode"
    );
    assert!(
        rules(&row(
            "token: TokenCarriers { canned: TokenCarrier::Declaration, \
             live: TokenCarrier::ForwardedEnv { note: \"n\" } },"
        ))
        .is_empty()
    );
    assert!(
        rules(&row(
            "token: TokenCarriers::both(TokenCarrier::InheritedEnv { note: \"n\" }),"
        ))
        .is_empty()
    );
    // A document route may carry the token inside its declaration.
    assert!(
        rules(
            "const SPEC: HarnessSpec = HarnessSpec { mcp: McpRoutes { canned: McpRoute::Document, \
         live: McpRoute::Document }, token: TokenCarriers::DECLARATION };"
        )
        .is_empty()
    );

    // An ACP row declaring on argv, in the old one-flag form and with a carrier that keeps it.
    assert!(
        rules("const A: Agent = Agent { declaration: Declaration::Argv(FLAG) };")
            .contains(&"token-carrier")
    );
    assert!(
        rules(
            "const A: Agent = Agent { declaration: Declaration::Argv { flag: FLAG, \
             token: TokenCarrier::Declaration } };"
        )
        .contains(&"token-carrier")
    );
    assert!(
        rules(
            "const A: Agent = Agent { declaration: Declaration::Argv { flag: FLAG, \
             token: TokenCarrier::InheritedEnv { note: \"n\" } } };"
        )
        .is_empty()
    );
    assert!(rules("const A: Agent = Agent { declaration: Declaration::Session };").is_empty());
}

#[test]
fn a_type_named_for_how_a_secret_travels_is_not_a_secret() {
    assert!(
        rules("#[derive(Debug)] enum TokenCarrier { InheritedEnv { note: &'static str } }")
            .is_empty()
    );
    assert!(rules("#[derive(Debug)] struct NodeToken(String);").contains(&"secret-debug"));
    // Exempt by exact name only: another `…Carrier` that holds its secret is still one.
    assert!(rules("#[derive(Debug)] struct TokenCarrierBox(String);").contains(&"secret-debug"));
    assert!(rules("#[derive(Debug)] struct KeyCarrier(String);").contains(&"secret-debug"));
}

#[test]
fn credential_docs_need_an_owner_only_mode() {
    let unsafe_write = r#"fn f() { std::fs::write(dir.join("mcp.json"), doc); }"#;
    assert!(rules(unsafe_write).contains(&"secret-doc-mode"));
    let safe = r#"fn f() { let p = "mcp.json"; OpenOptions::new().write(true).create(true).mode(0o600).open(p); }"#;
    assert!(!rules(safe).contains(&"secret-doc-mode"));
    // A chmod after the create leaves a window: not an owner-only mode.
    let chmod_after = r#"fn f() { let p = "mcp.json"; let file = std::fs::File::create(p); OpenOptions::new().write(true).create(true).open(p); std::fs::set_permissions(p, perms); }"#;
    assert!(rules(chmod_after).contains(&"secret-doc-mode"));
    // A module with no credential-bearing document is not asked for a mode.
    assert!(rules(r#"fn f() { std::fs::write("notes.txt", s); }"#).is_empty());
}

#[test]
fn tests_never_spell_a_login_flow() {
    let t = |src: &str| scan_with(src, true, false);
    assert!(t(r#"fn t() { cmd.arg("login"); }"#).contains(&(Axis::Security, "test-login")));
    assert!(t(r#"fn t() { run("gemini auth login"); }"#).contains(&(Axis::Security, "test-login")));
    assert!(t(r#"fn t() { send("/login"); }"#).contains(&(Axis::Security, "test-login")));
    assert!(t(r#"fn t() { assert!(out.contains("run `claude` to log in")); }"#).is_empty());
    assert!(t(r#"fn t() { assert!(msg.contains("marion login openai")); }"#).is_empty());
    assert!(t(r#"fn t() { skip("runs on the operator's own login (spends quota)"); }"#).is_empty());
    // Production code naming a login is not a test starting one.
    assert!(rules(r#"fn f() { hint("run `codex login`"); }"#).is_empty());
}

/// **Every git process starts from `git_command()`**: `Command::new("git")` is flagged in
/// production and test code, through any `…Command` path or alias and by an absolute path, and
/// only `env_filter.rs`, which builds `git_command`, may write it.
#[test]
fn a_raw_git_spawn_is_flagged_everywhere_but_env_filter() {
    let raw = (Axis::Security, "raw-git");
    for src in [
        r#"fn f() { let c = Command::new("git"); }"#,
        r#"fn f() { std::process::Command::new("git").arg("init"); }"#,
        r#"fn f() { SysCommand::new("/usr/bin/git"); }"#,
    ] {
        assert!(scan_with(src, false, false).contains(&raw), "{src}");
        assert!(
            scan_with(src, true, false).contains(&raw),
            "test code too: {src}"
        );
    }
    let src = r#"fn f() { std::process::Command::new("git"); }"#;
    assert!(!scan_at("crates/marion-harness/src/env_filter.rs", src, false, false).contains(&raw));
    for clean in [
        r#"fn f() { marion_harness::env_filter::git_command().arg("init"); }"#,
        r#"fn f() { Command::new("mkfifo"); }"#,
        r#"fn f() { Command::new(git_path); }"#,
        r#"fn f() { Vec::new("git"); }"#,
    ] {
        assert!(!scan_with(clean, true, false).contains(&raw), "{clean}");
    }
}

/// **marion's own `login`, `logout` and `key`, run through its own binary, are not a harness
/// login** — and a harness's still is, wherever it appears.
#[test]
fn marions_own_key_verbs_are_not_a_harness_login_but_a_harness_login_still_is() {
    let t = |src: &str| scan_with(src, true, false);
    let login = (Axis::Security, "test-login");
    // A helper named for marion's binary, and marion's own command-line table.
    assert!(t(r#"fn t() { marion(&home, &["login", "openai", "--stdin"]); }"#).is_empty());
    assert!(t(r#"fn t() { marion_in(&home, &repo, &["logout", "groq"]); }"#).is_empty());
    assert!(t(r#"fn t() { let h = cli::verb("login"); }"#).is_empty());
    // A function spawning marion's binary and nothing else.
    assert!(
        t(r#"fn t() { let mut c = Command::new(env!("CARGO_BIN_EXE_marion")); c.args(["login", "x"]); }"#)
            .is_empty()
    );
    // A command line starting with `marion`, and a field of words printed for the operator.
    assert!(t(r#"fn t() { refused(&["marion login canned-nokey"]); }"#).is_empty());
    assert!(t(r#"fn t() { let c = Carrier { login_hint: "login" }; }"#).is_empty());

    // A harness's login is flagged: on its own binary, beside marion's, or spelled in full.
    assert!(t(r#"fn t() { Command::new("claude").arg("login"); }"#).contains(&login));
    assert!(
        t(r#"fn t() { let m = Command::new(env!("CARGO_BIN_EXE_marion")); Command::new("claude").arg("login"); }"#)
            .contains(&login),
        "a function that also spawns another program is not marion's argv"
    );
    assert!(t(r#"fn t() { marion(&home, &["claude login"]); }"#).contains(&login));
    assert!(t(r#"fn t() { run("codex login"); }"#).contains(&login));
}

/// **A view type in the rendering crate is judged by its fields' names**: a keyboard `Key`, a
/// `KeyRow`, a `TokenView` of counts pass; a field named like a secret there is still flagged, and
/// the same types outside the crate are judged as before.
#[test]
fn a_rendering_crate_view_type_is_judged_by_its_fields_and_a_secret_field_still_fails() {
    let tui = |src: &str| {
        scan_at("crates/marion-tui/src/home/x.rs", src, false, false)
            .into_iter()
            .map(|(_, r)| r)
            .collect::<Vec<_>>()
    };
    assert!(tui("#[derive(Debug)] struct KeyRow { key: String, desc: String }").is_empty());
    assert!(tui("#[derive(Debug)] enum Key { Paste(String), Enter }").is_empty());
    assert!(tui("#[derive(Debug)] struct TokenView { window: String }").is_empty());
    assert!(tui("#[derive(Debug)] struct TokenView { token: String }").contains(&"secret-debug"));
    assert!(tui("#[derive(Debug)] struct Row { api_key: String }").contains(&"secret-debug"));
    assert!(rules("#[derive(Debug)] struct Key(String);").contains(&"secret-debug"));
    assert!(rules("#[derive(Debug)] struct KeyRow { key: String }").contains(&"secret-debug"));
    assert!(rules("#[derive(Debug)] struct Config { api_key: String }").contains(&"secret-debug"));
}

/// **The operator's CLI prints through the one sanitizing path**: in a CLI file a `println!`,
/// `eprintln!`, `print!`, `eprint!`, `writeln!` or `write!` that formats anything but a plain
/// literal is flagged, so a value carrying an escape cannot reach the terminal raw; a plain
/// literal, a bare newline and `out!` pass, and the same prints elsewhere are not this rule's.
#[test]
fn a_raw_print_of_a_value_in_the_cli_is_flagged() {
    let cli = |src: &str| {
        scan_at(
            "crates/marion-supervisor/src/bin/marion.rs",
            src,
            false,
            false,
        )
        .into_iter()
        .map(|(_, r)| r)
        .collect::<Vec<_>>()
    };
    for raw in [
        r#"fn f(x: &str) { println!("{x}"); }"#,
        r#"fn f(x: &str) { eprintln!("marion: {}", x); }"#,
        r#"fn f(x: &str) { print!("{x}"); }"#,
        r#"fn f(x: &str) { eprint!("{}", x); }"#,
        r#"fn f(o: &mut W, x: &str) { let _ = writeln!(o, "{x}"); }"#,
        r#"fn f(o: &mut W, x: &str) { let _ = write!(o, "{}", x); }"#,
        r#"fn f() { println!("{USAGE}"); }"#,
        r#"fn f(x: &[u8]) { let _ = std::io::stdout().write_all(x); }"#,
        r#"fn f(a: std::fmt::Arguments) { let _ = io::stderr().lock().write_fmt(a); }"#,
        r#"fn f(x: &[u8]) { let mut o = std::io::stdout().lock(); let _ = o.write_all(x); }"#,
        r#"fn f(x: &[u8]) { let e = io::stderr(); let mut l = e.lock(); let _ = l.write(x); }"#,
        r#"fn f(x: &[u8]) { let mut w = BufWriter::new(stdout()); let _ = (&mut w).write_all(x); }"#,
        r#"fn f(x: &str) { out!("{x}\ndone"); }"#,
        r#"fn f(o: &mut W, x: &str) { let _ = out_to!(o, "a\n{x}"); }"#,
    ] {
        assert!(cli(raw).contains(&"raw-print"), "{raw}");
    }
    for clean in [
        r#"fn f() { println!("plain words"); }"#,
        r#"fn f() { println!(); }"#,
        r#"fn f(o: &mut W) { let _ = writeln!(o); }"#,
        r#"fn f(o: &mut W) { let _ = writeln!(o, "{{literal braces}}"); }"#,
        r#"fn f(x: &str) { out!("{x}"); err!("{}", x); }"#,
        r#"fn f(o: &mut W, x: &[u8]) { let _ = o.write_all(x); }"#,
    ] {
        assert!(!cli(clean).contains(&"raw-print"), "{clean}");
    }
    assert!(!rules(r#"fn f(x: &str) { println!("{x}"); }"#).contains(&"raw-print"));
    assert!(
        scan_at(
            "crates/marion-supervisor/src/facade_cli.rs",
            r#"fn f(x: &str) { eprintln!("{x}"); }"#,
            false,
            false
        )
        .into_iter()
        .any(|(_, r)| r == "raw-print"),
        "the facade's CLI prints are the CLI's"
    );
    assert!(
        scan_at(
            "crates/marion-supervisor/src/bin/marion.rs",
            r#"fn t(x: &str) { println!("{x}"); }"#,
            true,
            false
        )
        .is_empty(),
        "a test may print what it likes"
    );
}

// ---- shape ------------------------------------------------------------------------------------

/// Every shape finding for `files` (path, source) read as one workspace, as `rule@item`.
fn shape_findings(files: &[(&str, &str)]) -> Vec<String> {
    let mut found = Vec::new();
    let mut shapes = Vec::new();
    for (rel, src) in files {
        let source = Source {
            rel: rel.to_string(),
            ast: syn::parse_file(src).expect("snippet parses"),
            test_file: false,
        };
        let facts = FileFacts {
            row_file: false,
            secret_docs: false,
        };
        let (findings, shape) = scan::scan_with_shape(&source, &vocab(), facts);
        found.extend(findings);
        shapes.push((rel.to_string(), shape));
    }
    found.extend(crate::shape::phase_fields(&shapes));
    found
        .into_iter()
        .filter(|f| f.axis == Axis::Shape)
        .map(|f| format!("{}@{}", f.rule, f.item))
        .collect()
}

fn shape(src: &str) -> Vec<String> {
    shape_findings(&[("crates/x/src/lib.rs", src)])
}

const PHASED: &str = "struct Conn { open: bool, closed: bool, at: Option<Instant>, name: String }";

#[test]
fn a_struct_whose_phase_fields_its_methods_write_is_flagged() {
    let src = format!(
        "{PHASED}
         impl Conn {{
             fn close(&mut self) {{ self.open = false; self.closed |= true; self.at.take(); }}
         }}"
    );
    assert_eq!(shape(&src), ["phase-fields@Conn"]);
    // `mem::replace` and `.insert` are writes too, and the writer may be another struct's method
    // in another file of the same crate.
    let elsewhere = "impl Pool { fn f(&mut self) {
        std::mem::replace(&mut self.conn.open, false);
        std::mem::take(&mut self.conn.closed);
        self.conn.at.insert(Instant::now());
    } }";
    assert_eq!(
        shape_findings(&[
            ("crates/x/src/conn.rs", PHASED),
            ("crates/x/src/pool.rs", elsewhere)
        ]),
        ["phase-fields@Conn"]
    );
}

/// A table entry mutated through a lock guard is never written through `self`, so a listed struct
/// is judged by writes through any binding — and only a listed one.
#[test]
fn a_listed_struct_written_through_a_lock_guard_is_flagged() {
    let through_a_guard = |name: &str| {
        format!(
            "struct {name} {{ pid: Option<i32>, gone: bool, escalated: bool }}
             impl Handle {{ fn f(&self) {{
                 if let Some(node) = lock(&self.nodes).get_mut(id) {{
                     node.pid = Some(1); node.gone = true; node.escalated = true;
                 }}
             }} }}"
        )
    };
    assert_eq!(
        shape(&through_a_guard("NodeHandle")),
        ["phase-fields@NodeHandle"]
    );
    assert!(shape(&through_a_guard("Unlisted")).is_empty());
}

#[test]
fn a_struct_built_once_written_elsewhere_or_on_the_wire_is_not_flagged() {
    let three_writes = "fn f(&mut self) { self.open = true; self.closed = true; self.at = None; }";
    // Never written after construction: a config.
    assert!(shape(PHASED).is_empty());
    // Two writes are under the threshold.
    assert!(
        shape(&format!(
            "{PHASED} impl Conn {{ fn f(&mut self) {{ self.open = true; self.closed = true; }} }}"
        ))
        .is_empty()
    );
    // A local being filled in before it is handed on is construction, not a phase.
    assert!(
        shape(&format!(
            "{PHASED} fn build() -> Conn {{
                let mut c = Conn::default(); c.open = true; c.closed = true; c.at = None; c
            }}"
        ))
        .is_empty()
    );
    // A wire shape is exempt.
    assert!(
        shape(&format!(
            "#[derive(Serialize)] {PHASED} impl Conn {{ {three_writes} }}"
        ))
        .is_empty()
    );
    // A write in another crate is not this crate's.
    let other = format!("impl P {{ {three_writes} }}");
    assert!(
        shape_findings(&[
            ("crates/x/src/lib.rs", PHASED),
            ("crates/y/src/lib.rs", &other)
        ])
        .is_empty()
    );
    // Test code may hold what it likes.
    assert!(
        shape(&format!(
            "#[cfg(test)] mod t {{ {PHASED} impl Conn {{ {three_writes} }} }}"
        ))
        .is_empty()
    );
}

#[test]
fn a_wildcard_beside_a_lifecycle_enums_variants_is_flagged() {
    for src in [
        "fn f(s: NodeState) -> bool { match s { NodeState::Running => true, _ => false } }",
        "fn f(p: PanePhase) { match p { PanePhase::Ready(r) => {}, _ => {} } }",
        "fn f(e: Ending) { match e { Ending::Quit { .. } => {}, _ => {} } }",
        "fn f(x: Option<Status>) { match x { Some(Status::Stopped) => {}, _ => {} } }",
        "fn f(s: (NodeState, u8)) { match s { (NodeState::Idle, 1) => {}, _ => {} } }",
    ] {
        assert_eq!(shape(src), ["state-wildcard@f"], "{src}");
    }
}

#[test]
fn an_exhaustive_or_unrelated_match_is_not_flagged() {
    for src in [
        "fn f(s: NodeState) { match s { NodeState::Running => {}, NodeState::Idle => {} } }",
        // Not a lifecycle enum's name.
        "fn f(e: ExitStatus) { match e { ExitStatus::Ok => {}, _ => {} } }",
        "fn f(m: Mode) { match m { Mode::Plain => {}, _ => {} } }",
        // A guarded `_` is not a catch-all, and a named binding is the author's choice to read it.
        "fn f(s: NodeState, b: bool) { match s { NodeState::Running => {}, _ if b => {}, x => {} } }",
    ] {
        assert!(shape(src).is_empty(), "{src}");
    }
    assert!(
        shape("#[test] fn t(s: NodeState) { match s { NodeState::Running => {}, _ => {} } }")
            .is_empty()
    );
}

#[test]
fn a_status_compared_or_matched_as_a_string_is_flagged() {
    for src in [
        r#"fn f(status: &str) -> bool { status == "ok" }"#,
        r#"fn f(r: &Row) -> bool { "running" != r.state }"#,
        r#"fn f(r: &Row) -> bool { r.status.as_str() == "ok" }"#,
        r#"fn f(status: &str) -> u8 { match status { "ok" => 1, _ => 0 } }"#,
    ] {
        assert_eq!(shape(src), ["stringly-status@f"], "{src}");
    }
}

#[test]
fn parsing_wire_data_and_other_strings_are_not_stringly_status() {
    for src in [
        r#"fn parse_state(state: &str) -> bool { state == "ok" }"#,
        r#"impl S { fn from_str(status: &str) -> u8 { match status { "ok" => 1, _ => 0 } } }"#,
        r#"fn decode_frame(v: &V) -> bool { v.status == "done" }"#,
        r#"fn f(kind: &str) -> bool { kind == "ok" }"#,
        r#"fn f(s: S) -> bool { s.state == S::Ok }"#,
    ] {
        assert!(shape(src).is_empty(), "{src}");
    }
}

// ---- prose ------------------------------------------------------------------------------------

#[test]
fn a_design_citation_in_a_message_is_flagged_and_a_spec_argument_is_not() {
    for src in [
        r#"fn f() -> E { E::refused("a", "refused (§11 item 23)", "§11 item 23") }"#,
        r#"fn f() { eprintln!("after §5.7 the supervisor exits: {}", x); }"#,
        "#[derive(thiserror::Error)] enum E { #[error(\"no state dir (§4.3)\")] A }",
    ] {
        assert!(rules(src).contains(&"design-citation-in-text"), "{src}");
    }
    for src in [
        r#"fn f() -> E { E::refused("a", "the node is running", "§9 M3, §11 item 23") }"#,
        r#"fn f() -> E { E::refused("race", "no", "race, §6.6") }"#,
        "/// cites §5.4\nfn f() {}",
        r#"#[test] fn t() { assert!(m.contains("§5.4"), "§5.4 says so"); }"#,
    ] {
        assert!(!rules(src).contains(&"design-citation-in-text"), "{src}");
    }
}
