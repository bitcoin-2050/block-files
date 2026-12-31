// Copyright 2026 Mounir R'Quiba
// SPDX-License-Identifier: Apache-2.0

//! The last block of the chain, that no other one names: a header that changed there has nothing but its work to tell it.

#![allow(
    clippy::unwrap_used,
    clippy::indexing_slicing,
    reason = "test helpers on small files: a failure is the test failure, with its location"
)]

mod common;

use bitcoin2050_block_files::{FileEnd, NetworkMagic, NodeChain, NodeChainError, encode_record};
use bitcoin2050_primitives::Block;
use common::node_folder::{
    HARD_BITS, Node, SIZE_BEFORE_A_BLOCK_BYTES, chain_after, first_block, has_its_work, hashes,
    records, undo_records,
};

const PREVIOUS_HASH_OFFSET: usize = 4;
const MERKLE_ROOT_OFFSET: usize = 36;
const BITS_OFFSET: usize = 72;
const NONCE_OFFSET: usize = 76;
const HEADER_SIZE_BYTES: usize = 80;

fn from_hex(text: &str) -> Vec<u8> {
    let digits: Vec<u32> = text
        .chars()
        .map(|digit| digit.to_digit(16).unwrap())
        .collect();
    let bytes = digits.chunks(2).map(|pair| pair[0] << 4 | pair[1]);
    bytes.map(|byte| u8::try_from(byte).unwrap()).collect()
}

/// The first two blocks of the main network. One bit of the target of the second changes: its header has another hash, and the
/// target that it states then is above any that the network takes, or its hash above it.
#[test]
fn breaking_one_bit_of_the_target_of_the_last_block_is_said() {
    let blocks = [FIRST_BLOCK, SECOND_BLOCK].map(from_hex);
    let node = Node::new("mainnet-target");
    let first_record = encode_record(NetworkMagic::MAINNET, &blocks[0]).unwrap();
    let second_record = encode_record(NetworkMagic::MAINNET, &blocks[1]).unwrap();
    let whole = [&first_record[..], &second_record].concat();
    node.write("blk00000.dat", &whole);
    let chain = NodeChain::open(&node.0, NetworkMagic::MAINNET).unwrap();
    assert_eq!(
        chain.block_at(1).unwrap().block_hash.to_string(),
        "00000000839a8e6886ab5951d76f411475428afc90947ee320161bbf18eb6048"
    );

    let place = first_record.len();
    let said = format!(
        "blk00000.dat at byte {place}: the header of this block has changed since it was mined"
    );
    for bit in 0..32 {
        let mut damaged = whole.clone();
        damaged[place + SIZE_BEFORE_A_BLOCK_BYTES + BITS_OFFSET + bit / 8] ^= 1 << (bit % 8);
        node.write("blk00000.dat", &damaged);
        let error = NodeChain::open(&node.0, NetworkMagic::MAINNET).unwrap_err();
        assert_eq!(error.to_string(), said, "bit {bit}");
    }
}

/// Two blocks follow the block 6: the first one that came won. One bit changes in the name that it gives to the block 6, in its target
/// or in its nonce. It follows nothing any more, or claims less work, or as much, and the chain must not end with the one that lost
/// as if nothing had happened.
#[test]
fn breaking_one_bit_of_the_last_block_never_gives_the_chain_to_the_one_that_lost() {
    let chain = chain_after(&first_block(HARD_BITS), 7, 7, 0);
    let lost = chain_after(&chain[6], 1, 5, 0).split_off(1);
    let written = [&chain[..], &lost].concat();
    let node = Node::new("lost-takes-over");
    node.write_both(0, &written);
    assert_eq!(node.chain(), Ok(hashes(&chain)));

    let place = records(&chain[..7]).len();
    let said = format!(
        "blk00000.dat at byte {place}: the header of this block has changed since it was mined"
    );
    for byte in (PREVIOUS_HASH_OFFSET..MERKLE_ROOT_OFFSET).chain(BITS_OFFSET..HEADER_SIZE_BYTES) {
        for bit in 0..8 {
            let mut damaged = records(&written);
            damaged[place + SIZE_BEFORE_A_BLOCK_BYTES + byte] ^= 1 << bit;
            node.write("blk00000.dat", &damaged);
            let error = node.chain().unwrap_err();
            assert_eq!(error.to_string(), said, "byte {byte}, bit {bit}");
        }
    }
}

/// The branch that lost is two blocks long, and its last one has as much work as the end of the chain: which of the two won cannot
/// be told any more once its header has changed.
#[test]
fn breaking_the_end_of_a_longer_branch_as_high_as_the_chain_is_said_too() {
    let chain = chain_after(&first_block(HARD_BITS), 7, 7, 0);
    let mut lost = chain_after(&chain[5], 2, 5, 0).split_off(1);
    while has_its_work(&lost[1]) {
        lost[1].header.nonce += 1;
    }
    let written = [&chain[..], &lost].concat();
    let node = Node::new("longer-branch");
    node.write("blk00000.dat", &records(&written));
    node.write("rev00000.dat", &undo_records(&chain));

    let place = records(&written[..written.len() - 1]).len();
    let said = format!(
        "blk00000.dat at byte {place}: the header of this block has changed since it was mined"
    );
    assert_eq!(node.chain().unwrap_err().to_string(), said);
}

