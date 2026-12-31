// Copyright 2026 Mounir R'Quiba
// SPDX-License-Identifier: Apache-2.0

//! Reading bytes at a position, from a file or from memory, through one interface.
//!
//! The scanner works on this trait so that the same code reads a node's files on disk, the
//! fixtures of the tests and the inputs of the fuzzer.

use std::fs::File;
use std::io;

/// Bytes that can be read at any position without moving a cursor.
pub trait PositionedBytes {
    /// Total length, taken once when a scan starts: a file the node is still writing may grow
    /// afterwards, and the scan ignores what was appended.
    ///
    /// # Errors
    ///
    /// The I/O error of the underlying file.
    fn length_bytes(&self) -> io::Result<u64>;

    /// Fills `buffer` with the bytes starting at `offset_bytes`.
    ///
    /// # Errors
    ///
    /// [`io::ErrorKind::UnexpectedEof`] if the bytes end first, or the I/O error of the
    /// underlying file.
    fn read_exact_at(&self, buffer: &mut [u8], offset_bytes: u64) -> io::Result<()>;
}

impl PositionedBytes for [u8] {
    fn length_bytes(&self) -> io::Result<u64> {
        u64::try_from(self.len()).map_err(io::Error::other)
    }

    fn read_exact_at(&self, buffer: &mut [u8], offset_bytes: u64) -> io::Result<()> {
        let start = usize::try_from(offset_bytes).map_err(io::Error::other)?;
        let end = start.checked_add(buffer.len());
        let source = end.and_then(|end| self.get(start..end));
        let Some(source) = source else {
            return Err(io::Error::from(io::ErrorKind::UnexpectedEof));
        };
        buffer.copy_from_slice(source);
        Ok(())
    }
}

/// On Windows, each of these reads moves the file's own cursor.
impl PositionedBytes for File {
    fn length_bytes(&self) -> io::Result<u64> {
        Ok(self.metadata()?.len())
    }

    #[cfg(not(windows))]
    fn read_exact_at(&self, buffer: &mut [u8], offset_bytes: u64) -> io::Result<()> {
        std::os::unix::fs::FileExt::read_exact_at(self, buffer, offset_bytes)
    }

    #[cfg(windows)]
    fn read_exact_at(&self, buffer: &mut [u8], offset_bytes: u64) -> io::Result<()> {
        fill_from(buffer, offset_bytes, |part, part_offset_bytes| {
            std::os::windows::fs::FileExt::seek_read(self, part, part_offset_bytes)
        })
    }
}

/// Fills `buffer` with the bytes from `offset_bytes`, `read_at` giving some of them at each call: how many,
/// and none once the file ends.
#[cfg(any(windows, test))]
fn fill_from(
    buffer: &mut [u8],
    offset_bytes: u64,
    read_at: impl Fn(&mut [u8], u64) -> io::Result<usize>,
) -> io::Result<()> {
    let mut left = buffer;
    let mut next_offset_bytes = offset_bytes;
    while !left.is_empty() {
        match read_at(left, next_offset_bytes) {
            Ok(0) => return Err(io::ErrorKind::UnexpectedEof.into()),
            Ok(read_count) => {
                left = left.get_mut(read_count..).unwrap_or_default();
                let read_bytes = u64::try_from(read_count).map_err(io::Error::other)?;
                next_offset_bytes = next_offset_bytes.saturating_add(read_bytes);
            }
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(error) => return Err(error),
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;
    use std::io;

    use super::{PositionedBytes, fill_from};

    const FILE_BYTES: [u8; 10] = [0, 1, 2, 3, 4, 5, 6, 7, 8, 9];

    /// A read of `FILE_BYTES` that gives `most` bytes at a time.
    fn at_most(most: usize) -> impl Fn(&mut [u8], u64) -> io::Result<usize> {
        move |part, offset_bytes| {
            let start = usize::try_from(offset_bytes).unwrap().min(FILE_BYTES.len());
            let count = part.len().min(most).min(FILE_BYTES.len() - start);
            part[..count].copy_from_slice(&FILE_BYTES[start..start + count]);
            Ok(count)
        }
    }

    #[test]
    fn passing_the_bytes_that_come_by_pieces_are_put_together() {
        let mut buffer = [0; 7];

        fill_from(&mut buffer, 2, at_most(3)).unwrap();

        assert_eq!(buffer, [2, 3, 4, 5, 6, 7, 8]);
    }

    #[test]
    fn breaking_a_file_that_ends_first_is_told() {
        let mut buffer = [0; 5];

        let refused = fill_from(&mut buffer, 6, at_most(3)).unwrap_err();

        assert_eq!(refused.kind(), io::ErrorKind::UnexpectedEof);
    }

    #[test]
    fn breaking_a_failure_of_the_system_is_passed_on() {
        let refusal = |_part: &mut [u8], _offset| Err(io::ErrorKind::PermissionDenied.into());

        let refused = fill_from(&mut [0; 5], 0, refusal).unwrap_err();

        assert_eq!(refused.kind(), io::ErrorKind::PermissionDenied);
    }

    /// A signal cuts a read short: it is asked again.
    #[test]
    fn neutral_a_read_interrupted_changes_nothing() {
        let is_first = Cell::new(true);
        let mut buffer = [0; 4];

        fill_from(&mut buffer, 1, |part, offset_bytes| {
            if is_first.replace(false) {
                return Err(io::ErrorKind::Interrupted.into());
            }
            at_most(4)(part, offset_bytes)
        })
        .unwrap();

        assert_eq!(buffer, [1, 2, 3, 4]);
    }

    /// The system's own way and the loop read the same bytes, wherever they start.
    #[test]
    fn derived_a_file_reads_as_the_loop_does() {
        let path = crate::test_folders::own_folder()
            .join(format!("positioned-read-{}", std::process::id()));
        std::fs::write(&path, FILE_BYTES).unwrap();
        let file = std::fs::File::open(&path).unwrap();

        for offset_bytes in 0..=8 {
            for length in 0..=4 {
                let mut from_the_file = vec![0; length];
                let mut from_the_loop = vec![0; length];
                let file_outcome = file.read_exact_at(&mut from_the_file, offset_bytes);
                let loop_outcome = fill_from(&mut from_the_loop, offset_bytes, at_most(2));
                assert_eq!(
                    file_outcome.map_err(|error| error.kind()),
                    loop_outcome.map_err(|error| error.kind())
                );
                if offset_bytes + u64::try_from(length).unwrap() <= 10 {
                    assert_eq!(from_the_file, from_the_loop);
                }
            }
        }
        drop(file);
        std::fs::remove_file(&path).unwrap();
    }
}
