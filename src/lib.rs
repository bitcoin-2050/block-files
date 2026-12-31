// Copyright 2026 Mounir R'Quiba
// SPDX-License-Identifier: Apache-2.0

//! Reads the blocks a Bitcoin node keeps on disk, and gives them back in chain order.
//!
//! The files `blk00000.dat`, `blk00001.dat` and so on hold the whole chain, but in the order
//! the blocks arrived, and masked. Use this to go through the chain without asking the node
//! for each block: to index it, count something, or check a theory.
//!
//! [`NodeChain::open`] gives the whole chain, each block with its height. Under it, for the files of a node
//! that prunes, or damaged ones:
//!
//! 1. [`BlockDirectory::scan_all_files`] reads the header of each block, and says where a
//!    file is damaged;
//! 2. [`order_by_header_links`] rebuilds the chain from the previous-block hashes, without
//!    the block index of the node;
//! 3. [`BlockReader`] reads each block in that order, and [`UndoReader`] the coins that it spent, from
//!    the files `rev00000.dat`, `rev00001.dat` and so on.
//!
//! The files are only read, and the node may be running. Every size is compared with what
//! consensus allows before anything is allocated.

#![warn(missing_debug_implementations)]

mod being_written;
mod chain;
mod delivery;
mod directory;
mod leftover;
mod links;
mod network;
mod node_chain;
mod older_writing;
mod positioned;
mod proof_of_work;
mod record;
mod record_walk;
mod scan;
#[cfg(feature = "spent-coins")]
mod spent_coins;
mod stated_height;
#[cfg(test)]
mod test_folders;
mod undo;
mod undo_file;
mod undo_match;

pub use bitcoin2050_obfuscation::{KeyFileError, ObfuscationKey};
pub use bitcoin2050_primitives::{BlockHash, Txid};
pub use chain::{ChainOrder, ChainSegment, order_by_header_links};
pub use delivery::{BlockReader, DeliveredBlock, DeliveryError, DeliveryErrorKind};
pub use directory::{BlockDirectory, DirectoryError, FileScanOutcome, OBFUSCATION_KEY_FILE_NAME};
pub use network::NetworkMagic;
pub use node_chain::{NodeChain, NodeChainError};
pub use positioned::PositionedBytes;
pub use record::{
    MAX_BLOCK_SIZE_BYTES, MIN_BLOCK_SIZE_BYTES, RECORD_HEADER_SIZE_BYTES, RecordError,
    encode_record,
};
pub use scan::{
    BlockFileNumber, BlockLocation, FileEnd, FileScan, IndexedBlock, ScanError, ScanErrorKind,
    scan_file,
};
#[cfg(feature = "spent-coins")]
pub use spent_coins::{SpentCoin, SpentCoinsError, decode_spent_coins};
pub use undo::{DeliveredUndo, UndoError, UndoErrorKind, UndoReader};
pub use undo_file::{MAX_UNDO_SIZE_BYTES, UndoSizeError, encode_undo_record};

/// Compiles the examples of the README with the doctests, so that they never go stale.
#[cfg(doctest)]
#[doc = include_str!("../README.md")]
struct ReadmeExamples;
