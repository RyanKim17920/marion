//! **The harness conformance battery**: every probe written once, driven by row data, run against
//! every harness row marion has — so a harness gets S36's depth of measurement (the codex
//! app-server kit: a logging driver, a hold/script provider) the day its row lands.
//!
//! ```sh
//! scripts/conformance.sh --harness opencode          # one row
//! scripts/conformance.sh --all                       # every row whose binary is installed
//! MARION_CONFORMANCE=opencode,acp:opencode cargo test -p marion-supervisor --test conformance
//! ```
//!
//! **Opt-in, by name.** `MARION_CONFORMANCE` selects rows (`all`, or a comma list of the matrix's
//! row names: `claude-code`, `codex`, `opencode`, `acp:opencode`, … — or a program, which names
//! every row that runs it: `opencode` is both `opencode` and `acp:opencode`). Unset, the test announces
//! its skip and passes: the battery drives real harnesses for minutes each and belongs to
//! admission (`scripts/admit-harness.sh`) and the nightly canary, not to every `cargo test`.
//!
//! **$0, and nobody's login.** Every model request goes to marion's canned provider on loopback
//! through the probe's own hold ([`provider`]); every launch is marion's canned launch, whose rows
//! relocate the harness's config and credential homes into a scratch tree. No probe starts a login.
//!
//! **Output.** Per row, `<out>/<row>-<version>/` holds one trimmed transcript per probe (S36's
//! format, [`report`]) and `summary.json`; `<out>/matrix.json` and `<out>/matrix.md` are the probe ×
//! harness matrix, merged with the rows not run this time. `<out>` defaults to
//! `tests/fixtures/conformance/` and is `MARION_CONFORMANCE_OUT` when set. With
//! `MARION_CONFORMANCE_BASELINE` naming a committed `matrix.json`, a cell that was PASS there and is
//! not now fails the test (admission's diff); every other change is printed.
//!
//! **Admission records.** Every row's verdict is also written to
//! `<state>/conformance/<row>-<version>.json` with the digest of the binary that answered: held to
//! the cells its newest verified release scored in the committed matrix (`row_file::admits_newer`)
//! where there are some, else to `row_file::admits`. That
//! record is the basic test a release newer than the row's `verified` list is accepted on: the test
//! gate (`marion_testsupport::on_path`) admits that exact binary on it, and doctor reports it.
//!
//! **Rows from files.** The operator's rows (`~/.config/marion/harnesses/`) and every directory in
//! `MARION_HARNESS_DIRS` (`:`-separated) are loaded first and are rows like any other here. They are
//! not marion's, so they stay out of the committed matrix: each one's transcripts go to
//! `<state>/conformance/<row>-<version>/`, and its admission (`row_file::admits`) to
//! `<state>/conformance/<row>-<version>.json`, which `marion doctor` reads back.

mod driver;
mod hygiene;
mod probes;
mod provider;
mod report;
mod target;
mod tty;

use std::path::{Path, PathBuf};

use serde_json::{Value, json};

const SELECT: &str = "MARION_CONFORMANCE";
const OUT: &str = "MARION_CONFORMANCE_OUT";
const BASELINE: &str = "MARION_CONFORMANCE_BASELINE";
const HARNESS_DIRS: &str = "MARION_HARNESS_DIRS";

fn default_out() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures/conformance")
}

