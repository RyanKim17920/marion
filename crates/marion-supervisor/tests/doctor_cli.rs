use std::process::{Command, Output};

fn run(binary: &str, argv: &[&str], empty_path: &std::path::Path) -> Output {
    Command::new(binary)
        .args(argv)
        .env("PATH", empty_path)
        .env("HOME", empty_path)
        .env("XDG_CONFIG_HOME", empty_path)
        .output()
        .unwrap_or_else(|e| panic!("running {binary} {argv:?}: {e}"))
}

fn stable_report(bytes: &[u8]) -> Vec<String> {
    String::from_utf8_lossy(bytes)
        .lines()
        .filter(|line| !line.trim_start().starts_with("elapsed:"))
        .map(str::to_owned)
        .collect()
}

/// What this catches: public `marion doctor` falling through to generic usage, or reimplementing
/// enough of doctor to drift in status, report destination, or failure routing from the existing
/// supervisor command.
#[test]
fn public_doctor_preserves_the_supervisor_command_contract() {
    let scratch = marion_testsupport::scratch("doctor-cli");
    let marion = env!("CARGO_BIN_EXE_marion");
    let supervisor = env!("CARGO_BIN_EXE_marion-supervisor");

    for (mode, code, verdict) in [
        ("--capabilities", 0, "binary: `codex` not found on $PATH"),
        ("--adapter", 1, "adapter check: FAIL"),
    ] {
        let args = ["doctor", mode, "--harness", "codex"];
        let public = run(marion, &args, &scratch);
        let owner = run(supervisor, &args, &scratch);
        assert_eq!(public.status.code(), Some(code), "public {mode}");
        assert_eq!(owner.status.code(), Some(code), "owner {mode}");
        assert!(public.stderr.is_empty(), "public {mode} stderr: {public:?}");
        assert!(owner.stderr.is_empty(), "owner {mode} stderr: {owner:?}");
        assert_eq!(
            stable_report(&public.stdout),
            stable_report(&owner.stdout),
            "both entrypoints must render the same semantic report"
        );
        assert!(
            String::from_utf8_lossy(&public.stdout).contains(verdict),
            "public {mode} omitted {verdict:?}: {public:?}"
        );
    }

    let public = run(marion, &["doctor", "--caps"], &scratch);
    let owner = run(supervisor, &["doctor", "--caps"], &scratch);
    assert_eq!(public.status.code(), Some(2));
    assert_eq!(owner.status.code(), Some(2));
    assert!(public.stdout.is_empty(), "parse errors belong on stderr");
    assert!(owner.stdout.is_empty(), "parse errors belong on stderr");
    let public_err = String::from_utf8_lossy(&public.stderr);
    let owner_err = String::from_utf8_lossy(&owner.stderr);
    assert!(public_err.contains("marion doctor: unknown doctor flag `--caps`"));
    assert!(owner_err.contains("marion doctor: unknown doctor flag `--caps`"));
    assert!(public_err.contains("usage: marion doctor <--capabilities|--adapter>"));
    assert!(owner_err.contains("usage: marion-supervisor doctor <--capabilities|--adapter>"));

    let public = run(marion, &["doctor", "--help"], &scratch);
    let owner = run(supervisor, &["doctor", "--help"], &scratch);
    assert_eq!(public.status.code(), owner.status.code());
    assert!(
        public.stdout.is_empty(),
        "doctor args must reach doctor, not global help"
    );
    assert!(owner.stdout.is_empty());
    assert!(String::from_utf8_lossy(&public.stderr).contains("unknown doctor flag `--help`"));

    let help = run(marion, &["--help"], &scratch);
    assert_eq!(help.status.code(), Some(0));
    assert!(help.stderr.is_empty());
    assert!(
        String::from_utf8_lossy(&help.stdout).contains("marion doctor <--capabilities|--adapter>"),
        "the shipped public help must name the public command: {help:?}"
    );
}
