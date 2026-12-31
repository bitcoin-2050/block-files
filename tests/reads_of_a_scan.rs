// Copyright 2026 Mounir R'Quiba
// SPDX-License-Identifier: Apache-2.0

//! What a scan asks of the system: a run of small blocks in one go, and of a large block nothing but its start.

#![allow(
    clippy::unwrap_used,
    clippy::indexing_slicing,
    reason = "tests: a failure is the test failure, with its location"
)]

mod common;

use std::cell::Cell;
use std::io;
use std::ops::Range;

use bitcoin2050_block_files::{
    FileEnd, FileScan, PositionedBytes, ScanError, ScanErrorKind, encode_record, scan_file,
};
use bitcoin2050_primitives::Hash256;
use bitcoin2050_primitives::constants::BLOCK_HEADER_SIZE_BYTES;
use common::{KEY, MAGIC, file_number};

/// Magic and size, before each block.
const RECORD_HEADER_SIZE_BYTES: usize = 8;

/// A file that counts what is asked of it, and of which one part may be unreadable.
struct WatchedFile {
    bytes: Vec<u8>,
    unreadable: Range<u64>,
    read_count: Cell<usize>,
    read_bytes: Cell<usize>,
}

impl WatchedFile {
    fn new(bytes: Vec<u8>) -> WatchedFile {
        WatchedFile {
            bytes,
            unreadable: 0..0,
            read_count: Cell::new(0),
            read_bytes: Cell::new(0),
        }
    }

    fn scan(&self) -> FileScan {
        scan_file(self, file_number(0), KEY, MAGIC)
    }
}

impl PositionedBytes for WatchedFile {
    fn length_bytes(&self) -> io::Result<u64> {
        self.bytes[..].length_bytes()
    }

    fn read_exact_at(&self, buffer: &mut [u8], offset_bytes: u64) -> io::Result<()> {
        self.read_count.set(self.read_count.get() + 1);
        self.read_bytes.set(self.read_bytes.get() + buffer.len());
        let end_bytes = offset_bytes + u64::try_from(buffer.len()).unwrap();
        if offset_bytes < self.unreadable.end && self.unreadable.start < end_bytes {
            return Err(io::ErrorKind::InvalidData.into());
        }
        self.bytes[..].read_exact_at(buffer, offset_bytes)
    }
}

/// Bytes of the sizes given, all different: the scan reads their first 80 as a header.
fn blocks_of(sizes_bytes: &[usize]) -> Vec<Vec<u8>> {
    let mut blocks = Vec::new();
    for (index, size_bytes) in sizes_bytes.iter().enumerate() {
        let mut block = vec![0x51; *size_bytes];
        block[..8].copy_from_slice(&index.to_le_bytes());
        blocks.push(block);
    }
    blocks
}

fn masked_file(blocks: &[Vec<u8>]) -> Vec<u8> {
    let mut file = Vec::new();
    for block in blocks {
        file.extend(encode_record(MAGIC, block).unwrap());
    }
    KEY.apply(&mut file, 0);
    file
}

fn assert_holds(scan: &FileScan, blocks: &[Vec<u8>]) {
    assert_eq!(scan.blocks.len(), blocks.len());
    let mut offset_bytes = 0;
    for (found, block) in scan.blocks.iter().zip(blocks) {
        let expected_hash = Hash256::double_sha256(&block[..BLOCK_HEADER_SIZE_BYTES]);
        assert_eq!(*found.block_hash.as_hash(), expected_hash);
        assert_eq!(found.location.record_offset_bytes, offset_bytes);
        offset_bytes += u64::try_from(RECORD_HEADER_SIZE_BYTES + block.len()).unwrap();
    }
}

#[test]
fn passing_a_run_of_small_blocks_is_read_in_one_go() {
    let blocks = blocks_of(&vec![220; 10_000]);
    let file = WatchedFile::new(masked_file(&blocks));

    let scan = file.scan();

    assert_eq!(scan.end, FileEnd::Complete);
    assert_holds(&scan, &blocks);
    let blocks_per_read = blocks.len() / file.read_count.get();
    assert!(blocks_per_read >= 200, "{blocks_per_read} blocks a read");
}

#[test]
fn neutral_of_large_blocks_nothing_is_read_but_the_start() {
    let blocks = blocks_of(&[1_000_000; 12]);
    let file = WatchedFile::new(masked_file(&blocks));

    let scan = file.scan();

    assert_eq!(scan.end, FileEnd::Complete);
    assert_holds(&scan, &blocks);
    assert_eq!(file.read_count.get(), blocks.len());
    assert!(file.read_bytes.get() < 70_000);
}

/// The sizes go from one kind of read to the other and back, and a record starts at each place of a run.
#[test]
fn inverse_blocks_of_every_size_scan_back() {
    let mut sizes_bytes: Vec<usize> = (80..700).collect();
    sizes_bytes.extend([
        4_000, 4_079, 4_080, 4_081, 4_100, 80, 65_528, 65_536, 90, 90, 200_000,
    ]);
    sizes_bytes.extend(3_900..4_200);
    let blocks = blocks_of(&sizes_bytes);

    let scan = WatchedFile::new(masked_file(&blocks)).scan();

    assert_eq!(scan.end, FileEnd::Complete);
    assert_holds(&scan, &blocks);
}

/// A bad place of the disk stops the scan at the block whose header it holds, and hides none of those before it.
#[test]
fn breaking_a_place_that_cannot_be_read_hides_no_block_before_it() {
    let blocks = blocks_of(&[220; 1_000]);
    let record_size_bytes = 228;
    let mut file = WatchedFile::new(masked_file(&blocks));
    let bad_header = 600 * record_size_bytes + 8;
    file.unreadable = bad_header..bad_header + 1;

    let scan = file.scan();

    assert_holds(&scan, &blocks[..600]);
    let expected_error = ScanError {
        file_number: file_number(0),
        offset_bytes: bad_header,
        kind: ScanErrorKind::Unreadable {
            reason: io::ErrorKind::InvalidData,
        },
    };
    assert_eq!(scan.end, FileEnd::Damaged(expected_error));
}

/// The scan needs nothing of a block after its header: a bad place there stops whoever reads the block, not the scan.
#[test]
fn derived_a_bad_place_inside_a_small_block_does_not_stop_the_scan() {
    let blocks = blocks_of(&[220; 1_000]);
    let mut file = WatchedFile::new(masked_file(&blocks));
    let inside_a_block = 600 * 228 + 150;
    file.unreadable = inside_a_block..inside_a_block + 1;

    let scan = file.scan();

    assert_eq!(scan.end, FileEnd::Complete);
    assert_holds(&scan, &blocks);
}
