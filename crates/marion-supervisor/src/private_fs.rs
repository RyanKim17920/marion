//! **marion's state is the operator's alone**: every directory it makes under the state root is
//! `0700` and every document it writes there is `0600`.
//!
//! The state tree names each node, its task, its workspace and its transcript, and a config
//! document can carry a capability token. `create_dir_all` and a plain `OpenOptions` leave both to
//! the umask, which on a stock system grants every local user read access. One place decides the
//! modes so a new writer cannot forget them.
//!
//! It is also the one place a document is *replaced*: [`write_atomic`] is the only way marion
//! rewrites a whole file it keeps (a contract, a config document, an index), so a reader or a crash
//! sees the old document or the new one and never a truncated middle.
//!
//! [`write_atomic`]: crate::private_fs::write_atomic

use std::fs::{File, OpenOptions};
use std::io::{self, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::path::Path;

/// **No core file of this process, or of any process it starts**: `RLIMIT_CORE` 0, soft and hard.
/// A crashing supervisor or harness would otherwise write its whole memory — node tokens, endpoint
/// keys, the operator's inherited login — to a core file wherever the system puts them. Children
/// inherit the limit, and a process cannot raise a hard limit back, so every harness marion
/// launches is covered by one call at each binary's start.
pub fn forbid_core_dumps() -> io::Result<()> {
    use rustix::process::{Resource, Rlimit, setrlimit};
    setrlimit(
        Resource::Core,
        Rlimit {
            current: Some(0),
            maximum: Some(0),
        },
    )
    .map_err(io::Error::from)
}

/// `create_dir_all`, with every directory it creates made `0700`. A directory that already exists
/// keeps its mode: an operator who widened one did so on purpose.
pub(crate) fn create_dir_all(path: &Path) -> io::Result<()> {
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(path)
}

/// [`create_dir_all`] for a directory a node can replace (its agent dir, its `tmp/`): made where
/// missing, then refused unless `path` itself is a directory and not a link to one. A node may
/// move such a directory aside and leave a link in its place, and marion's writes below it would
/// then land wherever the link pointed, outside every sandbox.
pub(crate) fn real_dir(path: &Path) -> io::Result<()> {
    create_dir_all(path)?;
    let kind = std::fs::symlink_metadata(path)?.file_type();
    if kind.is_dir() {
        return Ok(());
    }
    Err(io::Error::other(format!(
        "{} is a link or a file where marion keeps a directory; refusing to write below it",
        path.display()
    )))
}

/// Open `path` for appending, creating it `0600` and its missing parents `0700`.
///
/// A file an older marion created `0644` is narrowed on open, through the handle, so a journal or
/// event stream that predates this rule stops being readable the next time marion writes to it.
///
/// **Only a regular file is opened**: a link at `path` is refused (`O_NOFOLLOW`) and so is a FIFO
/// or a device (opened `O_NONBLOCK`, so a FIFO cannot hold the open). Some of these files sit in a
/// directory a node can write (its `events.jsonl` on Linux, its `pty.cast`), and marion appending
/// to or truncating whatever a planted link named would be writing an operator file outside
/// every sandbox.
pub(crate) fn open_append(path: &Path) -> io::Result<File> {
    open(path, OpenOptions::new().append(true))
}

/// Open `path` for appending, creating it `0600`, **refusing a symlink at `path`** (`O_NOFOLLOW`)
/// and creating no parent: for a file in a directory others could have written a name into before
/// marion audited it (the `/tmp` socket fallback), where following a planted link would append
/// marion's output to a file of someone else's choosing. Narrowed to `0600` like [`open_append`].
pub(crate) fn open_append_no_follow(path: &Path) -> io::Result<File> {
    let file = OpenOptions::new()
        .append(true)
        .create(true)
        .mode(0o600)
        .custom_flags(rustix::fs::OFlags::NOFOLLOW.bits() as i32)
        .open(path)?;
    file.set_permissions(std::fs::Permissions::from_mode(0o600))?;
    Ok(file)
}

/// Create or truncate `path` for writing, `0600`, with its missing parents `0700`, narrowing a file
/// that already existed with a wider mode the same way [`open_append`] does, and opening only a
/// regular file as it does.
pub(crate) fn create(path: &Path) -> io::Result<File> {
    open(path, OpenOptions::new().write(true).truncate(true))
}

fn open(path: &Path, options: &mut OpenOptions) -> io::Result<File> {
    if let Some(dir) = path.parent() {
        create_dir_all(dir)?;
    }
    let file = options
        .create(true)
        .mode(0o600)
        .custom_flags((rustix::fs::OFlags::NOFOLLOW | rustix::fs::OFlags::NONBLOCK).bits() as i32)
        .open(path)?;
    if !file.metadata()?.is_file() {
        return Err(io::Error::other(format!(
            "{} is not a regular file",
            path.display()
        )));
    }
    // `mode` applies only to a file this call creates.
    file.set_permissions(std::fs::Permissions::from_mode(0o600))?;
    Ok(file)
}

/// Replace `path` with `bytes`, `0600`, creating missing parents `0700`.
///
/// Through a sibling staging file opened `O_EXCL` under an unguessable name, `fsync`ed, renamed
/// over `path`, and then the directory `fsync`ed so the rename itself survives a crash. A staging
/// file is removed on any failure. Truncating `path` and writing in place is what this replaces:
/// a crash between the two left an empty document, and a concurrent reader saw a prefix.
pub(crate) fn write_atomic(path: &Path, bytes: &[u8]) -> io::Result<()> {
    if let Some(dir) = path.parent() {
        create_dir_all(dir)?;
    }
    replace(path, bytes, 0o600)
}

/// [`write_atomic`] for a document that lives in the operator's repository rather than marion's
/// state (`.marion/agents.toml`): the same replacement, with the umask's modes, because the file is
/// the project's and holds no secret.
#[cfg(any(test, feature = "client"))]
pub(crate) fn write_atomic_shared(path: &Path, bytes: &[u8]) -> io::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    replace(path, bytes, 0o666)
}