#[test]
fn battery() {
    let Ok(selection) = std::env::var(SELECT) else {
        // Its own line rather than `announce_skip`, whose wording is the CI no-harness switch's.
        eprintln!(
            "SKIPPED ({SELECT} is unset): the harness conformance battery; set it to `all` or a \
             comma list of rows"
        );
        return;
    };
    let wanted: Vec<String> = selection.split(',').map(|s| s.trim().to_string()).collect();
    let all = wanted.iter().any(|w| w == "all");
    let out = std::env::var(OUT)
        .map(PathBuf::from)
        .unwrap_or_else(|_| default_out());
    let scratch = marion_testsupport::scratch("conformance");
    // Where the gate will look for the records this writes: the account's state, which a test's
    // `$HOME` cannot move.
    let state = marion_harness::row_file::conformance_state();
    // Read before any row runs: a run into the default `out` rewrites this very file. A named
    // baseline that cannot be read stops the run here, not after minutes of probes.
    let baseline =
        named_baseline(std::env::var(BASELINE).ok().as_deref()).unwrap_or_else(|e| panic!("{e}"));
    let verified_cells: Option<Value> = baseline.clone().or_else(|| {
        std::fs::read_to_string(default_out().join("matrix.json"))
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
    });
    load_row_files();

    let mut results = Vec::new();
    let mut skipped = Vec::new();
    for (selector, built) in target::all() {
        // A row is named by its matrix name, or by its program — what admission knows it by, and
        // `opencode` names both the `run` row and the ACP agent behind the same binary.
        let program = built.as_ref().ok().and_then(target::Target::program);
        let named = all
            || wanted.contains(&selector)
            || program.as_ref().is_some_and(|p| wanted.contains(p));
        if !named {
            continue;
        }
        let t = match built {
            Ok(t) => t,
            Err(e) => {
                skipped.push(format!("{selector}: {e}"));
                continue;
            }
        };
        if let Some(why) = not_installed(&t) {
            skipped.push(format!("{selector}: {why}"));
            continue;
        }
        // A row from a file is recorded under the operator's state, never in marion's matrix.
        let from_file = !t.agent_type.harness.is_builtin();
        let out = match (&state, from_file) {
            (_, false) => out.clone(),
            (Some(state), true) => state.join("conformance"),
            (None, true) => {
                skipped.push(format!("{selector}: no state directory to record it in"));
                continue;
            }
        };
        let staging = out.join(format!(".staging-{}", selector.replace(':', "-")));
        let _ = std::fs::remove_dir_all(&staging);
        let verified = verified_row(verified_cells.as_ref(), &selector, &t);
        let mut ctx = probes::Ctx {
            t: &t,
            out: staging.clone(),
            scratch: scratch.join(selector.replace(':', "-")),
            report_answered: None,
            stand_in: None,
            // Under the committed fixtures, which a run into another `out` leaves where they are.
            verified: verified
                .and_then(|row| row["fixtures"].as_str())
                .map(|d| default_out().join(d)),
            listed: false,
        };
        let (version, mut outcomes) = probes::run_all(&mut ctx);
        let scrub = report::Scrub::new(&scratch);
        for o in &mut outcomes {
            o.observed = scrub.text(&o.observed);
            o.expected = scrub.text(&o.expected);
            if let report::Status::Unsupported(why) = &mut o.status {
                *why = scrub.text(why);
            }
        }
        let dir = probes::fixture_dir(&out, &selector, &version);
        let not_run: Vec<&str> = outcomes
            .iter()
            .filter(|o| o.status == report::Status::NotRun)
            .map(|o| o.probe)
            .collect();
        replace_fixture_dir(&out, &selector, &staging, &dir, &not_run);
        let result = report::TargetResult {
            selector: selector.clone(),
            version,
            dir: dir
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default(),
            outcomes,
        };
        match &state {
            Some(state) => record_admission(state, &result, &t, verified),
            None => {
                eprintln!("conformance: {selector}: no state directory to record its admission in")
            }
        }
        if !from_file {
            results.push((result, dir));
        }
    }
    for s in &skipped {
        eprintln!("conformance: skipped {s}");
    }
    assert!(
        !results.is_empty() || !skipped.is_empty() || admitted_any(),
        "{SELECT}={selection} names no row; rows are {:?}",
        target::all()
            .into_iter()
            .map(|(s, _)| s)
            .collect::<Vec<_>>()
    );
    let rows: Vec<report::TargetResult> = results.iter().map(|(r, _)| r.clone()).collect();
    let matrix = report::write_matrix(&out, &rows, probes::PROBES);
    // Each row's summary is its merged matrix row, so a partial run's summary still names every
    // probe's last result.
    for (r, dir) in &results {
        std::fs::write(
            dir.join("summary.json"),
            serde_json::to_string_pretty(
                &json!({"row": r.selector, "result": matrix["harnesses"][&r.selector]}),
            )
            .expect("summary serialises")
                + "\n",
        )
        .expect("write summary.json");
    }
    if let Some(base) = baseline {
        let (regressions, changes) = report::compare(&base, &matrix);
        for c in &changes {
            eprintln!("conformance: changed {c}");
        }
        assert!(
            regressions.is_empty(),
            "conformance regressions against the committed matrix:\n{}",
            regressions.join("\n")
        );
    }
}

