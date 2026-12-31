// Copyright 2026 Mounir R'Quiba
// SPDX-License-Identifier: Apache-2.0

//! One `revN.dat` file: its records, and which one is that of a block.

use std::collections::{HashMap, HashSet};
use std::fmt;
use std::fs::File;
use std::io;
use std::iter;

use bitcoin2050_primitives::constants::{
    BLOCK_HEADER_SIZE_BYTES, MAX_BLOCK_WEIGHT_UNITS, MAX_SCRIPT_SIZE_BYTES, MIN_INPUT_SIZE_BYTES,
    MIN_TRANSACTION_SIZE_BYTES, WITNESS_SCALE_FACTOR,
};
use bitcoin2050_primitives::{Block, BlockHash, ByteReader, Hash256, Sha256};

use crate::directory::BlockDirectory;
use crate::network::NetworkMagic;
use crate::positioned::PositionedBytes;
use crate::record::{RECORD_HEADER_SIZE_BYTES, RecordFormat, framed};
use crate::record_walk::RecordWalk;
use crate::scan::{
    BlockFileNumber, BlockLocation, FileEnd, IndexedBlock, ScanContext, ScanError, ScanErrorKind,
    for_each_record,
};
use crate::undo::UndoErrorKind;
use crate::undo_match::{holds_the_coins_of, spend_the_same_coins};

/// Size of the checksum after the coins.
const CHECKSUM_SIZE_BYTES: usize = 32;
/// The coins of a block that spends nothing: a count of zero.
pub(crate) const NOTHING_SPENT: [u8; 1] = [0];
/// What the scan reads of each record: a count of transactions, and the whole checksum when that
/// count is all there is.
const RECORD_START_SIZE_BYTES: usize = NOTHING_SPENT.len() + CHECKSUM_SIZE_BYTES;
/// The most bytes a count of transactions takes.
const MAX_COUNT_SIZE_BYTES: usize = 9;
/// The most bytes one of the numbers of a coin takes: 64 bits, seven in each byte.
const MAX_NUMBER_SIZE_BYTES: u64 = 10;
/// The numbers of a coin: its height, a version, its amount and the size of its script.
const NUMBERS_PER_COIN: u64 = 4;
/// The most transactions a block can hold, from its weight.
pub(crate) const MAX_TRANSACTIONS_PER_BLOCK: u64 =
    MAX_BLOCK_WEIGHT_UNITS / (WITNESS_SCALE_FACTOR * MIN_TRANSACTION_SIZE_BYTES as u64);
/// The most coins a block can spend, from its weight.
pub(crate) const MAX_INPUTS_PER_BLOCK: u64 =
    MAX_BLOCK_WEIGHT_UNITS / (WITNESS_SCALE_FACTOR * MIN_INPUT_SIZE_BYTES as u64);
/// The most bytes the coins of a block take: as many coins as it can spend, each with the longest
/// script, and a count for each transaction.
const LARGEST_UNDO_SIZE_BYTES: u64 = MAX_COUNT_SIZE_BYTES as u64 * (1 + MAX_TRANSACTIONS_PER_BLOCK)
    + MAX_INPUTS_PER_BLOCK
        * (NUMBERS_PER_COIN * MAX_NUMBER_SIZE_BYTES + MAX_SCRIPT_SIZE_BYTES as u64);
const _: () = assert!(
    LARGEST_UNDO_SIZE_BYTES <= u32::MAX as u64,
    "the size field is 32 bits wide"
);

/// The most bytes that the coins spent by a block take, from what consensus allows in a block.
#[expect(
    clippy::cast_possible_truncation,
    reason = "it fits in u32, checked by the assertion above"
)]
pub const MAX_UNDO_SIZE_BYTES: u32 = LARGEST_UNDO_SIZE_BYTES as u32;

/// The records of a `rev*.dat` file.
static UNDO_RECORD: RecordFormat = RecordFormat {
    payload_sizes_bytes: 1..=MAX_UNDO_SIZE_BYTES,
    trailer_size_bytes: CHECKSUM_SIZE_BYTES as u64,
    size_fault: |announced_size_bytes| ScanErrorKind::UndoSizeOutOfRange {
        announced_size_bytes,
    },
};

/// What the checksum of a record covers: the hash of the block before, then the coins.
fn checksum_of(previous_block_hash: &BlockHash, coins: &[u8]) -> [u8; CHECKSUM_SIZE_BYTES] {
    let mut first_pass = Sha256::new();
    first_pass.update(previous_block_hash.as_hash().as_bytes());
    first_pass.update(coins);
    *Hash256::from_first_sha256_pass(first_pass).as_bytes()
}

