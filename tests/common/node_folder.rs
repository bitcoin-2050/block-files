// Copyright 2026 Mounir R'Quiba
// SPDX-License-Identifier: Apache-2.0

//! The folder `blocks` of a node, written with blocks mined here: a small network whose hashes are as low as their headers
//! say.

#[path = "../../src/test_folders.rs"]
pub(crate) mod test_folders;

use std::fs::{self, File};
use std::path::PathBuf;
use std::time::{Duration, SystemTime};

use bitcoin2050_block_files::{
    BlockDirectory, BlockFileNumber, FileScanOutcome, NodeChain, NodeChainError, encode_record,
    encode_undo_record,
};
use bitcoin2050_primitives::{Block, BlockHash, TransactionEncoding, compute_merkle_root};

use super::{KEY, MAGIC, chain_blocks};

/// The zeros that a node keeps at the end of the file it writes.
pub(crate) const ROOM_SIZE_BYTES: usize = 4_096;
pub(crate) const NOTHING_SPENT: [u8; 1] = [0];
/// What stands before a block in its file: the four bytes of the network, and the size.
pub(crate) const SIZE_BEFORE_A_BLOCK_BYTES: usize = 8;

/// One hash out of two is low enough: a header that changed often passes.
pub(crate) const EASY_BITS: u32 = 0x207f_ffff;
/// Two hashes out of a million: a header that changed by chance has no such one, as on the main network.
pub(crate) const HARD_BITS: u32 = 0x1e7f_ffff;

/// The folder, removed at the end.
pub(crate) struct Node(pub(crate) PathBuf);

impl Node {
    pub(crate) fn new(name: &str) -> Node {
        let path = test_folders::own_folder().join(format!("node-{name}-{}", std::process::id()));
        fs::remove_dir_all(&path).ok();
        fs::create_dir_all(&path).unwrap();
        fs::write(path.join("xor.dat"), KEY.as_bytes()).unwrap();
        Node(path)
    }

    /// Writes the plain bytes as a node does: masked, with room after them.
    pub(crate) fn write(&self, name: &str, plain: &[u8]) {
        let mut masked = plain.to_vec();
        KEY.apply(&mut masked, 0);
        masked.extend([0; ROOM_SIZE_BYTES]);
        let path = self.0.join(name);
        fs::write(&path, masked).unwrap();
        // The files of a node that writes them now would be read again, in case it goes on.
        let an_hour_ago = SystemTime::now() - Duration::from_secs(3_600);
        let file = File::options().write(true).open(&path).unwrap();
        file.set_modified(an_hour_ago).unwrap();
    }

    /// Both files of this number, once the node has checked every block of it: the coins that a block spent are in the undo file
    /// of the number of its block file.
    pub(crate) fn write_both(&self, number: usize, blocks: &[Block]) {
        self.write(&format!("blk{number:05}.dat"), &records(blocks));
        self.write(&format!("rev{number:05}.dat"), &undo_records(blocks));
    }

    /// Both files of this number, once `new` was written over the start of `old`.
    pub(crate) fn write_over(&self, number: usize, old: &[Block], new: &[Block]) {
        let blocks = over(&records(old), &records(new));
        self.write(&format!("blk{number:05}.dat"), &blocks);
        let coins = over(&undo_records(old), &undo_records(new));
        self.write(&format!("rev{number:05}.dat"), &coins);
    }

    pub(crate) fn remove_both(&self, number: usize) {
        for kind in ["blk", "rev"] {
            fs::remove_file(self.0.join(format!("{kind}{number:05}.dat"))).unwrap();
        }
    }

    pub(crate) fn open(&self) -> Result<NodeChain, NodeChainError> {
        NodeChain::open(&self.0, MAGIC)
    }

    pub(crate) fn chain(&self) -> Result<Vec<BlockHash>, NodeChainError> {
        let chain = self.open()?;
        Ok(chain.blocks().map(|(_, block)| block.block_hash).collect())
    }

    pub(crate) fn leftovers(&self) -> Vec<(BlockFileNumber, u64)> {
        self.open().unwrap().leftovers().to_vec()
    }