/// **The matrix `MARION_CONFORMANCE_BASELINE` names, read** — `None` only when it names none.
///
/// cargo runs this test from the crate's directory, not from where the operator typed the command,
/// so a relative path would read another file or none: it is refused, and `scripts/conformance.sh`
/// makes the path it passes absolute. A named baseline that cannot be read or parsed is an error,
/// never a run without one, because a run without a baseline fails on no regression at all.
fn named_baseline(var: Option<&str>) -> Result<Option<Value>, String> {
    let Some(path) = var.filter(|p| !p.is_empty()) else {
        return Ok(None);
    };
    if Path::new(path).is_relative() {
        return Err(format!(
            "{BASELINE}={path:?} is relative, and this test does not run where it was typed; \
             pass an absolute path (scripts/conformance.sh --baseline makes it one)"
        ));
    }
    let text = std::fs::read_to_string(path)
        .map_err(|e| format!("{BASELINE}={path:?} cannot be read: {e}"))?;
    serde_json::from_str(&text)
        .map(Some)
        .map_err(|e| format!("{BASELINE}={path:?} is not a matrix.json: {e}"))
}

#[test]
fn a_named_baseline_is_read_or_refused_and_never_silently_dropped() {
    assert_eq!(named_baseline(None), Ok(None));
    assert_eq!(named_baseline(Some("")), Ok(None));
    let relative = named_baseline(Some("tests/fixtures/conformance/matrix.json")).unwrap_err();
    assert!(relative.contains("is relative"), "{relative}");

    let dir = marion_testsupport::scratch("conformance-baseline");
    let missing = dir.join("missing.json");
    let e = named_baseline(Some(missing.to_str().unwrap())).unwrap_err();
    assert!(e.contains("cannot be read"), "{e}");
    let garbled = dir.join("garbled.json");
    std::fs::write(&garbled, "not json").unwrap();
    let e = named_baseline(Some(garbled.to_str().unwrap())).unwrap_err();
    assert!(e.contains("is not a matrix.json"), "{e}");
    let good = dir.join("matrix.json");
    std::fs::write(&good, r#"{"harnesses":{}}"#).unwrap();
    assert_eq!(
        named_baseline(Some(good.to_str().unwrap())),
        Ok(Some(json!({"harnesses": {}})))
    );
}

/// **The nightly canary installs every adapter in the matrix whose handshake states its release**,
/// from the package its row's install command names, under its release program: what the canary
/// installs is row data held here, so a row added to the matrix is a row the canary runs. A twin
/// row's agent is its row's binary, installed as that row; a pinned one is fetched at its pin.
#[test]
fn the_canary_installs_every_gated_adapter_in_the_matrix() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let canary = std::fs::read_to_string(root.join(".github/workflows/canary.yml")).unwrap();
    let table: Vec<&str> = canary
        .lines()
        .skip_while(|l| l.trim() != "NPM_HARNESSES: >-")
        .skip(1)
        .take_while(|l| l.starts_with("    "))
        .flat_map(str::split_whitespace)
        .collect();
    assert!(!table.is_empty(), "canary.yml has an NPM_HARNESSES table");
    let matrix: Value =
        serde_json::from_str(&std::fs::read_to_string(default_out().join("matrix.json")).unwrap())
            .unwrap();
    let mut checked = 0;
    for (selector, built) in target::all() {
        let Ok(t) = built else { continue };
        let Some(agent) = t.acp_agent() else { continue };
        let marion_harness::acp::Release::Handshake { program, verified } = agent.release else {
            continue;
        };
        if verified.is_empty() || matrix["harnesses"].get(&selector).is_none() {
            continue;
        }
        let package = agent
            .install
            .strip_prefix("npm i -g ")
            .unwrap_or_else(|| panic!("{selector} installs from npm: {}", agent.install));
        let entry = format!("{program}={package}");
        assert!(table.contains(&entry.as_str()), "canary.yml lacks {entry}");
        checked += 1;
    }
    assert!(checked > 0, "no gated adapter is in the matrix");
}

