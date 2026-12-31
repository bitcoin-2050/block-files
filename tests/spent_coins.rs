// Copyright 2026 Mounir R'Quiba
// SPDX-License-Identifier: Apache-2.0

//! The coins of an undo record: every form of script a node keeps, and what is refused.

#![allow(
    clippy::unwrap_used,
    reason = "test helpers: a failing unwrap is the test failure, with its location"
)]

use bitcoin2050_block_files::{SpentCoin, SpentCoinsError, decode_spent_coins};
use bitcoin2050_compact_encoding::{compress_amount, encode_var_int, write_node_script};
use bitcoin2050_primitives::{DecodeError, DecodeErrorKind};
use proptest::prelude::{any, proptest};

const MAX_MONEY_SATS: u64 = 21_000_000 * 100_000_000;
/// The most transactions, and the most coins spent, that the weight of a block allows: 4,000,000 units,
/// four for each byte, 10 bytes for the smallest transaction and 41 for the smallest input.
const MAX_TRANSACTIONS: u32 = 4_000_000 / (4 * 10);
const MAX_INPUTS: u16 = 24_390;
/// The generator of the curve, uncompressed (SEC 2, section 2.4.1). Its y is even.
const GENERATOR: [u8; 65] = [
    0x04, 0x79, 0xbe, 0x66, 0x7e, 0xf9, 0xdc, 0xbb, 0xac, 0x55, 0xa0, 0x62, 0x95, 0xce, 0x87, 0x0b,
    0x07, 0x02, 0x9b, 0xfc, 0xdb, 0x2d, 0xce, 0x28, 0xd9, 0x59, 0xf2, 0x81, 0x5b, 0x16, 0xf8, 0x17,
    0x98, 0x48, 0x3a, 0xda, 0x77, 0x26, 0xa3, 0xc4, 0x65, 0x5d, 0xa4, 0xfb, 0xfc, 0x0e, 0x11, 0x08,
    0xa8, 0xfd, 0x17, 0xb4, 0x48, 0xa6, 0x85, 0x54, 0x19, 0x9c, 0x47, 0xd0, 0x8f, 0xfb, 0x10, 0xd4,
    0xb8,
];
/// The start of a record of one transaction and one coin of height 0: two counts, the height.
const ONE_COIN: [u8; 3] = [1, 1, 0];
/// A compressed amount of 0.
const NO_AMOUNT: u8 = 0;
/// The size code of an empty script: six forms come before it.
const EMPTY_SCRIPT: u8 = 6;

fn coin(height: u32, is_coinbase: bool, amount_sats: u64, script_pubkey: Vec<u8>) -> SpentCoin {
    SpentCoin {
        height,
        is_coinbase,
        amount_sats,
        script_pubkey,
    }
}

/// Coins as a node writes them, with the version that old nodes kept.
fn encoded(transactions: &[Vec<SpentCoin>], version: u32) -> Vec<u8> {
    let mut record = vec![u8::try_from(transactions.len()).unwrap()];
    for coins in transactions {
        record.push(u8::try_from(coins.len()).unwrap());
        for coin in coins {
            let height_and_flag = u64::from(coin.height) * 2 + u64::from(coin.is_coinbase);
            record.extend(encode_var_int(height_and_flag).as_bytes());
            if coin.height > 0 {
                record.extend(encode_var_int(u64::from(version)).as_bytes());
            }
            let amount = compress_amount(coin.amount_sats).unwrap();
            record.extend(encode_var_int(amount).as_bytes());
            write_node_script(&coin.script_pubkey, &mut record);
        }
    }
    record
}

fn every_form() -> Vec<Vec<SpentCoin>> {
    let key_hash = [&[0x76, 0xa9, 0x14][..], &[0x11; 20], &[0x88, 0xac]].concat();
    let script_hash = [&[0xa9, 0x14][..], &[0x22; 20], &[0x87]].concat();
    let even_key = [&[0x21, 0x02][..], &[0x33; 32], &[0xac]].concat();
    let odd_key = [&[0x21, 0x03][..], &[0x33; 32], &[0xac]].concat();
    let whole_key = [&[0x41][..], &GENERATOR, &[0xac]].concat();
    let taproot = [&[0x51, 0x20][..], &[0x44; 32]].concat();
    vec![
        vec![
            coin(1, true, 5_000_000_000, key_hash),
            coin(2, false, 1, script_hash),
        ],
        vec![],
        vec![
            coin(300, false, 12_345, even_key),
            coin(301, false, 0, odd_key),
            coin(70_000, false, MAX_MONEY_SATS, whole_key),
            coin(800_000, false, 546, taproot),
            coin(5, false, 7, Vec::new()),
            coin(6, false, 9, vec![0x51; 10_000]),
        ],
    ]
}

#[test]
fn passing_every_form_of_script_reads_back() {
    assert_eq!(
        decode_spent_coins(&encoded(&every_form(), 0)),
        Ok(every_form())
    );
}

