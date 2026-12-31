// Copyright 2026 Mounir R'Quiba
// SPDX-License-Identifier: Apache-2.0

//! The coins each block spent, read from the files of a node and from files damaged on purpose.

#![allow(
    clippy::unwrap_used,
    clippy::indexing_slicing,
    reason = "test helpers on small fixed files: a failure is the test failure, with its location"
)]

mod common;

use std::collections::HashMap;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use bitcoin2050_block_files::{
    BlockDirectory, BlockFileNumber, BlockReader, IndexedBlock, MAX_UNDO_SIZE_BYTES, NetworkMagic,
    ObfuscationKey, RECORD_HEADER_SIZE_BYTES, ScanErrorKind, SpentCoin, UndoErrorKind, UndoReader,
    UndoSizeError, encode_record, encode_undo_record, order_by_header_links,
};
use bitcoin2050_primitives::{Block, OutPoint, TransactionEncoding};
use common::node_folder::test_folders;
use common::{
    KEY, MAGIC, STALE_PARENT_HEIGHT, chain_blocks, data_path, obfuscated_file, stale_block,
};

/// Blocks in the files of the node.
const NODE_BLOCK_COUNT: usize = 231;
/// The coins their transactions spend.
const NODE_SPENT_COUNT: usize = 1_762;
/// Size of the checksum that ends each record.
const CHECKSUM_SIZE_BYTES: usize = 32;
/// The coins of a block that spends nothing.
const NOTHING_SPENT: &[u8] = &[0];

/// A folder of its own for one test, removed at the end.
struct TemporaryDirectory {
    path: PathBuf,
}

impl TemporaryDirectory {
    fn new(test_name: &str) -> TemporaryDirectory {
        let name = format!("block-files-{}-{test_name}", std::process::id());
        let path = test_folders::own_folder().join(name);
        fs::create_dir_all(&path).unwrap();
        TemporaryDirectory { path }
    }

    fn write(&self, file_name: &str, bytes: &[u8]) {
        fs::write(self.path.join(file_name), bytes).unwrap();
    }
}

impl Drop for TemporaryDirectory {
    fn drop(&mut self) {
        // The folder is in the temporary folder of the system: one left behind harms nothing.
        fs::remove_dir_all(&self.path).unwrap_or_default();
    }
}

fn node_path() -> PathBuf {
    data_path("node")
}

fn open(path: &Path) -> BlockDirectory {
    BlockDirectory::open(path, NetworkMagic::REGTEST).unwrap()
}

/// The blocks of the chain, first to last.
fn chain_of(directory: &BlockDirectory) -> Vec<IndexedBlock> {
    let files = directory.scan_all_files().into_iter();
    let order = order_by_header_links(files.flat_map(|file| file.scan.blocks).collect());
    assert_eq!(order.segments.len(), 1);
    order.segments[0].blocks.clone()
}

fn decoded(reader: &mut BlockReader<'_>, block: &IndexedBlock) -> Block {
    Block::decode_exact(reader.read_block(block).unwrap().bytes).unwrap()
}

/// The coins that each block spends, found by following the chain from its first block.
fn coins_looked_up(directory: &BlockDirectory) -> Vec<Vec<Vec<SpentCoin>>> {
    let mut reader = BlockReader::new(directory);
    let mut unspent: HashMap<OutPoint, SpentCoin> = HashMap::new();
    let mut spent_by_block = Vec::new();
    for (height, indexed) in (0..).zip(chain_of(directory)) {
        let mut spent_by_transaction = Vec::new();
        for (index, transaction) in decoded(&mut reader, &indexed)
            .transactions
            .iter()
            .enumerate()
        {
            if index > 0 {
                let inputs = transaction.inputs.iter();
                let spent = inputs.map(|input| unspent.remove(&input.previous_output).unwrap());
                spent_by_transaction.push(spent.collect());
            }
            for (output_index, output) in (0..).zip(&transaction.outputs) {
                let coin = SpentCoin {
                    height,
                    is_coinbase: index == 0,
                    amount_sats: u64::try_from(output.value.0).unwrap(),
                    script_pubkey: output.script_pubkey.to_vec(),
                };
                unspent.insert(
                    OutPoint {
                        txid: transaction.txid(),
                        output_index,
                    },
                    coin,
                );
            }
        }
        spent_by_block.push(spent_by_transaction);
    }
    spent_by_block
}

