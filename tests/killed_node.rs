// Copyright 2026 Mounir R'Quiba
// SPDX-License-Identifier: Apache-2.0

//! The files of a node that was killed on a test network, then started again: it forgot its last blocks, and made
//! others over them. Its chain is the new one. A block that is really missing looks alike, and is still said.

#![allow(
    clippy::unwrap_used,
    clippy::indexing_slicing,
    reason = "test helpers on small files: a failure is the test failure, with its location"
)]

mod common;

use std::fs;

use bitcoin2050_block_files::{BlockFileNumber, FileEnd, NodeChainError};
use bitcoin2050_primitives::{Block, BlockHash, BlockHeader};
use common::node_folder::{
    EASY_BITS, Node, SIZE_BEFORE_A_BLOCK_BYTES, chain_after, has_its_work, hashes, mined, records,
    undo_records,
};

/// On this network, one hash out of two is low enough.
fn first_block() -> Block {
    common::node_folder::first_block(EASY_BITS)
}

/// How the only file ends.
fn end_of(node: &Node) -> FileEnd {
    node.scans().remove(0).scan.end
}

/// Whether the files are refused for their damage: with its place, or because blocks are missing.
fn is_said(found: &Result<Vec<BlockHash>, NodeChainError>) -> bool {
    matches!(
        found,
        Err(NodeChainError::Damaged(_) | NodeChainError::NotWhole { .. })
    )
}

/// Other blocks follow nothing after this one.
fn stopped_after(height: u32) -> NodeChainError {
    NodeChainError::NotWhole {
        piece_count: 2,
        last_height: Some(height),
    }
}

/// However many blocks came back, of the same size or not, the chain is that of the node.
#[test]
fn passing_the_chain_of_a_killed_node_is_the_new_one() {
    let old = chain_after(&first_block(), 30, 7, 0);
    for padding in [0, 1, 40, 77] {
        let new = chain_after(&first_block(), 20, 9, padding);
        for count in 1..new.len() {
            let node = Node::new("new-chain");
            node.write_over(0, &old, &new[..=count]);
            assert_eq!(
                node.chain(),
                Ok(hashes(&new[..=count])),
                "{count} {padding}"
            );
            let offset_bytes = records(&new[..=count]).len() as u64;
            if offset_bytes < records(&old).len() as u64 {
                assert_eq!(
                    end_of(&node),
                    FileEnd::Leftover { offset_bytes },
                    "{count} {padding}"
                );
                assert_eq!(node.leftovers(), [(BlockFileNumber(0), offset_bytes)]);
            }
        }
    }
}

/// The node remembered a part of its chain, and lost a branch before it was killed.
#[test]
fn inverse_what_the_node_remembers_stays() {
    let old = chain_after(&first_block(), 30, 7, 0);
    let lost = chain_after(&old[9], 1, 5, 3).remove(1);
    let new = chain_after(&old[10], 6, 9, 11);
    let kept = [&old[..=10], &[lost]].concat();
    let node = Node::new("remembered");
    node.write_over(
        0,
        &[&kept, &old[11..]].concat(),
        &[&kept, &new[1..]].concat(),
    );
    assert_eq!(node.chain(), Ok(hashes(&[&old[..=10], &new[1..]].concat())));
}

/// A block of a healthy chain is damaged from its first byte: those after it are not of an older writing, since the
/// node had written the coins that this one spent.
#[test]
fn breaking_a_block_lost_in_the_middle_is_still_said() {
    let chain = chain_after(&first_block(), 30, 7, 0);
    let node = Node::new("lost-block");
    let whole = records(&chain);
    let (start, end) = (records(&chain[..12]).len(), records(&chain[..13]).len());

    let mut overwritten = whole.clone();
    overwritten[start..end].fill(0xab);
    node.write("rev00000.dat", &undo_records(&chain));
    node.write("blk00000.dat", &overwritten);
    let error = node.chain().unwrap_err();
    assert!(matches!(error, NodeChainError::Damaged(_)), "{error}");

    let mut taken_out = whole.clone();
    taken_out.drain(start..end);
    node.write("blk00000.dat", &taken_out);
    assert_eq!(node.chain(), Err(stopped_after(11)));

    // Beside a block that lost, which was written just before it.
    let lost = chain_after(&chain[10], 1, 5, 3).remove(1);
    let around = [&chain[..12], &[lost], &chain[13..]].concat();
    node.write("blk00000.dat", &records(&around));
    assert_eq!(node.chain(), Err(stopped_after(11)));
}

