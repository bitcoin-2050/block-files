// Copyright 2026 Mounir R'Quiba
// SPDX-License-Identifier: Apache-2.0

//! A damaged or truncated file is detected and reported with its position.

#![allow(
    clippy::unwrap_used,
    reason = "test helpers: a failing unwrap is the test failure, with its location"
)]

mod common;

use std::io;

use bitcoin2050_block_files::{
    BlockDirectory, BlockReader, DeliveryErrorKind, DirectoryError, FileEnd, KeyFileError,
    MAX_BLOCK_SIZE_BYTES, NetworkMagic, PositionedBytes, RECORD_HEADER_SIZE_BYTES, ScanError,
    ScanErrorKind, order_by_header_links, scan_file,
};
use bitcoin2050_primitives::{Block, DecodeError, DecodeErrorKind};
use common::node_folder::test_folders;
use common::{
    CHANGED_HEADER_RECORD_INDEX, DAMAGED_BODY_RECORD_INDEX, DAMAGED_RECORD_INDEX, KEY, MAGIC,
    PREALLOCATED_TAIL_SIZE_BYTES, TRANSACTION_COUNT_OFFSET, data_path, file_blocks, file_number,
    obfuscated_file, read_fixture, record_offsets,
};

#[test]
fn breaking_wrong_magic_is_reported_with_file_and_record_offset() {
    let bytes = read_fixture("single/wrong-magic.dat");
    let scan = scan_file(&bytes[..], file_number(0), KEY, MAGIC);
    let damaged_offset = record_offsets(&file_blocks(0))[DAMAGED_RECORD_INDEX];
    assert_eq!(
        scan.end,
        FileEnd::Damaged(ScanError {
            file_number: file_number(0),
            offset_bytes: damaged_offset,
            kind: ScanErrorKind::WrongMagic {
                found: *NetworkMagic::MAINNET.as_bytes()
            },
        })
    );
    assert_eq!(
        scan.blocks.len(),
        DAMAGED_RECORD_INDEX,
        "blocks before the damage are kept"
    );
}

#[test]
fn breaking_truncated_file_is_reported_with_needed_and_available_bytes() {
    let bytes = read_fixture("single/truncated.dat");
    let blocks = file_blocks(1);
    let last_offset = *record_offsets(&blocks).last().unwrap();
    let last_block_length = blocks.last().unwrap().len() as u64;
    let scan = scan_file(&bytes[..], file_number(1), KEY, MAGIC);
    assert_eq!(
        scan.end,
        FileEnd::Damaged(ScanError {
            file_number: file_number(1),
            offset_bytes: last_offset,
            kind: ScanErrorKind::TruncatedRecord {
                needed_bytes: RECORD_HEADER_SIZE_BYTES as u64 + last_block_length,
                available_bytes: bytes.len() as u64 - last_offset,
            },
        })
    );
    assert_eq!(scan.blocks.len(), blocks.len() - 1);
}

/// A node stopped while it wrote the magic or the size of a record.
#[test]
fn breaking_a_file_cut_inside_a_record_header_is_reported_there() {
    let whole = obfuscated_file(&file_blocks(0), KEY);
    let last_offset = *record_offsets(&file_blocks(0)).last().unwrap();
    for available_bytes in 1..RECORD_HEADER_SIZE_BYTES as u64 {
        let cut_at = usize::try_from(last_offset + available_bytes).unwrap();
        let scan = scan_file(&whole[..cut_at], file_number(0), KEY, MAGIC);
        assert_eq!(
            scan.end,
            FileEnd::Damaged(ScanError {
                file_number: file_number(0),
                offset_bytes: last_offset,
                kind: ScanErrorKind::TruncatedRecord {
                    needed_bytes: RECORD_HEADER_SIZE_BYTES as u64,
                    available_bytes,
                },
            })
        );
    }
}

