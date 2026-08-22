use std::{
    ffi::OsString,
    fs,
    io::{self, Read},
    path::{Path, PathBuf},
    process::{Child, Command, Output, Stdio},
    sync::atomic::{AtomicU64, Ordering},
    thread,
    time::{Duration, Instant},
};

#[cfg(unix)]
use std::os::unix::ffi::OsStringExt;
#[cfg(windows)]
use std::os::windows::ffi::OsStringExt;

const EXIT_BOUND: Duration = Duration::from_secs(2);
const POLL_INTERVAL: Duration = Duration::from_millis(10);
static NEXT_SCRATCH: AtomicU64 = AtomicU64::new(0);

struct OwnedScratch(PathBuf);

impl OwnedScratch {
    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for OwnedScratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn owned_scratch(label: &str) -> OwnedScratch {
    loop {
        let sequence = NEXT_SCRATCH.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "marion-provider-packaged-{}-{sequence}-{label}",
            std::process::id()
        ));
        match fs::create_dir(&path) {
            Ok(()) => return OwnedScratch(path),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
            Err(error) => panic!("cannot create owned scratch {}: {error}", path.display()),
        }
    }
}

#[derive(Debug)]
struct BoundedOutput {
    timed_out: bool,
    output: Output,
}

/// A test-only direct-child owner. Any early return or panic terminates and synchronously reaps the
/// provider before its handle is lost.
struct ChildOwner {
    child: Option<Child>,
}

impl ChildOwner {
    fn spawn(command: &mut Command) -> io::Result<Self> {
        command.stdout(Stdio::piped()).stderr(Stdio::piped());
        command.spawn().map(|child| Self { child: Some(child) })
    }

    fn child(&mut self) -> &mut Child {
        self.child.as_mut().expect("the child remains owned")
    }

    fn finish(mut self, bound: Duration) -> io::Result<BoundedOutput> {
        let deadline = Instant::now() + bound;
        let (timed_out, status) = loop {
            if let Some(status) = self.child().try_wait()? {
                break (false, status);
            }
            let now = Instant::now();
            if now >= deadline {
                // Recheck after the deadline before sending a signal so a naturally completed
                // process is not misreported as a timeout because of the polling interval.
                if let Some(status) = self.child().try_wait()? {
                    break (false, status);
                }
                self.child().kill()?;
                break (true, self.child().wait()?);
            }
            thread::sleep((deadline - now).min(POLL_INTERVAL));
        };

        let mut stdout = Vec::new();
        let mut stderr = Vec::new();
        self.child()
            .stdout
            .take()
            .expect("stdout was piped")
            .read_to_end(&mut stdout)?;
        self.child()
            .stderr
            .take()
            .expect("stderr was piped")
            .read_to_end(&mut stderr)?;
        self.child.take();
        Ok(BoundedOutput {
            timed_out,
            output: Output {
                status,
                stdout,
                stderr,
            },
        })
    }
}