    pub(crate) fn scans(&self) -> Vec<FileScanOutcome> {
        let directory = BlockDirectory::open(&self.0, MAGIC).unwrap();
        directory.scan_all_files()
    }
}

impl Drop for Node {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).ok();
    }
}

/// `new` over the start of `old`, whose end stays.
fn over(old: &[u8], new: &[u8]) -> Vec<u8> {
    let left = old.get(new.len()..).unwrap_or_default();
    [new, left].concat()
}

pub(crate) fn records(blocks: &[Block]) -> Vec<u8> {
    let encoded = |block: &Block| {
        encode_record(MAGIC, &block.encode(TransactionEncoding::WithWitness)).unwrap()
    };
    blocks.iter().flat_map(encoded).collect()
}

/// The records of blocks that spend nothing. The first block of a network has none.
pub(crate) fn undo_records(blocks: &[Block]) -> Vec<u8> {
    let has_a_record = |block: &&Block| block.header.previous_block_hash != BlockHash::default();
    let record = |block: &Block| {
        encode_undo_record(MAGIC, &block.header.previous_block_hash, &NOTHING_SPENT).unwrap()
    };
    blocks
        .iter()
        .filter(has_a_record)
        .flat_map(record)
        .collect()
}

/// The target of a header, written out as a number of 256 bits, the highest byte first; `None` when no block may state it.
fn target_of(bits: u32) -> Option<[u8; 32]> {
    let [size_bytes, value @ ..] = bits.to_be_bytes();
    if value[0] >= 0x80 || value == [0; 3] {
        return None;
    }
    // The value is the start of a number of that many bytes.
    let mut number = value.to_vec();
    number.resize(usize::from(size_bytes), 0);
    let written = number.iter().position(|byte| *byte != 0)?;
    let significant = &number[written..];
    let mut target = [0; 32];
    let start = target.len().checked_sub(significant.len())?;
    target[start..].copy_from_slice(significant);
    Some(target)
}

/// Whether the hash of the block is as low as its header says, on a network that takes no target above `EASY_BITS`.
pub(crate) fn has_its_work(block: &Block) -> bool {
    let mut hash = *block.block_hash().as_hash().as_bytes();
    hash.reverse();
    let easiest = target_of(EASY_BITS).unwrap();
    target_of(block.header.bits).is_some_and(|target| hash <= target && target <= easiest)
}

/// Finds a nonce, so that the hash is as low as the target asks.
pub(crate) fn mined(mut block: Block) -> Block {
    while !has_its_work(&block) {
        block.header.nonce += 1;
    }
    block
}

/// `parent` and `count` blocks after it, whose coinbases state their height, hold `mark` and take `padding` bytes more.
pub(crate) fn chain_after(parent: &Block, count: usize, mark: u8, padding: usize) -> Vec<Block> {
    let mut chain = vec![parent.clone()];
    for _ in 0..count {
        let previous = chain.last().unwrap();
        let mut block = previous.clone();
        block.header.previous_block_hash = previous.block_hash();
        block.header.time += 600;
        let script = &mut block.transactions[0].inputs[0].script_sig;
        *script = vec![1, script[1] + 1, mark];
        script.extend(vec![mark; padding]);
        block.header.merkle_root = compute_merkle_root(&[block.transactions[0].txid()]).root();
        chain.push(mined(block));
    }
    chain
}

/// The first block of the network, whose blocks are as hard to find as `bits` says.
pub(crate) fn first_block(bits: u32) -> Block {
    let mut block = chain_blocks().remove(0);
    block.header.bits = bits;
    mined(block)
}

pub(crate) fn hashes(blocks: &[Block]) -> Vec<BlockHash> {
    blocks.iter().map(Block::block_hash).collect()
}

/// The blocks of `chain` at these heights, in this order.
pub(crate) fn pick(chain: &[Block], heights: &[usize]) -> Vec<Block> {
    let block_at = |height: &usize| chain[*height].clone();
    heights.iter().map(block_at).collect()
}
