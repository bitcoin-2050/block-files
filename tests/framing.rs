// Copyright 2026 Mounir R'Quiba
// SPDX-License-Identifier: Apache-2.0

//! The record framing and the obfuscation: round trips, limits and their sources.

#![allow(
    clippy::unwrap_used,
    reason = "test helpers: a failing unwrap is the test failure, with its location"
)]

mod common;

use bitcoin2050_block_files::{
    FileEnd, MAX_BLOCK_SIZE_BYTES, MIN_BLOCK_SIZE_BYTES, ObfuscationKey, RecordError,
    encode_record, scan_file,
};
use bitcoin2050_primitives::Hash256;
use bitcoin2050_primitives::constants::{BLOCK_HEADER_SIZE_BYTES, MAX_BLOCK_WEIGHT_UNITS};
use common::{KEY, MAGIC, file_blocks, file_number, obfuscated_file};
use proptest::prelude::{prop_assert_eq, proptest};

#[test]
fn passing_record_is_magic_then_little_endian_size_then_block() {
    let block = vec![7_u8; 81];
    let record = encode_record(MAGIC, &block).unwrap();
    assert_eq!(&record[..4], MAGIC.as_bytes());
    assert_eq!(&record[4..8], &81_u32.to_le_bytes());
    assert_eq!(&record[8..], &block[..]);
}

#[test]
fn breaking_record_shorter_than_a_header_cannot_be_written() {
    let too_short = vec![0_u8; BLOCK_HEADER_SIZE_BYTES - 1];
    assert_eq!(
        encode_record(MAGIC, &too_short),
        Err(RecordError::BlockSizeOutOfRange {
            block_size_bytes: BLOCK_HEADER_SIZE_BYTES - 1
        })
    );
}

#[test]
fn inverse_written_file_scans_back_to_its_blocks() {
    let blocks = file_blocks(1);
    let file = obfuscated_file(&blocks, KEY);
    let scan = scan_file(&file[..], file_number(1), KEY, MAGIC);
    assert_eq!(scan.end, FileEnd::Complete);
    let scanned_hashes: Vec<Hash256> = scan
        .blocks
        .iter()
        .map(|block| *block.block_hash.as_hash())
        .collect();
    let expected_hashes: Vec<Hash256> = blocks
        .iter()
        .map(|block| Hash256::double_sha256(&block[..BLOCK_HEADER_SIZE_BYTES]))
        .collect();
    assert_eq!(scanned_hashes, expected_hashes);
}

proptest! {
    #[test]
    fn inverse_obfuscation_applied_twice_restores_the_bytes(
        key_bytes: [u8; 8],
        bytes: Vec<u8>,
        offset in 0_u64..1_000_000,
    ) {
        let key = ObfuscationKey::from_bytes(key_bytes);
        let mut transformed = bytes.clone();
        key.apply(&mut transformed, offset);
        key.apply(&mut transformed, offset);
        prop_assert_eq!(transformed, bytes);
    }

    #[test]
    fn derived_obfuscation_in_two_pieces_equals_obfuscation_in_one(
        key_bytes: [u8; 8],
        bytes: Vec<u8>,
        split in 0_usize..64,
        offset in 0_u64..1_000_000,
    ) {
        let key = ObfuscationKey::from_bytes(key_bytes);
        let split = split.min(bytes.len());
        let mut whole = bytes.clone();
        key.apply(&mut whole, offset);
        let mut pieces = bytes.clone();
        let (first, second) = pieces.split_at_mut(split);
        key.apply(first, offset);
        key.apply(second, offset + split as u64);
        prop_assert_eq!(pieces, whole);
    }

    #[test]
    fn derived_each_byte_is_xored_with_key_byte_at_offset_modulo_eight(
        key_bytes: [u8; 8],
        bytes: Vec<u8>,
        offset in 0_u64..1_000_000,
    ) {
        let mut transformed = bytes.clone();
        ObfuscationKey::from_bytes(key_bytes).apply(&mut transformed, offset);
        for (index, (original, obfuscated)) in bytes.iter().zip(&transformed).enumerate() {
            let key_index = ((offset + index as u64) % 8) as usize;
            prop_assert_eq!(*obfuscated, original ^ key_bytes[key_index]);
        }
    }
}

#[test]
fn derived_size_limits_come_from_consensus_constants() {
    assert_eq!(u64::from(MAX_BLOCK_SIZE_BYTES), MAX_BLOCK_WEIGHT_UNITS);
    assert_eq!(MIN_BLOCK_SIZE_BYTES as usize, BLOCK_HEADER_SIZE_BYTES);
}

#[test]
fn neutral_largest_consensus_block_size_is_accepted_by_the_framing() {
    let largest_block = vec![0_u8; MAX_BLOCK_SIZE_BYTES as usize];
    let record = encode_record(MAGIC, &largest_block).unwrap();
    let scan = scan_file(&record[..], file_number(0), ObfuscationKey::NONE, MAGIC);
    assert_eq!(scan.end, FileEnd::Complete);
    assert_eq!(
        scan.blocks[0].location.block_size_bytes,
        MAX_BLOCK_SIZE_BYTES
    );
}