/// The record of each block of the node, in the order of the chain.
fn undo_of_each_block(path: &Path) -> Vec<Vec<u8>> {
    let directory = open(path);
    let mut reader = UndoReader::new(&directory);
    let blocks = chain_of(&directory);
    let records = blocks
        .iter()
        .map(|block| reader.read_undo(block).unwrap().bytes.to_vec());
    records.collect()
}

/// The files of the node, unmasked.
fn plain_node_file(file_name: &str) -> Vec<u8> {
    let key_bytes = fs::read(node_path().join("xor.dat")).unwrap();
    let key = ObfuscationKey::from_bytes(key_bytes.try_into().unwrap());
    let mut bytes = fs::read(node_path().join(file_name)).unwrap();
    key.apply(&mut bytes, 0);
    bytes
}

/// A folder with the fixture chain in one block file, the stale block after it, and the undo file
/// given.
fn fixture_directory(test_name: &str, undo_file: Option<&[u8]>) -> TemporaryDirectory {
    let directory = TemporaryDirectory::new(test_name);
    let mut blocks = chain_blocks();
    blocks.push(stale_block());
    let encoded = blocks
        .iter()
        .map(|block| block.encode(TransactionEncoding::WithWitness));
    directory.write("xor.dat", KEY.as_bytes());
    directory.write(
        "blk00000.dat",
        &obfuscated_file(&encoded.collect::<Vec<_>>(), KEY),
    );
    if let Some(undo_file) = undo_file {
        let mut masked = undo_file.to_vec();
        KEY.apply(&mut masked, 0);
        directory.write("rev00000.dat", &masked);
    }
    directory
}

/// The record a node writes for the block at each of `heights` of the fixture chain, in this order.
fn undo_records(heights: impl IntoIterator<Item = usize>) -> Vec<Vec<u8>> {
    let blocks = chain_blocks();
    let records = heights.into_iter().map(|height| {
        let previous_block_hash = blocks[height].header.previous_block_hash;
        encode_undo_record(MAGIC, &previous_block_hash, NOTHING_SPENT).unwrap()
    });
    records.collect()
}

/// Why the block at `height` of the fixture chain cannot be given its coins.
fn refusal(directory: &TemporaryDirectory, height: usize) -> UndoErrorKind {
    let opened = open(&directory.path);
    let block = chain_of(&opened)[height];
    let error = UndoReader::new(&opened).read_undo(&block).unwrap_err();
    assert_eq!(error.block_hash, block.block_hash);
    assert_eq!(error.file_number, BlockFileNumber(0));
    error.kind
}

#[test]
fn passing_each_block_of_a_node_has_the_coins_that_its_inputs_spend() {
    let directory = open(&node_path());
    let blocks = chain_of(&directory);
    let mut reader = UndoReader::new(&directory);

    let mut spent_by_block = Vec::new();
    for block in &blocks {
        let undo = reader.read_undo(block).unwrap();
        assert_eq!(undo.block, *block);
        spent_by_block.push(undo.decode().unwrap());
    }

    assert_eq!(blocks.len(), NODE_BLOCK_COUNT);
    let spent_count: usize = spent_by_block.iter().flatten().map(Vec::len).sum();
    assert_eq!(spent_count, NODE_SPENT_COUNT);
    assert_eq!(spent_by_block, coins_looked_up(&directory));
}

#[test]
fn passing_the_first_block_of_a_chain_spends_nothing() {
    let directory = open(&node_path());
    let first = chain_of(&directory)[0];
    let mut reader = UndoReader::new(&directory);

    let undo = reader.read_undo(&first).unwrap();

    assert_eq!(undo.bytes, NOTHING_SPENT);
    assert_eq!(undo.decode(), Ok(Vec::new()));
}

