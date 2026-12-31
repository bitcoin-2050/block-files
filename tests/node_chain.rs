// Copyright 2026 Mounir R'Quiba
// SPDX-License-Identifier: Apache-2.0

//! The whole chain of a node in one call, and what is said to someone who gave the wrong folder, the wrong
//! network, or the files of a node that prunes.

#![allow(
    clippy::unwrap_used,
    reason = "a failure is the test failure, with its location"
)]

mod common;

use std::error::Error;
use std::fs;
use std::path::{Path, PathBuf};

use bitcoin2050_block_files::{
    BlockDirectory, BlockFileNumber, BlockHash, DirectoryError, NetworkMagic, NodeChain,
    NodeChainError, UndoReader, order_by_header_links,
};
use common::node_folder::test_folders;
use common::{CHAIN_LENGTH, MAGIC, chain_blocks, chain_hashes, data_path, stale_block};

/// A folder of its own, removed at the end.
struct Folder(PathBuf);

impl Folder {
    fn new(name: &str) -> Folder {
        let path =
            test_folders::own_folder().join(format!("node-chain-{name}-{}", std::process::id()));
        fs::remove_dir_all(&path).ok();
        fs::create_dir_all(&path).unwrap();
        Folder(path)
    }

    /// With `files` of the fixture in it.
    fn with(name: &str, files: &[&str]) -> Folder {
        let folder = Folder::new(name);
        for file in files {
            fs::copy(whole_chain_folder().join(file), folder.0.join(file)).unwrap();
        }
        folder
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).ok();
    }
}

fn whole_chain_folder() -> PathBuf {
    data_path("obfuscated")
}

fn refusal(folder: &Path, magic: NetworkMagic) -> NodeChainError {
    NodeChain::open(folder, magic).unwrap_err()
}

#[test]
fn passing_each_block_of_a_node_has_its_height() {
    let chain = NodeChain::open(&whole_chain_folder(), MAGIC).unwrap();
    let mut reader = chain.reader();
    let mut read = Vec::new();
    for (height, block) in chain.blocks() {
        assert_eq!(usize::try_from(height).unwrap(), read.len());
        let delivered = reader.read_block(block).unwrap();
        read.push(delivered.decode().unwrap().to_owned_block());
    }
    assert_eq!(read, chain_blocks());
    let stale: Vec<BlockHash> = chain
        .stale_blocks()
        .iter()
        .map(|block| block.block_hash)
        .collect();
    assert_eq!(stale, [stale_block().block_hash()]);
}

/// The first mistake of a first try. It gave an empty chain, and no error.
#[test]
fn breaking_another_network_is_said() {
    let error = refusal(&whole_chain_folder(), NetworkMagic::MAINNET);
    assert_eq!(
        error,
        NodeChainError::OtherNetwork {
            expected: NetworkMagic::MAINNET,
            found: NetworkMagic::REGTEST,
        }
    );
    assert_eq!(
        error.to_string(),
        "the files are of regtest, not of mainnet"
    );
}

/// The second one: the folder of the node in the place of its folder `blocks`.
#[test]
fn breaking_another_folder_is_said() {
    let above = Folder::new("above");
    let error = refusal(&above.0, MAGIC);
    assert_eq!(
        error,
        NodeChainError::NoBlockFile {
            path: above.0.clone()
        }
    );
    assert_eq!(
        error.to_string(),
        format!(
            "{} has no blk*.dat file: give the folder `blocks` of the node",
            above.0.display()
        )
    );
    let absent = above.0.join("absent");
    assert!(matches!(
        refusal(&absent, MAGIC),
        NodeChainError::Directory(DirectoryError::Unlistable { path, .. }) if path == absent
    ));
}

/// Heights would be wrong.
#[test]
fn breaking_the_files_of_a_node_that_prunes_are_refused() {
    let without_the_first = Folder::with("pruned", &["xor.dat", "blk00001.dat"]);
    let error = refusal(&without_the_first.0, MAGIC);
    let NodeChainError::NotWhole {
        piece_count,
        last_height,
    } = error
    else {
        panic!("{error}");
    };
    assert!(piece_count > 1);
    assert_eq!(last_height, None);
    assert_eq!(
        error.to_string(),
        "the first block of the network is not in the files: the node deletes its old blocks, or blk00000.dat is missing"
    );
}

/// The node is downloading: the block 4, in the other file, has not come yet.
#[test]
fn breaking_a_chain_with_a_block_missing_says_where_it_stops() {
    let without_the_second = Folder::with("missing", &["xor.dat", "blk00000.dat"]);
    let error = refusal(&without_the_second.0, MAGIC);
    let expected = NodeChainError::NotWhole {
        piece_count: 2,
        last_height: Some(3),
    };
    assert_eq!(error, expected);
    assert_eq!(
        error.to_string(),
        "the chain stops at block 3, and other blocks of the files do not follow it: the node is still \
         downloading, or a block is missing"
    );
}

