// Copyright 2026 Mounir R'Quiba
// SPDX-License-Identifier: Apache-2.0

//! What an older writing leaves behind the last block of a file.
//!
//! A node that is killed forgets the last blocks it wrote. Started again, it writes them a second time from the
//! place where it was sure of the file: over the old ones, in another order. A piece of an old block then stands
//! after the new ones, until enough blocks have covered it. The file is not damaged: all that it held is there.
//!
//! Damage looks alike at first. What was left behind is told by what it is made of: the ends of blocks that the
//! node wrote again, and whole blocks of the same. Any other bytes are damage, where blocks may have been.

use std::collections::HashMap;

use bitcoin2050_primitives::BlockHash;
use bitcoin2050_primitives::constants::BLOCK_HEADER_SIZE_BYTES;

use crate::positioned::PositionedBytes;
use crate::record::{RECORD_HEADER_SIZE_BYTES, RecordHeader};
use crate::scan::{
    BlockLocation, IndexedBlock, ScanContext, ScanError, index_block, read_deobfuscated, read_raw,
};

/// How many bytes say which block a piece is the end of: chance gives as many to no two blocks.
const PROBE_SIZE_BYTES: usize = 32;
/// One piece is left for each time that the node was killed there. More would be no such thing, and each has all
/// the blocks read again.
const MOST_PIECES: usize = 8;
/// A record header and the header of its block: what tells a block from any other bytes.
const START_SIZE_BYTES: usize = RECORD_HEADER_SIZE_BYTES + BLOCK_HEADER_SIZE_BYTES;
/// The blocks found in a file, and what reads their bytes.
pub(crate) struct HeldBlocks<'scan, 'source, Source: PositionedBytes + ?Sized> {
    pub(crate) context: &'scan ScanContext<'source, Source>,
    pub(crate) blocks: &'scan [IndexedBlock],
}

/// Whether what stands at `offset_bytes`, after the last block of a file, was left there by an older writing of the blocks
/// `held`, those of this file first: nothing but ends of their blocks, and whole copies of them.
pub(crate) fn is_leftover<Source: PositionedBytes + ?Sized>(
    context: &ScanContext<'_, Source>,
    offset_bytes: u64,
    held: &[HeldBlocks<'_, '_, Source>],
) -> Result<bool, ScanError> {
    let by_hash = blocks_by_hash(held);
    if by_hash.is_empty() {
        // Nothing was written before: a file that holds no block at all is no block file.
        return Ok(false);
    }
    let left_bytes = context.file_length_bytes.saturating_sub(offset_bytes);
    let mut rest = vec![0; usize::try_from(left_bytes).unwrap_or(usize::MAX)];
    read_raw(context, &mut rest, offset_bytes)?;
    // The room that the node keeps ahead is zeros, before the key.
    let written_bytes = rest
        .iter()
        .rposition(|byte| *byte != 0)
        .map_or(0, |last| last + 1);
    context.key.apply(&mut rest, offset_bytes);

    let mut position = 0;
    let mut piece_count = 0;
    // So few bytes are too short for a block: none is missing there.
    while position + START_SIZE_BYTES <= written_bytes {
        let left = rest.get(position..).unwrap_or_default();
        if let Some(record_size_bytes) = size_of_a_copy(context, left, &by_hash)? {
            position += record_size_bytes;
            continue;
        }
        piece_count += 1;
        let piece_size_bytes = end_of_a_held_block(held, left)?;
        if piece_size_bytes == 0 || piece_count > MOST_PIECES {
            return Ok(false);
        }
        position += piece_size_bytes;
    }
    Ok(true)
}

/// Each block that is held, by its hash, with what reads its file.
type BlocksByHash<'scan, 'source, Source> =
    HashMap<BlockHash, (&'scan ScanContext<'source, Source>, BlockLocation)>;

fn blocks_by_hash<'scan, 'source, Source: PositionedBytes + ?Sized>(
    held: &[HeldBlocks<'scan, 'source, Source>],
) -> BlocksByHash<'scan, 'source, Source> {
    let mut by_hash = HashMap::new();
    for HeldBlocks { context, blocks } in held {
        for block in *blocks {
            by_hash.insert(block.block_hash, (*context, block.location));
        }
    }
    by_hash
}

/// The size of the record that `bytes` start with, when it is that of a block that is held, the same to the last byte. The size is
/// that of the block held, and not what this record says: one that has changed would hide what stands after, a missing block perhaps.
fn size_of_a_copy<Source: PositionedBytes + ?Sized>(
    context: &ScanContext<'_, Source>,
    bytes: &[u8],
    by_hash: &BlocksByHash<'_, '_, Source>,
) -> Result<Option<usize>, ScanError> {
    if !bytes.starts_with(context.magic.as_bytes()) {
        return Ok(None);
    }
    let Some(block) = block_of(context, 0, bytes) else {
        return Ok(None);
    };
    let Some((held_context, held_location)) = by_hash.get(&block.block_hash) else {
        return Ok(None);
    };
    let mut block_bytes = Vec::new();
    read_block_bytes(held_context, held_location, &mut block_bytes)?;
    let after_record_header = bytes.get(RECORD_HEADER_SIZE_BYTES..).unwrap_or_default();
    let is_the_same = after_record_header.starts_with(&block_bytes);
    Ok(is_the_same.then_some(RECORD_HEADER_SIZE_BYTES + block_bytes.len()))
}

/// Fills `block_bytes` with the block at `location`, deobfuscated. The scan checked its size against the limit.
fn read_block_bytes<Source: PositionedBytes + ?Sized>(
    context: &ScanContext<'_, Source>,
    location: &BlockLocation,
    block_bytes: &mut Vec<u8>,
) -> Result<(), ScanError> {
    let size_bytes = usize::try_from(location.block_size_bytes).unwrap_or(usize::MAX);
    block_bytes.resize(size_bytes, 0);
    read_deobfuscated(context, block_bytes, location.block_offset_bytes())
}

/// The size of the longest end of a block `held` that `bytes` start with; 0 for none.
fn end_of_a_held_block<Source: PositionedBytes + ?Sized>(
    held: &[HeldBlocks<'_, '_, Source>],
    bytes: &[u8],
) -> Result<usize, ScanError> {
    let mut longest = 0;
    let mut block_bytes = Vec::new();
    for HeldBlocks { context, blocks } in held {
        for block in *blocks {
            read_block_bytes(context, &block.location, &mut block_bytes)?;
            longest = longest.max(end_that_starts(&block_bytes, bytes));
        }
    }
    Ok(longest)
}

/// The size of the longest end of `block` that `bytes` start with; 0 for none.
fn end_that_starts(block: &[u8], bytes: &[u8]) -> usize {
    let Some(probe) = bytes.get(..PROBE_SIZE_BYTES) else {
        return 0;
    };
    for (start, window) in block.windows(PROBE_SIZE_BYTES).enumerate() {
        let end = block.get(start..).unwrap_or_default();
        if window == probe && bytes.starts_with(end) {
            return end.len();
        }
    }
    0
}

/// The block that a record header and a block header announce.
fn block_of<Source: PositionedBytes + ?Sized>(
    context: &ScanContext<'_, Source>,
    record_offset_bytes: u64,
    bytes: &[u8],
) -> Option<IndexedBlock> {
    let (record_header, after_record_header) = bytes.split_first_chunk()?;
    let block_header = after_record_header.first_chunk()?;
    let location = BlockLocation {
        file_number: context.file_number,
        record_offset_bytes,
        block_size_bytes: RecordHeader::from_bytes(*record_header).payload_size_bytes,
    };
    Some(index_block(block_header, location))
}
