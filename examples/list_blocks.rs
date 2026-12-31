// Copyright 2026 Mounir R'Quiba
// SPDX-License-Identifier: Apache-2.0

//! Prints the hash of every block of a mainnet `blocks` directory, in chain order:
//!
//! ```sh
//! cargo run --release --example list_blocks -- ~/.bitcoin/blocks
//! ```

use std::error::Error;
use std::path::Path;

use bitcoin2050_block_files::{BlockDirectory, FileEnd, NetworkMagic, order_by_header_links};

fn main() -> Result<(), Box<dyn Error>> {
    let path = std::env::args()
        .nth(1)
        .ok_or("usage: list_blocks <blocks directory>")?;
    let directory = BlockDirectory::open(Path::new(&path), NetworkMagic::MAINNET)?;

    let mut blocks = Vec::new();
    for file in directory.scan_all_files() {
        if let FileEnd::Damaged(error) = file.scan.end {
            eprintln!("damaged: {error}");
        }
        blocks.extend(file.scan.blocks);
    }

    let order = order_by_header_links(blocks);
    for segment in &order.segments {
        for block in &segment.blocks {
            println!("{}", block.block_hash);
        }
    }
    eprintln!("{} blocks on no chain", order.stale_blocks.len());
    Ok(())
}
