// Copyright 2026 Mounir R'Quiba
// SPDX-License-Identifier: Apache-2.0

//! The fixtures: a ten-block chain and one stale block, written out of order across two
//! obfuscated block files, plus damaged variants. Everything is built deterministically
//! here and committed under `tests/data/`; `fixtures.rs` checks that the two agree.
//!
//! Layout (chain heights, `S` the stale child of height 5):
//! - `blk00000.dat`: 0, 2, 1, 3, 5, S
//! - `blk00001.dat`: 4, 6, 8, 7, 9

#![allow(
    dead_code,
    reason = "each test binary uses a different part of the fixtures"
)]
#![allow(
    clippy::unwrap_used,
    clippy::indexing_slicing,
    clippy::cast_possible_truncation,
    reason = "test helpers on small fixed fixtures: a failure is the test failure, with its location"
)]

pub(crate) mod node_folder;

use std::path::PathBuf;

use bitcoin2050_block_files::{
    BlockFileNumber, MAX_BLOCK_SIZE_BYTES, NetworkMagic, ObfuscationKey, RECORD_HEADER_SIZE_BYTES,
    encode_record,
};
use bitcoin2050_primitives::{
    Block, BlockHash, BlockHeader, OutPoint, SerializedAmount, Transaction, TransactionEncoding,
    TransactionInput, TransactionOutput, Witness, compute_merkle_root,
};

/// The network of the fixtures.
pub(crate) const MAGIC: NetworkMagic = NetworkMagic::REGTEST;
/// Every byte differs, so that a misplaced rotation shows.
pub(crate) const KEY: ObfuscationKey =
    ObfuscationKey::from_bytes([0x5a, 0x13, 0xc7, 0x02, 0x9e, 0x44, 0xb1, 0x6d]);
/// Number of blocks on the chain.
pub(crate) const CHAIN_LENGTH: usize = 10;
/// Height whose second child is the stale block.
pub(crate) const STALE_PARENT_HEIGHT: usize = 5;
/// Header fields of the fixture chain: regtest's easiest target and a fixed start time.
const BLOCK_VERSION: i32 = 0x2000_0000;
const REGTEST_BITS: u32 = 0x207f_ffff;
const FIRST_BLOCK_TIME: u32 = 1_700_000_000;
const BLOCK_INTERVAL_SECONDS: u32 = 600;
const COINBASE_VALUE_SATS: i64 = 5_000_000_000;
/// `OP_TRUE`: the simplest output script.
const OP_TRUE: u8 = 0x51;
/// Marks the coinbase of the stale block so its hash differs from height 6's.
const STALE_COINBASE_MARK: u8 = 0xee;

/// One block of a fixture file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum FixtureBlock {
    Chain(usize),
    Stale,
}

/// The two files of the fixture, in file order.
pub(crate) const FILE_LAYOUT: [&[FixtureBlock]; 2] = [
    &[
        FixtureBlock::Chain(0),
        FixtureBlock::Chain(2),
        FixtureBlock::Chain(1),
        FixtureBlock::Chain(3),
        FixtureBlock::Chain(5),
        FixtureBlock::Stale,
    ],
    &[
        FixtureBlock::Chain(4),
        FixtureBlock::Chain(6),
        FixtureBlock::Chain(8),
        FixtureBlock::Chain(7),
        FixtureBlock::Chain(9),
    ],
];

/// Position in `blk00000.dat` of the record whose magic `wrong-magic.dat` damages.
pub(crate) const DAMAGED_RECORD_INDEX: usize = 2;

fn coinbase(height: usize, mark: u8) -> Transaction {
    let height_byte = u8::try_from(height).unwrap();
    Transaction {
        version: 1,
        inputs: vec![TransactionInput {
            previous_output: OutPoint::NULL,
            // BIP34: the height pushed first, then a mark byte.
            script_sig: vec![1, height_byte, mark],
            sequence: u32::MAX,
            witness: Witness::default(),
        }],
        outputs: vec![TransactionOutput {
            value: SerializedAmount(COINBASE_VALUE_SATS),
            script_pubkey: vec![OP_TRUE].into(),
        }],
        lock_time: 0,
    }
}