/// The header of the last block before the others has changed: its transactions are no longer those that it holds.
#[test]
fn breaking_a_changed_block_is_not_the_end_of_the_chain() {
    let chain = chain_after(&first_block(), 30, 7, 0);
    let node = Node::new("changed-block");
    let mut changed = chain.clone();
    changed[12].header.merkle_root = chain[13].header.merkle_root;
    changed[12] = mined(changed[12].clone());
    node.write("blk00000.dat", &records(&changed));
    node.write("rev00000.dat", &undo_records(&chain));
    assert_eq!(node.chain(), Err(stopped_after(12)));
}

/// One bit of a header changes, and nothing says so: on this network any hash will do. The chain would stop there, and the
/// other blocks pass for those of a node that was killed.
#[test]
fn breaking_one_bit_of_a_header_never_makes_the_chain_shorter() {
    /// The version, then the time, the target and the nonce: the two hashes stand between.
    const FIELDS: [std::ops::Range<usize>; 2] = [0..4, 68..80];
    let chain = chain_after(&first_block(), 12, 7, 0);
    let whole = records(&chain);
    let node = Node::new("one-bit");
    node.write("rev00000.dat", &undo_records(&chain));
    for height in [0, 1, 6, 11, 12] {
        let record_offset_bytes = records(&chain[..height]).len();
        for byte in FIELDS.into_iter().flatten() {
            for bit in 0..8 {
                let mut damaged = whole.clone();
                damaged[record_offset_bytes + SIZE_BEFORE_A_BLOCK_BYTES + byte] ^= 1 << bit;
                node.write("blk00000.dat", &damaged);
                let found = node.chain();
                // The last block is named by no other: only the work of its new hash can hide the change.
                let hides_the_change = height == 12 && {
                    let start = record_offset_bytes + SIZE_BEFORE_A_BLOCK_BYTES;
                    has_its_work(&Block::decode_exact(&damaged[start..]).unwrap())
                };
                assert_eq!(is_said(&found), !hides_the_change, "{height} {byte} {bit}");
            }
        }
    }
}

/// One bit changes in the name of the block before, or in the sum of the transactions. A block that lost stands just before, and the
/// chain would end with it: the coins of the two are the same, nothing, and do not tell them apart.
#[test]
fn breaking_one_bit_of_the_two_hashes_is_said_beside_a_block_that_lost() {
    const PREVIOUS_HASH: std::ops::Range<usize> = 4..36;
    const MERKLE_ROOT: std::ops::Range<usize> = 36..68;
    let chain = chain_after(&first_block(), 12, 7, 0);
    let lost = chain_after(&chain[5], 1, 5, 3).remove(1);
    let written = [&chain[..6], &[lost], &chain[6..]].concat();
    let whole = records(&written);
    let node = Node::new("name-before");
    node.write("rev00000.dat", &undo_records(&written));
    node.write("blk00000.dat", &whole);
    assert_eq!(node.chain(), Ok(hashes(&chain)));

    let place = records(&written[..7]).len();
    let said = format!(
        "blk00000.dat at byte {place}: the header of this block has changed since it was mined"
    );
    for byte in PREVIOUS_HASH.chain(MERKLE_ROOT) {
        for bit in 0..8 {
            let mut damaged = whole.clone();
            damaged[place + SIZE_BEFORE_A_BLOCK_BYTES + byte] ^= 1 << bit;
            node.write("blk00000.dat", &damaged);
            let error = node.chain().unwrap_err();
            if PREVIOUS_HASH.contains(&byte) {
                assert_eq!(error.to_string(), said, "{byte} {bit}");
            }
        }
    }
}

/// The first block of the branch that won is damaged where its record starts, by one bit, one byte less or one byte more.
/// Nothing after it is found any more, and the chain would end with the block that lost, just before: both had spent the
/// same, and the undo file holds twice the same record.
#[test]
fn breaking_a_damaged_record_is_said_beside_a_block_that_lost() {
    /// The four bytes of the network, the size, and the header of the block.
    const START_SIZE_BYTES: usize = SIZE_BEFORE_A_BLOCK_BYTES + 80;
    let chain = chain_after(&first_block(), 12, 7, 0);
    let lost = chain_after(&chain[5], 1, 5, 3).remove(1);
    let written = [&chain[..6], &[lost], &chain[6..]].concat();
    let whole = records(&written);
    let node = Node::new("record-beside-a-loser");
    node.write("rev00000.dat", &undo_records(&written));
    let start = records(&written[..7]).len();
    for place in start..start + START_SIZE_BYTES {
        let mut damaged_files = Vec::new();
        for bit in 0..8 {
            let mut one_bit = whole.clone();
            one_bit[place] ^= 1 << bit;
            damaged_files.push((format!("bit {bit}"), one_bit));
        }
        let mut one_byte_less = whole.clone();
        one_byte_less.remove(place);
        damaged_files.push(("one byte less".to_owned(), one_byte_less));
        let mut one_byte_more = whole.clone();
        one_byte_more.insert(place, 0x5a);
        damaged_files.push(("one byte more".to_owned(), one_byte_more));
        for (damage, bytes) in damaged_files {
            node.write("blk00000.dat", &bytes);
            let found = node.chain();
            assert!(is_said(&found), "{damage}, {} bytes in", place - start);
        }
    }
}