/// The copy of a folder stopped too soon, or left out one file: the chain would end earlier, and a program would believe that it saw everything. The
/// node writes the coins spent beside the blocks that spent them, never alone.
#[test]
fn breaking_the_last_block_file_missing_is_told_by_its_undo_file() {
    let without_the_last = Folder::with("last", &["xor.dat", "blk00000.dat", "rev00000.dat"]);
    fs::rename(
        without_the_last.0.join("rev00000.dat"),
        without_the_last.0.join("rev00001.dat"),
    )
    .unwrap();

    let error = refusal(&without_the_last.0, MAGIC);

    let missing = BlockFileNumber(1);
    assert_eq!(error, NodeChainError::LastFileMissing { missing });
    assert_eq!(
        error.to_string(),
        "blk00001.dat is missing: rev00001.dat, which goes with it, is there"
    );
}

/// The chain would end earlier, and a program would believe that it saw everything.
#[test]
fn breaking_a_damaged_file_is_said() {
    let cut = Folder::with("cut", &["xor.dat", "blk00000.dat", "blk00001.dat"]);
    let path = cut.0.join("blk00001.dat");
    let bytes = fs::read(&path).unwrap();
    fs::write(&path, bytes.get(..bytes.len() / 2).unwrap()).unwrap();
    let error = refusal(&cut.0, MAGIC);
    let NodeChainError::Damaged(damage) = &error else {
        panic!("{error}");
    };
    assert_eq!(damage.file_number.0, 1);
    assert_eq!(error.to_string(), damage.to_string());
    assert_eq!(error.source().unwrap().to_string(), damage.to_string());
}

#[test]
fn inverse_a_block_is_found_by_its_hash_as_by_its_height() {
    let chain = NodeChain::open(&whole_chain_folder(), MAGIC).unwrap();
    for (height, block_hash) in (0_u32..).zip(chain_hashes()) {
        let (found_height, block) = chain.find(&block_hash).unwrap();
        assert_eq!((found_height, block.block_hash), (height, block_hash));
        assert_eq!(chain.block_at(height), Some(block));
    }
    assert_eq!(chain.find(&stale_block().block_hash()), None);
    assert_eq!(chain.block_at(u32::try_from(CHAIN_LENGTH).unwrap()), None);
}

#[test]
fn neutral_the_blocks_are_those_of_the_calls_under_it() {
    let directory = BlockDirectory::open(&whole_chain_folder(), MAGIC).unwrap();
    let files = directory.scan_all_files().into_iter();
    let order = order_by_header_links(files.flat_map(|file| file.scan.blocks).collect());
    let chain = NodeChain::open(&whole_chain_folder(), MAGIC).unwrap();
    let blocks: Vec<_> = chain.blocks().map(|(_, block)| *block).collect();
    assert_eq!(blocks, order.segments.first().unwrap().blocks);
    assert_eq!(chain.stale_blocks(), order.stale_blocks);
    assert_eq!(chain.directory().file_numbers(), directory.file_numbers());
}

/// A signet of one's own has a magic of its own, that no list here knows.
#[test]
fn derived_an_unknown_network_is_named_by_its_bytes() {
    let signet = NetworkMagic::from_bytes([0x0a, 0x03, 0xcf, 0x41]);
    assert_eq!(
        refusal(&whole_chain_folder(), signet).to_string(),
        "the files are of regtest, not of the network [0a, 03, cf, 41]"
    );
}

/// The key is in a file of its own, that whoever copies `blk*.dat` alone forgets.
#[test]
fn breaking_files_copied_without_their_key_are_refused_with_what_is_missing() {
    let folder = test_folders::own_folder().join(format!("without-key-{}", std::process::id()));
    fs::create_dir_all(&folder).unwrap();
    let source = whole_chain_folder();
    fs::copy(source.join("blk00000.dat"), folder.join("blk00000.dat")).unwrap();
    let error = refusal(&folder, MAGIC);
    fs::remove_dir_all(&folder).unwrap();
    assert!(matches!(error, NodeChainError::OtherNetwork { .. }));
    let said = error.to_string();
    assert!(said.ends_with(
        "not of regtest. Were they copied without the file xor.dat of their folder? It holds the key that masks them"
    ), "{said}");
}

/// Every block but the first, which spends nothing and has no record.
#[test]
fn passing_the_coins_spent_are_read_beside_the_blocks() {
    let chain = NodeChain::open(&data_path("node"), NetworkMagic::REGTEST).unwrap();
    let mut undos = chain.undo_reader();
    let directory = BlockDirectory::open(&data_path("node"), NetworkMagic::REGTEST).unwrap();
    let mut undos_of_the_folder = UndoReader::new(&directory);
    for (height, block) in chain.blocks().skip(1) {
        let record = undos.read_undo(block).unwrap().bytes.to_vec();
        let expected = undos_of_the_folder.read_undo(block).unwrap();
        assert_eq!(record, expected.bytes, "{height}");
    }
}
