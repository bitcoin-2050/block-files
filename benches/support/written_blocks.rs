// Copyright 2026 Mounir R'Quiba
// SPDX-License-Identifier: Apache-2.0

//! A `blocks` directory as a node writes it: masked files, blocks out of order, each with the Merkle root of its
//! transactions. With another root, the crate would take the last block of each file for one that a node is still writing,
//! and wait for its end.

use std::fs;
use std::path::{Path, PathBuf};

use bitcoin::constants::genesis_block;
use bitcoin2050_block_files::{NetworkMagic, ObfuscationKey, encode_record};
use bitcoin2050_primitives::{
    Block, BlockHash, BlockHeader, Hash256, MerkleRoot, OutPoint, SerializedAmount, Transaction,
    TransactionEncoding, TransactionInput, TransactionOutput, Txid, Witness,
};

pub(crate) const KEY: ObfuscationKey =
    ObfuscationKey::from_bytes([0x5a, 0x13, 0xc7, 0x02, 0x9e, 0x44, 0xb1, 0x6d]);

/// One more file starts after this many blocks.
const BLOCKS_PER_FILE: usize = 5_000;
/// The usual size of a signature and its key, then of an output script.
const SCRIPT_SIG_BYTES: usize = 107;
const SCRIPT_PUBKEY_BYTES: usize = 25;
const REGTEST_BITS: u32 = 0x207f_ffff;

/// A directory of the system's temporary one, removed at the end.
pub(crate) struct WrittenBlocks {
    path: PathBuf,
}

impl WrittenBlocks {
    /// The genesis block of regtest, then blocks up to `block_count`, each of
    /// `transaction_count` transactions; every second block is written before its parent.
    pub(crate) fn new(name: &str, block_count: usize, transaction_count: usize) -> WrittenBlocks {
        let directory_name = format!("block-files-{}-{name}", std::process::id());
        let path = std::env::temp_dir().join(directory_name);
        fs::create_dir_all(&path).unwrap();
        fs::write(path.join("xor.dat"), KEY.as_bytes()).unwrap();

        let mut blocks = chain(block_count, transaction_count);
        let (pairs, _unpaired_block) = blocks.as_chunks_mut::<2>();
        for pair in pairs.iter_mut().skip(1) {
            pair.swap(0, 1);
        }
        for (file_index, file_blocks) in blocks.chunks(BLOCKS_PER_FILE).enumerate() {
            write_file(&path.join(format!("blk{file_index:05}.dat")), file_blocks);
        }
        WrittenBlocks { path }
    }

    pub(crate) fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for WrittenBlocks {
    fn drop(&mut self) {
        // Left in the temporary directory when it cannot be removed: the system empties it.
        fs::remove_dir_all(&self.path).ok();
    }
}

fn write_file(path: &Path, blocks: &[Vec<u8>]) {
    let mut file = Vec::new();
    for block in blocks {
        file.extend(encode_record(NetworkMagic::REGTEST, block).unwrap());
    }
    KEY.apply(&mut file, 0);
    fs::write(path, file).unwrap();
}

/// The encoded blocks, each the child of the one before.
fn chain(block_count: usize, transaction_count: usize) -> Vec<Vec<u8>> {
    let genesis = genesis_block(bitcoin::Network::Regtest);
    let genesis_bytes = bitcoin::consensus::serialize(&genesis);
    let mut parent_hash = Block::decode_exact(&genesis_bytes).unwrap().block_hash();
    let mut blocks = vec![genesis_bytes];
    for height in 1..block_count {
        let block = child_of(parent_hash, height, transaction_count);
        parent_hash = block.block_hash();
        blocks.push(block.encode(TransactionEncoding::WithWitness));
    }
    blocks
}

fn child_of(previous_block_hash: BlockHash, height: usize, transaction_count: usize) -> Block {
    let height = u32::try_from(height).unwrap();
    let mut transactions = Vec::with_capacity(transaction_count);
    for index in 0..u32::try_from(transaction_count).unwrap() {
        transactions.push(transaction(height, index));
    }
    let mut block = Block {
        header: BlockHeader {
            version: 4,
            previous_block_hash,
            merkle_root: MerkleRoot::default(),
            time: height,
            bits: REGTEST_BITS,
            nonce: height,
        },
        transactions,
    };
    block.header.merkle_root = block.compute_merkle_root().root();
    block
}

fn transaction(height: u32, index: u32) -> Transaction {
    let previous_txid = Txid::from_hash(Hash256::double_sha256(&height.to_le_bytes()));
    let output = TransactionOutput {
        value: SerializedAmount(1_000),
        script_pubkey: vec![0x51; SCRIPT_PUBKEY_BYTES].into(),
    };
    Transaction {
        version: 2,
        inputs: vec![TransactionInput {
            previous_output: OutPoint {
                txid: previous_txid,
                output_index: index,
            },
            script_sig: vec![0x51; SCRIPT_SIG_BYTES],
            sequence: u32::MAX,
            witness: Witness::default(),
        }],
        outputs: vec![output.clone(), output],
        lock_time: 0,
    }
}