/// The header is whole and announces a block of which nothing was written.
#[test]
fn breaking_a_file_cut_right_after_a_record_header_needs_the_block_it_announces() {
    let blocks = file_blocks(0);
    let whole = obfuscated_file(&blocks, KEY);
    let last_offset = *record_offsets(&blocks).last().unwrap();
    let last_block_length = blocks.last().unwrap().len() as u64;
    let header_size_bytes = RECORD_HEADER_SIZE_BYTES as u64;
    let cut_at = usize::try_from(last_offset + header_size_bytes).unwrap();
    let scan = scan_file(&whole[..cut_at], file_number(0), KEY, MAGIC);
    assert_eq!(
        scan.end,
        FileEnd::Damaged(ScanError {
            file_number: file_number(0),
            offset_bytes: last_offset,
            kind: ScanErrorKind::TruncatedRecord {
                needed_bytes: header_size_bytes + last_block_length,
                available_bytes: header_size_bytes,
            },
        })
    );
}

/// Zeros with something after them are no preallocated space: the file is damaged there.
#[test]
fn breaking_zeros_followed_by_other_bytes_are_a_damaged_record() {
    let mut bytes = read_fixture("single/preallocated-tail.dat");
    let zeros_offset = (bytes.len() - PREALLOCATED_TAIL_SIZE_BYTES) as u64;
    *bytes.last_mut().unwrap() = 1;
    let mut found = [0; 4];
    KEY.apply(&mut found, zeros_offset);
    let scan = scan_file(&bytes[..], file_number(0), KEY, MAGIC);
    assert_eq!(
        scan.end,
        FileEnd::Damaged(ScanError {
            file_number: file_number(0),
            offset_bytes: zeros_offset,
            kind: ScanErrorKind::WrongMagic { found },
        })
    );
}

/// The tail is read one mebibyte at a time: what follows the first one counts as much.
#[test]
fn breaking_a_byte_after_two_mebibytes_of_zeros_is_a_damaged_record() {
    let blocks = file_blocks(0);
    let mut bytes = obfuscated_file(&blocks, KEY);
    let zeros_offset = bytes.len() as u64;
    bytes.resize(bytes.len() + (2 << 20), 0);
    bytes.push(1);
    let mut found = [0; 4];
    KEY.apply(&mut found, zeros_offset);
    let scan = scan_file(&bytes[..], file_number(0), KEY, MAGIC);
    assert_eq!(
        scan.end,
        FileEnd::Damaged(ScanError {
            file_number: file_number(0),
            offset_bytes: zeros_offset,
            kind: ScanErrorKind::WrongMagic { found },
        })
    );
}

/// A file whose length cannot be read, or whose bytes cannot.
struct Unreadable {
    length_bytes: Option<u64>,
}

impl PositionedBytes for Unreadable {
    fn length_bytes(&self) -> io::Result<u64> {
        self.length_bytes.ok_or(io::ErrorKind::TimedOut.into())
    }

    fn read_exact_at(&self, _buffer: &mut [u8], _offset_bytes: u64) -> io::Result<()> {
        Err(io::ErrorKind::TimedOut.into())
    }
}

#[test]
fn breaking_a_file_that_cannot_be_read_is_not_an_empty_one() {
    let unreadable_for = |reason| {
        FileEnd::Damaged(ScanError {
            file_number: file_number(5),
            offset_bytes: 0,
            kind: ScanErrorKind::Unreadable { reason },
        })
    };
    for length_bytes in [None, Some(1_000)] {
        let scan = scan_file(&Unreadable { length_bytes }, file_number(5), KEY, MAGIC);
        assert_eq!(scan.end, unreadable_for(io::ErrorKind::TimedOut));
    }
    // A file the node pruned since the directory was listed.
    let directory = BlockDirectory::open(&data_path("obfuscated"), MAGIC).unwrap();
    let scan = directory.scan_one_file(file_number(5));
    assert_eq!(scan.end, unreadable_for(io::ErrorKind::NotFound));
}

#[test]
fn breaking_a_directory_that_is_not_there_is_refused_with_its_path() {
    let path = data_path("no-such-directory");
    assert_eq!(
        BlockDirectory::open(&path, MAGIC).unwrap_err(),
        DirectoryError::Unlistable {
            path,
            reason: io::ErrorKind::NotFound,
        }
    );
}

#[test]
fn breaking_block_size_above_consensus_limit_is_refused_before_any_read() {
    let bytes = read_fixture("single/oversize.dat");
    let scan = scan_file(&bytes[..], file_number(0), KEY, MAGIC);
    assert_eq!(
        scan.end,
        FileEnd::Damaged(ScanError {
            file_number: file_number(0),
            offset_bytes: record_offsets(&file_blocks(0))[1],
            kind: ScanErrorKind::BlockSizeOutOfRange {
                announced_size_bytes: MAX_BLOCK_SIZE_BYTES + 1
            },
        })
    );
}