/// Nodes older than version 0.15 kept the version of the transaction, and wrote a height of 0 for a
/// coin that was not the last one of its transaction to be spent.
#[test]
fn passing_records_of_old_nodes_read_too() {
    let mut transactions = every_form();
    assert_eq!(
        decode_spent_coins(&encoded(&transactions, u32::MAX)),
        Ok(every_form())
    );

    transactions = vec![vec![coin(0, false, 42, vec![0x51])]];
    assert_eq!(
        decode_spent_coins(&encoded(&transactions, 1)),
        Ok(transactions)
    );
}

#[test]
fn passing_as_many_coins_as_a_block_can_spend_read_back() {
    let one_coin = [0, NO_AMOUNT, EMPTY_SCRIPT];
    let coins = one_coin.repeat(usize::from(MAX_INPUTS));
    let record = [&[1, 0xfd][..], &MAX_INPUTS.to_le_bytes(), &coins].concat();

    let transactions = decode_spent_coins(&record).unwrap();

    assert_eq!(transactions.len(), 1);
    assert_eq!(transactions[0].len(), usize::from(MAX_INPUTS));
}

#[test]
fn breaking_each_fault_is_named_with_its_place() {
    let one_coin = |rest: &[u8]| [&ONE_COIN[..], rest].concat();
    let long_script = encode_var_int(10_001 + 6);
    let too_large_an_amount = encode_var_int(u64::MAX);
    let cases = [
        (
            [&[0xfe][..], &(MAX_TRANSACTIONS + 1).to_le_bytes()].concat(),
            SpentCoinsError::TransactionCountAboveBound {
                transaction_count: u64::from(MAX_TRANSACTIONS) + 1,
            },
        ),
        (
            // One coin in the first transaction, as many as a block can spend in the second.
            [
                &[2, 1, 0, NO_AMOUNT, EMPTY_SCRIPT, 0xfd][..],
                &MAX_INPUTS.to_le_bytes(),
            ]
            .concat(),
            SpentCoinsError::InputCountAboveBound {
                input_count: u64::from(MAX_INPUTS) + 1,
            },
        ),
        (
            vec![1, 1, 0xff, 0xff, 0xff, 0xff, 0xff, 0x7f],
            SpentCoinsError::NumberTooLarge { position_bytes: 2 },
        ),
        (
            one_coin(too_large_an_amount.as_bytes()),
            SpentCoinsError::AmountOutOfRange { position_bytes: 3 },
        ),
        (
            one_coin(&[&[NO_AMOUNT][..], long_script.as_bytes()].concat()),
            SpentCoinsError::ScriptTooLong {
                position_bytes: 4,
                size_bytes: 10_001,
            },
        ),
        (
            // A coordinate above the prime of the field.
            one_coin(&[&[NO_AMOUNT, 4][..], &[0xff; 32]].concat()),
            SpentCoinsError::KeyNotOnCurve { position_bytes: 4 },
        ),
        (
            one_coin(&[NO_AMOUNT, EMPTY_SCRIPT, 0]),
            SpentCoinsError::Decode(DecodeError {
                kind: DecodeErrorKind::TrailingBytes { unread_bytes: 1 },
                position_bytes: 5,
            }),
        ),
        (
            one_coin(&[NO_AMOUNT]),
            SpentCoinsError::EndsEarly { position_bytes: 4 },
        ),
    ];
    for (record, expected) in cases {
        assert_eq!(decode_spent_coins(&record), Err(expected), "{record:02x?}");
    }
}

/// Cut anywhere, a record is refused: the checksum of its file is not all that protects a reader.
#[test]
fn breaking_a_record_cut_anywhere_is_refused() {
    let record = encoded(&every_form(), 0);
    for size_bytes in 0..record.len() {
        assert!(
            matches!(
                decode_spent_coins(&record[..size_bytes]),
                Err(SpentCoinsError::EndsEarly { .. })
            ),
            "{size_bytes} bytes"
        );
    }
}

#[test]
fn neutral_the_version_changes_no_coin() {
    let without = decode_spent_coins(&encoded(&every_form(), 0));
    let with = decode_spent_coins(&encoded(&every_form(), 2));

    assert_eq!(without, with);
}

#[test]
fn breaking_the_most_transactions_announced_without_a_coin_end_early() {
    let most_transactions = [&[0xfe][..], &MAX_TRANSACTIONS.to_le_bytes()].concat();

    assert_eq!(
        decode_spent_coins(&most_transactions),
        Err(SpentCoinsError::EndsEarly { position_bytes: 5 })
    );
}

proptest! {
    /// What is read, written again, gives the same coins.
    #[test]
    fn inverse_coins_written_again_are_the_same(
        height in 0..u32::MAX / 2,
        is_coinbase in any::<bool>(),
        amount_sats in 0..=MAX_MONEY_SATS,
        script_pubkey in proptest::collection::vec(any::<u8>(), 0..80),
    ) {
        let transactions = vec![vec![coin(height, is_coinbase, amount_sats, script_pubkey)]];
        assert_eq!(decode_spent_coins(&encoded(&transactions, 0)), Ok(transactions));
    }
}
