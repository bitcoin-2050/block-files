// Copyright 2026 Mounir R'Quiba
// SPDX-License-Identifier: Apache-2.0

//! The files of a node that is running: a record half written at this moment is whole a moment later, and
//! is no damage.

use std::path::Path;
use std::thread;
use std::time::{Duration, SystemTime};

/// A file that nothing wrote to for longer than this is read as it is: what is wrong in it stays wrong.
const WRITTEN_LATELY: Duration = Duration::from_secs(10);
/// How often the file is looked at while a node is given the time to end what it writes.
const PAUSE_BETWEEN_LOOKS: Duration = Duration::from_millis(50);
/// Half a second without a single writing, and nobody is in the middle of a block: a system holds a writer
/// back for a fifth of a second at most when the disk does not follow.
const LOOKS_BEFORE_GIVING_UP: usize = 10;
/// Two seconds in all, where a block takes milliseconds to write.
const MAX_LOOKS: usize = 40;

/// What tells one writing of a file from the next.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Writing {
    length_bytes: u64,
    modified: SystemTime,
}

/// What `read` gives of the file at `path`, read again while a node is writing the file and `is_whole`
/// refuses what was read. The last reading is given as it is.
pub(crate) fn read_until_whole<Reading>(
    path: &Path,
    mut read: impl FnMut() -> Reading,
    is_whole: impl Fn(&Reading) -> bool,
) -> Reading {
    // Looked at before each reading: what is written meanwhile is seen at the next look.
    let mut writing = last_writing_of(path);
    let mut reading = read();
    let mut quiet_looks = 0;
    for _ in 0..MAX_LOOKS {
        if !writing.is_some_and(is_recent) || is_whole(&reading) {
            return reading;
        }
        thread::sleep(PAUSE_BETWEEN_LOOKS);
        let now_writing = last_writing_of(path);
        if now_writing == writing {
            quiet_looks += 1;
            if quiet_looks < LOOKS_BEFORE_GIVING_UP {
                continue;
            }
            // Two writings of one instant have the same date: the last word is that of the file.
            return read();
        }
        writing = now_writing;
        quiet_looks = 0;
        reading = read();
    }
    reading
}

/// The last writing of the file at `path`; `None` when the system does not say, and there is nothing to wait
/// for.
fn last_writing_of(path: &Path) -> Option<Writing> {
    let metadata = path.metadata().ok()?;
    Some(Writing {
        length_bytes: metadata.len(),
        modified: metadata.modified().ok()?,
    })
}

/// Whether `writing` is one of the last seconds. A disk of another machine may date its files a little ahead
/// of the clock of this one.
fn is_recent(writing: Writing) -> bool {
    let distance = match SystemTime::now().duration_since(writing.modified) {
        Ok(age) => age,
        Err(ahead) => ahead.duration(),
    };
    distance < WRITTEN_LATELY
}

#[cfg(test)]
mod tests {
    #![allow(
        clippy::unwrap_used,
        reason = "tests: a failure is the test failure, with its location"
    )]

    use std::cell::Cell;
    use std::fs::{self, File};
    use std::path::PathBuf;

    use super::*;

    struct TestFile(PathBuf);

    impl TestFile {
        fn new(name: &str) -> TestFile {
            let path = crate::test_folders::own_folder()
                .join(format!("being-written-{}-{name}", std::process::id()));
            fs::write(&path, b"a record").unwrap();
            TestFile(path)
        }

        fn date(&self, modified: SystemTime) {
            let file = File::options().write(true).open(&self.0).unwrap();
            file.set_modified(modified).unwrap();
        }
    }

    impl Drop for TestFile {
        fn drop(&mut self) {
            fs::remove_file(&self.0).unwrap();
        }
    }

    /// How many times the file is read when it is whole from the reading number `whole_from` on, and somebody
    /// writes to it after each of the first `writings` readings.
    fn readings_until(file: &TestFile, whole_from: usize, writings: usize) -> usize {
        let readings = Cell::new(0);
        let last = read_until_whole(
            &file.0,
            || {
                readings.set(readings.get() + 1);
                if readings.get() <= writings {
                    fs::write(&file.0, "x".repeat(readings.get())).unwrap();
                }
                readings.get()
            },
            |reading| *reading >= whole_from,
        );
        assert_eq!(last, readings.get());
        last
    }

    #[test]
    fn passing_a_whole_file_is_read_once() {
        assert_eq!(readings_until(&TestFile::new("whole"), 1, 0), 1);
    }

    #[test]
    fn inverse_a_file_that_becomes_whole_is_read_until_then() {
        assert_eq!(readings_until(&TestFile::new("becomes"), 4, usize::MAX), 4);
    }

    /// Nothing writes to it any more: waiting would not mend it.
    #[test]
    fn neutral_an_old_file_is_read_once_whatever_it_holds() {
        let file = TestFile::new("old");
        file.date(SystemTime::now() - WRITTEN_LATELY);

        assert_eq!(readings_until(&file, usize::MAX, 0), 1);
    }

    /// Damaged a moment ago, and nobody writes to it: half a second, and one last reading.
    #[test]
    fn breaking_a_file_that_nobody_mends_is_given_as_it_is() {
        let file = TestFile::new("stays");

        assert_eq!(readings_until(&file, usize::MAX, 0), 2);
    }

    /// A writer that never ends does not hold the reader for ever.
    #[test]
    fn breaking_a_file_written_without_end_is_given_as_it_is() {
        let file = TestFile::new("without-end");

        assert_eq!(readings_until(&file, usize::MAX, usize::MAX), 1 + MAX_LOOKS);
    }

    #[test]
    fn derived_a_date_ahead_of_the_clock_counts_as_its_distance() {
        let file = TestFile::new("ahead");
        let is_file_recent = || last_writing_of(&file.0).is_some_and(is_recent);

        file.date(SystemTime::now() + WRITTEN_LATELY / 2);
        assert!(is_file_recent());
        file.date(SystemTime::now() + WRITTEN_LATELY * 2);
        assert!(!is_file_recent());
        assert_eq!(last_writing_of(Path::new("no such file")), None);
    }
}