#[test]
fn breaking_wrong_key_is_a_wrong_magic_at_offset_zero() {
    let bytes = read_fixture("obfuscated/blk00000.dat");
    let scan = scan_file(
        &bytes[..],
        file_number(0),
        bitcoin2050_block_files::ObfuscationKey::NONE,
        MAGIC,
    );
    let mut expected_found = *MAGIC.as_bytes();
    KEY.apply(&mut expected_found, 0);
    assert_eq!(
        scan.end,
        FileEnd::Damaged(ScanError {
            file_number: file_number(0),
            offset_bytes: 0,
            kind: ScanErrorKind::WrongMagic {
                found: expected_found
            },
        })
    );
}

#[test]
fn breaking_xor_dat_of_wrong_size_is_refused() {
    let directory_path = data_path("wrong-key-size");
    let opened = BlockDirectory::open(&directory_path, MAGIC);
    assert_eq!(
        opened.unwrap_err(),
        DirectoryError::ObfuscationKey(KeyFileError::WrongLength {
            path: directory_path.join("xor.dat"),
            found_bytes: 7
        })
    );
}

#[test]
fn breaking_damaged_block_body_is_reported_at_its_file_position() {
    let directory = BlockDirectory::open(&data_path("damaged-body"), MAGIC).unwrap();
    let scan = directory.scan_one_file(file_number(0));
    assert_eq!(scan.end, FileEnd::Complete, "the framing is intact");
    let damaged = scan.blocks[DAMAGED_BODY_RECORD_INDEX];
    let block_length = file_blocks(0)[DAMAGED_BODY_RECORD_INDEX].len();
    let mut reader = BlockReader::new(&directory);
    let delivered = reader.read_block(&damaged).unwrap();
    let error = delivered.decode().unwrap_err();
    assert_eq!(error.location, damaged.location);
    // The block announces two transactions; the second one is missing at its end.
    assert_eq!(
        error.kind,
        DeliveryErrorKind::Undecodable {
            decode_error: DecodeError {
                kind: DecodeErrorKind::UnexpectedEnd {
                    needed_bytes: 4,
                    available_bytes: 0
                },
                position_bytes: block_length,
            }
        }
    );
    let expected_offset = damaged.location.block_offset_bytes() + block_length as u64;
    assert_eq!(error.damaged_offset_bytes(), Some(expected_offset));
    assert!(TRANSACTION_COUNT_OFFSET < block_length);
}

#[test]
fn breaking_file_changed_after_the_scan_is_a_hash_mismatch() {
    let scanned = BlockDirectory::open(&data_path("obfuscated"), MAGIC).unwrap();
    let indexed = scanned.scan_one_file(file_number(0)).blocks[CHANGED_HEADER_RECORD_INDEX];
    let changed = BlockDirectory::open(&data_path("changed-header"), MAGIC).unwrap();
    let mut reader = BlockReader::new(&changed);
    let error = reader.read_block(&indexed).unwrap_err();
    assert_eq!(error.location, indexed.location);
    assert!(matches!(
        error.kind,
        DeliveryErrorKind::HashMismatch { expected, found }
            if expected == indexed.block_hash && found != expected
    ));
}

#[test]
fn neutral_preallocated_zero_tail_ends_the_file_without_error() {
    let bytes = read_fixture("single/preallocated-tail.dat");
    let scan = scan_file(&bytes[..], file_number(0), KEY, MAGIC);
    let data_length = (bytes.len() - PREALLOCATED_TAIL_SIZE_BYTES) as u64;
    assert_eq!(
        scan.end,
        FileEnd::PreallocatedTail {
            offset_bytes: data_length
        }
    );
    assert_eq!(scan.blocks.len(), file_blocks(0).len());
}

/// A node that has just made its file and stopped before it wrote a block.
#[test]
fn neutral_a_file_of_zeros_holds_no_block_and_is_not_damaged() {
    let zeros = [0; PREALLOCATED_TAIL_SIZE_BYTES];
    let scan = scan_file(&zeros[..], file_number(0), KEY, MAGIC);
    assert_eq!(scan.end, FileEnd::PreallocatedTail { offset_bytes: 0 });
    assert_eq!(scan.blocks, []);
}

