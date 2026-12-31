// Copyright 2026 Mounir R'Quiba
// SPDX-License-Identifier: Apache-2.0

//! The operations `benches/comparison.rs` times, written once for this crate and once for
//! the other one. `tests/measured_operations.rs` checks that both give the same result.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use bitcoin::hashes::Hash;
use bitcoin_block_parser::headers::HeaderParser;
use bitcoin2050_block_files::{
    BlockDirectory, BlockFileNumber, BlockReader, IndexedBlock, NetworkMagic, order_by_header_links,
};
use bitcoin2050_primitives::Block;
use blocks_iterator::Config;

/// A block found: its hash, its file, and where its bytes start.
pub(crate) type FoundBlock = ([u8; 32], PathBuf, u64);

fn chain_of(directory: &BlockDirectory) -> Vec<IndexedBlock> {
    let mut blocks = Vec::new();
    for file in directory.scan_all_files() {
        blocks.extend(file.scan.blocks);
    }
    let mut order = order_by_header_links(blocks);
    order.segments.remove(0).blocks
}

/// Where each block of the chain is, the first one first.
pub(crate) fn list_with_ours(path: &Path) -> Vec<FoundBlock> {
    let directory = BlockDirectory::open(path, NetworkMagic::REGTEST).unwrap();
    let file_paths: HashMap<BlockFileNumber, PathBuf> = directory
        .file_numbers()
        .iter()
        .map(|number| (*number, directory.file_path(*number)))
        .collect();
    let mut found = Vec::new();
    for block in chain_of(&directory) {
        let hash = *block.block_hash.as_hash().as_bytes();
        // The other crate writes the path of a file once too, and copies it for each block.
        let file_path = file_paths.get(&block.location.file_number).unwrap().clone();
        found.push((hash, file_path, block.location.block_offset_bytes()));
    }
    found
}

/// On several threads.
pub(crate) fn list_with_block_parser(path: &Path) -> Vec<FoundBlock> {
    let headers = HeaderParser::parse(path.to_str().unwrap()).unwrap();
    let mut found = Vec::new();
    for header in headers {
        let after_header = u64::try_from(header.offset).unwrap();
        let block_offset = after_header - bitcoin::block::Header::SIZE as u64;
        found.push((header.hash.to_byte_array(), header.path, block_offset));
    }
    found
}

/// Hands every block of the chain to `take_block`, decoded, but the last: the other crate
/// keeps it back.
pub(crate) fn decode_with_ours(path: &Path, mut take_block: impl FnMut(&Block)) {
    let directory = BlockDirectory::open(path, NetworkMagic::REGTEST).unwrap();
    let mut chain = chain_of(&directory);
    chain.pop();
    let mut reader = BlockReader::new(&directory);
    for indexed_block in &chain {
        let delivered = reader.read_block(indexed_block).unwrap();
        take_block(&Block::decode_exact(delivered.bytes).unwrap());
    }
}

/// On several threads.
pub(crate) fn decode_with_blocks_iterator(
    path: &Path,
    mut take_block: impl FnMut(&bitcoin::Block),
) {
    let mut config = Config::new(path, bitcoin::Network::Regtest);
    config.skip_prevout = true;
    // The least it takes: a block is given once it has a child.
    config.max_reorg = 1;
    for block in blocks_iterator::try_iter(config).unwrap() {
        take_block(block.block());
    }
}