/// The operator's row files, then each `MARION_HARNESS_DIRS` directory's, into this process.
fn load_row_files() {
    use marion_harness::row_file;
    let mut refused: Vec<String> = row_file::install_user_rows()
        .refused
        .iter()
        .map(ToString::to_string)
        .collect();
    for dir in std::env::var(HARNESS_DIRS).unwrap_or_default().split(':') {
        if !dir.is_empty() {
            refused.extend(
                row_file::install_dir(Path::new(dir))
                    .refused
                    .iter()
                    .map(ToString::to_string),
            );
        }
    }
    for e in refused {
        eprintln!("conformance: harness row not loaded: {e}");
    }
}

static ADMITTED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

fn admitted_any() -> bool {
    ADMITTED.load(std::sync::atomic::Ordering::Relaxed)
}

/// **Every row's admission, under the state directory**: its probes' verdicts and whether they
/// admit it, with the digest of the binary that answered — what the test gate admits a version
/// newer than the row's `verified` list on, for that binary alone (`row_file::admission_for`) —
/// and, for a row from a file, the digest of its text, so doctor can tell a result for an earlier
/// edit.
///
/// A row with a [`verified_row`] is held to its cells (`row_file::admits_newer`); any other — a
/// row from a file, an ACP agent, a matrix row already rewritten by an earlier run — to
/// `row_file::admits`'s fixed rule.
fn record_admission(
    state: &Path,
    r: &report::TargetResult,
    t: &target::Target,
    verified: Option<&Value>,
) {
    use marion_harness::row_file;
    let cells = |row: &Value| -> Vec<(String, String)> {
        row["probes"]
            .as_object()
            .into_iter()
            .flatten()
            .map(|(p, c)| (p.clone(), c["status"].as_str().unwrap_or("-").to_string()))
            .collect()
    };
    let probes: Vec<(String, String)> = r
        .outcomes
        .iter()
        .map(|o| (o.probe.to_string(), o.status.word().to_string()))
        .collect();
    // A row with no canned launch ran no probe that needs a model: its usage-free cells are all
    // there is to judge it on.
    let canned = !r.outcomes.iter().any(|o| {
        o.probe == "P-launch"
            && matches!(&o.status, report::Status::Unsupported(why) if why.starts_with(probes::NO_CANNED))
    });
    let verdict = match verified {
        Some(row) => row_file::admits_newer(&probes, &cells(row)),
        None if !canned => row_file::admits_usage_free(&probes),
        None => row_file::admits(t.spec, &probes),
    };
    let h = t.agent_type.harness;
    let binary = t
        .release_program()
        .and_then(|p| row_file::binary_on_path(&p, &std::env::var_os("PATH").unwrap_or_default()));
    let record = json!({
        "row": r.selector,
        "version": r.version,
        "admitted": verdict.is_ok(),
        "why": verdict.as_ref().err().cloned().unwrap_or_default(),
        "probes": probes.iter().map(|(p, w)| (p.clone(), Value::from(w.clone()))).collect::<serde_json::Map<_, _>>(),
        "sha256": row_file::source(h).map(|s| s.sha256),
        "judged_against": verified.map(|row| row["version"].clone()),
        "binary": binary.as_ref().map(|b| b.display().to_string()),
        "binary_sha256": binary.as_deref().and_then(|b| marion_harness::file_sha256(b).ok()),
        "transcripts": r.dir,
    });
    // The matrix's row name, which is the row file's name for a row from a file and keeps two ACP
    // agents' records apart (`acp-opencode`) for a built-in one.
    // Keyed on the release alone: an ACP agent's reading is `<name> <release>`, and its name may
    // hold a `/` (`@agentclientprotocol/codex-acp`).
    let path = row_file::admission_path(
        state,
        &r.selector.replace(':', "-"),
        probes::release_of(&r.version),
    );
    std::fs::create_dir_all(path.parent().expect("<state>/conformance"))
        .expect("create the conformance record directory");
    std::fs::write(
        &path,
        serde_json::to_string_pretty(&record).expect("record serialises") + "\n",
    )
    .expect("write the admission record");
    ADMITTED.store(true, std::sync::atomic::Ordering::Relaxed);
    match verdict {
        Ok(()) => eprintln!(
            "conformance: {} {} admitted ({})",
            r.selector,
            r.version,
            path.display()
        ),
        Err(why) => eprintln!(
            "conformance: {} {} NOT admitted: {} ({})",
            r.selector,
            r.version,
            why.join("; "),
            path.display()
        ),
    }
}