#[test]
fn neutral_damage_in_one_file_leaves_the_other_files_whole() {
    let directory = BlockDirectory::open(&data_path("damaged-body"), MAGIC).unwrap();
    let outcomes = directory.scan_all_files();
    let mut blocks = Vec::new();
    for outcome in outcomes {
        blocks.extend(outcome.scan.blocks);
    }
    let order = order_by_header_links(blocks);
    let mut reader = BlockReader::new(&directory);
    let mut failed_locations = Vec::new();
    for indexed in &order.segments[0].blocks {
        let delivered = reader.read_block(indexed).unwrap();
        if let Err(error) = delivered.decode() {
            failed_locations.push(error.location);
        }
    }
    let damaged_offset = record_offsets(&file_blocks(0))[DAMAGED_BODY_RECORD_INDEX];
    assert_eq!(failed_locations.len(), 1);
    assert_eq!(failed_locations[0].record_offset_bytes, damaged_offset);
    assert_eq!(failed_locations[0].file_number, file_number(0));
}

#[test]
fn breaking_hand_built_location_above_consensus_size_is_refused_before_allocating() {
    let directory = BlockDirectory::open(&data_path("obfuscated"), MAGIC).unwrap();
    let mut indexed = directory.scan_one_file(file_number(0)).blocks[0];
    indexed.location.block_size_bytes = u32::MAX;
    let mut reader = BlockReader::new(&directory);
    let error = reader.read_block(&indexed).unwrap_err();
    assert_eq!(
        error.kind,
        DeliveryErrorKind::BlockSizeOutOfRange {
            block_size_bytes: u32::MAX
        }
    );
}

/// A node killed, then started again, has written its last blocks over older ones: a piece of an old block
/// stands after them. The blocks of the fixture, then the end of one of them, then the room kept.
fn after_a_kill(left_behind: &[u8]) -> Vec<u8> {
    let mut plain = obfuscated_file(&file_blocks(0), KEY);
    KEY.apply(&mut plain, 0);
    let written_bytes = plain.len();
    plain.extend_from_slice(left_behind);
    KEY.apply(&mut plain, 0);
    plain.extend([0; PREALLOCATED_TAIL_SIZE_BYTES]);
    assert!(plain.len() > written_bytes);
    plain
}

/// The plain record of a block of the fixture.
fn plain_record(position: usize) -> Vec<u8> {
    let mut record = obfuscated_file(&file_blocks(0)[position..=position], KEY);
    KEY.apply(&mut record, 0);
    record
}

/// Every block is there: the file is read, and what is left behind is said to be so.
#[test]
fn passing_what_a_killed_node_left_behind_its_blocks_is_no_damage() {
    let end_of_an_old_block = plain_record(1)[60..].to_vec();
    let then_another_old_one = [end_of_an_old_block.clone(), plain_record(2)].concat();
    for left_behind in [end_of_an_old_block, then_another_old_one] {
        let scan = scan_file(&after_a_kill(&left_behind)[..], file_number(0), KEY, MAGIC);
        let whole = scan_file(
            &obfuscated_file(&file_blocks(0), KEY)[..],
            file_number(0),
            KEY,
            MAGIC,
        );
        assert_eq!(scan.blocks, whole.blocks);
        let offset_bytes = obfuscated_file(&file_blocks(0), KEY).len() as u64;
        assert_eq!(scan.end, FileEnd::Leftover { offset_bytes });
    }
}

