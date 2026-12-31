// Copyright 2026 Mounir R'Quiba
// SPDX-License-Identifier: Apache-2.0

//! A chain in several files, its blocks in the order they came: a node asks for a thousand of them at once, and a late one opens
//! a file where nobody looks for it. Whatever is missing or damaged there is said, and what a killed node left is not taken for it.

#![allow(
    clippy::unwrap_used,
    clippy::indexing_slicing,
    reason = "test helpers on small files: a failure is the test failure, with its location"
)]

mod common;

use std::fs;

use bitcoin2050_block_files::{BlockFileNumber, FileEnd, NodeChainError};
use bitcoin2050_primitives::Block;
use common::node_folder::{
    HARD_BITS, Node, SIZE_BEFORE_A_BLOCK_BYTES, chain_after, first_block, hashes, pick, records,
    undo_records,
};

const PREVIOUS_HASH_OFFSET: usize = 4;
const TIME_OFFSET: usize = 68;

/// A chain of which each block, up to `last`, states its height.
fn chain_up_to(last: usize) -> Vec<Block> {
    chain_after(&first_block(HARD_BITS), last, 7, 0)
}

/// Blocks of the files follow nothing: the chain stops at this height.
fn stopped_after(height: u32) -> NodeChainError {
    NodeChainError::NotWhole {
        piece_count: 2,
        last_height: Some(height),
    }
}

/// The folder of a node that has all these files, then the same one without the file `absent`.
fn without_a_file(name: &str, files: &[&[usize]], absent: usize) -> Node {
    let chain = chain_up_to(files.iter().map(|heights| heights.len()).sum::<usize>() - 1);
    let node = Node::new(name);
    for (number, heights) in files.iter().enumerate() {
        node.write_both(number, &pick(&chain, heights));
    }
    assert_eq!(node.chain(), Ok(hashes(&chain)), "every file is there");
    node.remove_both(absent);
    node
}

/// The block 4 came late, and is in the third file. The second one is missing, with the blocks 7 and 8.
#[test]
fn breaking_a_missing_file_is_said_when_the_last_one_starts_with_a_late_block() {
    let files: [&[usize]; 3] = [&[0, 1, 2, 3, 5, 6], &[7, 8], &[4, 9, 10, 11]];
    let node = without_a_file("missing-late", &files, 1);
    assert_eq!(node.chain(), Err(stopped_after(6)));
}

/// The chain that is left ends in the last file, and its undo file says truly that nothing follows it there: what followed is in
/// the file that is missing.
#[test]
fn breaking_a_missing_file_is_said_when_the_chain_that_is_left_ends_in_the_last_one() {
    let files: [&[usize]; 3] = [&[0, 1, 2, 3, 5], &[7, 8], &[4, 6, 9, 10, 11]];
    let node = without_a_file("missing-middle", &files, 1);
    assert_eq!(node.chain(), Err(stopped_after(6)));
}

/// A copy without its last file, where the blocks 8 and 9 were.
#[test]
fn breaking_a_missing_last_file_is_said_when_later_blocks_came_before_it() {
    let files: [&[usize]; 3] = [&[0, 1, 2, 3, 5, 6], &[4, 7, 10, 11], &[8, 9, 12]];
    let node = without_a_file("missing-last", &files, 2);
    assert_eq!(node.chain(), Err(stopped_after(7)));
}

/// The same missing file, with the blocks in their order.
#[test]
fn neutral_a_missing_file_is_said_when_the_blocks_are_in_order() {
    let files: [&[usize]; 3] = [&[0, 1, 2, 3, 4, 5, 6], &[7, 8], &[9, 10, 11]];
    let node = without_a_file("missing-in-order", &files, 1);
    assert_eq!(node.chain(), Err(stopped_after(6)));
}

/// No damage, and no file missing: the block 7 has not come yet, and the node has not checked those above it.
#[test]
fn breaking_a_node_that_still_downloads_is_not_one_that_was_killed() {
    let chain = chain_up_to(9);
    let layouts: [&[&[usize]]; 3] = [
        &[&[0, 1, 2, 3, 5, 6], &[4, 8, 9]],
        &[&[0, 1, 2, 3, 5], &[4, 6, 8, 9]],
        &[&[0, 1, 2, 3, 4, 5, 6, 8, 9]],
    ];
    for (number, layout) in layouts.into_iter().enumerate() {
        let node = Node::new(&format!("downloads-{number}"));
        for (file_number, heights) in layout.iter().enumerate() {
            let blocks = pick(&chain, heights);
            let checked: Vec<usize> = heights
                .iter()
                .copied()
                .filter(|height| *height < 7)
                .collect();
            node.write(&format!("blk{file_number:05}.dat"), &records(&blocks));
            let coins = undo_records(&pick(&chain, &checked));
            node.write(&format!("rev{file_number:05}.dat"), &coins);
        }
        assert_eq!(node.chain(), Err(stopped_after(6)), "{layout:?}");
    }
}