/// **The committed matrix row of `selector`, where it was scored on one of the row's own verified
/// releases** — the bar a newer release is held to. `None` once a run has rewritten it for an
/// unlisted release, so a second run never judges a release against itself.
fn verified_row<'m>(
    matrix: Option<&'m Value>,
    selector: &str,
    t: &target::Target,
) -> Option<&'m Value> {
    matrix?["harnesses"].get(selector).filter(|row| {
        row["version"]
            .as_str()
            .is_some_and(|v| t.verified().contains(&probes::release_of(v)))
    })
}

/// Why a row's binary cannot be run here, or `None` when it can. Read off the launch marion would
/// compile, so the program name comes from the row and nowhere else.
fn not_installed(t: &target::Target) -> Option<String> {
    let program = t.program()?;
    let found = std::env::var_os("PATH")
        .map(|p| std::env::split_paths(&p).any(|d| d.join(&program).is_file()))
        .unwrap_or(false);
    (!found).then(|| format!("`{program}` is not on PATH"))
}

/// Whether `file`, in a row's directory, is the transcript of one of `not_run`: `p-errors-401.jsonl`
/// is P-errors'.
fn carried(file: &str, not_run: &[&str]) -> bool {
    not_run.iter().any(|p| {
        let stem = p.to_ascii_lowercase();
        file.strip_prefix(&stem)
            .is_some_and(|rest| rest.starts_with('-') || rest.starts_with('.'))
    })
}

#[test]
fn a_partial_run_carries_only_the_transcripts_of_probes_it_did_not_run() {
    let not_run = ["P-errors", "P-tui"];
    assert!(carried("p-errors-401.jsonl", &not_run));
    assert!(carried("p-tui.jsonl", &not_run));
    assert!(
        !carried("p-approval-ungranted.jsonl", &not_run),
        "P-approval ran"
    );
    assert!(
        !carried("summary.json", &not_run),
        "written fresh every run"
    );
    assert!(!carried("p-tuix.jsonl", &not_run));
}

/// Move this run's transcripts into `<row>-<version>/`, removing the row's older directories:
/// git keeps the history, and the matrix names one directory per row.
///
/// `not_run`: the probes left out this time, whose transcripts are carried over from the row's
/// directory for the same version rather than lost with it. A probe that did run keeps only what
/// it wrote now — none, where it was unsupported before a process started.
fn replace_fixture_dir(out: &Path, selector: &str, staging: &Path, dir: &Path, not_run: &[&str]) {
    for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        let to = staging.join(&name);
        if carried(&name, not_run) && !to.exists() {
            let _ = std::fs::create_dir_all(staging);
            let _ = std::fs::copy(e.path(), to);
        }
    }
    let prefix = format!("{}-", selector.replace(':', "-"));
    if let Ok(entries) = std::fs::read_dir(out) {
        for e in entries.flatten() {
            let name = e.file_name().to_string_lossy().into_owned();
            // `<row>-<version>`: the row's prefix followed by a version, never another row's name
            // that merely starts with this one (`acp-opencode-…` is not `acp-…`'s).
            let is_row = name.strip_prefix(&prefix).is_some_and(|rest| {
                rest.chars().next().is_some_and(|c| c.is_ascii_digit()) || rest == "unknown"
            });
            if is_row && e.path() != staging {
                let _ = std::fs::remove_dir_all(e.path());
            }
        }
    }
    let _ = std::fs::remove_dir_all(dir);
    std::fs::create_dir_all(staging).expect("staging dir");
    std::fs::rename(staging, dir).expect("move transcripts into place");
    // A probe refused before its process started wrote nothing; an empty transcript says less
    // than its absence beside the summary's reason.
    for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        if e.metadata().is_ok_and(|m| m.len() == 0) {
            let _ = std::fs::remove_file(e.path());
        }
    }
}
