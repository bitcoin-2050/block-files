// Copyright 2026 Mounir R'Quiba
// SPDX-License-Identifier: Apache-2.0

//! The coins each block spent, from the `revN.dat` files.
//!
//! A node writes them when it adds a block to its chain, to be able to take the block back:
//!
//! ```text
//! magic (4 bytes) | size (4 bytes, little-endian) | the coins spent | checksum (32 bytes)
//! checksum := SHA-256 twice of (hash of the previous block | the coins spent)
//! ```
//!
//! The record of a block is in the file of the same number as the block, but nothing in it says which
//! block it belongs to: a node keeps that in a database. The checksum says it too, so the database is
//! not needed. A node adds blocks in the order of the chain, so the next record is nearly always
//! that of the next block, and each block costs one checksum.
//!
//! Two blocks that follow the same one, as a reorganization leaves them, have records of the same
//! checksum. Those are compared with the block itself (`undo_match`).

use std::collections::HashMap;
use std::fmt;
use std::io;

use bitcoin2050_primitives::BlockHash;

use crate::being_written::read_until_whole;
use crate::delivery::get_or_open;
use crate::directory::BlockDirectory;
use crate::scan::{BlockFileNumber, IndexedBlock, ScanErrorKind};
#[cfg(feature = "spent-coins")]
use crate::spent_coins::{SpentCoin, SpentCoinsError, decode_spent_coins};
use crate::undo_file::{NOTHING_SPENT, UndoFile};

/// Why the coins that a block spent could not be read.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum UndoErrorKind {
    /// The undo file could not be opened or read. A node deletes it with the block file when it
    /// prunes.
    Unreadable {
        /// What the operating system reported.
        reason: io::ErrorKind,
    },
    /// The block could not be read in its own file, to count its transactions.
    BlockUnreadable {
        /// What the operating system reported.
        reason: io::ErrorKind,
    },
    /// No record of the file is that of the block: the node never added the block to its chain, or
    /// its record is damaged.
    NoRecord,
    /// Two records, and not the same, may be that of the block: another block follows the same one, and
    /// nothing in either tells whose it is.
    SeveralRecords,
    /// One record, and it may be that of the block or of another one that follows the same block: nothing in it tells whose it
    /// is. The node has added one of the two to its chain, or has not written yet what the other one spent.
    RecordClaimedByTwoBlocks,
    /// No record of the file is that of the block, and the file is damaged at `offset_bytes`: what
    /// follows is not read.
    DamagedFile {
        /// Where the damage is.
        offset_bytes: u64,
        /// What is wrong there.
        damage: ScanErrorKind,
    },
    /// The coins of the record cannot be read.
    #[cfg(feature = "spent-coins")]
    Undecodable {
        /// The first thing wrong, positioned from the start of the coins.
        decode_error: SpentCoinsError,
    },
}

impl fmt::Display for UndoErrorKind {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            UndoErrorKind::Unreadable { reason } => {
                write!(formatter, "the file cannot be read: {reason}")
            }
            UndoErrorKind::BlockUnreadable { reason } => {
                write!(formatter, "the block itself cannot be read: {reason}")
            }
            UndoErrorKind::NoRecord => formatter.write_str(
                "no record is that of the block: the node has not checked it yet, never had it in its \
                 chain, or the record is damaged",
            ),
            UndoErrorKind::SeveralRecords => formatter.write_str(
                "two records may be that of the block: another one follows the same block, and nothing \
                 tells them apart",
            ),
            UndoErrorKind::RecordClaimedByTwoBlocks => formatter.write_str(
                "one record may be that of the block, or of another one that follows the same block, and nothing \
                 tells whose it is",
            ),
            UndoErrorKind::DamagedFile {
                offset_bytes,
                damage,
            } => write!(
                formatter,
                "no record is that of the block before byte {offset_bytes}, where {damage}"
            ),
            #[cfg(feature = "spent-coins")]
            UndoErrorKind::Undecodable { decode_error } => write!(formatter, "{decode_error}"),
        }
    }
}

impl std::error::Error for UndoErrorKind {}

/// The coins that a block spent could not be read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UndoError {
    /// The block.
    pub block_hash: BlockHash,
    /// The number of its file, and of the undo file.
    pub file_number: BlockFileNumber,
    /// Why.
    pub kind: UndoErrorKind,
}