fn block_on(previous_block_hash: BlockHash, height: usize, mark: u8) -> Block {
    let coinbase_transaction = coinbase(height, mark);
    let merkle_root = compute_merkle_root(&[coinbase_transaction.txid()]).root();
    let height_u32 = u32::try_from(height).unwrap();
    Block {
        header: BlockHeader {
            version: BLOCK_VERSION,
            previous_block_hash,
            merkle_root,
            time: FIRST_BLOCK_TIME + height_u32 * BLOCK_INTERVAL_SECONDS,
            bits: REGTEST_BITS,
            nonce: height_u32,
        },
        transactions: vec![coinbase_transaction],
    }
}

/// The chain, height 0 first; the first block's parent is the null hash.
pub(crate) fn chain_blocks() -> Vec<Block> {
    let mut blocks: Vec<Block> = Vec::with_capacity(CHAIN_LENGTH);
    let mut previous_block_hash = BlockHash::default();
    for height in 0..CHAIN_LENGTH {
        let block = block_on(previous_block_hash, height, 0);
        previous_block_hash = block.block_hash();
        blocks.push(block);
    }
    blocks
}

/// A second child of height 5.
pub(crate) fn stale_block() -> Block {
    let parent_hash = chain_blocks()[STALE_PARENT_HEIGHT].block_hash();
    block_on(parent_hash, STALE_PARENT_HEIGHT + 1, STALE_COINBASE_MARK)
}

pub(crate) fn chain_hashes() -> Vec<BlockHash> {
    chain_blocks().iter().map(Block::block_hash).collect()
}

fn fixture_block(block: FixtureBlock) -> Block {
    match block {
        FixtureBlock::Chain(height) => chain_blocks()[height].clone(),
        FixtureBlock::Stale => stale_block(),
    }
}

/// Serialized blocks of a file, in file order.
pub(crate) fn file_blocks(file_index: usize) -> Vec<Vec<u8>> {
    FILE_LAYOUT[file_index]
        .iter()
        .map(|block| fixture_block(*block).encode(TransactionEncoding::WithWitness))
        .collect()
}

/// A block file holding `blocks`, not yet obfuscated.
pub(crate) fn plain_file(blocks: &[Vec<u8>]) -> Vec<u8> {
    let mut file = Vec::new();
    for block in blocks {
        file.extend(encode_record(MAGIC, block).unwrap());
    }
    file
}

/// A block file as recent nodes write it: masked from offset 0.
pub(crate) fn obfuscated_file(blocks: &[Vec<u8>], key: ObfuscationKey) -> Vec<u8> {
    let mut file = plain_file(blocks);
    key.apply(&mut file, 0);
    file
}

/// Offset of each record in a file holding `blocks`.
pub(crate) fn record_offsets(blocks: &[Vec<u8>]) -> Vec<u64> {
    let mut offsets = Vec::with_capacity(blocks.len());
    let mut offset = 0;
    for block in blocks {
        offsets.push(offset);
        offset += (RECORD_HEADER_SIZE_BYTES + block.len()) as u64;
    }
    offsets
}

pub(crate) fn file_number(file_index: usize) -> BlockFileNumber {
    BlockFileNumber(u32::try_from(file_index).unwrap())
}

/// Rewrites plain bytes of an obfuscated file at `offset`, obfuscating them in place.
fn overwrite_plain(file: &mut [u8], offset: usize, plain_bytes: &[u8]) {
    let mut obfuscated = plain_bytes.to_vec();
    KEY.apply(&mut obfuscated, offset as u64);
    file[offset..offset + obfuscated.len()].copy_from_slice(&obfuscated);
}

/// `blk00000.dat` with the magic of record `DAMAGED_RECORD_INDEX` changed.
pub(crate) fn wrong_magic_file() -> Vec<u8> {
    let blocks = file_blocks(0);
    let mut file = obfuscated_file(&blocks, KEY);
    let offset = record_offsets(&blocks)[DAMAGED_RECORD_INDEX] as usize;
    overwrite_plain(&mut file, offset, &NetworkMagic::MAINNET.as_bytes()[..]);
    file
}

/// `blk00001.dat` cut in the middle of its last block.
pub(crate) fn truncated_file() -> Vec<u8> {
    let blocks = file_blocks(1);
    let mut file = obfuscated_file(&blocks, KEY);
    let last_block_length = blocks.last().unwrap().len();
    file.truncate(file.len() - last_block_length / 2);
    file
}

/// `blk00000.dat` whose second record announces one byte more than consensus allows.
pub(crate) fn oversize_file() -> Vec<u8> {
    let blocks = file_blocks(0);
    let mut file = obfuscated_file(&blocks, KEY);
    let size_offset = record_offsets(&blocks)[1] as usize + MAGIC.as_bytes().len();
    overwrite_plain(
        &mut file,
        size_offset,
        &(MAX_BLOCK_SIZE_BYTES + 1).to_le_bytes(),
    );
    file
}

