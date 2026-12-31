// Copyright 2026 Mounir R'Quiba
// SPDX-License-Identifier: Apache-2.0

//! The `blocks` directory of a node, opened read-only: its key, its `blkN.dat` files, and the
//! `revN.dat` file of each.
//!
//! Nothing here writes, locks or renames anything: the directory may belong to a running node.
//! A file the node prunes while it is read comes back as an unreadable file.

use std::fmt;
use std::fs::{self, File};
use std::io;
use std::path::{Path, PathBuf};

use bitcoin2050_obfuscation::{KeyFileError, ObfuscationKey, read_key_file};

use crate::being_written::read_until_whole;
use crate::delivery::BlockReader;
use crate::network::NetworkMagic;
use crate::older_writing::without_older_writing;
use crate::scan::{
    BlockFileNumber, FileEnd, FileScan, ScanError, ScanErrorKind, scan_beside_next_file, scan_file,
};

/// Name of the key file, which masks every byte of the block files.
pub const OBFUSCATION_KEY_FILE_NAME: &str = "xor.dat";

/// Prefix of a block file name.
const BLOCK_FILE_PREFIX: &str = "blk";
/// Start of an undo file name.
const UNDO_FILE_PREFIX: &str = "rev";
/// Suffix of a block file name.
const BLOCK_FILE_SUFFIX: &str = ".dat";

/// Why a directory cannot be opened.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DirectoryError {
    /// The directory cannot be listed.
    Unlistable {
        /// The directory that was listed.
        path: PathBuf,
        /// What the operating system reported.
        reason: io::ErrorKind,
    },
    /// `xor.dat` cannot be used.
    ObfuscationKey(KeyFileError),
}

impl fmt::Display for DirectoryError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            DirectoryError::Unlistable {
                path,
                reason: io::ErrorKind::NotFound,
            } => write!(formatter, "there is no folder {}", path.display()),
            DirectoryError::Unlistable { path, reason } => {
                write!(
                    formatter,
                    "the folder {} cannot be read: {reason}",
                    path.display()
                )
            }
            DirectoryError::ObfuscationKey(error) => error.fmt(formatter),
        }
    }
}

impl std::error::Error for DirectoryError {}

/// The scan of one file, with its number.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct FileScanOutcome {
    /// The number in the file name (`blk<number>.dat`).
    pub file_number: BlockFileNumber,
    /// The blocks found and how the file ended.
    pub scan: FileScan,
}

/// A blocks directory, its obfuscation key and its block files in number order.
#[derive(Debug, Clone)]
pub struct BlockDirectory {
    path: PathBuf,
    magic: NetworkMagic,
    key: ObfuscationKey,
    file_numbers: Vec<BlockFileNumber>,
    last_undo_file: Option<BlockFileNumber>,
}

impl BlockDirectory {
    /// Reads the key and lists the `blkN.dat` files. A `revN.dat` file is opened by the number of its
    /// block file; the others (`index/`) are ignored.
    ///
    /// # Errors
    ///
    /// [`DirectoryError`] if the directory cannot be listed or the key is unusable.
    pub fn open(path: &Path, magic: NetworkMagic) -> Result<BlockDirectory, DirectoryError> {
        // Older nodes write no key: their files are as they are.
        let key = read_key_file(&path.join(OBFUSCATION_KEY_FILE_NAME))
            .map_err(DirectoryError::ObfuscationKey)?
            .unwrap_or(ObfuscationKey::NONE);
        let ListedFiles {
            file_numbers,
            last_undo_file,
        } = list_files(path)?;
        Ok(BlockDirectory {
            path: path.to_path_buf(),
            magic,
            key,
            file_numbers,
            last_undo_file,
        })
    }

    /// The key read from `xor.dat`.
    #[must_use]
    pub fn key(&self) -> ObfuscationKey {
        self.key
    }

    /// The network magic records must start with.
    #[must_use]
    pub fn magic(&self) -> NetworkMagic {
        self.magic
    }

    /// The block file numbers, in increasing order.
    #[must_use]
    pub fn file_numbers(&self) -> &[BlockFileNumber] {
        &self.file_numbers
    }

    /// The block file that an undo file after the last block file tells of. A node writes the coins that a block spent once the block is in its file, and
    /// deletes both files together.
    pub(crate) fn last_file_missing(&self) -> Option<BlockFileNumber> {
        let last_undo_file = self.last_undo_file?;
        let is_after_the_last = self
            .file_numbers
            .last()
            .is_none_or(|last_file| last_undo_file > *last_file);
        is_after_the_last.then_some(last_undo_file)
    }