/// What stands after the last block is damaged, and an older writing never looks so: a size that no block has, a block cut short, or
/// a file where a block waits for the one before it. The undo file says that nothing followed, and it is said all the same.
#[test]
fn breaking_a_damage_that_no_older_writing_leaves_is_said() {
    let chain = chain_up_to(9);
    let node = Node::new("other-damage");
    let checked = pick(&chain, &[0, 1, 2, 3, 4, 5, 6]);
    node.write("rev00000.dat", &undo_records(&checked));
    let mut impossible_size = records(&chain[..8]);
    let last_record = records(&checked).len();
    impossible_size[last_record + 7] = 0xff;
    let mut waiting = records(&pick(&chain, &[0, 1, 2, 3, 4, 5, 8, 6, 7]));
    let damaged_record = waiting.len() - (records(&chain[..8]).len() - last_record);
    waiting[damaged_record] ^= 0xff;
    for (name, bytes, place) in [
        ("size", impossible_size, last_record),
        ("waiting", waiting, damaged_record),
    ] {
        node.write("blk00000.dat", &bytes);
        let error = node.chain().unwrap_err();
        assert!(
            matches!(error, NodeChainError::Damaged(_)),
            "{name}: {error}"
        );
        let said = format!("blk00000.dat at byte {place}: ");
        assert!(error.to_string().starts_with(&said), "{name}: {error}");
    }

    let path = node.0.join("blk00000.dat");
    let bytes = fs::read(&path).unwrap();
    fs::write(&path, &bytes[..last_record + 100]).unwrap();
    let error = node.chain().unwrap_err();
    assert!(matches!(error, NodeChainError::Damaged(_)), "cut: {error}");
}

/// A node that makes its blocks itself was killed after the block 9, and made another one over the blocks 7 and 8. They have the
/// same size: the block 8 of before stands right after the new one, where the block that follows it will go.
#[test]
fn passing_what_a_killed_node_left_in_its_last_file_is_told_from_missing_blocks() {
    let old = chain_up_to(9);
    let new = chain_after(&old[6], 1, 9, 0);
    let written_before = pick(&old, &[4, 6]);
    let node = Node::new("killed-in-the-last-file");
    node.write_both(0, &pick(&old, &[0, 1, 2, 3, 5]));
    let old_file = [&written_before[..], &old[7..]].concat();
    let new_file = [&written_before[..], &new[1..]].concat();
    node.write_over(1, &old_file, &new_file);

    assert_eq!(node.chain(), Ok(hashes(&[&old[..7], &new[1..]].concat())));
    let offset_bytes = records(&new_file).len() as u64;
    assert_eq!(node.leftovers(), [(BlockFileNumber(1), offset_bytes)]);
}

/// Killed twice: what stands after the new blocks is the end of one chain that the node forgot, then the end of an older one, higher.
/// Neither has its parent, and no height is left out between them.
#[test]
fn passing_the_ends_of_two_older_chains_are_told_one_after_the_other() {
    let oldest = chain_up_to(11);
    let older = chain_after(&oldest[6], 3, 8, 0);
    let new = chain_after(&oldest[6], 1, 9, 0);
    let node = Node::new("killed-twice");
    let before_the_last_kill = [&oldest[..7], &older[1..], &oldest[10..]].concat();
    let now = [&oldest[..7], &new[1..]].concat();
    node.write_over(0, &before_the_last_kill, &now);

    assert_eq!(node.chain(), Ok(hashes(&now)));
    let offset_bytes = records(&now).len() as u64;
    assert_eq!(node.leftovers(), [(BlockFileNumber(0), offset_bytes)]);
}