/// No block spends coins that take this many bytes, and the reader would refuse the record.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UndoSizeError {
    /// The size of the coins given to encode.
    pub undo_size_bytes: usize,
}

impl fmt::Display for UndoSizeError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            formatter,
            "coins of {} bytes, not of 1 to {MAX_UNDO_SIZE_BYTES}",
            self.undo_size_bytes
        )
    }
}

impl std::error::Error for UndoSizeError {}

/// One record of an undo file, not masked: magic, size, the coins and their checksum. Mask it with
/// [`ObfuscationKey::apply`](crate::ObfuscationKey::apply) at the offset where it is written.
///
/// # Errors
///
/// [`UndoSizeError`] outside `1..=MAX_UNDO_SIZE_BYTES`.
pub fn encode_undo_record(
    magic: NetworkMagic,
    previous_block_hash: &BlockHash,
    coins: &[u8],
) -> Result<Vec<u8>, UndoSizeError> {
    let undo_size_bytes = u32::try_from(coins.len())
        .ok()
        .filter(|size_bytes| UNDO_RECORD.is_size_in_range(*size_bytes))
        .ok_or(UndoSizeError {
            undo_size_bytes: coins.len(),
        })?;
    let mut record = framed(magic, undo_size_bytes, coins);
    record.extend_from_slice(&checksum_of(previous_block_hash, coins));
    Ok(record)
}

/// Where the coins of one record are, and for how many transactions.
#[derive(Debug, Clone, Copy)]
struct UndoRecord {
    coins_offset_bytes: u64,
    coins_size_bytes: u32,
    /// The transactions of the block but the first; `None` when the record does not start with a
    /// count.
    spending_transaction_count: Option<u64>,
}

/// A record that may be the one asked for, with what it holds.
struct FoundRecord {
    position: usize,
    coins: Vec<u8>,
}

/// The blocks of the block file of the same number: which of them follow the same one.
struct ListedBlocks {
    /// The blocks that follow the same one, by the hash of that one. A block that is the only one after its parent is not there.
    siblings: HashMap<BlockHash, Vec<IndexedBlock>>,
    /// Where the last one ends: a running node may have written others since.
    end_bytes: u64,
}

impl ListedBlocks {
    fn of_file(directory: &BlockDirectory, file_number: BlockFileNumber) -> ListedBlocks {
        let blocks = directory.scan_file_as_it_is(file_number).blocks;
        let mut parents = HashSet::new();
        let mut siblings: HashMap<BlockHash, Vec<IndexedBlock>> = HashMap::new();
        for block in &blocks {
            if !parents.insert(block.previous_block_hash) {
                siblings.insert(block.previous_block_hash, Vec::new());
            }
        }
        for block in &blocks {
            if let Some(children) = siblings.get_mut(&block.previous_block_hash) {
                children.push(*block);
            }
        }
        let end_bytes = blocks
            .last()
            .map_or(0, |last| last.location.end_offset_bytes());
        ListedBlocks {
            siblings,
            end_bytes,
        }
    }

    /// Whether the file was listed with `block` in it, and not before a running node wrote it.
    fn reach(&self, block: &IndexedBlock) -> bool {
        block.location.end_offset_bytes() <= self.end_bytes
    }

    /// Whether another block of the file may follow the same one as `block`: a block that was not listed
    /// is taken for one that has a sibling.
    fn may_have_a_sibling(&self, block: &IndexedBlock) -> bool {
        self.siblings.contains_key(&block.previous_block_hash) || !self.reach(block)
    }

    /// The other blocks of the file that follow the same one as `block`.
    fn siblings_of(&self, block: &IndexedBlock) -> impl Iterator<Item = &IndexedBlock> {
        let children = self.siblings.get(&block.previous_block_hash);
        let block_hash = block.block_hash;
        // A node may have the same block twice.
        let is_another = move |child: &&IndexedBlock| child.block_hash != block_hash;
        children.into_iter().flatten().filter(is_another)
    }
}

/// An undo file, its records in the order of the file, and how it ends.
pub(crate) struct UndoFile {
    file: File,
    records: Vec<UndoRecord>,
    /// The records of the blocks that spend nothing, by their checksum: the first file of the chain
    /// has a hundred thousand of them, alike but for that.
    positions_of_nothing_spent: HashMap<[u8; CHECKSUM_SIZE_BYTES], usize>,
    end: FileEnd,
    listed_blocks: ListedBlocks,
    /// The record after the last one found: that of the next block, in the order of the chain.
    expected_position: usize,
}