/// Two bytes of a header changed in the middle of the chain: no single one put back gives the hash that the next block names, and
/// the undo file, which knows no such block, says that nothing followed it. Its work alone says that it is no end.
#[test]
fn breaking_a_block_without_its_work_is_not_followed_by_an_older_writing() {
    let chain = chain_after(&first_block(HARD_BITS), 7, 7, 0);
    let mut changed = chain.clone();
    changed[4].header.nonce ^= 0x0101;
    while has_its_work(&changed[4]) {
        changed[4].header.nonce ^= 0x0202;
    }
    let node = Node::new("two-bytes");
    node.write("blk00000.dat", &records(&changed));
    node.write("rev00000.dat", &undo_records(&chain));

    let scan = node.scans().remove(0).scan;

    assert!(
        !matches!(scan.end, FileEnd::Leftover { .. }),
        "{:?}",
        scan.end
    );
    assert_eq!(scan.blocks.len(), chain.len());
    let stopped_there = NodeChainError::NotWhole {
        piece_count: 2,
        last_height: Some(4),
    };
    assert_eq!(node.chain(), Err(stopped_there));
}

/// A block that lost lower down never was the end of the chain. Its header has changed: nothing of the chain is missing.
#[test]
fn neutral_a_changed_block_that_lost_lower_down_is_no_refusal() {
    let chain = chain_after(&first_block(HARD_BITS), 7, 7, 0);
    let mut lost = chain_after(&chain[5], 1, 5, 0).split_off(1);
    while has_its_work(&lost[0]) {
        lost[0].header.nonce += 1;
    }
    let node = Node::new("lost-lower");
    node.write_both(0, &[&chain[..], &lost].concat());

    let opened = node.open().unwrap();

    assert_eq!(node.chain(), Ok(hashes(&chain)));
    assert_eq!(opened.stale_blocks()[0].block_hash, lost[0].block_hash());
}

/// Of the header, only the work of the new hash can hide a change: whatever bit of the nonce it is, a block is accepted or refused as
/// the number that its hash makes tells.
#[test]
fn derived_the_last_block_is_accepted_for_its_work_alone() {
    let chain = chain_after(&first_block(HARD_BITS), 3, 7, 0);
    let whole = records(&chain);
    let start = records(&chain[..3]).len() + SIZE_BEFORE_A_BLOCK_BYTES;
    let node = Node::new("work-alone");
    node.write("rev00000.dat", &undo_records(&chain));
    let mut accepted = 0;
    // Another nonce of the same block with its work, then the numbers around it.
    let mut other = chain[3].clone();
    other.header.nonce += 1;
    while !has_its_work(&other) {
        other.header.nonce += 1;
    }
    for nonce in other.header.nonce - 2..=other.header.nonce + 2 {
        let mut changed = whole.clone();
        changed[start + NONCE_OFFSET..start + HEADER_SIZE_BYTES]
            .copy_from_slice(&nonce.to_le_bytes());
        node.write("blk00000.dat", &changed);
        let block = Block::decode_exact(&changed[start..]).unwrap();
        assert_eq!(node.chain().is_ok(), has_its_work(&block), "{nonce}");
        accepted += usize::from(node.chain().is_ok());
    }
    assert!((1..5).contains(&accepted));
}

/// As every node of the network has them.
const FIRST_BLOCK: &str = "\
    0100000000000000000000000000000000000000000000000000000000000000000000003ba3edfd7a7b12b27ac72c3e67768f617fc81b\
    c3888a51323a9fb8aa4b1e5e4a29ab5f49ffff001d1dac2b7c010100000001000000000000000000000000000000000000000000000000\
    0000000000000000ffffffff4d04ffff001d0104455468652054696d65732030332f4a616e2f32303039204368616e63656c6c6f72206f\
    6e206272696e6b206f66207365636f6e64206261696c6f757420666f722062616e6b73ffffffff0100f2052a01000000434104678afdb0\
    fe5548271967f1a67130b7105cd6a828e03909a67962e0ea1f61deb649f6bc3f4cef38c4f35504e51ec112de5c384df7ba0b8d578a4c70\
    2b6bf11d5fac00000000";
const SECOND_BLOCK: &str = "\
    010000006fe28c0ab6f1b372c1a6a246ae63f74f931e8365e15a089c68d6190000000000982051fd1e4ba744bbbe680e1fee14677ba1a3\
    c3540bf7b1cdb606e857233e0e61bc6649ffff001d01e36299010100000001000000000000000000000000000000000000000000000000\
    0000000000000000ffffffff0704ffff001d0104ffffffff0100f2052a0100000043410496b538e853519c726a2c91e61ec11600ae1390\
    813a627c66fb8be7947be63c52da7589379515d4e0a604f8141781e62294721166bf621e73a82cbf2342c858eeac00000000";