/// One bit of the name that the last block gives to the one before it. A late block stands before it in its file.
#[test]
fn breaking_one_bit_of_the_last_block_is_said_when_a_late_block_stands_before_it() {
    let chain = chain_up_to(7);
    let node = Node::new("last-block-named");
    node.write_both(0, &pick(&chain, &[0, 1, 2, 3, 5, 6]));
    let last_file = pick(&chain, &[4, 7]);
    node.write_both(1, &last_file);
    assert_eq!(node.chain(), Ok(hashes(&chain)));

    let record = records(&last_file[..1]).len();
    let said = format!(
        "blk00001.dat at byte {record}: the header of this block has changed since it was mined"
    );
    for bit in 0..256 {
        let mut damaged = records(&last_file);
        let name = record + SIZE_BEFORE_A_BLOCK_BYTES + PREVIOUS_HASH_OFFSET;
        damaged[name + bit / 8] ^= 1 << (bit % 8);
        node.write("blk00001.dat", &damaged);
        assert_eq!(node.chain().unwrap_err().to_string(), said, "bit {bit}");
    }
}

/// The record of the last block is damaged from its first byte. The undo file of its own file holds its coins, but it follows a block
/// of another file, and nothing in it follows the late block that stands before.
#[test]
fn breaking_a_damaged_last_block_is_said_when_a_late_block_stands_before_it() {
    let chain = chain_up_to(7);
    let node = Node::new("last-block-damaged");
    node.write_both(0, &pick(&chain, &[0, 1, 2, 3, 5, 6]));
    let last_file = pick(&chain, &[4, 7]);
    node.write_both(1, &last_file);
    let mut damaged = records(&last_file);
    let record = records(&last_file[..1]).len();
    damaged[record] ^= 1;
    node.write("blk00001.dat", &damaged);

    let error = node.chain().unwrap_err().to_string();
    let place = format!("blk00001.dat at byte {record}: ");
    assert!(error.starts_with(&place), "{error}");
}

/// The header of the block 6 changes, and the block 7 that names it is in the next file: the place of the damage is said, not a
/// missing block.
#[test]
fn derived_a_changed_header_is_said_when_the_block_after_it_is_in_another_file() {
    let chain = chain_up_to(9);
    let node = Node::new("changed-across");
    let first_file = pick(&chain, &[0, 1, 2, 3, 5, 6]);
    node.write_both(0, &first_file);
    node.write_both(1, &pick(&chain, &[4, 7, 8, 9]));
    assert_eq!(node.chain(), Ok(hashes(&chain)));

    let record = records(&first_file[..5]).len();
    let mut damaged = records(&first_file);
    damaged[record + SIZE_BEFORE_A_BLOCK_BYTES + TIME_OFFSET] ^= 1;
    node.write("blk00000.dat", &damaged);

    let said = format!(
        "blk00000.dat at byte {record}: the header of this block has changed since it was mined"
    );
    assert_eq!(node.chain().unwrap_err().to_string(), said);
}

/// The size of the block 4 changes by one bit, and its record takes the two last blocks. The block 5, which follows it, is in the
/// file before.
#[test]
fn breaking_a_size_that_hides_the_last_blocks_is_said_when_its_child_is_in_another_file() {
    let chain = chain_up_to(7);
    let node = Node::new("hiding-size");
    node.write_both(0, &pick(&chain, &[0, 1, 2, 3, 5]));
    let last_file = pick(&chain, &[4, 6, 7]);
    node.write_both(1, &last_file);
    assert_eq!(node.chain(), Ok(hashes(&chain)));

    let mut damaged = records(&last_file);
    let size = u32::from_le_bytes(damaged[4..8].try_into().unwrap());
    // Past the last block, in the room that the node keeps.
    let hiding_size = size ^ 1_024;
    damaged[4..8].copy_from_slice(&hiding_size.to_le_bytes());
    node.write("blk00001.dat", &damaged);

    let said = format!(
        "blk00001.dat at byte 0: the record announces a block of {hiding_size} bytes, and does not hold one"
    );
    assert_eq!(node.chain().unwrap_err().to_string(), said);
}

/// The block 5 has not come yet, and the size of the block 6, which waits for it, takes the block 7. The place of the damage is said
/// before the hole that the download leaves.
#[test]
fn breaking_a_size_that_hides_a_block_is_said_while_the_node_downloads() {
    let chain = chain_up_to(7);
    let node = Node::new("hiding-size-downloads");
    let blocks = pick(&chain, &[0, 1, 2, 3, 4, 6, 7]);
    let mut damaged = records(&blocks);
    let record = records(&blocks[..5]).len();
    let hiding_size = u32::try_from(damaged.len() - record - SIZE_BEFORE_A_BLOCK_BYTES).unwrap();
    damaged[record + 4..record + 8].copy_from_slice(&hiding_size.to_le_bytes());
    node.write("blk00000.dat", &damaged);
    node.write("rev00000.dat", &undo_records(&blocks[..5]));

    let said = format!(
        "blk00000.dat at byte {record}: the record announces a block of {hiding_size} bytes, and does not hold one"
    );
    assert_eq!(node.chain().unwrap_err().to_string(), said);
}

