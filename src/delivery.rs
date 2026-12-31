// Copyright 2026 Mounir R'Quiba
// SPDX-License-Identifier: Apache-2.0

//! Reads each block in chain order, unmasked, and checks that its header still hashes to the
//! indexed hash. Decoding the structure is left to the caller.
//!
//! The Merkle root is not checked here: the validator computes it anyway, and checking
//! it twice would hash every byte twice.

use std::collections::HashMap;
use std::collections::hash_map::Entry;
use std::fmt;
use std::fs::File;
use std::io;

use bitcoin2050_primitives::constants::BLOCK_HEADER_SIZE_BYTES;
use bitcoin2050_primitives::{BlockHash, BlockView, DecodeError, Hash256};

use crate::directory::BlockDirectory;
use crate::positioned::PositionedBytes;
use crate::record::is_block_size_in_range;
use crate::scan::{BlockFileNumber, BlockLocation, IndexedBlock};

/// Files kept open at once. Chain order follows file order closely (a node writes blocks as
/// they arrive, a few hundred blocks out of order at most), so two or three files are in use at
/// a time; the limit stays far below the default descriptor limit (256 on macOS).
const OPEN_FILE_LIMIT: usize = 8;

/// Why a block could not be delivered.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DeliveryErrorKind {
    /// The file could not be opened or read.
    Unreadable {
        /// What the operating system reported.
        reason: io::ErrorKind,
    },
    /// The location announces a size consensus never allows. The scan never produces
    /// one; the check keeps a hand-built location from allocating gigabytes.
    BlockSizeOutOfRange {
        /// The size the location announces.
        block_size_bytes: u32,
    },
    /// The header no longer hashes to the hash indexed by the scan: the file changed.
    HashMismatch {
        /// The hash the scan indexed.
        expected: BlockHash,
        /// The hash of the header read now.
        found: BlockHash,
    },
    /// The bytes are not a block: damaged content. `decode_error.position_bytes` is
    /// relative to the start of the block.
    Undecodable {
        /// The first decoding error, positioned from the start of the block.
        decode_error: DecodeError,
    },
}

impl fmt::Display for DeliveryErrorKind {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            DeliveryErrorKind::Unreadable { reason } => {
                write!(formatter, "the file cannot be read: {reason}")
            }
            DeliveryErrorKind::BlockSizeOutOfRange { block_size_bytes } => write!(
                formatter,
                "the location announces a block of {block_size_bytes} bytes, a size no block has"
            ),
            DeliveryErrorKind::HashMismatch { expected, found } => write!(
                formatter,
                "the header hashes to {found}, the index says {expected}: the file changed"
            ),
            DeliveryErrorKind::Undecodable { decode_error } => {
                write!(formatter, "the block does not decode: {decode_error}")
            }
        }
    }
}

impl std::error::Error for DeliveryErrorKind {}

/// A block that could not be delivered, with its location.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeliveryError {
    /// Where the block was expected.
    pub location: BlockLocation,
    /// Why it could not be delivered.
    pub kind: DeliveryErrorKind,
}

impl DeliveryError {
    /// Offset in the file of the first damaged byte, when the damage has a position.
    #[must_use]
    pub fn damaged_offset_bytes(&self) -> Option<u64> {
        let DeliveryErrorKind::Undecodable { decode_error } = &self.kind else {
            return None;
        };
        let position_in_block = u64::try_from(decode_error.position_bytes).ok()?;
        self.location
            .block_offset_bytes()
            .checked_add(position_in_block)
    }
}

impl fmt::Display for DeliveryError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            formatter,
            "{} at byte {}: {}",
            self.location.file_number,
            self.location.block_offset_bytes(),
            self.kind
        )
    }
}

impl std::error::Error for DeliveryError {}

/// A block read back, deobfuscated, whose header still hashes to the indexed hash.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct DeliveredBlock<'buffer> {
    /// The serialized block, deobfuscated.
    pub bytes: &'buffer [u8],
    /// Where the block was read from.
    pub location: BlockLocation,
}

impl<'buffer> DeliveredBlock<'buffer> {
    /// Decodes the block in place. Left to the caller, who may decode every block anyway:
    /// decoding here too would do it twice.
    ///
    /// # Errors
    ///
    /// [`DeliveryErrorKind::Undecodable`] with the block's location; the file offset of
    /// the damage is [`DeliveryError::damaged_offset_bytes`].
    pub fn decode(&self) -> Result<BlockView<'buffer>, DeliveryError> {
        BlockView::decode_exact(self.bytes).map_err(|decode_error| DeliveryError {
            location: self.location,
            kind: DeliveryErrorKind::Undecodable { decode_error },
        })
    }
}

/// Reads blocks from a directory, one at a time, into a reused buffer.
pub struct BlockReader<'directory> {
    directory: &'directory BlockDirectory,
    open_files: HashMap<BlockFileNumber, File>,
    buffer: Vec<u8>,
}

impl fmt::Debug for BlockReader<'_> {
    /// Without its buffer: a block is megabytes.
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("BlockReader")
            .field("directory", self.directory)
            .field("open_files", &self.open_files.len())
            .finish_non_exhaustive()
    }
}

impl<'directory> BlockReader<'directory> {
    /// A reader over the files of `directory`.
    #[must_use]
    pub fn new(directory: &'directory BlockDirectory) -> Self {
        BlockReader {
            directory,
            open_files: HashMap::new(),
            buffer: Vec::new(),
        }
    }

