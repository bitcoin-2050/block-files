// Copyright 2026 Mounir R'Quiba
// SPDX-License-Identifier: Apache-2.0

//! Every error a caller may log says what went wrong and with which values, and is a standard
//! error, so that it goes through `Box<dyn Error>`.

use std::error::Error;
use std::io;
use std::path::PathBuf;

use bitcoin2050_block_files::{
    BlockFileNumber, BlockLocation, DeliveryError, DeliveryErrorKind, DirectoryError, KeyFileError,
    NetworkMagic, RecordError, ScanError, ScanErrorKind, SpentCoinsError, UndoError, UndoErrorKind,
    UndoSizeError,
};
use bitcoin2050_primitives::{BlockHash, DecodeError, DecodeErrorKind, Hash256};

fn assert_texts(cases: &[(&dyn Error, &str)]) {
    for (error, expected_text) in cases {
        assert_eq!(error.to_string(), *expected_text);
    }
}

fn hash_of(byte: u8) -> BlockHash {
    BlockHash::from_hash(Hash256::from_bytes([byte; 32]))
}

#[test]
fn derived_a_damaged_record_says_what_is_wrong_and_where() {
    let truncated = ScanErrorKind::TruncatedRecord {
        needed_bytes: 293,
        available_bytes: 100,
    };
    let damage = ScanError {
        file_number: BlockFileNumber(12),
        offset_bytes: 4_096,
        kind: truncated.clone(),
    };

    assert_texts(&[
        (
            &ScanErrorKind::WrongMagic {
                found: [0, 1, 2, 0xff],
            },
            "the record starts with [00, 01, 02, ff], not with the network's magic",
        ),
        (
            &ScanErrorKind::BlockSizeOutOfRange {
                announced_size_bytes: 5_000_000,
            },
            "the record announces a block of 5000000 bytes, a size no block has",
        ),
        (
            &truncated,
            "the record needs 293 bytes, the file has 100 left",
        ),
        (
            &ScanErrorKind::Unreadable {
                reason: io::ErrorKind::PermissionDenied,
            },
            "the file cannot be read: permission denied",
        ),
        (
            &damage,
            "blk00012.dat at byte 4096: the record needs 293 bytes, the file has 100 left",
        ),
    ]);
}

/// The folder of another network, or one copied without its key: nothing is damaged.
#[test]
fn derived_a_first_record_of_another_network_asks_about_the_folder() {
    let at_byte = |offset_bytes| ScanError {
        file_number: BlockFileNumber(0),
        offset_bytes,
        kind: ScanErrorKind::WrongMagic {
            found: [0xfa, 0xbf, 0xb5, 0xda],
        },
    };
    assert_texts(&[
        (
            &at_byte(0),
            "blk00000.dat at byte 0: the record starts with [fa, bf, b5, da], not with the network's magic \
             (is it the right network, and is `xor.dat` in the folder?)",
        ),
        (
            &at_byte(293),
            "blk00000.dat at byte 293: the record starts with [fa, bf, b5, da], not with the network's magic",
        ),
    ]);
}

#[test]
fn derived_a_directory_or_a_record_refused_says_why() {
    assert_texts(&[
        (
            &DirectoryError::Unlistable {
                path: PathBuf::from("/node/blocks"),
                reason: io::ErrorKind::NotFound,
            },
            "there is no folder /node/blocks",
        ),
        (
            &DirectoryError::Unlistable {
                path: PathBuf::from("/node/blocks"),
                reason: io::ErrorKind::PermissionDenied,
            },
            "the folder /node/blocks cannot be read: permission denied",
        ),
        (
            &DirectoryError::ObfuscationKey(KeyFileError::RandomSourceFailed),
            &KeyFileError::RandomSourceFailed.to_string(),
        ),
        (
            &RecordError::BlockSizeOutOfRange {
                block_size_bytes: 79,
            },
            "a block of 79 bytes, not of 80 to 4000000",
        ),
    ]);
}

#[test]
fn derived_a_magic_prints_its_bytes_in_the_order_of_the_file() {
    let printed = format!("{:?}", NetworkMagic::MAINNET);
    assert_eq!(printed, "NetworkMagic(f9beb4d9)");
}

