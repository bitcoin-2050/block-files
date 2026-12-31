// Copyright 2026 Mounir R'Quiba
// SPDX-License-Identifier: Apache-2.0

//! The two sides of each line of `benches/comparison.rs` give the same result.

#[path = "../benches/support/operations.rs"]
mod operations;
#[path = "../benches/support/written_blocks.rs"]
mod written_blocks;

use bitcoin2050_primitives::{Block, TransactionEncoding};
use written_blocks::WrittenBlocks;

const BLOCK_COUNT: usize = 60;

#[test]
fn derived_measured_lists_are_the_same() {
    let written = WrittenBlocks::new("list", BLOCK_COUNT, 1);

    let ours = operations::list_with_ours(written.path());

    assert_eq!(ours.len(), BLOCK_COUNT);
    assert_eq!(ours, operations::list_with_block_parser(written.path()));
}

/// The crate waits for a node to end the last block of a file written a moment ago when its transactions are not those of
/// its header. Of the files that the comparison writes, it must wait for none: it would measure the wait.
#[test]
fn neutral_no_measured_block_looks_half_written() {
    let written = WrittenBlocks::new("whole", BLOCK_COUNT, 3);

    operations::decode_with_ours(written.path(), |block: &Block| {
        assert_eq!(block.compute_merkle_root().root(), block.header.merkle_root);
    });
}

#[test]
fn derived_measured_decodings_are_the_same() {
    let written = WrittenBlocks::new("decode", BLOCK_COUNT, 20);
    let mut ours = Vec::new();
    let mut theirs = Vec::new();

    operations::decode_with_ours(written.path(), |block| {
        ours.push(block.encode(TransactionEncoding::WithWitness));
    });
    operations::decode_with_blocks_iterator(written.path(), |block| {
        theirs.push(bitcoin::consensus::serialize(block));
    });

    assert_eq!(ours.len(), BLOCK_COUNT - 1);
    assert_eq!(ours, theirs);
}
