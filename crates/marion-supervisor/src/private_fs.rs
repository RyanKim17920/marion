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

/// Open `path` for appending, creating it `0600` and its missing parents `0700`.
///
/// A file an older marion created `0644` is narrowed on open, through the handle, so a journal or
/// event stream that predates this rule stops being readable the next time marion writes to it.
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
/// that already existed with a wider mode the same way [`open_append`] does.
pub(crate) fn create(path: &Path) -> io::Result<File> {
    open(path, OpenOptions::new().write(true).truncate(true))
}

/// [`open_append`], **refusing anything but a regular file at `path`**: for a file in a directory
/// a process other than marion could have written into. A planted link is refused by
/// `O_NOFOLLOW`, so the append never lands in whatever it names; a planted FIFO is opened
/// `O_NONBLOCK`, so with no reader the open fails at once (`ENXIO`) instead of waiting for one,
/// and with a reader it is refused by `fstat` before anything is written or narrowed. The flag
/// stays set: it changes nothing for a regular file.
pub(crate) fn open_append_no_follow(path: &Path) -> io::Result<File> {
    use rustix::fs::OFlags;
    if let Some(dir) = path.parent() {
        create_dir_all(dir)?;
    }
    let file = OpenOptions::new()
        .append(true)
        .create(true)
        .mode(0o600)
        .custom_flags((OFlags::NOFOLLOW | OFlags::NONBLOCK).bits() as i32)
        .open(path)?;
    if !file.metadata()?.file_type().is_file() {
        return Err(io::Error::other(format!(
            "{} is not a regular file",
            path.display()
        )));
    }
    file.set_permissions(std::fs::Permissions::from_mode(0o600))?;
    Ok(file)
}

fn open(path: &Path, options: &mut OpenOptions) -> io::Result<File> {
    if let Some(dir) = path.parent() {
        create_dir_all(dir)?;
    }
    let file = options.create(true).mode(0o600).open(path)?;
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

/// **Read back a small document marion wrote, refusing anything planted in its place**: opened
/// `O_NOFOLLOW | O_NONBLOCK | O_CLOEXEC`, so a link is refused and a FIFO cannot block the open;
/// refused unless the handle is a regular file; and refused past `cap` bytes rather than read
/// without end.
pub(crate) fn read_capped(path: &Path, cap: u64) -> io::Result<Vec<u8>> {
    use rustix::fs::{FileType, OFlags};
    use std::io::Read;
    let fd = rustix::fs::open(
        path,
        OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC,
        rustix::fs::Mode::empty(),
    )?;
    let stat = rustix::fs::fstat(&fd)?;
    if FileType::from_raw_mode(stat.st_mode) != FileType::RegularFile {
        return Err(io::Error::other(format!(
            "{} is not a regular file",
            path.display()
        )));
    }
    let mut bytes = Vec::new();
    File::from(fd).take(cap + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > cap {
        return Err(io::Error::other(format!(
            "{} is longer than {cap} bytes",
            path.display()
        )));
    }
    Ok(bytes)
}

fn replace(path: &Path, bytes: &[u8], mode: u32) -> io::Result<()> {
    let dir = match path.parent() {
        Some(d) if !d.as_os_str().is_empty() => d,
        _ => Path::new("."),
    };
    let mut nonce = [0u8; 8];
    getrandom::fill(&mut nonce).map_err(io::Error::other)?;
    let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("file");
    let staged = dir.join(format!(
        ".{name}.{}.{}",
        std::process::id(),
        nonce.iter().map(|b| format!("{b:02x}")).collect::<String>()
    ));
    let written = (|| -> io::Result<()> {
        let mut f = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(mode)
            .open(&staged)?;
        f.write_all(bytes)?;
        f.sync_all()?;
        std::fs::rename(&staged, path)
    })();
    if written.is_err() {
        let _ = std::fs::remove_file(&staged);
        return written;
    }
    File::open(dir)?.sync_all()
}

#[cfg(test)]
mod tests {
    use super::*;
    use marion_testsupport::scratch;

    fn mode(p: &Path) -> u32 {
        std::fs::metadata(p).unwrap().permissions().mode() & 0o777
    }

    /// **A small file marion wrote is read back; anything planted in its place is refused, and
    /// promptly**: a FIFO (which a blocking open would wait on forever), a link to `/dev/zero`
    /// (which an unbounded read would never finish), and a regular file past the cap.
    #[test]
    fn a_capped_read_takes_a_small_regular_file_and_refuses_a_fifo_a_link_or_an_oversize_file() {
        let dir = scratch("private-fs-capped");
        let good = dir.join("good");
        write_atomic(&good, b"/usr/bin:/bin").unwrap();
        assert_eq!(read_capped(&good, 64).unwrap(), b"/usr/bin:/bin");

        let fifo = dir.join("fifo");
        assert!(
            std::process::Command::new("mkfifo")
                .arg(&fifo)
                .status()
                .unwrap()
                .success()
        );
        let link = dir.join("link");
        std::os::unix::fs::symlink("/dev/zero", &link).unwrap();
        let big = dir.join("big");
        write_atomic(&big, &[b'x'; 65]).unwrap();
        let started = std::time::Instant::now();
        for refused in [&fifo, &link, &big] {
            assert!(read_capped(refused, 64).is_err(), "{}", refused.display());
        }
        assert!(started.elapsed() < std::time::Duration::from_secs(2));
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

    /// Mutation: drop the `custom_flags` and the append lands in the link's target.
    #[test]
    fn a_no_follow_append_refuses_a_symlink_and_leaves_its_target_alone() {
        let dir = scratch("private-fs-no-follow");
        let target = dir.join("elsewhere");
        std::fs::write(&target, b"theirs\n").unwrap();
        let link = dir.join("runs.jsonl");
        std::os::unix::fs::symlink(&target, &link).unwrap();
        assert!(open_append_no_follow(&link).is_err());
        assert_eq!(std::fs::read(&target).unwrap(), b"theirs\n");
        let plain = dir.join("fresh").join("runs.jsonl");
        open_append_no_follow(&plain).unwrap();
        assert_eq!(mode(&plain), 0o600);
        assert_eq!(mode(plain.parent().unwrap()), 0o700);
    }

    /// A FIFO is refused at once, with no reader (`ENXIO`) and with one (`fstat`). Mutation: drop
    /// `NONBLOCK` and the first case hangs; drop the `fstat` and the second opens it.
    #[test]
    fn a_no_follow_append_refuses_a_fifo_without_waiting() {
        let dir = scratch("private-fs-no-follow-fifo");
        let fifo = dir.join("runs.jsonl");
        let made = std::process::Command::new("mkfifo")
            .arg(&fifo)
            .status()
            .unwrap();
        assert!(made.success());
        assert!(open_append_no_follow(&fifo).is_err(), "no reader");
        let reader = OpenOptions::new()
            .read(true)
            .custom_flags(rustix::fs::OFlags::NONBLOCK.bits() as i32)
            .open(&fifo)
            .unwrap();
        assert!(open_append_no_follow(&fifo).is_err(), "a reader waiting");
        drop(reader);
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
