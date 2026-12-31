// Copyright 2026 Mounir R'Quiba
// SPDX-License-Identifier: Apache-2.0

//! Blocks stored out of order, across obfuscated files, come back in chain
//! order with the right hashes and bytes.

#![allow(
    clippy::unwrap_used,
    reason = "test helpers: a failing unwrap is the test failure, with its location"
)]

mod common;

use bitcoin2050_block_files::{
    BlockDirectory, BlockFileNumber, BlockLocation, BlockReader, ChainOrder, FileEnd, IndexedBlock,
    order_by_header_links,
};
use bitcoin2050_primitives::{BlockHash, Hash256, TransactionEncoding};
use common::{
    CHAIN_LENGTH, FILE_LAYOUT, MAGIC, STALE_PARENT_HEIGHT, chain_blocks, chain_hashes, data_path,
    stale_block,
};

fn indexed_blocks_of(directory: &BlockDirectory) -> Vec<IndexedBlock> {
    let mut blocks = Vec::new();
    for outcome in directory.scan_all_files() {
        assert_eq!(
            outcome.scan.end,
            FileEnd::Complete,
            "{:?}",
            outcome.file_number
        );
        blocks.extend(outcome.scan.blocks);
    }
    blocks
}

fn order_directory(relative_path: &str) -> ChainOrder {
    let directory = BlockDirectory::open(&data_path(relative_path), MAGIC).unwrap();
    order_by_header_links(indexed_blocks_of(&directory))
}

fn segment_hashes(order: &ChainOrder) -> Vec<Vec<BlockHash>> {
    order
        .segments
        .iter()
        .map(|segment| {
            segment
                .blocks
                .iter()
                .map(|block| block.block_hash)
                .collect()
        })
        .collect()
}

#[test]
fn passing_out_of_order_obfuscated_blocks_come_back_in_chain_order() {
    let order = order_directory("obfuscated");
    assert_eq!(segment_hashes(&order), vec![chain_hashes()]);
}

#[test]
fn passing_delivered_bytes_are_the_original_blocks_in_chain_order() {
    let directory = BlockDirectory::open(&data_path("obfuscated"), MAGIC).unwrap();
    let order = order_by_header_links(indexed_blocks_of(&directory));
    let mut reader = BlockReader::new(&directory);
    let expected_blocks = chain_blocks();
    for (indexed, expected) in order.segments[0].blocks.iter().zip(&expected_blocks) {
        let delivered = reader.read_block(indexed).unwrap();
        assert_eq!(
            delivered.bytes,
            expected.encode(TransactionEncoding::WithWitness)
        );
        assert_eq!(delivered.decode().unwrap().to_owned_block(), *expected);
    }
}

#[test]
fn neutral_stale_block_is_set_aside_and_does_not_enter_the_chain() {
    let order = order_directory("obfuscated");
    let stale_hashes: Vec<BlockHash> = order
        .stale_blocks
        .iter()
        .map(|block| block.block_hash)
        .collect();
    assert_eq!(stale_hashes, vec![stale_block().block_hash()]);
    assert_eq!(
        order.stale_blocks[0].previous_block_hash,
        chain_hashes()[STALE_PARENT_HEIGHT]
    );
}

/// A stale block harder to find than the four blocks of the chain together is the chain: a node follows
/// the most work, whatever the number of blocks.
#[test]
fn breaking_many_easy_blocks_do_not_win_over_a_harder_one() {
    let directory = BlockDirectory::open(&data_path("obfuscated"), MAGIC).unwrap();
    let mut blocks = indexed_blocks_of(&directory);
    let harder_block = stale_block().block_hash();
    assert!(
        blocks
            .iter()
            .all(|block| block.bits == stale_block().header.bits)
    );
    for block in &mut blocks {
        if block.block_hash == harder_block {
            block.bits = 0x1d00_ffff;
        }
    }

    let order = order_by_header_links(blocks);

    let chain = &order.segments[0].blocks;
    assert_eq!(chain.last().unwrap().block_hash, harder_block);
    assert_eq!(chain.len(), STALE_PARENT_HEIGHT + 2);
    assert_eq!(
        order.stale_blocks.len(),
        CHAIN_LENGTH - STALE_PARENT_HEIGHT - 1
    );
}

/// Two last blocks of one height: the one the node received first is on the chain, whatever the
/// order they are given in.
#[test]
fn neutral_of_two_branches_of_one_length_the_first_written_is_the_chain() {
    let directory = BlockDirectory::open(&data_path("obfuscated"), MAGIC).unwrap();
    let mut blocks = indexed_blocks_of(&directory);
    let after_the_fork = &chain_hashes()[STALE_PARENT_HEIGHT + 2..];
    blocks.retain(|block| !after_the_fork.contains(&block.block_hash));
    let first_written = stale_block().block_hash();
    for _ in 0..2 {
        blocks.reverse();
        let order = order_by_header_links(blocks.clone());
        assert_eq!(
            order.segments[0].blocks.last().unwrap().block_hash,
            first_written
        );
        assert_eq!(order.stale_blocks.len(), 1);
    }
}