/// Bytes that are no piece of a known block may have been blocks: what the file lost has to be said.
#[test]
fn breaking_a_file_unreadable_up_to_its_end_is_damaged() {
    let records = record_offsets(&file_blocks(0));
    let file = obfuscated_file(&file_blocks(0), KEY);
    let from = usize::try_from(records[2]).unwrap();
    let noise: Vec<u8> = (0..file.len() - from)
        .map(|position| (position * 89 + position / 251).to_le_bytes()[0] | 1)
        .collect();
    let last = usize::try_from(*records.last().unwrap()).unwrap();
    let mut a_byte_lost = file.clone();
    a_byte_lost.remove(from + 100);
    for (what, bytes, blocks_left) in [
        ("noise", [&file[..from], &noise].concat(), 2),
        (
            "noise, then room",
            [&file[..from], &noise, &[0; 5_000]].concat(),
            2,
        ),
        (
            "the last block all ones",
            [&file[..last], &vec![0xff; file.len() - last]].concat(),
            records.len() - 1,
        ),
        // Everything after it is masked by the wrong byte of the key.
        ("a byte lost", a_byte_lost, 3),
    ] {
        let scan = scan_file(&bytes[..], file_number(0), KEY, MAGIC);
        assert_eq!(scan.blocks.len(), blocks_left, "{what}");
        let FileEnd::Damaged(damage) = scan.end else {
            panic!("{what}: {:?}", scan.end);
        };
        assert!(
            matches!(damage.kind, ScanErrorKind::WrongMagic { .. }),
            "{what}: {damage}"
        );
    }
}

/// A piece changed by one bit is no longer that of a known block, whatever follows it.
#[test]
fn breaking_a_piece_with_one_bit_changed_is_damage() {
    let mut end_of_an_old_block = plain_record(1)[60..].to_vec();
    let middle = end_of_an_old_block.len() / 2;
    end_of_an_old_block[middle] ^= 1;
    let scan = scan_file(
        &after_a_kill(&end_of_an_old_block)[..],
        file_number(0),
        KEY,
        MAGIC,
    );
    assert!(matches!(scan.end, FileEnd::Damaged(_)), "{:?}", scan.end);
}

/// Killed twice in the same place, a node leaves a piece for each time.
#[test]
fn derived_the_pieces_of_two_older_writings_are_told_one_after_the_other() {
    let left_behind = [
        &plain_record(1)[60..],
        &plain_record(3)[90..],
        &plain_record(2)[..],
    ]
    .concat();
    let scan = scan_file(&after_a_kill(&left_behind)[..], file_number(0), KEY, MAGIC);
    assert!(
        matches!(scan.end, FileEnd::Leftover { .. }),
        "{:?}",
        scan.end
    );
}

/// A few words in a file that never held a block: too short for one, and left behind by nothing. After the blocks of a file, as few bytes
/// are the end of an older one.
#[test]
fn breaking_a_short_file_that_is_no_block_file_is_damaged() {
    let words = b"the results of the evening\n";
    let scan = scan_file(&words[..], file_number(0), KEY, MAGIC);
    assert_eq!(scan.blocks, []);
    let FileEnd::Damaged(damage) = scan.end else {
        panic!("{:?}", scan.end);
    };
    assert_eq!(damage.offset_bytes, 0);
    assert!(
        matches!(damage.kind, ScanErrorKind::WrongMagic { .. }),
        "{damage}"
    );

    let after_blocks = scan_file(&after_a_kill(words)[..], file_number(0), KEY, MAGIC);
    assert!(
        matches!(after_blocks.end, FileEnd::Leftover { .. }),
        "{:?}",
        after_blocks.end
    );
}

/// Each piece has every block of the file read again: a file made of thousands of them is damaged, not read for hours.
#[test]
fn breaking_more_pieces_than_a_node_leaves_are_damage() {
    let end_of_an_old_block = &plain_record(1)[60..];
    for (count, is_left_behind) in [(8, true), (9, false)] {
        let left_behind = end_of_an_old_block.repeat(count);
        let scan = scan_file(&after_a_kill(&left_behind)[..], file_number(0), KEY, MAGIC);
        assert_eq!(
            matches!(scan.end, FileEnd::Leftover { .. }),
            is_left_behind,
            "{count}: {:?}",
            scan.end
        );
    }
}