/// [`write_atomic`] for a document **in a directory a node can write** (its agent dir's
/// `config/`), where whatever sits at `path` or above it may be a link the node planted, and
/// marion's unsandboxed process must not write, truncate or chmod through it.
///
/// `path` must lie below `anchor`, a directory only marion writes (the node's agent dir, whose
/// parent the node cannot write). From `anchor` down, each directory is opened `O_DIRECTORY |
/// O_NOFOLLOW` relative to the one above it (made `0700` first where missing), so a link or a
/// file in place of any of them refuses the write by name rather than leading elsewhere, and
/// nothing can be swapped in between the check and the write. The document itself is replaced
/// as [`write_atomic`] replaces one: a link at `path` is renamed over, never written through.
pub(crate) fn write_atomic_within(anchor: &Path, path: &Path, bytes: &[u8]) -> io::Result<()> {
    use rustix::fs::{Mode, OFlags};
    use std::path::Component;
    let outside = || {
        io::Error::other(format!(
            "{} is not a file below {}",
            path.display(),
            anchor.display()
        ))
    };
    let parts = path
        .strip_prefix(anchor)
        .map_err(|_| outside())?
        .components()
        .map(|c| match c {
            Component::Normal(part) => Ok(part),
            _ => Err(outside()),
        })
        .collect::<io::Result<Vec<_>>>()?;
    let Some((name, dirs)) = parts.split_last() else {
        return Err(outside());
    };
    create_dir_all(anchor)?;
    let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    let mut walked = anchor.to_path_buf();
    let not_a_dir = |walked: &Path, e: rustix::io::Errno| {
        if e == rustix::io::Errno::LOOP || e == rustix::io::Errno::NOTDIR {
            io::Error::other(format!(
                "{} is a link or a file where marion keeps a directory; refusing to write {}",
                walked.display(),
                path.display()
            ))
        } else {
            e.into()
        }
    };
    let mut dir =
        rustix::fs::open(anchor, flags, Mode::empty()).map_err(|e| not_a_dir(anchor, e))?;
    for part in dirs {
        walked.push(part);
        match rustix::fs::mkdirat(&dir, *part, Mode::from_raw_mode(0o700)) {
            Err(e) if e != rustix::io::Errno::EXIST => return Err(e.into()),
            _ => {}
        }
        dir = rustix::fs::openat(&dir, *part, flags, Mode::empty())
            .map_err(|e| not_a_dir(&walked, e))?;
    }
    replace_in(&dir, name, bytes, 0o600)
}

fn replace(path: &Path, bytes: &[u8], mode: u32) -> io::Result<()> {
    let dir = match path.parent() {
        Some(d) if !d.as_os_str().is_empty() => d,
        _ => Path::new("."),
    };
    let name = path
        .file_name()
        .ok_or_else(|| io::Error::other(format!("{} names no file", path.display())))?;
    replace_in(&File::open(dir)?.into(), name, bytes, mode)
}