/// One block on the left, two on the right, then a second one on the left: the node went to the right, which it had whole first, and as much
/// work does not take it back.
/// The branch that starts first is not the one.
#[test]
fn neutral_of_two_branches_the_first_that_was_whole_is_the_chain() {
    let block_at = |name: u8, parent: u8, place: u64| IndexedBlock {
        block_hash: BlockHash::from_hash(Hash256::from_bytes([name; 32])),
        previous_block_hash: BlockHash::from_hash(Hash256::from_bytes([parent; 32])),
        bits: 0x207f_ffff,
        location: BlockLocation {
            file_number: BlockFileNumber(0),
            record_offset_bytes: place * 1_000,
            block_size_bytes: 300,
        },
    };
    let [first, left, left_end, right, right_end] = [1, 0xa1, 0xa2, 0xb1, 0xb2];
    let ends_of = |written: &[(u8, u8)]| {
        let places = (0..).zip(written);
        let blocks = places.map(|(place, (name, parent))| block_at(*name, *parent, place));
        let order = order_by_header_links(blocks.collect());
        let chain = order.segments[0].blocks.clone();
        chain
            .iter()
            .map(|block| block.block_hash.as_hash().as_bytes()[0])
            .collect::<Vec<_>>()
    };

    let as_received = [
        (first, 0),
        (left, first),
        (right, first),
        (right_end, right),
        (left_end, left),
    ];
    assert_eq!(ends_of(&as_received), [first, right, right_end]);
    // The end of the right came before its parent: the node could go there only once it had both, after the left.
    let parent_last = [
        (first, 0),
        (right_end, right),
        (left, first),
        (left_end, left),
        (right, first),
    ];
    assert_eq!(ends_of(&parent_last), [first, left, left_end]);
}

#[test]
fn neutral_directory_without_xor_dat_gives_the_same_order() {
    let directory = BlockDirectory::open(&data_path("plain"), MAGIC).unwrap();
    assert!(directory.key().is_none());
    let plain_order = order_by_header_links(indexed_blocks_of(&directory));
    assert_eq!(
        segment_hashes(&plain_order),
        segment_hashes(&order_directory("obfuscated"))
    );
}

#[test]
fn neutral_undo_and_key_files_are_not_listed_as_block_files() {
    let directory = BlockDirectory::open(&data_path("obfuscated"), MAGIC).unwrap();
    assert_eq!(
        directory.file_numbers(),
        &[BlockFileNumber(0), BlockFileNumber(1)]
    );
}

#[test]
fn neutral_second_copy_of_a_block_is_reported_once_as_duplicate() {
    let directory = BlockDirectory::open(&data_path("obfuscated"), MAGIC).unwrap();
    let mut blocks = indexed_blocks_of(&directory);
    let mut copy = blocks[3];
    copy.location.file_number = BlockFileNumber(7);
    blocks.push(copy);
    let order = order_by_header_links(blocks);
    assert_eq!(order.duplicate_blocks, vec![copy]);
    assert_eq!(segment_hashes(&order), vec![chain_hashes()]);
}

#[test]
fn inverse_chain_read_backwards_follows_the_previous_hash_links() {
    let order = order_directory("obfuscated");
    let chain = &order.segments[0].blocks;
    let mut expected_hash = chain.last().unwrap().block_hash;
    for block in chain.iter().rev() {
        assert_eq!(block.block_hash, expected_hash);
        expected_hash = block.previous_block_hash;
    }
    assert_eq!(expected_hash, BlockHash::default());
}

#[test]
fn derived_order_does_not_depend_on_the_order_files_are_scanned() {
    let directory = BlockDirectory::open(&data_path("obfuscated"), MAGIC).unwrap();
    let blocks = indexed_blocks_of(&directory);
    let mut reversed = blocks.clone();
    reversed.reverse();
    assert_eq!(
        order_by_header_links(reversed),
        order_by_header_links(blocks)
    );
}

#[test]
fn derived_every_block_is_either_on_the_chain_stale_or_duplicate() {
    let order = order_directory("obfuscated");
    let total_in_files: usize = FILE_LAYOUT.iter().map(|file| file.len()).sum();
    let on_chain: usize = order
        .segments
        .iter()
        .map(|segment| segment.blocks.len())
        .sum();
    assert_eq!(on_chain, CHAIN_LENGTH);
    assert_eq!(
        on_chain + order.stale_blocks.len() + order.duplicate_blocks.len(),
        total_in_files
    );
}

#[test]
fn derived_pruned_gap_splits_the_chain_into_two_segments() {
    let directory = BlockDirectory::open(&data_path("obfuscated"), MAGIC).unwrap();
    let pruned_height = 4;
    let pruned_hash = chain_hashes()[pruned_height];
    let blocks: Vec<IndexedBlock> = indexed_blocks_of(&directory)
        .into_iter()
        .filter(|block| block.block_hash != pruned_hash)
        .collect();
    let order = order_by_header_links(blocks);
    let hashes = chain_hashes();
    assert_eq!(
        segment_hashes(&order),
        vec![
            hashes[..pruned_height].to_vec(),
            hashes[pruned_height + 1..].to_vec()
        ]
    );
}
