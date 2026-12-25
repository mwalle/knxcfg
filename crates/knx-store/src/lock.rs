//! The project lock: `flock(2)` on `<project>/.knxcfg.lock`.
//!
//! Readers take it shared, writers exclusive for the whole load → change →
//! save, so a reader never sees half of a change and two writers never undo
//! each other's work. The kernel drops the lock when the process ends, so a
//! crash leaves nothing stale behind. It only coordinates processes on one
//! host; copies of a project on several hosts are separate git clones.

use anyhow::{bail, Context, Result};
use std::fs::{File, OpenOptions};
use std::io::ErrorKind;
use std::os::unix::io::AsRawFd;
use std::path::Path;
use std::time::{Duration, Instant};

/// The lock file's name, in the project's top-level directory.
pub const LOCK_FILE: &str = ".knxcfg.lock";

/// How long to wait for another knxcfg to finish before giving up.
const WAIT: Duration = Duration::from_secs(10);
const POLL: Duration = Duration::from_millis(20);

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Mode {
    Shared,
    Exclusive,
}

/// A held lock; released when dropped.
pub(crate) struct ProjectLock {
    _file: Option<File>,
}

impl ProjectLock {
    pub(crate) fn acquire(dir: &Path, mode: Mode) -> Result<Self> {
        let path = dir.join(LOCK_FILE);
        let file = match OpenOptions::new().read(true).write(true).create(true).truncate(false).open(&path) {
            Ok(f) => f,
            // A project nobody may write to can still be read: nobody can
            // change it under the reader either.
            Err(e) if mode == Mode::Shared && matches!(e.kind(), ErrorKind::PermissionDenied | ErrorKind::ReadOnlyFilesystem) => {
                return Ok(ProjectLock { _file: None });
            }
            Err(e) => return Err(e).with_context(|| format!("opening {}", path.display())),
        };
        let op = match mode {
            Mode::Shared => libc::LOCK_SH,
            Mode::Exclusive => libc::LOCK_EX,
        };
        let deadline = Instant::now() + WAIT;
        loop {
            // SAFETY: flock on a file descriptor this function owns.
            if unsafe { libc::flock(file.as_raw_fd(), op | libc::LOCK_NB) } == 0 {
                return Ok(ProjectLock { _file: Some(file) });
            }
            let err = std::io::Error::last_os_error();
            match err.raw_os_error() {
                Some(libc::EWOULDBLOCK) | Some(libc::EINTR) => {}
                _ => return Err(err).with_context(|| format!("locking {}", path.display())),
            }
            if Instant::now() >= deadline {
                bail!("the project is busy: another knxcfg has held {} for {}s", path.display(), WAIT.as_secs());
            }
            std::thread::sleep(POLL);
        }
    }
}
