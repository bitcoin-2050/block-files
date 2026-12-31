// Copyright 2026 Mounir R'Quiba
// SPDX-License-Identifier: Apache-2.0

//! The coins of an undo record, on arbitrary bytes: the decoder never panics, and the coins it accepts,
//! written as a node writes them, are read back the same.

#![no_main]
#![expect(
    clippy::expect_used,
    reason = "a broken promise of the decoder must stop the fuzzer, which keeps the input"
)]

use bitcoin2050_block_files::{SpentCoin, decode_spent_coins};
use bitcoin2050_compact_encoding::{compress_amount, encode_var_int, write_node_script};
use bitcoin2050_primitives::write_compact_size;
use libfuzzer_sys::fuzz_target;

fuzz_target!(|bytes: &[u8]| {
    let Ok(transactions) = decode_spent_coins(bytes) else {
        return;
    };
    let mut record = Vec::new();
    write_count(&mut record, transactions.len());
    for coins in &transactions {
        write_count(&mut record, coins.len());
        for coin in coins {
            write_coin(&mut record, coin);
        }
    }
    assert_eq!(decode_spent_coins(&record), Ok(transactions));
});

fn write_count(record: &mut Vec<u8>, count: usize) {
    write_compact_size(
        record,
        u64::try_from(count).expect("a length fits in 64 bits"),
    );
}

fn write_coin(record: &mut Vec<u8>, coin: &SpentCoin) {
    let height_and_flag = u64::from(coin.height) * 2 + u64::from(coin.is_coinbase);
    record.extend_from_slice(encode_var_int(height_and_flag).as_bytes());
    if coin.height > 0 {
        record.push(0);
    }
    let amount = compress_amount(coin.amount_sats).expect("an amount read is in range");
    record.extend_from_slice(encode_var_int(amount).as_bytes());
    write_node_script(&coin.script_pubkey, record);
}
