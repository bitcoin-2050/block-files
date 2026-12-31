// Copyright 2026 Mounir R'Quiba
// SPDX-License-Identifier: Apache-2.0

//! Whole blocks that a killed node left after its last one, and that are on no chain any more.
//!
//! A node that is killed forgets the last blocks that it wrote, and writes others over them. On the main network
//! they are the same again. On a test network where it made them itself, they are others: what stands after them is
//! the middle of an old block, then old blocks whose parent is gone. A block missing from a damaged file looks just
//! like that, and must be said.
//!
//! The undo file tells the two apart. The node writes there the coins of each block that it adds to its chain, with
//! the hash of the block before. When it holds the coins of a block that follows the last one, that block was there,
//! and is lost. When it does not, nothing ever followed the last one: what stands after it is of an older writing.
//!
//! That holds for the last block of the chain, and for no other. A node downloads its blocks out of order, over a dozen files:
//! the block that follows one of this file may stand in another file, with its coins, and this undo file is silent about it. Nor
//! does an undo file say anything of a block that is in none of the files. When the old blocks stand right after the last one,
//! their height speaks: the first of them took the place of the block that would follow. Any higher, a block between is missing.
//!
//! Two blocks that follow the same one and spend the same coins have the same record. A file with one more record than
//! blocks may have lost the other block: that is damage, since nothing proves the contrary.
//!
//! One more damage looks like that: a byte changed in the header of a block, on a test network where any hash will do,
//! or in the field of its target. The hash is another one, and no coins were written for a block that would follow it.
//! But the next block still names the old hash: each byte is changed back in turn, to see. When the byte is in the name of
//! the block before, that name is all but one byte the one of a block that is there, which chance never gives: what was
//! after such a block is no older writing. A block that lost is of no use to anybody, and may be damaged.

use std::collections::{HashMap, HashSet};

use bitcoin2050_primitives::constants::BLOCK_HEADER_SIZE_BYTES;
use bitcoin2050_primitives::{BlockHash, Hash256};

use crate::chain::{order_by_header_links, starts_at_the_first_block};
use crate::delivery::BlockReader;
use crate::directory::BlockDirectory;
use crate::links::BlockLinks;
use crate::proof_of_work::has_proof_of_work;
use crate::scan::{FileEnd, FileScan, IndexedBlock, ScanError, ScanErrorKind};
use crate::stated_height::stated_height;
use crate::undo_file::UndoFile;

/// The version is the first field of a header. The name of the block before follows it, then the sum of the transactions.
const VERSION_SIZE_BYTES: usize = 4;
const HASH_SIZE_BYTES: usize = 32;

/// What the blocks of every file say together, once one of them follows none or a file seems damaged.
struct WholeFolder {
    links: BlockLinks,
    /// The chain with the most work, from the first block.
    chain: HashSet<BlockHash>,
    /// The last block of that chain.
    tip: Option<IndexedBlock>,
    /// The blocks that the unlinked ones name as the one before them.
    named_by_unlinked_blocks: HashSet<BlockHash>,
    /// Those whose name of the block before has changed, with the name that it was.
    misnaming: HashMap<BlockHash, BlockHash>,
}

impl WholeFolder {
    fn holding(blocks: Vec<IndexedBlock>, links: BlockLinks) -> WholeFolder {
        let misnaming = misnaming_the_block_before(&blocks);
        let is_unlinked = |block: &&IndexedBlock| links.height_of(&block.block_hash).is_none();
        let unlinked_blocks = blocks.iter().filter(is_unlinked);
        let named_by_unlinked_blocks = unlinked_blocks
            .map(|block| block.previous_block_hash)
            .collect();
        let mut segments = order_by_header_links(blocks).segments.into_iter();
        let chain = segments.find(|segment| starts_at_the_first_block(&segment.blocks));
        let chain_blocks = chain.map(|segment| segment.blocks).unwrap_or_default();
        WholeFolder {
            links,
            chain: chain_blocks.iter().map(|block| block.block_hash).collect(),
            tip: chain_blocks.last().copied(),
            named_by_unlinked_blocks,
            misnaming,
        }
    }

    fn is_linked(&self, block: &IndexedBlock) -> bool {
        self.links.height_of(&block.block_hash).is_some()
    }

    /// Whether `block` is the last one of the chain.
    fn is_the_tip(&self, block: &IndexedBlock) -> bool {
        let tip = self.tip.as_ref();
        tip.is_some_and(|tip| tip.block_hash == block.block_hash)
    }