/// A node that shuts down badly, then starts again, may write the records in another order.
#[test]
fn passing_records_in_any_order_are_found() {
    let records = undo_records([5, 2, 9, 1, 4, 3, 8, 7, 6]).concat();
    let directory = fixture_directory("any-order", Some(&records));

    let undo = undo_of_each_block(&directory.path);

    assert_eq!(undo, vec![NOTHING_SPENT.to_vec(); chain_blocks().len()]);
}

#[test]
fn breaking_a_block_never_added_to_the_chain_has_no_record() {
    let records = undo_records(1..chain_blocks().len()).concat();
    let directory = fixture_directory("stale", Some(&records));
    let opened = open(&directory.path);
    let files = opened.scan_all_files().into_iter();
    let order = order_by_header_links(files.flat_map(|file| file.scan.blocks).collect());
    let mut reader = UndoReader::new(&opened);

    // Its coinbase-only sibling follows the same block and spends nothing either: one record would do
    // for both. The stale block has a parent of its own here.
    let mut stale = order.stale_blocks[0];
    stale.previous_block_hash = stale.block_hash;
    let refused = reader.read_undo(&stale).unwrap_err();

    assert_eq!(refused.kind, UndoErrorKind::NoRecord);
    // The blocks of the chain are still found.
    for block in &order.segments[0].blocks {
        assert_eq!(reader.read_undo(block).unwrap().bytes, NOTHING_SPENT);
    }
}

/// One bit of one coin: its checksum tells, and the other blocks are still read.
#[test]
fn breaking_a_changed_coin_is_not_delivered() {
    let directory = TemporaryDirectory::new("changed-coin");
    let blocks = chain_of(&open(&node_path()));
    let undo = undo_of_each_block(&node_path());
    let changed_height = undo.iter().position(|record| record.len() > 100).unwrap();
    let mut undo_file = plain_node_file("rev00000.dat");
    let record_offset: usize = undo[1..changed_height]
        .iter()
        .map(|record| RECORD_HEADER_SIZE_BYTES + record.len() + CHECKSUM_SIZE_BYTES)
        .sum();
    undo_file[record_offset + RECORD_HEADER_SIZE_BYTES + 50] ^= 1;
    directory.write("blk00000.dat", &plain_node_file("blk00000.dat"));
    directory.write("rev00000.dat", &undo_file);
    let opened = open(&directory.path);
    let mut reader = UndoReader::new(&opened);

    for (height, block) in blocks.iter().enumerate() {
        let delivered = reader.read_undo(block).map(|found| found.bytes.to_vec());
        if height == changed_height {
            assert!(matches!(
                delivered.unwrap_err().kind,
                UndoErrorKind::NoRecord | UndoErrorKind::DamagedFile { .. }
            ));
        } else {
            assert_eq!(delivered.as_ref(), Ok(&undo[height]), "height {height}");
        }
    }
}

/// The only byte of such a record: its checksum is still that of a block that spends nothing.
#[test]
fn breaking_a_changed_record_of_a_block_that_spends_nothing_is_not_delivered() {
    let mut record = undo_records([1]).concat();
    record[RECORD_HEADER_SIZE_BYTES] ^= 1;
    let directory = fixture_directory("changed-count", Some(&record));

    assert_eq!(refusal(&directory, 1), UndoErrorKind::NoRecord);
}

#[test]
fn breaking_a_missing_undo_file_is_said() {
    let directory = fixture_directory("missing", None);

    assert_eq!(
        refusal(&directory, 1),
        UndoErrorKind::Unreadable {
            reason: io::ErrorKind::NotFound
        }
    );
}

/// The records before the damage are given; for the others, the damage and its place.
#[test]
fn breaking_a_file_damaged_in_its_middle_says_where() {
    let records = undo_records(1..chain_blocks().len());
    let damaged_offset = records[..4].concat().len();
    let mut undo_file = records.concat();
    undo_file[damaged_offset] ^= 0xff;
    let directory = fixture_directory("damaged", Some(&undo_file));
    let opened = open(&directory.path);

    let before = UndoReader::new(&opened)
        .read_undo(&chain_of(&opened)[4])
        .map(|undo| undo.bytes.to_vec());

    assert_eq!(before, Ok(NOTHING_SPENT.to_vec()));
    let mut found = *MAGIC.as_bytes();
    found[0] ^= 0xff;
    assert_eq!(
        refusal(&directory, 5),
        UndoErrorKind::DamagedFile {
            offset_bytes: damaged_offset as u64,
            damage: ScanErrorKind::WrongMagic { found },
        }
    );
}

