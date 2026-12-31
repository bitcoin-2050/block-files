// Copyright 2026 Mounir R'Quiba
// SPDX-License-Identifier: Apache-2.0

//! Prints what each block of a mainnet `blocks` directory took in fees, in satoshis, in chain order:
//!
//! ```sh
//! cargo run --release --example list_fees -- ~/.bitcoin/blocks
//! ```

use std::error::Error;
use std::path::Path;

use bitcoin2050_block_files::{
    BlockDirectory, BlockReader, IndexedBlock, NetworkMagic, UndoReader, order_by_header_links,
};

fn main() -> Result<(), Box<dyn Error>> {
    let path = std::env::args()
        .nth(1)
        .ok_or("usage: list_fees <blocks directory>")?;
    let directory = BlockDirectory::open(Path::new(&path), NetworkMagic::MAINNET)?;
    let files = directory.scan_all_files().into_iter();
    let order = order_by_header_links(files.flat_map(|file| file.scan.blocks).collect());

    let mut blocks = BlockReader::new(&directory);
    let mut undos = UndoReader::new(&directory);
    for block in order.segments.iter().flat_map(|segment| &segment.blocks) {
        match fees_sats(&mut blocks, &mut undos, block) {
            Ok(fees_sats) => println!("{} {fees_sats}", block.block_hash),
            // The last blocks of a running node may not be in its chain yet.
            Err(error) => eprintln!("{error}"),
        }
    }
    Ok(())
}

/// What the transactions of the block spend and do not give back.
fn fees_sats(
    blocks: &mut BlockReader<'_>,
    undos: &mut UndoReader<'_>,
    block: &IndexedBlock,
) -> Result<i64, Box<dyn Error>> {
    let coins = undos.read_undo(block)?.decode()?;
    let mut fees_sats = 0;
    for coin in coins.iter().flatten() {
        fees_sats += i64::try_from(coin.amount_sats)?;
    }
    // The first transaction takes the fees, and spends nothing.
    let delivered = blocks.read_block(block)?;
    for transaction in delivered.decode()?.transactions.iter().skip(1) {
        for output in transaction.outputs() {
            fees_sats -= output.value().0;
        }
    }
    Ok(fees_sats)
}