impl UndoFile {
    /// Opens the undo file of this number and lists its records.
    pub(crate) fn open(
        directory: &BlockDirectory,
        file_number: BlockFileNumber,
    ) -> io::Result<UndoFile> {
        let file = directory.open_undo_file(file_number)?;
        let mut records = Vec::new();
        let mut positions_of_nothing_spent = HashMap::new();
        let end = ScanContext::new(
            &file,
            file_number,
            directory.key(),
            directory.magic(),
            &UNDO_RECORD,
        )
        .and_then(|context| {
            for_each_record(&context, |walk, record_offset_bytes, coins_size_bytes| {
                let coins_offset_bytes =
                    record_offset_bytes.saturating_add(RECORD_HEADER_SIZE_BYTES as u64);
                let start = read_record_start(walk, coins_offset_bytes)?;
                if coins_size_bytes == 1 && start.starts_with(&NOTHING_SPENT) {
                    positions_of_nothing_spent
                        .insert(checksum_after_nothing(&start), records.len());
                }
                records.push(UndoRecord {
                    coins_offset_bytes,
                    coins_size_bytes,
                    spending_transaction_count: count_at_start_of(&start),
                });
                Ok(())
            })
        })
        .unwrap_or_else(FileEnd::Damaged);
        Ok(UndoFile {
            file,
            records,
            positions_of_nothing_spent,
            end,
            listed_blocks: ListedBlocks::of_file(directory, file_number),
            expected_position: 0,
        })
    }

    /// Fills `coins` with what the record of `block` holds, without its checksum.
    pub(crate) fn read_record_of(
        &mut self,
        directory: &BlockDirectory,
        block: &IndexedBlock,
        coins: &mut Vec<u8>,
    ) -> Result<(), UndoErrorKind> {
        let previous_block_hash = &block.previous_block_hash;
        if !self.listed_blocks.reach(block) {
            self.listed_blocks = ListedBlocks::of_file(directory, block.location.file_number);
        }
        let may_have_a_sibling = self.listed_blocks.may_have_a_sibling(block);
        let expected = self.expected_position;
        if !may_have_a_sibling
            && self.is_record_after(expected, previous_block_hash, directory, coins)?
        {
            self.expected_position = expected + 1;
            return Ok(());
        }
        let spending_transaction_count = count_spending_transactions(directory, &block.location)
            .map_err(|io_error| UndoErrorKind::BlockUnreadable {
                reason: io_error.kind(),
            })?;
        if spending_transaction_count == 0 {
            return self.read_nothing_spent(previous_block_hash, coins);
        }
        if may_have_a_sibling {
            return self.read_among_siblings(directory, block, spending_transaction_count, coins);
        }
        for position in nearest_first(expected, self.records.len()) {
            if self.has_transactions(position, spending_transaction_count)
                && self.is_record_after(position, previous_block_hash, directory, coins)?
            {
                self.expected_position = position + 1;
                return Ok(());
            }
        }
        Err(self.no_record())
    }

    fn has_transactions(&self, position: usize, spending_transaction_count: u64) -> bool {
        self.records.get(position).is_some_and(|record| {
            record.spending_transaction_count == Some(spending_transaction_count)
        })
    }

    /// Finds the record of a block when another one follows the same block, and may have a record of the
    /// same checksum: the one whose coins the block spends.
    fn read_among_siblings(
        &mut self,
        directory: &BlockDirectory,
        block: &IndexedBlock,
        spending_transaction_count: u64,
        coins: &mut Vec<u8>,
    ) -> Result<(), UndoErrorKind> {
        let decoded_block = read_block(directory, &block.location).map_err(|io_error| {
            UndoErrorKind::BlockUnreadable {
                reason: io_error.kind(),
            }
        })?;
        let mut found: Option<FoundRecord> = None;
        let mut checksums_of_others = HashSet::new();
        for position in nearest_first(self.expected_position, self.records.len()) {
            let may_be_its_own = self.has_transactions(position, spending_transaction_count)
                && self.is_record_after(position, &block.previous_block_hash, directory, coins)?;
            if !may_be_its_own {
                continue;
            }
            if !holds_the_coins_of(coins, &decoded_block) {
                checksums_of_others.insert(checksum_of(&block.previous_block_hash, coins));
                continue;
            }
            match &found {
                // A block taken back then added again has two records, of the same coins.
                Some(record) if record.coins == *coins => {}
                Some(_) => return Err(UndoErrorKind::SeveralRecords),
                None => {
                    found = Some(FoundRecord {
                        position,
                        coins: coins.clone(),
                    });
                }
            }
        }
        let Some(found) = found else {
            return Err(self.no_record());
        };
        let has_a_child_after_it =
            self.is_record_after(found.position + 1, &block.block_hash, directory, coins)?;
        // To add the block that follows, the node had this one on its chain, and had written what it spent.
        if !has_a_child_after_it {
            let claimant_count = self.count_claimants(directory, block, &decoded_block, &found);
            // Each block has one record: as many others as there are siblings leave this one to the block.
            if claimant_count.is_some_and(|count| checksums_of_others.len() < count) {
                return Err(UndoErrorKind::RecordClaimedByTwoBlocks);
            }
        }
        self.expected_position = found.position + 1;
        *coins = found.coins;
        Ok(())
    }