/// An old copy of a block whose size has changed: its record would take the block that stands after it, which is nowhere else.
#[test]
fn breaking_an_old_copy_that_would_hide_a_missing_block_is_damage() {
    let end_of_an_old_block = &plain_record(1)[60..];
    let mut unknown = obfuscated_file(&[a_mined_block_of_the_other_file()], KEY);
    KEY.apply(&mut unknown, 0);
    let mut copy = plain_record(2);
    let copy_alone = [end_of_an_old_block, &copy].concat();
    let hiding_size = u32::try_from(copy.len() - RECORD_HEADER_SIZE_BYTES + unknown.len()).unwrap();
    copy[4..8].copy_from_slice(&hiding_size.to_le_bytes());
    let copy_and_missing_block = [end_of_an_old_block, &copy, &unknown].concat();

    let end_of = |left_behind: &[u8]| {
        scan_file(&after_a_kill(left_behind)[..], file_number(0), KEY, MAGIC).end
    };
    assert!(matches!(end_of(&copy_alone), FileEnd::Leftover { .. }));
    let end = end_of(&copy_and_missing_block);
    assert!(matches!(end, FileEnd::Damaged(_)), "{end:?}");
}

/// An old copy that is not the same to the last byte, or that the file does not hold whole, is no copy.
#[test]
fn breaking_an_old_copy_changed_or_cut_is_damage() {
    let end_of_an_old_block = &plain_record(1)[60..];
    let whole = plain_record(2);
    let mut changed = whole.clone();
    *changed.last_mut().unwrap() ^= 1;
    let mut cut = after_a_kill(&[end_of_an_old_block, &whole].concat());
    cut.truncate(cut.len() - PREALLOCATED_TAIL_SIZE_BYTES - 1);

    for file in [after_a_kill(&[end_of_an_old_block, &changed].concat()), cut] {
        let scan = scan_file(&file[..], file_number(0), KEY, MAGIC);
        assert!(matches!(scan.end, FileEnd::Damaged(_)), "{:?}", scan.end);
    }
}

/// The blocks written again had no room left in their file, and are in the next one.
#[test]
fn inverse_a_piece_of_a_block_of_the_next_file_is_no_damage_in_its_folder() {
    let folder =
        test_folders::own_folder().join(format!("leftover-of-next-{}", std::process::id()));
    std::fs::create_dir_all(&folder).unwrap();
    let mut old_record = obfuscated_file(&file_blocks(1)[..1], KEY);
    KEY.apply(&mut old_record, 0);
    let first_file = after_a_kill(&old_record[60..]);
    std::fs::write(folder.join("blk00000.dat"), &first_file).unwrap();
    std::fs::write(folder.join("xor.dat"), KEY.as_bytes()).unwrap();

    let end_of_the_first = || {
        let directory = BlockDirectory::open(&folder, MAGIC).unwrap();
        directory.scan_one_file(file_number(0)).end
    };
    let alone = end_of_the_first();
    std::fs::write(
        folder.join("blk00001.dat"),
        obfuscated_file(&file_blocks(1), KEY),
    )
    .unwrap();
    let beside_the_next = end_of_the_first();
    std::fs::remove_dir_all(&folder).unwrap();

    assert!(matches!(alone, FileEnd::Damaged(_)), "{alone:?}");
    let offset_bytes = obfuscated_file(&file_blocks(0), KEY).len() as u64;
    assert_eq!(beside_the_next, FileEnd::Leftover { offset_bytes });
}

/// The blocks of the fixture were not mined: on regtest, one hash out of two is low enough all the same.
fn a_mined_block_of_the_other_file() -> Vec<u8> {
    let is_mined = |block: &Vec<u8>| {
        let hash = Block::decode_exact(block).unwrap().header.block_hash();
        hash.as_hash().as_bytes().last().unwrap() < &0x7f
    };
    file_blocks(1).into_iter().find(is_mined).unwrap()
}

/// A block that is nowhere else in the file would be missing: that is damage, wherever it stands.
#[test]
fn breaking_a_block_missing_after_what_looks_left_behind_is_damage() {
    let end_of_an_old_block = plain_record(1)[60..].to_vec();
    let mut unknown = obfuscated_file(&[a_mined_block_of_the_other_file()], KEY);
    KEY.apply(&mut unknown, 0);
    // Far enough for the search to cross a piece of the file.
    for distance in [0, 1 << 20, (1 << 20) + 40] {
        let left_behind = [
            end_of_an_old_block.clone(),
            vec![0x33; distance],
            unknown.clone(),
        ]
        .concat();
        let scan = scan_file(&after_a_kill(&left_behind)[..], file_number(0), KEY, MAGIC);
        assert!(
            matches!(scan.end, FileEnd::Damaged(_)),
            "{distance}: {:?}",
            scan.end
        );
    }
}