/// Size of the zero tail of `preallocated-tail.dat`.
pub(crate) const PREALLOCATED_TAIL_SIZE_BYTES: usize = 4096;

/// `blk00000.dat` followed by zeros, as a node leaves the file it is still writing.
pub(crate) fn preallocated_tail_file() -> Vec<u8> {
    let mut file = obfuscated_file(&file_blocks(0), KEY);
    file.resize(file.len() + PREALLOCATED_TAIL_SIZE_BYTES, 0);
    file
}

/// Index in `blk00000.dat` of the block damaged in the `damaged-body` directory.
pub(crate) const DAMAGED_BODY_RECORD_INDEX: usize = 3;
/// Index in `blk00000.dat` of the block whose header changed in `changed-header`.
pub(crate) const CHANGED_HEADER_RECORD_INDEX: usize = 1;
/// Offset in a block of the transaction count, right after the 80-byte header.
pub(crate) const TRANSACTION_COUNT_OFFSET: usize = 80;
/// Offset in a block of the header nonce.
const NONCE_OFFSET: usize = 76;

/// `blk00000.dat` whose block `DAMAGED_BODY_RECORD_INDEX` announces two transactions but
/// holds one: its header still hashes right, its body does not decode.
pub(crate) fn damaged_body_file() -> Vec<u8> {
    let blocks = file_blocks(0);
    let mut file = obfuscated_file(&blocks, KEY);
    let block_offset =
        record_offsets(&blocks)[DAMAGED_BODY_RECORD_INDEX] as usize + RECORD_HEADER_SIZE_BYTES;
    overwrite_plain(&mut file, block_offset + TRANSACTION_COUNT_OFFSET, &[2]);
    file
}

/// `blk00000.dat` whose block `CHANGED_HEADER_RECORD_INDEX` has another nonce: the file
/// as it would be if it changed after the scan.
pub(crate) fn changed_header_file() -> Vec<u8> {
    let blocks = file_blocks(0);
    let mut file = obfuscated_file(&blocks, KEY);
    let block_offset =
        record_offsets(&blocks)[CHANGED_HEADER_RECORD_INDEX] as usize + RECORD_HEADER_SIZE_BYTES;
    overwrite_plain(
        &mut file,
        block_offset + NONCE_OFFSET,
        &u32::MAX.to_le_bytes(),
    );
    file
}

/// Bytes of a stand-in undo file: the directory listing must ignore it.
const UNDO_FILE_STAND_IN: &[u8] = b"not a block file";

/// Every committed fixture: path under `tests/data/`, and bytes.
pub(crate) fn all_fixtures() -> Vec<(&'static str, Vec<u8>)> {
    let key_bytes = KEY.as_bytes().to_vec();
    let file_zero = obfuscated_file(&file_blocks(0), KEY);
    let file_one = obfuscated_file(&file_blocks(1), KEY);
    vec![
        ("obfuscated/xor.dat", key_bytes.clone()),
        ("obfuscated/blk00000.dat", file_zero.clone()),
        ("obfuscated/blk00001.dat", file_one.clone()),
        ("obfuscated/rev00000.dat", UNDO_FILE_STAND_IN.to_vec()),
        ("plain/blk00000.dat", plain_file(&file_blocks(0))),
        ("plain/blk00001.dat", plain_file(&file_blocks(1))),
        ("damaged-body/xor.dat", key_bytes.clone()),
        ("damaged-body/blk00000.dat", damaged_body_file()),
        ("damaged-body/blk00001.dat", file_one.clone()),
        ("changed-header/xor.dat", key_bytes),
        ("changed-header/blk00000.dat", changed_header_file()),
        ("changed-header/blk00001.dat", file_one),
        ("wrong-key-size/xor.dat", vec![0; 7]),
        ("single/wrong-magic.dat", wrong_magic_file()),
        ("single/truncated.dat", truncated_file()),
        ("single/oversize.dat", oversize_file()),
        ("single/preallocated-tail.dat", preallocated_tail_file()),
    ]
}

/// Absolute path of a fixture under `tests/data/`.
pub(crate) fn data_path(relative_path: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/data")
        .join(relative_path)
}

/// Reads a committed fixture.
pub(crate) fn read_fixture(relative_path: &str) -> Vec<u8> {
    std::fs::read(data_path(relative_path)).unwrap()
}