    /// Reads the block the scan indexed and checks its header hash.
    ///
    /// # Errors
    ///
    /// [`DeliveryError`] with the block's location if its size is out of range, or the
    /// file cannot be read or changed since the scan.
    pub fn read_block(
        &mut self,
        indexed_block: &IndexedBlock,
    ) -> Result<DeliveredBlock<'_>, DeliveryError> {
        let location = indexed_block.location;
        let error_here = |kind| DeliveryError { location, kind };
        if !is_block_size_in_range(location.block_size_bytes) {
            return Err(error_here(DeliveryErrorKind::BlockSizeOutOfRange {
                block_size_bytes: location.block_size_bytes,
            }));
        }
        self.read_deobfuscated(&location)
            .map_err(|io_error| error_here(unreadable(&io_error)))?;
        let found_hash = hash_header(&self.buffer);
        if found_hash != indexed_block.block_hash {
            return Err(error_here(DeliveryErrorKind::HashMismatch {
                expected: indexed_block.block_hash,
                found: found_hash,
            }));
        }
        Ok(DeliveredBlock {
            bytes: &self.buffer,
            location,
        })
    }

    /// Fills the buffer with the block's bytes, deobfuscated. The caller checked the size
    /// against the consensus limit, so the buffer never grows past it.
    fn read_deobfuscated(&mut self, location: &BlockLocation) -> io::Result<()> {
        let block_size_bytes =
            usize::try_from(location.block_size_bytes).map_err(io::Error::other)?;
        self.buffer.resize(block_size_bytes, 0);
        let block_offset_bytes = location.block_offset_bytes();
        let file = open_file_cached(&mut self.open_files, self.directory, location.file_number)?;
        file.read_exact_at(&mut self.buffer, block_offset_bytes)?;
        self.directory
            .key()
            .apply(&mut self.buffer, block_offset_bytes);
        Ok(())
    }
}

/// The open file, opened on first use; every file is closed when the limit is reached.
fn open_file_cached<'files>(
    open_files: &'files mut HashMap<BlockFileNumber, File>,
    directory: &BlockDirectory,
    file_number: BlockFileNumber,
) -> io::Result<&'files File> {
    let file = get_or_open(open_files, file_number, || directory.open_file(file_number))?;
    Ok(file)
}

/// What `open` gave for this file number, kept from one call to the next; everything is closed when
/// the limit is reached.
pub(crate) fn get_or_open<Opened>(
    open_files: &mut HashMap<BlockFileNumber, Opened>,
    file_number: BlockFileNumber,
    open: impl FnOnce() -> io::Result<Opened>,
) -> io::Result<&mut Opened> {
    let is_new_file = !open_files.contains_key(&file_number);
    if is_new_file && open_files.len() >= OPEN_FILE_LIMIT {
        open_files.clear();
    }
    match open_files.entry(file_number) {
        Entry::Occupied(occupied) => Ok(occupied.into_mut()),
        Entry::Vacant(vacant) => Ok(vacant.insert(open()?)),
    }
}

/// Hash of the first 80 bytes; an empty hash if the buffer is shorter, which cannot
/// match any indexed hash.
fn hash_header(block_bytes: &[u8]) -> BlockHash {
    let header_bytes = block_bytes
        .get(..BLOCK_HEADER_SIZE_BYTES)
        .unwrap_or_default();
    BlockHash::from_hash(Hash256::double_sha256(header_bytes))
}

fn unreadable(io_error: &io::Error) -> DeliveryErrorKind {
    DeliveryErrorKind::Unreadable {
        reason: io_error.kind(),
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use super::{OPEN_FILE_LIMIT, get_or_open, open_file_cached};
    use crate::{BlockDirectory, BlockFileNumber, NetworkMagic};

    /// The chain has thousands of files, and a process may open a few hundred.
    #[test]
    fn breaking_more_files_than_the_limit_are_never_open_at_once() {
        let path = crate::test_folders::own_folder()
            .join(format!("block-files-{}-open", std::process::id()));
        std::fs::create_dir_all(&path).unwrap();
        let files = (0..3 * OPEN_FILE_LIMIT).map(|index| u32::try_from(index).unwrap());
        let numbers: Vec<BlockFileNumber> = files.map(BlockFileNumber).collect();
        for number in &numbers {
            std::fs::write(path.join(number.to_string()), []).unwrap();
        }
        let directory = BlockDirectory::open(&path, NetworkMagic::REGTEST).unwrap();
        let mut open_files = HashMap::new();
        for number in numbers {
            open_file_cached(&mut open_files, &directory, number).unwrap();
            assert!(open_files.len() <= OPEN_FILE_LIMIT);
        }
        std::fs::remove_dir_all(&path).unwrap();
    }

    /// Opening a file for each block would cost more than reading it.
    #[test]
    fn neutral_a_file_stays_open_up_to_the_limit() {
        let mut open_files = HashMap::new();
        let numbers = (0..OPEN_FILE_LIMIT).map(|index| u32::try_from(index).unwrap());
        for number in numbers.map(BlockFileNumber) {
            get_or_open(&mut open_files, number, || Ok(number)).unwrap();
        }
        assert_eq!(open_files.len(), OPEN_FILE_LIMIT);

        let opened_again = || panic!("the file is open");
        get_or_open(&mut open_files, BlockFileNumber(0), opened_again).unwrap();
        assert_eq!(open_files.len(), OPEN_FILE_LIMIT);
    }
}