impl Drop for ChildOwner {
    fn drop(&mut self) {
        if let Some(child) = &mut self.child {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

fn run_bounded(command: &mut Command, bound: Duration) -> io::Result<BoundedOutput> {
    ChildOwner::spawn(command)?.finish(bound)
}

#[test]
fn request_log_scratch_is_unique_and_removed_on_unwind() {
    let first = owned_scratch("isolation");
    let first_path = first.path().to_path_buf();
    let second = owned_scratch("isolation");
    let second_path = second.path().to_path_buf();
    assert_ne!(first_path, second_path);

    drop(first);
    assert!(!first_path.exists(), "ordinary cleanup removes its scratch");

    let unwound = std::panic::catch_unwind(move || {
        let _owned_until_unwind = second;
        panic!("exercise panic-safe scratch cleanup");
    });
    assert!(unwound.is_err());
    assert!(
        !second_path.exists(),
        "unwind cleanup removes its distinct scratch"
    );
}

/// What this catches: relying on Cargo's source-filename autobin while the shipped command and its
/// own diagnostics promise `marion-canned`, or retaining a second accidental installed alias.
#[test]
fn the_documented_canned_provider_is_the_only_packaged_binary() {
    let binary = env!("CARGO_BIN_EXE_marion-canned");
    assert!(
        option_env!("CARGO_BIN_EXE_canned").is_none(),
        "the historical source-filename autobin is not a second installed API"
    );

    let run = run_bounded(
        Command::new(binary).env("MARION_CANNED_PORT", "not-a-port"),
        EXIT_BOUND,
    )
    .expect("the packaged provider starts");
    assert!(!run.timed_out, "invalid configuration must exit on its own");
    assert_eq!(run.output.status.code(), Some(1));
    assert!(
        run.output.stdout.is_empty(),
        "provider diagnostics stay on stderr"
    );
    assert!(
        String::from_utf8_lossy(&run.output.stderr).starts_with("marion-canned: "),
        "the packaged command names itself: {run:?}"
    );
}

/// What this catches: treating a misspelled deterministic scenario as the legacy default and
/// silently serving a different conversation after the listener has gone live.
#[test]
fn empty_and_unknown_scenarios_are_refused_before_bind_or_log() {
    for (index, invalid) in ["", "not-a-scenario"].into_iter().enumerate() {
        let scratch = owned_scratch(&format!("invalid-scenario-{index}"));
        let reqlog = scratch.path().join("requests.jsonl");
        let run = run_bounded(
            Command::new(env!("CARGO_BIN_EXE_marion-canned"))
                .env("MARION_CANNED_PORT", "0")
                .env("MARION_CANNED_REQLOG", &reqlog)
                .env("MARION_CANNED_SCENARIO", invalid),
            EXIT_BOUND,
        )
        .expect("the packaged provider starts");

        assert!(!run.timed_out, "{invalid:?} must fail before serving");
        assert_eq!(run.output.status.code(), Some(1));
        assert!(run.output.stdout.is_empty());
        let stderr = String::from_utf8_lossy(&run.output.stderr);
        assert!(
            stderr.contains(&format!("MARION_CANNED_SCENARIO={invalid:?}")),
            "the refusal names the invalid setting: {run:?}"
        );
        assert!(!stderr.contains("listening on"), "refusal preceded bind");
        assert!(!reqlog.exists(), "refusal must not create a request log");
    }
}

#[cfg(any(unix, windows))]
fn invalid_utf8_os_string() -> OsString {
    #[cfg(unix)]
    {
        OsString::from_vec(vec![0xff])
    }
    #[cfg(windows)]
    {
        OsString::from_wide(&[0xd800])
    }
}

/// What this catches: accidentally replacing `var_os` with the lossy Unicode environment reader,
/// which would admit a different scenario or report the setting as absent before serving.
#[cfg(any(unix, windows))]
#[test]
fn a_non_utf8_scenario_is_refused_before_bind_or_log() {
    let scratch = owned_scratch("non-utf8-scenario");
    let reqlog = scratch.path().join("requests.jsonl");
    let run = run_bounded(
        Command::new(env!("CARGO_BIN_EXE_marion-canned"))
            .env("MARION_CANNED_PORT", "0")
            .env("MARION_CANNED_REQLOG", &reqlog)
            .env("MARION_CANNED_SCENARIO", invalid_utf8_os_string()),
        EXIT_BOUND,
    )
    .expect("the packaged provider starts");

    assert!(!run.timed_out, "non-UTF-8 must fail before serving");
    assert_eq!(run.output.status.code(), Some(1));
    assert!(run.output.stdout.is_empty());
    let stderr = String::from_utf8_lossy(&run.output.stderr);
    assert!(stderr.contains("MARION_CANNED_SCENARIO="), "{run:?}");
    assert!(stderr.contains("is not valid UTF-8"), "{run:?}");
    assert!(!stderr.contains("listening on"), "refusal preceded bind");
    assert!(!reqlog.exists(), "refusal must not create a request log");
}

/// What this catches: making the packaging contract depend on a child that exits only while the
/// expected validation failure still exists. A successfully started provider is deliberately
/// long-lived, so the test process must bound, terminate, and reap it itself.
#[test]
fn a_long_lived_packaged_provider_is_bounded_and_reaped() {
    let scratch = owned_scratch("long-lived");
    let run = run_bounded(
        Command::new(env!("CARGO_BIN_EXE_marion-canned"))
            .env("MARION_CANNED_PORT", "0")
            .env(
                "MARION_CANNED_REQLOG",
                scratch.path().join("requests.jsonl"),
            ),
        Duration::from_secs(1),
    )
    .expect("the packaged provider starts");

    assert!(
        run.timed_out,
        "a valid provider remains alive until owned cleanup"
    );
    assert!(
        !run.output.status.success(),
        "owned cleanup terminates the child"
    );
}
