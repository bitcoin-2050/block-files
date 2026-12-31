// Copyright 2026 Mounir R'Quiba
// SPDX-License-Identifier: Apache-2.0

//! The files of a node that is writing them: what is half written when it is read is no damage.

#![allow(
    clippy::unwrap_used,
    clippy::indexing_slicing,
    reason = "a failure is the test failure, with its location"
)]

mod common;

use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::thread;
use std::time::{Duration, Instant, SystemTime};

use bitcoin2050_block_files::{
    BlockDirectory, BlockFileNumber, FileEnd, IndexedBlock, NodeChain, UndoErrorKind, UndoReader,
    encode_undo_record,
};
use bitcoin2050_primitives::{Block, TransactionEncoding};
use common::node_folder::test_folders;
use common::{KEY, MAGIC, chain_blocks, obfuscated_file};

/// The zeros a node keeps at the end of the file it writes, for the next blocks.
const KEPT_ROOM_BYTES: usize = 5_000;
/// How long the node of these tests stops in the middle of a record.
const HALF_WRITTEN_FOR: Duration = Duration::from_millis(200);
const NOTHING_SPENT: &[u8] = &[0];

/// The folder of a node whose first files hold the chain of the fixture.
struct NodeFolder(PathBuf);

impl NodeFolder {
    fn new(name: &str) -> NodeFolder {
        let path =
            test_folders::own_folder().join(format!("running-node-{name}-{}", std::process::id()));
        fs::remove_dir_all(&path).ok();
        fs::create_dir_all(&path).unwrap();
        fs::write(path.join("xor.dat"), KEY.as_bytes()).unwrap();
        NodeFolder(path)
    }

    fn block_file(&self) -> PathBuf {
        self.0.join("blk00000.dat")
    }

    fn undo_file(&self) -> PathBuf {
        self.0.join("rev00000.dat")
    }
}

impl Drop for NodeFolder {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).ok();
    }
}

/// The block file of the fixture chain, masked, without the room after it.
fn masked_blocks() -> Vec<u8> {
    let blocks = chain_blocks();
    let encoded = blocks
        .iter()
        .map(|block| block.encode(TransactionEncoding::WithWitness));
    obfuscated_file(&encoded.collect::<Vec<_>>(), KEY)
}

/// The undo file of the same chain: the first block has no record.
fn masked_undo() -> Vec<u8> {
    let mut records = Vec::new();
    for block in &chain_blocks()[1..] {
        let previous_block_hash = &block.header.previous_block_hash;
        records.extend(encode_undo_record(MAGIC, previous_block_hash, NOTHING_SPENT).unwrap());
    }
    KEY.apply(&mut records, 0);
    records
}

/// `bytes` with only the first `written_bytes` of them written, and zeros after, as in a file whose room is
/// kept before it is filled.
fn half_written(bytes: &[u8], written_bytes: usize) -> Vec<u8> {
    let mut file = bytes[..written_bytes].to_vec();
    file.resize(bytes.len() + KEPT_ROOM_BYTES, 0);
    file
}

/// Writes `bytes` at the start of the file at `path`, over what is there. A node never empties a file to write it again: whoever
/// opens it at that moment would find no block at all.
fn write_in_place(path: &Path, bytes: &[u8]) {
    let mut options = File::options();
    let opened = options.write(true).create(true).truncate(false).open(path);
    opened.unwrap().write_all(bytes).unwrap();
}

/// Writes the file at `path` up to `written_bytes`, and the rest later, while `read` reads it.
fn read_while_written<Reading>(
    path: &Path,
    bytes: &[u8],
    written_bytes: usize,
    read: impl FnOnce() -> Reading,
) -> Reading {
    write_in_place(path, &half_written(bytes, written_bytes));
    thread::scope(|scope| {
        scope.spawn(|| {
            thread::sleep(HALF_WRITTEN_FOR);
            write_in_place(path, &half_written(bytes, bytes.len()));
        });
        read()
    })
}

/// The blocks as a program reads them, as soon as the chain is open.
fn blocks_of(chain: &NodeChain) -> Vec<Block> {
    let mut reader = chain.reader();
    let mut blocks = Vec::new();
    for (_, block) in chain.blocks() {
        let delivered = reader.read_block(block).unwrap();
        blocks.push(delivered.decode().unwrap().to_owned_block());
    }
    blocks
}

fn last_record_bytes() -> usize {
    let last: Block = chain_blocks().pop().unwrap();
    8 + last.encode(TransactionEncoding::WithWitness).len()
}

/// Whatever part of the last block is written when the files are opened, the whole chain is given.
#[test]
fn passing_a_block_half_written_is_waited_for() {
    let bytes = masked_blocks();
    let record_start = bytes.len() - last_record_bytes();
    let cuts = [1, 4, 8, 50, 100, last_record_bytes() - 1];
    thread::scope(|scope| {
        for cut in cuts {
            let bytes = &bytes;
            scope.spawn(move || {
                let folder = NodeFolder::new(&format!("half-block-{cut}"));

                let blocks =
                    read_while_written(&folder.block_file(), bytes, record_start + cut, || {
                        NodeChain::open(&folder.0, MAGIC).map(|chain| blocks_of(&chain))
                    });

                assert_eq!(blocks, Ok(chain_blocks()), "cut at {cut}");
            });
        }
    });
}