/// The size of a block has changed, and its record takes every block after it, to the very end of the file: nothing is
/// found wrong there, with or without a block that lost just before.
#[test]
fn breaking_a_size_that_takes_the_blocks_after_it_is_said() {
    let chain = chain_after(&first_block(), 12, 7, 0);
    let lost = chain_after(&chain[5], 1, 5, 3).remove(1);
    let beside_a_loser = [&chain[..6], &[lost], &chain[6..]].concat();
    let node = Node::new("size-that-hides");
    for (written, damaged_block) in [(&chain, 6), (&beside_a_loser, 7)] {
        let mut bytes = records(written);
        let place = records(&written[..damaged_block]).len();
        let hiding_size = u32::try_from(bytes.len() - place - SIZE_BEFORE_A_BLOCK_BYTES).unwrap();
        bytes[place + 4..place + 8].copy_from_slice(&hiding_size.to_le_bytes());
        node.write("rev00000.dat", &undo_records(written));
        node.write("blk00000.dat", &bytes);
        let said = format!(
            "blk00000.dat at byte {place}: the record announces a block of {hiding_size} bytes, and does not hold one"
        );
        assert_eq!(node.chain().unwrap_err().to_string(), said);
    }
}

/// A block that lost is of no use to anybody: damaged, it leaves the chain whole, and nothing of it is missing.
#[test]
fn neutral_one_bit_of_a_block_that_lost_changes_nothing() {
    let chain = chain_after(&first_block(), 12, 7, 0);
    let lost = chain_after(&chain[5], 1, 5, 3).remove(1);
    let written = [&chain[..6], &[lost], &chain[6..]].concat();
    let node = Node::new("lost-and-damaged");
    node.write("rev00000.dat", &undo_records(&written));
    let place = records(&written[..6]).len() + SIZE_BEFORE_A_BLOCK_BYTES;
    for byte in [4, 10, 35] {
        let mut damaged = records(&written);
        damaged[place + byte] ^= 1;
        node.write("blk00000.dat", &damaged);
        let scans = node.scans();
        let end = FileEnd::PreallocatedTail {
            offset_bytes: records(&written).len() as u64,
        };
        assert_eq!(scans[0].scan.end, end, "{byte}");
        assert_eq!(scans[0].scan.blocks.len(), written.len(), "{byte}");
    }
}

/// The error says where, so that the block can be asked for again.
#[test]
fn derived_a_changed_header_is_said_with_its_place() {
    let chain = chain_after(&first_block(), 12, 7, 0);
    let node = Node::new("changed-header");
    node.write("rev00000.dat", &undo_records(&chain));
    // In the middle, one that any other block would pass for; at the end, one whose hash is too high.
    for (height, has_work) in [(6, true), (12, false)] {
        let mut changed = chain.clone();
        let header = &mut changed[height].header;
        let mined_nonce = header.nonce;
        header.nonce = (1..=0xff)
            .map(|change| mined_nonce ^ change)
            .find(|nonce| {
                let tried = BlockHeader {
                    nonce: *nonce,
                    ..*header
                };
                (tried.block_hash().as_hash().as_bytes()[31] < 0x7f) == has_work
            })
            .unwrap();
        node.write("blk00000.dat", &records(&changed));
        let place = records(&chain[..height]).len();
        let expected = format!(
            "blk00000.dat at byte {place}: the header of this block has changed since it was mined"
        );
        assert_eq!(node.chain().unwrap_err().to_string(), expected);
    }
}

/// Without the undo file, or when it ends before the last block, nothing says which of the two it is.
#[test]
fn neutral_without_a_proof_the_files_are_refused_as_before() {
    let old = chain_after(&first_block(), 30, 7, 0);
    let new = chain_after(&first_block(), 5, 9, 0);
    let node = Node::new("no-proof");
    node.write_over(0, &old, &new);
    assert_eq!(node.chain(), Ok(hashes(&new)));

    node.write("rev00000.dat", &undo_records(&new[..5]));
    assert_eq!(node.chain(), Err(stopped_after(5)));
    fs::remove_file(node.0.join("rev00000.dat")).unwrap();
    assert_eq!(node.chain(), Err(stopped_after(5)));
}