/// Replace `name` in the open directory `dir`: a sibling staged `O_CREAT | O_EXCL | O_NOFOLLOW`
/// under an unguessable name with `mode` (narrowed by the umask), written, `fsync`ed and renamed
/// over `name`, then `dir` `fsync`ed so the rename itself survives a crash. rename(2) replaces a
/// link at `name` rather than following it. The staging file is removed on any failure.
fn replace_in(
    dir: &std::os::fd::OwnedFd,
    name: &std::ffi::OsStr,
    bytes: &[u8],
    mode: u32,
) -> io::Result<()> {
    use rustix::fs::{AtFlags, Mode, OFlags};
    let mut nonce = [0u8; 8];
    getrandom::fill(&mut nonce).map_err(io::Error::other)?;
    let staged = format!(
        ".{}.{}.{}",
        name.to_str().unwrap_or("file"),
        std::process::id(),
        nonce.iter().map(|b| format!("{b:02x}")).collect::<String>()
    );
    let fd = rustix::fs::openat(
        dir,
        staged.as_str(),
        OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::from_raw_mode(mode as rustix::fs::RawMode),
    )?;
    let written = (|| -> io::Result<()> {
        let mut f = File::from(fd);
        f.write_all(bytes)?;
        f.sync_all()?;
        Ok(rustix::fs::renameat(dir, staged.as_str(), dir, name)?)
    })();
    if written.is_err() {
        let _ = rustix::fs::unlinkat(dir, staged.as_str(), AtFlags::empty());
        return written;
    }
    Ok(rustix::fs::fsync(dir)?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use marion_testsupport::scratch;

    fn mode(p: &Path) -> u32 {
        std::fs::metadata(p).unwrap().permissions().mode() & 0o777
    }

    /// **No core file, here or in any child**: after the call the limit is 0 soft and hard, and a
    /// process started afterwards reports 0 too, so every harness marion launches inherits it.
    #[test]
    fn core_dumps_are_off_for_the_process_and_everything_it_starts() {
        forbid_core_dumps().unwrap();
        let limit = rustix::process::getrlimit(rustix::process::Resource::Core);
        assert_eq!((limit.current, limit.maximum), (Some(0), Some(0)));
        let child = std::process::Command::new("/bin/sh")
            .args(["-c", "ulimit -c; ulimit -H -c"])
            .output()
            .unwrap();
        assert_eq!(String::from_utf8_lossy(&child.stdout), "0\n0\n");
    }

    /// Mutation: drop the `set_permissions` and a pre-existing `0644` file stays `0644`.
    #[test]
    fn an_existing_world_readable_file_is_narrowed_on_open() {
        let dir = scratch("private-fs-narrow");
        let path = dir.join("journal.jsonl");
        std::fs::write(&path, b"old\n").unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
        open_append(&path).unwrap();
        assert_eq!(mode(&path), 0o600);
        assert_eq!(
            std::fs::read(&path).unwrap(),
            b"old\n",
            "append, never truncate"
        );
    }

    /// **A link, a FIFO or a directory at the path is refused, and the link's target is
    /// untouched**: neither truncated, appended to, nor chmodded. The FIFO has no reader, so a
    /// blocking open would hang this test rather than fail it.
    #[test]
    fn create_and_append_open_only_a_regular_file_and_never_through_a_link() {
        let dir = scratch("private-fs-no-link");
        let theirs = dir.join("theirs");
        std::fs::write(&theirs, b"operator's\n").unwrap();
        std::fs::set_permissions(&theirs, std::fs::Permissions::from_mode(0o644)).unwrap();
        let link = dir.join("events.jsonl");
        std::os::unix::fs::symlink(&theirs, &link).unwrap();
        let fifo = dir.join("pty.cast");
        assert!(
            std::process::Command::new("mkfifo")
                .arg(&fifo)
                .status()
                .unwrap()
                .success()
        );
        let started = std::time::Instant::now();
        for refused in [&link, &fifo, dir.as_ref()] {
            assert!(create(refused).is_err(), "{}", refused.display());
            assert!(open_append(refused).is_err(), "{}", refused.display());
        }
        assert!(started.elapsed() < std::time::Duration::from_secs(2));
        assert_eq!(std::fs::read(&theirs).unwrap(), b"operator's\n");
        assert_eq!(mode(&theirs), 0o644);
    }

    #[test]
    fn a_created_file_is_truncated_and_owner_only() {
        let dir = scratch("private-fs-create");
        let path = dir.join("nested").join("cast");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, b"a longer old body\n").unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
        std::io::Write::write_all(&mut create(&path).unwrap(), b"new\n").unwrap();
        assert_eq!(mode(&path), 0o600);
        assert_eq!(std::fs::read(&path).unwrap(), b"new\n");
    }

    #[test]
    fn a_replaced_document_is_whole_owner_only_and_leaves_no_staging_file() {
        let dir = scratch("private-fs-atomic");
        let path = dir.join("fresh").join("doc.json");
        write_atomic(&path, b"first").unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
        write_atomic(&path, b"second").unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"second");
        assert_eq!(mode(&path), 0o600, "the replacement carries its own mode");
        assert_eq!(mode(path.parent().unwrap()), 0o700);
        assert_eq!(
            std::fs::read_dir(path.parent().unwrap()).unwrap().count(),
            1
        );
    }

    /// Mutation: drop the `remove_file` and the failed rename leaves its staging file behind.
    #[test]
    fn a_failed_replacement_keeps_the_old_target_and_cleans_up() {
        let dir = scratch("private-fs-atomic-fail");
        let target = dir.join("occupied");
        std::fs::create_dir(&target).unwrap();
        std::fs::write(target.join("inside"), b"kept").unwrap();
        assert!(
            write_atomic(&target, b"new").is_err(),
            "rename over a non-empty dir"
        );
        let names: Vec<_> = std::fs::read_dir(&dir)
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        assert_eq!(names, ["occupied"], "no staging file survives");
        assert_eq!(std::fs::read(target.join("inside")).unwrap(), b"kept");
    }

    /// The repository document is replaced the same way; its mode is the umask's, which a test
    /// cannot read without racing every other test's file creation, so only the replacement is
    /// asserted here.
    #[test]
    fn a_shared_document_is_replaced_whole() {
        let dir = scratch("private-fs-atomic-shared");
        let path = dir.join(".marion").join("agents.toml");
        write_atomic_shared(&path, b"old").unwrap();
        write_atomic_shared(&path, b"new").unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"new");
        assert_eq!(
            std::fs::read_dir(path.parent().unwrap()).unwrap().count(),
            1
        );
    }

    #[test]
    fn every_created_level_is_owner_only() {
        let dir = scratch("private-fs-levels");
        let deep = dir.join("a").join("b").join("c");
        create_dir_all(&deep).unwrap();
        for p in [dir.join("a"), dir.join("a/b"), deep] {
            assert_eq!(mode(&p), 0o700, "{}", p.display());
        }
    }

    /// **A write within an anchor makes each missing level `0700` and the document `0600`**,
    /// and takes no path that leaves the anchor, by `..` or by being elsewhere.
    #[test]
    fn a_write_within_makes_owner_only_levels_and_stays_below_its_anchor() {
        let scratch = scratch("private-fs-within");
        let anchor = scratch.to_path_buf();
        let doc = anchor.join("config/a/doc.json");
        write_atomic_within(&anchor, &doc, b"{}").unwrap();
        assert_eq!(std::fs::read(&doc).unwrap(), b"{}");
        assert_eq!(mode(&doc), 0o600);
        for p in [anchor.join("config"), anchor.join("config/a")] {
            assert_eq!(mode(&p), 0o700, "{}", p.display());
        }
        for outside in [
            anchor.join("config/../../escaped"),
            anchor.parent().unwrap().join("beside"),
            anchor.clone(),
        ] {
            assert!(
                write_atomic_within(&anchor, &outside, b"x").is_err(),
                "{}",
                outside.display()
            );
        }
        assert!(!anchor.parent().unwrap().join("escaped").exists());
        assert!(!anchor.parent().unwrap().join("beside").exists());
    }

    /// A log opened where others may have written a name first: created and narrowed `0600`,
    /// and a symlink at its name is refused rather than followed.
    #[test]
    fn a_no_follow_append_is_owner_only_and_refuses_a_planted_link() {
        let dir = scratch("private-fs-no-follow");
        let log = dir.join("a.log");
        open_append_no_follow(&log).unwrap();
        assert_eq!(mode(&log), 0o600);
        std::fs::set_permissions(&log, std::fs::Permissions::from_mode(0o644)).unwrap();
        open_append_no_follow(&log).unwrap();
        assert_eq!(mode(&log), 0o600, "a wider file is narrowed on open");

        let victim = dir.join("victim");
        std::fs::write(&victim, b"theirs").unwrap();
        let planted = dir.join("b.log");
        std::os::unix::fs::symlink(&victim, &planted).unwrap();
        assert!(open_append_no_follow(&planted).is_err());
        assert_eq!(std::fs::read(&victim).unwrap(), b"theirs");
    }
}