impl fmt::Display for UndoError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            formatter,
            "{}, coins spent by the block {}: {}",
            self.file_number.undo_file_name(),
            self.block_hash,
            self.kind
        )
    }
}

impl std::error::Error for UndoError {}

/// The coins that one block spent, as the node wrote them. Their checksum was right, with the hash of
/// the block before.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct DeliveredUndo<'buffer> {
    /// The coins, deobfuscated, without the checksum.
    pub bytes: &'buffer [u8],
    /// The block that spent them.
    pub block: IndexedBlock,
}

#[cfg(feature = "spent-coins")]
impl DeliveredUndo<'_> {
    /// The coins: a list for each transaction but the first, each in the order of its inputs. The
    /// first transaction creates coins, and spends none.
    ///
    /// # Errors
    ///
    /// [`UndoErrorKind::Undecodable`]: the first thing wrong.
    pub fn decode(&self) -> Result<Vec<Vec<SpentCoin>>, UndoError> {
        decode_spent_coins(self.bytes).map_err(|decode_error| {
            error_of(&self.block, UndoErrorKind::Undecodable { decode_error })
        })
    }
}

/// Reads the coins that each block spent, one block at a time, into a reused buffer.
///
/// In the order of the chain, each block costs one read and one checksum. In another order, the
/// records of the file that have as many transactions are tried one after the other, from the last one
/// found: from the last block to the first costs four of them each.
///
/// The records of a file are listed when its first block is asked for, and again when a running node wrote
/// to the file since. A node writes them when it connects a block, a moment after the block itself.
pub struct UndoReader<'directory> {
    directory: &'directory BlockDirectory,
    open_files: HashMap<BlockFileNumber, UndoFile>,
    buffer: Vec<u8>,
}

impl fmt::Debug for UndoReader<'_> {
    /// Without its buffer: an undo record is megabytes.
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("UndoReader")
            .field("directory", self.directory)
            .field("open_files", &self.open_files.len())
            .finish_non_exhaustive()
    }
}

impl<'directory> UndoReader<'directory> {
    /// A reader over the undo files of `directory`.
    #[must_use]
    pub fn new(directory: &'directory BlockDirectory) -> Self {
        UndoReader {
            directory,
            open_files: HashMap::new(),
            buffer: Vec::new(),
        }
    }

    /// Finds and reads the coins that `block` spent.
    ///
    /// The first block of a chain spends nothing, and no node writes a record for it: it is given
    /// back like the other blocks that spend nothing.
    ///
    /// # Errors
    ///
    /// [`UndoError`]: the file cannot be read, or no record in it is that of the block.
    pub fn read_undo(&mut self, block: &IndexedBlock) -> Result<DeliveredUndo<'_>, UndoError> {
        self.fill_buffer(block)
            .map_err(|kind| error_of(block, kind))?;
        Ok(DeliveredUndo {
            bytes: &self.buffer,
            block: *block,
        })
    }

    /// Fills the buffer with the coins that `block` spent, without their checksum.
    fn fill_buffer(&mut self, block: &IndexedBlock) -> Result<(), UndoErrorKind> {
        let is_first_of_a_chain = block.previous_block_hash == BlockHash::default();
        if is_first_of_a_chain {
            self.buffer.clear();
            self.buffer.extend_from_slice(&NOTHING_SPENT);
            return Ok(());
        }
        let undo_path = self.directory.undo_file_path(block.location.file_number);
        read_until_whole(
            &undo_path,
            || self.fill_buffer_from_file(block),
            Result::is_ok,
        )
    }

    /// Fills the buffer from the record of `block`. A file that fails is closed: it is listed again the
    /// next time.
    fn fill_buffer_from_file(&mut self, block: &IndexedBlock) -> Result<(), UndoErrorKind> {
        let directory = self.directory;
        let file_number = block.location.file_number;
        let undo_file = get_or_open(&mut self.open_files, file_number, || {
            UndoFile::open(directory, file_number)
        })
        .map_err(|io_error| UndoErrorKind::Unreadable {
            reason: io_error.kind(),
        })?;
        let filled = undo_file.read_record_of(directory, block, &mut self.buffer);
        if filled.is_err() {
            self.open_files.remove(&file_number);
        }
        filled
    }
}

fn error_of(block: &IndexedBlock, kind: UndoErrorKind) -> UndoError {
    UndoError {
        block_hash: block.block_hash,
        file_number: block.location.file_number,
        kind,
    }
}