#[test]
fn derived_a_block_not_delivered_says_why_and_where_it_was_expected() {
    let undecodable = DeliveryErrorKind::Undecodable {
        decode_error: DecodeError {
            kind: DecodeErrorKind::TrailingBytes { unread_bytes: 3 },
            position_bytes: 80,
        },
    };
    let not_delivered = DeliveryError {
        location: BlockLocation {
            file_number: BlockFileNumber(3),
            record_offset_bytes: 1_000,
            block_size_bytes: 285,
        },
        kind: undecodable.clone(),
    };
    let mismatch_text = format!(
        "the header hashes to {}, the index says {}: the file changed",
        "22".repeat(32),
        "11".repeat(32)
    );

    assert_texts(&[
        (
            &DeliveryErrorKind::Unreadable {
                reason: io::ErrorKind::NotFound,
            },
            "the file cannot be read: entity not found",
        ),
        (
            &DeliveryErrorKind::BlockSizeOutOfRange {
                block_size_bytes: 12,
            },
            "the location announces a block of 12 bytes, a size no block has",
        ),
        (
            &DeliveryErrorKind::HashMismatch {
                expected: hash_of(0x11),
                found: hash_of(0x22),
            },
            &mismatch_text,
        ),
        (
            &undecodable,
            "the block does not decode: byte 80: 3 unexpected trailing bytes",
        ),
        (
            &not_delivered,
            "blk00003.dat at byte 1008: the block does not decode: byte 80: 3 unexpected trailing \
             bytes",
        ),
    ]);
}

#[test]
fn derived_coins_not_delivered_say_why_and_for_which_block() {
    let damaged = UndoErrorKind::DamagedFile {
        offset_bytes: 4_096,
        damage: ScanErrorKind::UndoSizeOutOfRange {
            announced_size_bytes: 0,
        },
    };
    let not_delivered = UndoError {
        block_hash: hash_of(0x11),
        file_number: BlockFileNumber(3),
        kind: UndoErrorKind::Unreadable {
            reason: io::ErrorKind::NotFound,
        },
    };
    let not_delivered_text = format!(
        "rev00003.dat, coins spent by the block {}: the file cannot be read: entity not found",
        "11".repeat(32)
    );

    assert_texts(&[
        (&not_delivered, &not_delivered_text),
        (
            &UndoErrorKind::BlockUnreadable {
                reason: io::ErrorKind::UnexpectedEof,
            },
            "the block itself cannot be read: unexpected end of file",
        ),
        (
            &UndoErrorKind::SeveralRecords,
            "two records may be that of the block: another one follows the same block, and nothing \
             tells them apart",
        ),
        (
            &UndoErrorKind::RecordClaimedByTwoBlocks,
            "one record may be that of the block, or of another one that follows the same block, and \
             nothing tells whose it is",
        ),
        (
            &UndoErrorKind::NoRecord,
            "no record is that of the block: the node has not checked it yet, never had it in its chain, or \
             the record is damaged",
        ),
        (
            &damaged,
            "no record is that of the block before byte 4096, where the record announces the coins \
             spent by a block in 0 bytes, a size they never take",
        ),
        (
            &UndoErrorKind::Undecodable {
                decode_error: SpentCoinsError::KeyNotOnCurve { position_bytes: 9 },
            },
            "the key of the script at byte 9 is not on the curve",
        ),
        (
            &UndoSizeError { undo_size_bytes: 0 },
            "coins of 0 bytes, not of 1 to 245775609",
        ),
    ]);
}

#[test]
fn derived_coins_that_do_not_decode_say_what_is_wrong() {
    let trailing = DecodeError {
        kind: DecodeErrorKind::TrailingBytes { unread_bytes: 3 },
        position_bytes: 80,
    };

    assert_texts(&[
        (
            &SpentCoinsError::EndsEarly { position_bytes: 4 },
            "the coins end inside the value at byte 4",
        ),
        (
            &SpentCoinsError::Decode(trailing),
            "the coins do not decode: byte 80: 3 unexpected trailing bytes",
        ),
        (
            &SpentCoinsError::TransactionCountAboveBound {
                transaction_count: 100_001,
            },
            "the coins of 100001 transactions, and a block holds 100000",
        ),
        (
            &SpentCoinsError::InputCountAboveBound {
                input_count: 24_391,
            },
            "24391 coins, and a block spends 24390",
        ),
        (
            &SpentCoinsError::NumberTooLarge { position_bytes: 2 },
            "the number at byte 2 is too large",
        ),
        (
            &SpentCoinsError::AmountOutOfRange { position_bytes: 3 },
            "the amount at byte 3 is above 21 million coins",
        ),
        (
            &SpentCoinsError::ScriptTooLong {
                position_bytes: 4,
                size_bytes: 10_001,
            },
            "the script at byte 4 has 10001 bytes, and a coin with more than 10000 is never spent",
        ),
    ]);
}
