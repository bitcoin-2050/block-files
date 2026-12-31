// Copyright 2026 Mounir R'Quiba
// SPDX-License-Identifier: Apache-2.0

//! This crate, on one thread, against `bitcoin-block-parser` and `blocks_iterator`, on
//! several: `cargo bench --bench comparison`, under a minute. The files are in the memory of
//! the system, not read from the disk.

#![expect(
    clippy::unwrap_used,
    reason = "a benchmark whose fixed files do not read must stop, not measure nothing"
)]

#[path = "support/alternated.rs"]
mod alternated;
#[path = "support/operations.rs"]
mod operations;
#[path = "support/written_blocks.rs"]
mod written_blocks;

use std::hint::black_box;

use alternated::{compare, print_table_header};
use written_blocks::WrittenBlocks;

fn main() {
    print_table_header();
    let many_blocks = WrittenBlocks::new("many", 20_000, 1);
    compare(
        "List 20,000 blocks in chain order",
        || operations::list_with_ours(black_box(many_blocks.path())),
        "bitcoin-block-parser",
        || operations::list_with_block_parser(black_box(many_blocks.path())),
    );
    let large_blocks = WrittenBlocks::new("large", 100, 4_400);
    compare(
        "Decode 99 blocks of 1 MB in chain order",
        || operations::decode_with_ours(black_box(large_blocks.path()), take_block),
        "blocks_iterator",
        || operations::decode_with_blocks_iterator(black_box(large_blocks.path()), take_block),
    );
}

/// What a caller does at least: look at the block.
fn take_block<Block>(block: &Block) {
    black_box(block);
}