/// One bit of the name that the block 6 gives to the block 5. A branch that lost goes higher than the block 5, and is the chain that is
/// left: the block 7, which names what the block 6 was, says that this one was on the chain.
#[test]
fn derived_a_changed_name_is_said_when_a_branch_that_lost_goes_higher() {
    let chain = chain_up_to(9);
    let lost = chain_after(&chain[4], 3, 5, 0).split_off(1);
    let written = [&chain[..5], &lost, &chain[5..]].concat();
    let node = Node::new("changed-name-and-branch");
    node.write_both(0, &written);
    assert_eq!(node.chain(), Ok(hashes(&chain)));

    let record = records(&written[..9]).len();
    let mut damaged = records(&written);
    damaged[record + SIZE_BEFORE_A_BLOCK_BYTES + PREVIOUS_HASH_OFFSET + 20] ^= 1;
    node.write("blk00000.dat", &damaged);

    let said = format!(
        "blk00000.dat at byte {record}: the header of this block has changed since it was mined"
    );
    assert_eq!(node.chain().unwrap_err().to_string(), said);
}

/// The power went out: the system had made room for the last block, and not written it. The node has forgotten it too, since it
/// writes its files down before it remembers them.
#[test]
fn neutral_a_last_block_of_zeros_was_forgotten_by_the_node_too() {
    let chain = chain_up_to(7);
    let node = Node::new("zeros");
    let last_file = pick(&chain, &[4, 7]);
    node.write_both(0, &pick(&chain, &[0, 1, 2, 3, 5, 6]));
    node.write_both(1, &last_file);
    let kept = records(&last_file[..1]);
    let mut lost = records(&last_file);
    lost.truncate(kept.len());
    node.write("blk00001.dat", &lost);

    assert_eq!(node.chain(), Ok(hashes(&chain[..7])));
    let offset_bytes = kept.len() as u64;
    let end = node.scans().remove(1).scan.end;
    assert_eq!(end, FileEnd::PreallocatedTail { offset_bytes });
}

/// A node that prunes deletes a file once all its blocks are old enough, and may keep the one before for a late block. This one
/// held nothing but blocks that lost: the chain is whole without it, and is given.
#[test]
fn neutral_a_gap_in_the_files_of_a_node_that_prunes_is_no_refusal() {
    let chain = chain_up_to(8);
    let lost = chain_after(&chain[4], 2, 5, 0).split_off(1);
    let node = Node::new("pruned-gap");
    node.write_both(0, &pick(&chain, &[0, 1, 2, 3, 4, 5]));
    node.write_both(1, &lost);
    node.write_both(2, &pick(&chain, &[6, 7]));
    node.write_both(4, &pick(&chain, &[8]));
    let missing_numbers = || -> Vec<u32> {
        let opened = node.open().unwrap();
        opened.missing_file_numbers().map(|file| file.0).collect()
    };
    assert_eq!(missing_numbers(), [3]);

    node.remove_both(1);

    assert_eq!(node.chain(), Ok(hashes(&chain)));
    assert_eq!(missing_numbers(), [1, 3]);
}

/// The first files are the first to go: the refusal says that the node deletes its old blocks, with a gap farther on or not.
#[test]
fn neutral_the_first_files_missing_are_those_of_a_node_that_prunes() {
    let chain = chain_up_to(9);
    let node = Node::new("pruned-start");
    for number in 0..5 {
        node.write_both(number, &chain[2 * number..2 * number + 2]);
    }
    for gone in [0, 1, 3] {
        node.remove_both(gone);
        assert_eq!(
            node.chain().unwrap_err().to_string(),
            "the first block of the network is not in the files: the node deletes its old blocks, or blk00000.dat is missing"
        );
    }
}

/// Every number is there: nothing is missing before the last one, and what comes after it is unknown.
#[test]
fn inverse_no_number_is_missing_from_a_whole_folder() {
    let chain = chain_up_to(3);
    let node = Node::new("every-number");
    node.write_both(0, &chain[..2]);
    node.write_both(1, &chain[2..]);
    assert_eq!(node.open().unwrap().missing_file_numbers().count(), 0);

    // A name that no node writes before thousands of years: the numbers are counted as they are asked for.
    fs::write(node.0.join("blk4294967295.dat"), []).unwrap();
    let opened = node.open().unwrap();
    assert_eq!(
        opened.missing_file_numbers().next(),
        Some(BlockFileNumber(2))
    );
}