    /// How many siblings of `block` spend in as many transactions, when `found` may be the record of one of them; `None` when it is
    /// that of no other block.
    fn count_claimants(
        &self,
        directory: &BlockDirectory,
        block: &IndexedBlock,
        decoded_block: &Block,
        found: &FoundRecord,
    ) -> Option<usize> {
        let mut sibling_count = 0;
        let mut is_claimed = false;
        for sibling in self.listed_blocks.siblings_of(block) {
            let Ok(decoded_sibling) = read_block(directory, &sibling.location) else {
                // Nothing says that the record is not its own.
                sibling_count += 1;
                is_claimed = true;
                continue;
            };
            if decoded_sibling.transactions.len() != decoded_block.transactions.len() {
                continue;
            }
            sibling_count += 1;
            is_claimed |= holds_the_coins_of(&found.coins, &decoded_sibling)
                && !spend_the_same_coins(&decoded_sibling, decoded_block);
        }
        is_claimed.then_some(sibling_count)
    }

    /// Finds the record of a block that spends nothing: only its checksum tells it from the others.
    fn read_nothing_spent(
        &mut self,
        previous_block_hash: &BlockHash,
        coins: &mut Vec<u8>,
    ) -> Result<(), UndoErrorKind> {
        let checksum = checksum_of(previous_block_hash, &NOTHING_SPENT);
        let Some(position) = self.positions_of_nothing_spent.get(&checksum) else {
            return Err(self.no_record());
        };
        self.expected_position = position + 1;
        coins.clear();
        coins.extend_from_slice(&NOTHING_SPENT);
        Ok(())
    }

    /// Reads the record at `position` into `coins`, and says whether it is that of a block which
    /// follows `previous_block_hash`.
    fn is_record_after(
        &self,
        position: usize,
        previous_block_hash: &BlockHash,
        directory: &BlockDirectory,
        coins: &mut Vec<u8>,
    ) -> Result<bool, UndoErrorKind> {
        let Some(record) = self.records.get(position) else {
            return Ok(false);
        };
        let stored_checksum = self
            .read_record(record, directory, coins)
            .map_err(|io_error| UndoErrorKind::Unreadable {
                reason: io_error.kind(),
            })?;
        Ok(stored_checksum == checksum_of(previous_block_hash, coins))
    }

    /// Fills `coins` with the coins of a record, deobfuscated, and gives its checksum. The scan checked
    /// the size against the limit and the length of the file, so the buffer never grows past them.
    fn read_record(
        &self,
        record: &UndoRecord,
        directory: &BlockDirectory,
        coins: &mut Vec<u8>,
    ) -> io::Result<[u8; CHECKSUM_SIZE_BYTES]> {
        let coins_size_bytes =
            usize::try_from(record.coins_size_bytes).map_err(io::Error::other)?;
        coins.resize(coins_size_bytes + CHECKSUM_SIZE_BYTES, 0);
        self.file.read_exact_at(coins, record.coins_offset_bytes)?;
        directory.key().apply(coins, record.coins_offset_bytes);
        let mut checksum = [0; CHECKSUM_SIZE_BYTES];
        if let Some(stored) = coins.get(coins_size_bytes..) {
            checksum.copy_from_slice(stored);
        }
        coins.truncate(coins_size_bytes);
        Ok(checksum)
    }