    /// Full path of a block file.
    #[must_use]
    pub fn file_path(&self, file_number: BlockFileNumber) -> PathBuf {
        self.path.join(file_number.to_string())
    }

    /// Opens a block file read-only.
    ///
    /// # Errors
    ///
    /// The I/O error of the open; [`io::ErrorKind::InvalidInput`] when the name is not that of a file.
    pub fn open_file(&self, file_number: BlockFileNumber) -> io::Result<File> {
        open_ordinary_file(&self.file_path(file_number))
    }

    /// Opens read-only the undo file of the same number as a block file.
    ///
    /// # Errors
    ///
    /// Those of [`BlockDirectory::open_file`].
    pub fn open_undo_file(&self, file_number: BlockFileNumber) -> io::Result<File> {
        open_ordinary_file(&self.undo_file_path(file_number))
    }

    /// Full path of the undo file of the same number as a block file.
    pub(crate) fn undo_file_path(&self, file_number: BlockFileNumber) -> PathBuf {
        self.path.join(file_number.undo_file_name())
    }

    /// Scans every block file, in number order. What a killed node left after its last block is told from damage:
    /// see [`without_older_writing`](BlockDirectory::without_older_writing).
    #[must_use]
    pub fn scan_all_files(&self) -> Vec<FileScanOutcome> {
        let mut scans = Vec::with_capacity(self.file_numbers.len());
        for file_number in &self.file_numbers {
            scans.push(self.scan_one_file(*file_number));
        }
        let mut outcomes = Vec::with_capacity(scans.len());
        for (file_number, scan) in self
            .file_numbers
            .iter()
            .zip(self.without_older_writing(scans))
        {
            outcomes.push(FileScanOutcome {
                file_number: *file_number,
                scan,
            });
        }
        outcomes
    }

    /// `scans`, those of every file of this folder, each from [`scan_one_file`](BlockDirectory::scan_one_file),
    /// without the blocks that a killed node left there: it forgot them, and wrote others over a part of them. The
    /// file then ends with [`FileEnd::Leftover`].
    ///
    /// Such blocks look like those that follow a damaged one. The undo file, `revN.dat`, tells them apart: without
    /// it, or when a block may be missing, a file stays as it is.
    #[must_use]
    pub fn without_older_writing(&self, scans: Vec<FileScan>) -> Vec<FileScan> {
        without_older_writing(self, scans)
    }

    /// Scans one block file. A block that a running node has not written to its end yet is waited for: two
    /// seconds at most, and half a second when nobody writes to the file.
    #[must_use]
    pub fn scan_one_file(&self, file_number: BlockFileNumber) -> FileScan {
        read_until_whole(
            &self.file_path(file_number),
            || self.scan_file_as_it_is(file_number),
            |scan| self.is_scan_whole(scan),
        )
    }

    /// Whether the file had no damage, and its last block is written to its end: a node writes the blocks
    /// one after the other.
    fn is_scan_whole(&self, scan: &FileScan) -> bool {
        // The first bytes of a block that is being written look like what an older writing left.
        if matches!(scan.end, FileEnd::Damaged(_) | FileEnd::Leftover { .. }) {
            return false;
        }
        let Some(last_block) = scan.blocks.last() else {
            return true;
        };
        let mut reader = BlockReader::new(self);
        let decoded = reader
            .read_block(last_block)
            .and_then(|delivered| delivered.decode());
        decoded.is_ok_and(|block| block.compute_merkle_root().root() == block.header.merkle_root)
    }

    /// The scan of `file`, its end looked at again with the blocks of the file after it when it seems damaged.
    fn with_the_next_file(
        &self,
        scan: FileScan,
        file: &File,
        file_number: BlockFileNumber,
    ) -> FileScan {
        if !matches!(scan.end, FileEnd::Damaged(_)) {
            return scan;
        }
        let later_files = self
            .file_numbers
            .iter()
            .find(|number| **number > file_number);
        let Some(next_number) = later_files.copied() else {
            return scan;
        };
        let Ok(next_file) = self.open_file(next_number) else {
            return scan;
        };
        let next_scan = scan_file(&next_file, next_number, self.key, self.magic);
        scan_beside_next_file(scan, (file, &next_file), &next_scan, (self.key, self.magic))
    }

