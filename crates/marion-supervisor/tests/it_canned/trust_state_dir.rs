//! **`marion trust` under a scratch `MARION_STATE_DIR` writes only there**, through the real
//! binary and a scratch `HOME`: a demo run under a scratch state dir once recorded a `declined`
//! repository in the operator's own `~/.local/share/marion/trusted.toml`.
//!
//! ```sh
//! cargo test -p marion-supervisor --test it_canned trust_state_dir::
//! ```

use std::path::{Path, PathBuf};
use std::process::Command;

fn marion(home: &Path, state: &Path, cwd: &Path, args: &[&str]) -> String {
    let out = Command::new(env!("CARGO_BIN_EXE_marion"))
        .arg("trust")
        .args(args)
        .current_dir(cwd)
        .env("HOME", home)
        .env("MARION_STATE_DIR", state)
        .env_remove("XDG_DATA_HOME")
        .env_remove("XDG_CONFIG_HOME")
        .env_remove("XDG_STATE_HOME")
        .output()
        .expect("the marion binary runs");
    assert!(
        out.status.success(),
        "{args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).into_owned()
}

/// Every file under `dir`, recursively.
fn files(dir: &Path) -> Vec<PathBuf> {
    let mut found = Vec::new();
    for entry in std::fs::read_dir(dir).unwrap().flatten() {
        let path = entry.path();
        if entry.file_type().unwrap().is_dir() {
            found.extend(files(&path));
        } else {
            found.push(path);
        }
    }
    found
}

#[test]
fn trust_verbs_under_a_scratch_state_dir_write_nothing_outside_it() {
    let dir = marion_testsupport::scratch("trust-state-dir");
    let home = dir.join("home");
    let state = dir.join("state");
    std::fs::create_dir_all(&home).unwrap();
    std::fs::create_dir_all(&state).unwrap();
    let repo = marion_testsupport::fixture_repo(&dir);
    let repo_s = repo.to_string_lossy().into_owned();

    marion(&home, &state, &repo, &["allow", "--repo", &repo_s]);
    let listed = marion(&home, &state, &repo, &["list"]);
    marion(&home, &state, &repo, &["deny", "--repo", &repo_s]);

    let store = state
        .join(marion_supervisor::trust::STATE_STORE_DIR)
        .join(marion_supervisor::trust::STORE_FILE);
    let text = std::fs::read_to_string(&store).expect("the store is under the state dir");
    assert!(text.contains("declined = true"), "{text}");
    assert!(listed.contains("repo"), "{listed}");
    assert_eq!(
        files(&home),
        Vec::<PathBuf>::new(),
        "nothing is written under HOME, where the operator's own store lives"
    );
    assert_eq!(
        marion_testsupport::git(&repo, &["status", "--porcelain", "--ignored"]),
        "",
        "nor in the repository"
    );
}