    /// How many records there are for the blocks that follow each of `parents`; no entry for none. Two blocks that follow the
    /// same one and spend the same coins have the same record: it is there twice, and counts for two.
    pub(crate) fn record_counts_after(
        &self,
        directory: &BlockDirectory,
        parents: &HashSet<BlockHash>,
    ) -> io::Result<HashMap<BlockHash, usize>> {
        let mut counts: HashMap<BlockHash, usize> = HashMap::new();
        let mut coins = Vec::new();
        for record in &self.records {
            let stored_checksum = self.read_record(record, directory, &mut coins)?;
            let is_after = |parent: &&BlockHash| checksum_of(parent, &coins) == stored_checksum;
            if let Some(parent) = parents.iter().find(is_after) {
                *counts.entry(*parent).or_default() += 1;
            }
        }
        Ok(counts)
    }

    /// Why no record is that of the block: none matches, or the file cannot be read to its end.
    fn no_record(&self) -> UndoErrorKind {
        match &self.end {
            FileEnd::Damaged(error) => UndoErrorKind::DamagedFile {
                offset_bytes: error.offset_bytes,
                damage: error.kind.clone(),
            },
            FileEnd::Complete | FileEnd::PreallocatedTail { .. } | FileEnd::Leftover { .. } => {
                UndoErrorKind::NoRecord
            }
        }
    }
}

/// Every position below `count`, from `expected` outward: the record wanted is seldom far from the last
/// one found, before it or after.
fn nearest_first(expected: usize, count: usize) -> impl Iterator<Item = usize> {
    let farther = (1..=count).flat_map(move |distance| {
        let before = expected.checked_sub(distance);
        let after = expected.checked_add(distance);
        [before, after].into_iter().flatten()
    });
    iter::once(expected)
        .chain(farther)
        .filter(move |position| *position < count)
}

/// Reads and decodes the block at `location`.
fn read_block(directory: &BlockDirectory, location: &BlockLocation) -> io::Result<Block> {
    let block_size_bytes = usize::try_from(location.block_size_bytes).map_err(io::Error::other)?;
    let mut bytes = vec![0; block_size_bytes];
    let offset_bytes = location.block_offset_bytes();
    let file = directory.open_file(location.file_number)?;
    file.read_exact_at(&mut bytes, offset_bytes)?;
    directory.key().apply(&mut bytes, offset_bytes);
    Block::decode_exact(&bytes)
        .map_err(|decode_error| io::Error::new(io::ErrorKind::InvalidData, decode_error))
}

/// The first bytes of what a record holds, deobfuscated. Every record has as many: one byte of coins
/// at least, and the checksum.
fn read_record_start<Source: PositionedBytes + ?Sized>(
    walk: &mut RecordWalk<'_, '_, Source>,
    coins_offset_bytes: u64,
) -> Result<[u8; RECORD_START_SIZE_BYTES], ScanError> {
    let mut start = [0; RECORD_START_SIZE_BYTES];
    walk.read_deobfuscated(&mut start, coins_offset_bytes)?;
    Ok(start)
}

/// The checksum, in the start of a record that holds the coins of a block that spends nothing.
fn checksum_after_nothing(start: &[u8; RECORD_START_SIZE_BYTES]) -> [u8; CHECKSUM_SIZE_BYTES] {
    let (_, checksum) = start.split_at(NOTHING_SPENT.len());
    let mut checksum_bytes = [0; CHECKSUM_SIZE_BYTES];
    checksum_bytes.copy_from_slice(checksum);
    checksum_bytes
}

/// The count that starts `bytes`, if they start with one.
fn count_at_start_of(bytes: &[u8]) -> Option<u64> {
    ByteReader::new(bytes).read_compact_size().ok()
}

/// How many transactions the block has, without the first, which spends nothing.
fn count_spending_transactions(
    directory: &BlockDirectory,
    location: &BlockLocation,
) -> io::Result<u64> {
    let offset_in_block = BLOCK_HEADER_SIZE_BYTES;
    let bytes_after_header = usize::try_from(location.block_size_bytes)
        .map_err(io::Error::other)?
        .saturating_sub(offset_in_block);
    let mut count_bytes = [0; MAX_COUNT_SIZE_BYTES];
    let (readable, _) = count_bytes.split_at_mut(bytes_after_header.min(MAX_COUNT_SIZE_BYTES));
    let count_offset_bytes = location
        .block_offset_bytes()
        .saturating_add(offset_in_block as u64);
    let file = directory.open_file(location.file_number)?;
    file.read_exact_at(readable, count_offset_bytes)?;
    directory.key().apply(readable, count_offset_bytes);
    let transaction_count =
        count_at_start_of(readable).ok_or(io::Error::from(io::ErrorKind::InvalidData))?;
    Ok(transaction_count.saturating_sub(1))
}
