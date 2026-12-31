// Copyright 2026 Mounir R'Quiba
// SPDX-License-Identifier: Apache-2.0

//! The framing of a block file (magic, size, mask) on arbitrary bytes: the scan never
//! panics, records follow one another without gap or overlap, and the blocks found, written
//! again and masked, give back the bytes of the file up to where the scan stopped.
//!
//! Input: 8 bytes of key, then the file.

#![no_main]
#![expect(
    clippy::expect_used,
    reason = "a broken promise of the scan must stop the fuzzer, which keeps the input"
)]

use bitcoin2050_block_files::{
    BlockFileNumber, BlockLocation, FileEnd, NetworkMagic, ObfuscationKey, encode_record, scan_file,
};
use libfuzzer_sys::fuzz_target;

const MAGIC: NetworkMagic = NetworkMagic::REGTEST;

fuzz_target!(|input: &[u8]| {
    let Some((key_bytes, file)) = input.split_first_chunk() else {
        return;
    };
    let key = ObfuscationKey::from_bytes(*key_bytes);
    let scan = scan_file(file, BlockFileNumber(0), key, MAGIC);

    let plain_file = key.applied_to_file(file.to_vec());
    let mut rebuilt = Vec::new();
    for block in &scan.blocks {
        let record_offset = position(block.location.record_offset_bytes);
        assert_eq!(record_offset, rebuilt.len(), "records are contiguous");
        let block_bytes = bytes_at(&plain_file, &block.location);
        let record = encode_record(MAGIC, block_bytes).expect("the size found is in range");
        rebuilt.extend(record);
    }

    let stop_offset = match &scan.end {
        FileEnd::Complete => file.len(),
        FileEnd::PreallocatedTail { offset_bytes } | FileEnd::Leftover { offset_bytes } => {
            position(*offset_bytes)
        }
        FileEnd::Damaged(error) => position(error.offset_bytes),
    };
    assert_eq!(
        stop_offset,
        rebuilt.len(),
        "the scan stops after the last record"
    );
    let masked = key.applied_to_file(rebuilt);
    assert_eq!(file.get(..stop_offset), Some(masked.as_slice()));
});

fn position(offset_bytes: u64) -> usize {
    usize::try_from(offset_bytes).expect("an offset inside an input in memory")
}

fn bytes_at<'file>(file: &'file [u8], location: &BlockLocation) -> &'file [u8] {
    let after_offset = file.get(position(location.block_offset_bytes())..);
    let size_bytes = position(u64::from(location.block_size_bytes));
    after_offset
        .and_then(|bytes| bytes.get(..size_bytes))
        .expect("a block found lies inside the file")
}