#[test]
fn breaking_a_size_that_no_coins_have_is_refused_before_it_is_read() {
    for announced_size_bytes in [0, MAX_UNDO_SIZE_BYTES + 1] {
        let mut record = undo_records([1]).concat();
        let size_offset = MAGIC.as_bytes().len();
        record[size_offset..RECORD_HEADER_SIZE_BYTES]
            .copy_from_slice(&announced_size_bytes.to_le_bytes());
        let directory = fixture_directory(&format!("size-{announced_size_bytes}"), Some(&record));

        assert_eq!(
            refusal(&directory, 1),
            UndoErrorKind::DamagedFile {
                offset_bytes: 0,
                damage: ScanErrorKind::UndoSizeOutOfRange {
                    announced_size_bytes
                },
            }
        );
    }
}

/// The checksum counts: a record cut inside it is not whole.
#[test]
fn breaking_a_record_cut_inside_its_checksum_is_truncated() {
    let mut record = undo_records([1]).concat();
    let needed_bytes = record.len() as u64;
    record.pop();
    let directory = fixture_directory("cut", Some(&record));

    assert_eq!(
        refusal(&directory, 1),
        UndoErrorKind::DamagedFile {
            offset_bytes: 0,
            damage: ScanErrorKind::TruncatedRecord {
                needed_bytes,
                available_bytes: needed_bytes - 1,
            },
        }
    );
}

/// A header alone passes for a block until its transactions are counted.
#[test]
fn breaking_a_block_without_a_count_of_transactions_is_said() {
    let directory = fixture_directory("no-count", Some(&undo_records([2]).concat()));
    let opened = open(&directory.path);
    let mut block = chain_of(&opened)[1];
    let header_size_bytes = 80;
    block.location.block_size_bytes = header_size_bytes;

    let error = UndoReader::new(&opened).read_undo(&block).unwrap_err();

    assert_eq!(
        error.kind,
        UndoErrorKind::BlockUnreadable {
            reason: io::ErrorKind::InvalidData
        }
    );
}

#[test]
fn breaking_coins_of_no_bytes_are_not_encoded() {
    let previous_block_hash = chain_blocks()[0].block_hash();

    assert_eq!(
        encode_undo_record(MAGIC, &previous_block_hash, &[]),
        Err(UndoSizeError { undo_size_bytes: 0 })
    );
}

/// Older nodes write no key: the same files, not masked, give the same coins.
#[test]
fn neutral_the_mask_changes_nothing() {
    let directory = TemporaryDirectory::new("no-mask");
    directory.write("blk00000.dat", &plain_node_file("blk00000.dat"));
    directory.write("rev00000.dat", &plain_node_file("rev00000.dat"));

    assert_eq!(
        undo_of_each_block(&directory.path),
        undo_of_each_block(&node_path())
    );
}

/// The record after the last one found is tried first: along a chain, no block file is opened and no
/// record is looked for.
#[test]
fn neutral_the_blocks_that_follow_one_already_found_need_only_the_undo_file() {
    let undo = undo_of_each_block(&node_path());
    let first_to_spend = undo.iter().position(|coins| coins != NOTHING_SPENT);
    let after_the_first_to_spend = first_to_spend.unwrap() + 1;
    let after_one_that_spends_nothing = 11;
    for next_height in [after_one_that_spends_nothing, after_the_first_to_spend] {
        let directory = TemporaryDirectory::new(&format!("next-{next_height}"));
        directory.write("blk00000.dat", &plain_node_file("blk00000.dat"));
        directory.write("rev00000.dat", &plain_node_file("rev00000.dat"));
        let opened = open(&directory.path);
        let blocks = chain_of(&opened);
        let mut reader = UndoReader::new(&opened);
        reader.read_undo(&blocks[next_height - 1]).unwrap();

        fs::remove_file(directory.path.join("blk00000.dat")).unwrap();

        for height in next_height..next_height + 3 {
            let found = reader.read_undo(&blocks[height]).unwrap();
            assert_eq!(found.bytes, undo[height], "height {height}");
        }
    }
}