    /// Whether the chain would end with a block that follows `parent`: that one is its last block, or the one before.
    fn ends_after(&self, parent: &BlockHash) -> bool {
        let tip = self.tip.as_ref();
        tip.is_some_and(|tip| [tip.block_hash, tip.previous_block_hash].contains(parent))
    }
}

/// The blocks that name, but for one byte, a block that is there: each with the hash of that one.
fn misnaming_the_block_before(blocks: &[IndexedBlock]) -> HashMap<BlockHash, BlockHash> {
    let known: HashSet<BlockHash> = blocks.iter().map(|block| block.block_hash).collect();
    // One byte is in one half: the other half is the same, and finds the few blocks worth a look.
    let mut orphans_by_half: HashMap<HalfHash, Vec<&IndexedBlock>> = HashMap::new();
    for block in blocks {
        let previous = &block.previous_block_hash;
        if *previous != BlockHash::default() && !known.contains(previous) {
            for half in halves_of(previous) {
                orphans_by_half.entry(half).or_default().push(block);
            }
        }
    }
    let mut misnaming = HashMap::new();
    for hash in &known {
        for half in halves_of(hash) {
            let near = orphans_by_half.get(&half).into_iter().flatten();
            let named_it =
                near.filter(|orphan| differ_by_one_byte(&orphan.previous_block_hash, hash));
            misnaming.extend(named_it.map(|orphan| (orphan.block_hash, *hash)));
        }
    }
    misnaming
}

const HALF_HASH_SIZE_BYTES: usize = HASH_SIZE_BYTES / 2;
type HalfHash = [u8; HALF_HASH_SIZE_BYTES];

fn halves_of(hash: &BlockHash) -> impl Iterator<Item = HalfHash> {
    let (halves, _) = hash.as_hash().as_bytes().as_chunks();
    halves.iter().copied()
}

fn differ_by_one_byte(name: &BlockHash, hash: &BlockHash) -> bool {
    let pairs = name
        .as_hash()
        .as_bytes()
        .iter()
        .zip(hash.as_hash().as_bytes());
    pairs.filter(|(named, held)| named != held).count() == 1
}

/// `scans`, those of every file of `directory`, without what an older writing left at the end of them. A file where
/// a block may be missing stays as it is.
pub(crate) fn without_older_writing(
    directory: &BlockDirectory,
    mut scans: Vec<FileScan>,
) -> Vec<FileScan> {
    let links = BlockLinks::among(scans.iter().flat_map(|scan| &scan.blocks));
    say_sizes_that_hide_blocks(directory, &mut scans, &links);
    let is_damaged = |scan: &FileScan| matches!(scan.end, FileEnd::Damaged(_));
    // That is nearly always so, and quickly seen.
    let has_nothing_to_explain = links.join_every_block() && !scans.iter().any(is_damaged);
    if has_nothing_to_explain {
        return scans;
    }
    let all_blocks = scans.iter().flat_map(|scan| &scan.blocks);
    let folder = WholeFolder::holding(all_blocks.copied().collect(), links);
    for scan in &mut scans {
        let changed = changed_header(directory, scan, &folder)
            .or_else(|| changed_name(directory, scan, &folder));
        if let Some(changed) = changed {
            scan.end = damage_of(&changed, ScanErrorKind::ChangedHeader);
            continue;
        }
        let Some(kept_count) = count_before_a_break(scan, &folder) else {
            continue;
        };
        if is_followed_by_an_older_writing(directory, scan, kept_count, &folder) {
            scan.blocks.truncate(kept_count);
            let last = scan.blocks.last();
            let offset_bytes = last.map_or(0, |block| block.location.end_offset_bytes());
            scan.end = FileEnd::Leftover { offset_bytes };
        }
    }
    scans
}

/// The end of a file whose record of `block` is wrong.
fn damage_of(block: &IndexedBlock, kind: ScanErrorKind) -> FileEnd {
    FileEnd::Damaged(ScanError {
        file_number: block.location.file_number,
        offset_bytes: block.location.record_offset_bytes,
        kind,
    })
}

/// How far ahead of its chain a node asks for blocks. A block that came just before the last ones of the chain, and stands
/// before them in its file, is no farther below them.
const DOWNLOAD_WINDOW_BLOCKS: u32 = 1_024;