    /// The same, without waiting for a block that is being written: it ends the scan.
    pub(crate) fn scan_file_as_it_is(&self, file_number: BlockFileNumber) -> FileScan {
        match self.open_file(file_number) {
            Ok(file) => {
                let scan = scan_file(&file, file_number, self.key, self.magic);
                self.with_the_next_file(scan, &file, file_number)
            }
            Err(io_error) => FileScan {
                blocks: Vec::new(),
                end: FileEnd::Damaged(ScanError {
                    file_number,
                    offset_bytes: 0,
                    kind: ScanErrorKind::Unreadable {
                        reason: io_error.kind(),
                    },
                }),
            },
        }
    }
}

/// The files of a directory that bear a number.
struct ListedFiles {
    /// Those of the `blkN.dat` files, sorted.
    file_numbers: Vec<BlockFileNumber>,
    /// The highest of the `revN.dat` files.
    last_undo_file: Option<BlockFileNumber>,
}

fn list_files(path: &Path) -> Result<ListedFiles, DirectoryError> {
    let unlistable = |io_error: io::Error| DirectoryError::Unlistable {
        path: path.to_path_buf(),
        reason: io_error.kind(),
    };
    let mut file_numbers = Vec::new();
    let mut last_undo_file = None;
    for entry in fs::read_dir(path).map_err(unlistable)? {
        let entry = entry.map_err(unlistable)?;
        let file_name = entry.file_name();
        let Some(file_name) = file_name.to_str() else {
            continue;
        };
        if let Some(file_number) = parse_block_file_name(file_name) {
            file_numbers.push(file_number);
        }
        last_undo_file = last_undo_file.max(parse_undo_file_name(file_name));
    }
    file_numbers.sort_unstable();
    Ok(ListedFiles {
        file_numbers,
        last_undo_file,
    })
}

/// `blk00042.dat` gives 42; any other name gives nothing, `blk42.dat` included.
fn parse_block_file_name(file_name: &str) -> Option<BlockFileNumber> {
    let file_number = parse_file_number(file_name, BLOCK_FILE_PREFIX)?;
    (file_number.to_string() == file_name).then_some(file_number)
}

/// The same for `rev00042.dat`.
fn parse_undo_file_name(file_name: &str) -> Option<BlockFileNumber> {
    let file_number = parse_file_number(file_name, UNDO_FILE_PREFIX)?;
    (file_number.undo_file_name() == file_name).then_some(file_number)
}

/// The number after `prefix`. No node names a file so when it is no number of 32 bits: the file is not one of its own.
fn parse_file_number(file_name: &str, prefix: &str) -> Option<BlockFileNumber> {
    let digits = file_name
        .strip_prefix(prefix)?
        .strip_suffix(BLOCK_FILE_SUFFIX)?;
    digits.parse().ok().map(BlockFileNumber)
}

/// Opens a file read-only, and nothing else: to open a pipe is to wait for whoever writes in it, for ever if nobody
/// does.
fn open_ordinary_file(path: &Path) -> io::Result<File> {
    if !fs::metadata(path)?.is_file() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "not a file: a pipe, a folder or a device has this name",
        ));
    }
    File::open(path)
}

#[cfg(test)]
mod tests {
    use super::{BlockFileNumber, parse_block_file_name};

    #[test]
    fn passing_block_file_name_gives_its_number() {
        assert_eq!(
            parse_block_file_name("blk02049.dat"),
            Some(BlockFileNumber(2049))
        );
    }

    #[test]
    fn breaking_other_names_are_not_block_files() {
        for name in [
            "rev00001.dat",
            "blk.dat",
            "blk0001a.dat",
            "blk+0001.dat",
            "blk4294967296.dat",
            "xor.dat",
            "blk00001.dat.tmp",
        ] {
            assert_eq!(parse_block_file_name(name), None, "{name}");
        }
    }

    /// Taken for `blk00001.dat`, such a name would have that file read twice.
    #[test]
    fn breaking_a_number_a_node_does_not_write_so_is_not_a_block_file() {
        for name in ["blk1.dat", "blk0001.dat", "blk000001.dat"] {
            assert_eq!(parse_block_file_name(name), None, "{name}");
        }
        let past_five_digits = parse_block_file_name("blk100000.dat");
        assert_eq!(past_five_digits, Some(BlockFileNumber(100_000)));
    }

    #[test]
    fn inverse_file_number_prints_back_to_its_name() {
        let file_number = BlockFileNumber(706);
        assert_eq!(
            parse_block_file_name(&file_number.to_string()),
            Some(file_number)
        );
    }
}