/// The coins that the last block spent come a moment after it.
#[test]
fn inverse_the_coins_spent_are_waited_for_as_the_block_is() {
    let folder = NodeFolder::new("half-undo");
    let undo = masked_undo();
    fs::write(folder.block_file(), masked_blocks()).unwrap();
    let chain = NodeChain::open(&folder.0, MAGIC).unwrap();
    let mut reader = chain.undo_reader();
    let (_, last_block) = chain.blocks().next_back().unwrap();

    let coins = read_while_written(&folder.undo_file(), &undo, undo.len() - 20, || {
        reader.read_undo(last_block).map(|read| read.bytes.to_vec())
    });

    assert_eq!(coins.unwrap(), NOTHING_SPENT);
}

/// What the node wrote since the last question is found by the same reader.
#[test]
fn derived_a_reader_follows_a_node_that_goes_on() {
    let folder = NodeFolder::new("goes-on");
    let undo = masked_undo();
    let one_record = undo.len() / (chain_blocks().len() - 1);
    fs::write(folder.block_file(), masked_blocks()).unwrap();
    let chain = NodeChain::open(&folder.0, MAGIC).unwrap();
    let mut reader = chain.undo_reader();

    fs::write(folder.undo_file(), &undo[..undo.len() - one_record]).unwrap();
    let blocks: Vec<&IndexedBlock> = chain.blocks().map(|(_, block)| block).collect();
    let (last_block, before) = blocks.split_last().unwrap();
    for block in before {
        reader.read_undo(block).unwrap();
    }
    fs::write(folder.undo_file(), &undo).unwrap();

    assert_eq!(reader.read_undo(last_block).unwrap().bytes, NOTHING_SPENT);
}

/// Damage stays damage: the file that nobody mends is refused, with its place.
#[test]
fn breaking_a_damage_that_stays_is_said() {
    let folder = NodeFolder::new("stays");
    let mut bytes = masked_blocks();
    let record_start = bytes.len() - last_record_bytes();
    bytes[record_start] ^= 0xff;
    fs::write(folder.block_file(), &bytes).unwrap();

    let error = NodeChain::open(&folder.0, MAGIC).unwrap_err().to_string();

    let place = format!("blk00000.dat at byte {record_start}: ");
    assert!(error.starts_with(&place), "{error}");
}

/// The files of a stopped node are never waited for: an old damage is said at once.
#[test]
fn neutral_the_files_of_a_stopped_node_are_read_at_once() {
    let folder = NodeFolder::new("stopped");
    let bytes = masked_blocks();
    fs::write(folder.block_file(), &bytes[..bytes.len() - 1]).unwrap();
    fs::write(folder.undo_file(), masked_undo()).unwrap();
    let an_hour_ago = SystemTime::now() - Duration::from_secs(3_600);
    for path in [folder.block_file(), folder.undo_file()] {
        let file = File::options().write(true).open(path).unwrap();
        file.set_modified(an_hour_ago).unwrap();
    }
    let directory = BlockDirectory::open(&folder.0, MAGIC).unwrap();

    let started = Instant::now();
    let scan = directory.scan_one_file(BlockFileNumber(0));
    // The block after the last one: the node has not written what it spent.
    let next_block = IndexedBlock {
        previous_block_hash: chain_blocks().last().unwrap().block_hash(),
        ..scan.blocks[2]
    };
    let refusal = UndoReader::new(&directory)
        .read_undo(&next_block)
        .unwrap_err();

    assert!(matches!(scan.end, FileEnd::Damaged(_)));
    assert_eq!(refusal.kind, UndoErrorKind::NoRecord);
    let elapsed = started.elapsed();
    assert!(elapsed < Duration::from_secs(1), "{elapsed:?}");
}

#[cfg(unix)]
fn pipe_at(path: PathBuf) -> PathBuf {
    let made = std::process::Command::new("mkfifo").arg(&path).status();
    assert!(made.unwrap().success());
    path
}

/// A pipe, or a folder, that has the name of a block file. To open a pipe is to wait for whoever writes in it.
#[test]
fn breaking_a_name_that_is_not_that_of_a_file_is_refused_at_once() {
    let node = NodeFolder::new("not-a-file");
    let directory = BlockDirectory::open(&node.0, MAGIC).unwrap();
    let folder = node.0.join("blk00007.dat");
    fs::create_dir(&folder).unwrap();
    #[cfg(unix)]
    let not_files = [folder, pipe_at(node.0.join("blk00008.dat"))];
    #[cfg(not(unix))]
    let not_files = [folder];

    for (number, path) in (7..).zip(&not_files) {
        let refused = directory.open_file(BlockFileNumber(number)).unwrap_err();

        assert_eq!(
            refused.to_string(),
            "not a file: a pipe, a folder or a device has this name",
            "{}",
            path.display()
        );
    }
}