/// A file seems to end well when the size of a block has changed so that its record takes all those after it. Such a block is
/// the last one of its file. Anywhere but near the end of the chain, those that it takes leave a hole: their children follow
/// nothing. The last blocks of the chain have no child to miss them, so what stands before them is read, to see whether it ends
/// where its record does: a dozen blocks. So is a last block that none follows, wherever it is.
fn say_sizes_that_hide_blocks(
    directory: &BlockDirectory,
    scans: &mut [FileScan],
    links: &BlockLinks,
) {
    let highest = links.highest().unwrap_or_default();
    let is_near_the_end = |height: u32| height.saturating_add(DOWNLOAD_WINDOW_BLOCKS) > highest;
    for scan in scans {
        let Some(last) = scan.blocks.last().copied() else {
            continue;
        };
        let height = links.height_of(&last.block_hash);
        let may_hide_blocks =
            height.is_some_and(is_near_the_end) || !links.is_followed(&last.block_hash);
        let is_told = matches!(scan.end, FileEnd::Damaged(_));
        if is_told || !may_hide_blocks || is_block(directory, &last) {
            continue;
        }
        let announced_size_bytes = last.location.block_size_bytes;
        scan.end = damage_of(
            &last,
            ScanErrorKind::NoBlockOfThatSize {
                announced_size_bytes,
            },
        );
    }
}

/// The block of this file that would be on the chain if one byte of the name that it gives to the block before had not changed:
/// other blocks follow what it was, or the chain ends no higher than it.
fn changed_name(
    directory: &BlockDirectory,
    scan: &FileScan,
    folder: &WholeFolder,
) -> Option<IndexedBlock> {
    let is_of_the_chain = |block: &&IndexedBlock| {
        let Some(before) = folder.misnaming.get(&block.block_hash) else {
            return false;
        };
        let was_followed = |hash| folder.named_by_unlinked_blocks.contains(&hash);
        let hash = hash_with_the_name(directory, block, before);
        folder.ends_after(before) || hash.is_some_and(was_followed)
    };
    scan.blocks.iter().find(is_of_the_chain).copied()
}

/// The hash of a block whose header names `before` as the block before it.
fn hash_with_the_name(
    directory: &BlockDirectory,
    indexed: &IndexedBlock,
    before: &BlockHash,
) -> Option<BlockHash> {
    let mut header = header_of(directory, indexed)?;
    let name = header.get_mut(VERSION_SIZE_BYTES..VERSION_SIZE_BYTES + HASH_SIZE_BYTES)?;
    name.copy_from_slice(before.as_hash().as_bytes());
    Some(BlockHash::from_hash(Hash256::double_sha256(&header)))
}

fn header_of(
    directory: &BlockDirectory,
    indexed: &IndexedBlock,
) -> Option<[u8; BLOCK_HEADER_SIZE_BYTES]> {
    let mut reader = BlockReader::new(directory);
    let delivered = reader.read_block(indexed).ok()?;
    delivered.bytes.first_chunk().copied()
}

/// The block of this file whose header was, before one byte changed, the one that a block without a parent names.
fn changed_header(
    directory: &BlockDirectory,
    scan: &FileScan,
    folder: &WholeFolder,
) -> Option<IndexedBlock> {
    // Each block tried costs four thousand hashes, and a node that downloads has hundreds of short pieces: their ends are not tried.
    let was_followed = |block: &&IndexedBlock| {
        folder.is_linked(block)
            && !folder.links.is_followed(&block.block_hash)
            && was_one_of(directory, block, &folder.named_by_unlinked_blocks)
    };
    scan.blocks.iter().find(was_followed).copied()
}

/// Whether the header of `indexed`, with one byte changed, has one of the hashes `named`. The bytes of the two other
/// hashes in it need no look: [`changed_name`] tells the first, and [`is_whole`] the second.
fn was_one_of(
    directory: &BlockDirectory,
    indexed: &IndexedBlock,
    named: &HashSet<BlockHash>,
) -> bool {
    /// The time, the target and the nonce stand after the two hashes.
    const AFTER_THE_HASHES_BYTES: usize = VERSION_SIZE_BYTES + 2 * HASH_SIZE_BYTES;

    if named.is_empty() {
        return false;
    }
    let Some(mut header) = header_of(directory, indexed) else {
        return false;
    };
    for place in (0..VERSION_SIZE_BYTES).chain(AFTER_THE_HASHES_BYTES..header.len()) {
        let as_found = header;
        for value in 0..=u8::MAX {
            if let Some(byte) = header.get_mut(place) {
                *byte = value;
            }
            if named.contains(&BlockHash::from_hash(Hash256::double_sha256(&header))) {
                return true;
            }
        }
        header = as_found;
    }
    false
}

