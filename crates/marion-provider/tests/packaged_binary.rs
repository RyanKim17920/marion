use std::process::Command;

/// What this catches: relying on Cargo's source-filename autobin while the shipped command and its
/// own diagnostics promise `marion-canned`, or retaining a second accidental installed alias.
#[test]
fn the_documented_canned_provider_is_the_only_packaged_binary() {
    let binary = env!("CARGO_BIN_EXE_marion-canned");
    assert!(
        option_env!("CARGO_BIN_EXE_canned").is_none(),
        "the historical source-filename autobin is not a second installed API"
    );

    let output = Command::new(binary)
        .env("MARION_CANNED_PORT", "not-a-port")
        .output()
        .expect("the packaged provider starts");
    assert_eq!(output.status.code(), Some(1));
    assert!(
        output.stdout.is_empty(),
        "provider diagnostics stay on stderr"
    );
    assert!(
        String::from_utf8_lossy(&output.stderr).starts_with("marion-canned: "),
        "the packaged command names itself: {output:?}"
    );
}