/// Last to first, then every third block: the records are the same.
#[test]
fn inverse_blocks_asked_in_another_order_get_the_same_coins() {
    let expected = undo_of_each_block(&node_path());
    let directory = open(&node_path());
    let blocks = chain_of(&directory);
    let mut reader = UndoReader::new(&directory);

    let last_to_first = (0..blocks.len()).rev();
    let every_third = (0..blocks.len()).step_by(3);
    for height in last_to_first.chain(every_third) {
        let undo = reader.read_undo(&blocks[height]).unwrap();
        assert_eq!(undo.bytes, expected[height], "height {height}");
    }
}

/// The records read, written again one after the other, are the file of the node.
#[test]
fn inverse_records_written_again_give_the_file_of_the_node() {
    let blocks = chain_of(&open(&node_path()));
    let undo = undo_of_each_block(&node_path());
    let mut rewritten = Vec::new();
    for (block, coins) in blocks.iter().zip(&undo).skip(1) {
        rewritten.extend(encode_undo_record(MAGIC, &block.previous_block_hash, coins).unwrap());
    }

    let node_file = plain_node_file("rev00000.dat");
    assert_eq!(rewritten, node_file[..rewritten.len()]);
}

/// Two blocks that follow the same one and spend nothing have the same record.
#[test]
fn derived_siblings_that_spend_nothing_share_a_record() {
    let sibling = stale_block();
    let on_the_chain = &chain_blocks()[STALE_PARENT_HEIGHT + 1];
    assert_eq!(
        sibling.header.previous_block_hash,
        on_the_chain.header.previous_block_hash
    );
    let directory = fixture_directory(
        "siblings",
        Some(&undo_records([STALE_PARENT_HEIGHT + 1]).concat()),
    );
    let opened = open(&directory.path);
    let files = opened.scan_all_files().into_iter();
    let blocks: Vec<IndexedBlock> = files.flat_map(|file| file.scan.blocks).collect();
    let mut reader = UndoReader::new(&opened);

    for block in blocks {
        let is_a_sibling = block.previous_block_hash == sibling.header.previous_block_hash;
        if is_a_sibling {
            assert_eq!(reader.read_undo(&block).unwrap().bytes, NOTHING_SPENT);
        }
    }
}

/// What a block takes in fees is what its coins hold and its outputs do not: here, with the reward, the
/// whole of its first transaction.
#[test]
fn derived_the_coins_and_the_outputs_give_the_fees_of_each_block() {
    const HALVING_INTERVAL: usize = 150;
    const FIRST_SUBSIDY_SATS: u64 = 5_000_000_000;
    let directory = open(&node_path());
    let mut blocks = BlockReader::new(&directory);
    let mut undos = UndoReader::new(&directory);

    for (height, indexed) in chain_of(&directory).iter().enumerate() {
        let coins = undos.read_undo(indexed).unwrap().decode().unwrap();
        let spent_sats: u64 = coins.iter().flatten().map(|coin| coin.amount_sats).sum();
        let block = decoded(&mut blocks, indexed);
        let outputs = block.transactions.iter().flat_map(|one| &one.outputs);
        let created_sats: i64 = outputs.map(|output| output.value.0).sum();

        let subsidy_sats = FIRST_SUBSIDY_SATS >> (height / HALVING_INTERVAL);
        let created_sats = u64::try_from(created_sats).unwrap();
        assert_eq!(created_sats, spent_sats + subsidy_sats, "height {height}");
    }
}

/// A record frames any coins the way a block record frames a block, with 32 bytes more.
#[test]
fn derived_an_undo_record_is_a_block_record_and_a_checksum() {
    let previous_block_hash = chain_blocks()[0].block_hash();
    let content = vec![7; 100];

    let undo_record = encode_undo_record(MAGIC, &previous_block_hash, &content).unwrap();

    let block_record = encode_record(MAGIC, &content).unwrap();
    assert_eq!(undo_record.len(), block_record.len() + CHECKSUM_SIZE_BYTES);
    assert!(undo_record.starts_with(&block_record));
}