/// How many blocks of the file, all of a chain, come before others that are of none, or before a damage; `None` when the
/// file is not made so.
fn count_before_a_break(scan: &FileScan, folder: &WholeFolder) -> Option<usize> {
    if let FileEnd::Damaged(damage) = &scan.end
        && !matches!(damage.kind, ScanErrorKind::WrongMagic { .. })
    {
        return None;
    }
    let last_linked = scan
        .blocks
        .iter()
        .rposition(|block| folder.is_linked(block))?;
    let kept_count = last_linked + 1;
    let kept = scan.blocks.get(..kept_count)?;
    if !kept.iter().all(|block| folder.is_linked(block)) {
        // Blocks came before those that they follow: the node is downloading, or one is missing.
        return None;
    }
    let is_explained = kept_count == scan.blocks.len() && !matches!(scan.end, FileEnd::Damaged(_));
    (!is_explained).then_some(kept_count)
}

/// Whether what stands after the first `kept_count` blocks of the file was left there by an older writing: the chain of the
/// whole folder ends in this file, and nothing shows that a block ever followed.
fn is_followed_by_an_older_writing(
    directory: &BlockDirectory,
    scan: &FileScan,
    kept_count: usize,
    folder: &WholeFolder,
) -> bool {
    let (kept, left_out) = scan.blocks.split_at_checked(kept_count).unwrap_or_default();
    let is_on_chain = |block: &&IndexedBlock| folder.chain.contains(&block.block_hash);
    let (Some(last_on_chain), Some(last)) = (kept.iter().rfind(is_on_chain), kept.last()) else {
        return false;
    };
    if !folder.is_the_tip(last_on_chain) {
        return false;
    }
    let ends = [last_on_chain, last];
    let are_as_they_were_mined = ends
        .iter()
        .all(|block| has_proof_of_work(block, directory.magic()) && is_whole(directory, block));
    are_as_they_were_mined
        && leaves_no_height_out(directory, left_out, last_on_chain, folder)
        && nothing_followed(directory, kept, last_on_chain, &ends) == Some(true)
}

/// Whether no block is missing between `tip` and those of `left_out`, by the heights that these state: each stands one higher at
/// most than the highest before it.
fn leaves_no_height_out(
    directory: &BlockDirectory,
    left_out: &[IndexedBlock],
    tip: &IndexedBlock,
    folder: &WholeFolder,
) -> bool {
    let Some(mut highest) = folder.links.height_of(&tip.block_hash) else {
        return false;
    };
    let mut before: Option<(BlockHash, u32)> = None;
    for block in left_out {
        let height = match before {
            Some((hash, height)) if hash == block.previous_block_hash => height.checked_add(1),
            _ => stated_height(directory, block),
        };
        let Some(height) = height else {
            return false;
        };
        if height > highest.saturating_add(1) {
            return false;
        }
        highest = highest.max(height);
        before = Some((block.block_hash, height));
    }
    true
}

/// Whether the record holds a block, from its first byte to its last.
fn is_block(directory: &BlockDirectory, indexed: &IndexedBlock) -> bool {
    let mut reader = BlockReader::new(directory);
    let decoded = reader
        .read_block(indexed)
        .and_then(|delivered| delivered.decode());
    decoded.is_ok()
}

/// Whether the block holds the transactions that its header announces.
fn is_whole(directory: &BlockDirectory, indexed: &IndexedBlock) -> bool {
    let mut reader = BlockReader::new(directory);
    let decoded = reader
        .read_block(indexed)
        .and_then(|delivered| delivered.decode());
    decoded.is_ok_and(|block| block.compute_merkle_root().root() == block.header.merkle_root)
}

/// Whether the undo file holds no coins of a block that follows one of the `ends`, or the one before it, and that the
/// file no longer has. An undo file has the coins of the blocks of its own block file: those of the others explain nothing in it.
/// `None` when the undo file does not go as far as `last_on_chain`: it says nothing then.
fn nothing_followed(
    directory: &BlockDirectory,
    kept: &[IndexedBlock],
    last_on_chain: &IndexedBlock,
    ends: &[&IndexedBlock],
) -> Option<bool> {
    let undo_file = UndoFile::open(directory, last_on_chain.location.file_number).ok()?;
    let mut parents: HashSet<BlockHash> = HashSet::new();
    for block in ends {
        parents.extend([block.block_hash, block.previous_block_hash]);
    }
    let coins_by_parent = undo_file.record_counts_after(directory, &parents).ok()?;
    if !coins_by_parent.contains_key(&last_on_chain.previous_block_hash) {
        return None;
    }
    Some(coins_by_parent.iter().all(|(parent, record_count)| {
        let children = kept
            .iter()
            .filter(|block| block.previous_block_hash == *parent);
        let distinct: HashSet<BlockHash> = children.map(|block| block.block_hash).collect();
        *record_count <= distinct.len()
    }))
}
