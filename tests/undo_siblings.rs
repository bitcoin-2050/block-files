// Copyright 2026 Mounir R'Quiba
// SPDX-License-Identifier: Apache-2.0

//! Two blocks that follow the same one, as a reorganization leaves them. Their records have the same
//! checksum rule and the same number of transactions: only what they hold says whose each one is.

#![allow(
    clippy::unwrap_used,
    clippy::indexing_slicing,
    reason = "test helpers on small files: a failure is the test failure, with its location"
)]

mod common;

use std::fs;
use std::path::PathBuf;

use bitcoin2050_block_files::{
    BlockDirectory, IndexedBlock, NetworkMagic, UndoErrorKind, UndoReader, encode_undo_record,
};
use bitcoin2050_compact_encoding::{compress_amount, encode_var_int, write_node_script};
use bitcoin2050_primitives::{
    Block, BlockHash, Hash256, OutPoint, SerializedAmount, Sha256, Transaction,
    TransactionEncoding, TransactionInput, TransactionOutput, Txid, Witness, ripemd160,
};
use common::node_folder::test_folders;
use common::{KEY, MAGIC, chain_blocks, obfuscated_file};

const COINBASE_SATS: u64 = 5_000_000_000;
const FEE_SATS: u64 = 1_000;

/// How a coin is locked, by a key made of one byte repeated.
#[derive(Clone, Copy)]
enum Locked {
    /// `1…`: the key is shown in the script.
    KeyHash(u8),
    /// `bc1q…`: the key is shown in the witness.
    WitnessKeyHash(u8),
    /// `bc1q…`, longer: the script is shown in the witness.
    WitnessScriptHash(u8),
    /// The key itself: a signature is all that is shown.
    Key(u8),
    /// `bc1p…`: a signature again.
    Taproot(u8),
}

/// A coin, and the transaction that spends it whole but for its fee.
#[derive(Clone, Copy)]
struct Spend {
    locked: Locked,
    amount_sats: u64,
}

fn key_of(mark: u8) -> Vec<u8> {
    [vec![2], vec![mark; 32]].concat()
}

fn hash160(bytes: &[u8]) -> Vec<u8> {
    ripemd160(&Sha256::digest(bytes)).to_vec()
}

impl Spend {
    fn script_pubkey(self) -> Vec<u8> {
        match self.locked {
            Locked::KeyHash(mark) => [
                vec![0x76, 0xa9, 20],
                hash160(&key_of(mark)),
                vec![0x88, 0xac],
            ]
            .concat(),
            Locked::WitnessKeyHash(mark) => [vec![0, 20], hash160(&key_of(mark))].concat(),
            Locked::WitnessScriptHash(mark) => {
                [vec![0, 32], Sha256::digest(&key_of(mark)).to_vec()].concat()
            }
            Locked::Key(mark) => [vec![33], key_of(mark), vec![0xac]].concat(),
            Locked::Taproot(mark) => [vec![0x51, 32], vec![mark; 32]].concat(),
        }
    }

    fn transaction(self) -> Transaction {
        let signature = vec![0x30; 71];
        let push =
            |bytes: &[u8]| [vec![u8::try_from(bytes.len()).unwrap()], bytes.to_vec()].concat();
        let (script_sig, shown) = match self.locked {
            Locked::KeyHash(mark) => ([push(&signature), push(&key_of(mark))].concat(), vec![]),
            Locked::WitnessKeyHash(mark) | Locked::WitnessScriptHash(mark) => {
                (vec![], vec![signature, key_of(mark)])
            }
            Locked::Key(_) => (push(&signature), vec![]),
            Locked::Taproot(_) => (vec![], vec![signature]),
        };
        let script_mark = self.script_pubkey();
        Transaction {
            version: 2,
            inputs: vec![TransactionInput {
                previous_output: OutPoint {
                    txid: Txid::from_hash(Hash256::from_bytes(Sha256::digest(&script_mark))),
                    output_index: 0,
                },
                script_sig,
                sequence: u32::MAX,
                witness: Witness::from_items(shown),
            }],
            outputs: vec![TransactionOutput {
                value: SerializedAmount(i64::try_from(self.amount_sats - FEE_SATS).unwrap()),
                script_pubkey: script_mark.as_slice().into(),
            }],
            lock_time: 0,
        }
    }

    /// The coin as a node writes it, made at height 7 by an ordinary transaction.
    fn coin(self) -> Vec<u8> {
        let mut coin = vec![7 << 1, 0];
        let amount = compress_amount(self.amount_sats).unwrap();
        coin.extend_from_slice(encode_var_int(amount).as_bytes());
        write_node_script(&self.script_pubkey(), &mut coin);
        coin
    }
}

/// A block after `previous`, whose transactions spend these coins, and the record of these coins.
struct WrittenBlock {
    block: Block,
    coins: Vec<u8>,
}

impl WrittenBlock {
    fn after(previous: &Block, spends: &[Spend], mark: u8) -> WrittenBlock {
        let mut block = previous.clone();
        block.header.previous_block_hash = previous.header.block_hash();
        block.header.time += 600 + u32::from(mark);
        block.transactions.truncate(1);
        block.transactions[0].inputs[0].script_sig = vec![1, mark];
        block.transactions[0].outputs[0].value =
            SerializedAmount(i64::try_from(COINBASE_SATS).unwrap());
        block
            .transactions
            .extend(spends.iter().map(|spend| spend.transaction()));
        block.header.merkle_root = block.compute_merkle_root().root();
        let mut coins = vec![u8::try_from(spends.len()).unwrap()];
        for spend in spends {
            coins.push(1);
            coins.extend(spend.coin());
        }
        WrittenBlock { block, coins }
    }

    fn hash(&self) -> BlockHash {
        self.block.header.block_hash()
    }

    fn record(&self) -> Vec<u8> {
        let previous_block_hash = &self.block.header.previous_block_hash;
        encode_undo_record(MAGIC, previous_block_hash, &self.coins).unwrap()
    }
}

/// The files of a node that has these blocks, and these records in this order.
struct NodeFiles(PathBuf);

impl NodeFiles {
    fn new(name: &str, blocks: &[&WrittenBlock], records: &[&WrittenBlock]) -> NodeFiles {
        let folder =
            test_folders::own_folder().join(format!("undo-siblings-{}-{name}", std::process::id()));
        fs::create_dir_all(&folder).unwrap();
        let files = NodeFiles(folder);
        files.write_blocks(blocks);
        files.write_records(records);
        fs::write(files.0.join("xor.dat"), KEY.as_bytes()).unwrap();
        files
    }

    fn write_blocks(&self, blocks: &[&WrittenBlock]) {
        let mut encoded: Vec<Vec<u8>> = chain_blocks()
            .iter()
            .map(|block| block.encode(TransactionEncoding::WithWitness))
            .collect();
        encoded.extend(
            blocks
                .iter()
                .map(|written| written.block.encode(TransactionEncoding::WithWitness)),
        );
        fs::write(self.0.join("blk00000.dat"), obfuscated_file(&encoded, KEY)).unwrap();
    }

    fn write_records(&self, records: &[&WrittenBlock]) {
        let records: Vec<Vec<u8>> = records.iter().map(|written| written.record()).collect();
        let mut undo_file = records.concat();
        KEY.apply(&mut undo_file, 0);
        fs::write(self.0.join("rev00000.dat"), undo_file).unwrap();
    }

    fn directory(&self) -> BlockDirectory {
        BlockDirectory::open(&self.0, NetworkMagic::REGTEST).unwrap()
    }
}

impl Drop for NodeFiles {
    fn drop(&mut self) {
        // The folder is in the temporary folder of the system: one left behind harms nothing.
        fs::remove_dir_all(&self.0).unwrap_or_default();
    }
}

fn indexed(directory: &BlockDirectory, wanted: &WrittenBlock) -> IndexedBlock {
    let mut files = directory.scan_all_files().into_iter();
    files
        .find_map(|file| {
            file.scan
                .blocks
                .into_iter()
                .find(|block| block.block_hash == wanted.hash())
        })
        .unwrap()
}

/// What the reader gives for each of these blocks, asked in this order.
fn read_each(files: &NodeFiles, blocks: &[&WrittenBlock]) -> Vec<Result<Vec<u8>, UndoErrorKind>> {
    let directory = files.directory();
    let mut reader = UndoReader::new(&directory);
    let read_one = |written: &&WrittenBlock| {
        let undo = reader.read_undo(&indexed(&directory, written));
        undo.map(|undo| undo.bytes.to_vec())
            .map_err(|error| error.kind)
    };
    blocks.iter().map(read_one).collect()
}

fn tip() -> Block {
    chain_blocks().pop().unwrap()
}

fn spend(locked: Locked, amount_sats: u64) -> Spend {
    Spend {
        locked,
        amount_sats,
    }
}

/// The block that lost was added first, then the one that won: each has its own coins, whatever the order
/// they are asked in. The first record was given for both, without an error.
#[test]
fn breaking_two_blocks_of_one_parent_do_not_take_the_coins_of_one_another() {
    let kinds: [fn(u8) -> Locked; 3] = [
        Locked::KeyHash,
        Locked::WitnessKeyHash,
        Locked::WitnessScriptHash,
    ];
    for (number, kind) in kinds.into_iter().enumerate() {
        // The same amount: only the key tells.
        let lost = WrittenBlock::after(&tip(), &[spend(kind(1), 70_000)], 1);
        let won = WrittenBlock::after(&tip(), &[spend(kind(2), 70_000)], 2);
        let files = NodeFiles::new(&format!("keys-{number}"), &[&lost, &won], &[&lost, &won]);
        for order in [[&lost, &won], [&won, &lost]] {
            let expected = order.map(|written| Ok(written.coins.clone()));
            assert_eq!(read_each(&files, &order), expected, "{number}");
        }
    }
}

/// Coins that do not pay for what the block gives are those of the other one, where no key tells.
#[test]
fn breaking_coins_too_small_for_the_block_are_not_its_own() {
    let small = WrittenBlock::after(&tip(), &[spend(Locked::Key(1), 70_000)], 1);
    let large = WrittenBlock::after(&tip(), &[spend(Locked::Key(2), COINBASE_SATS)], 2);
    let files = NodeFiles::new("amounts", &[&small, &large], &[&small, &large]);
    assert_eq!(read_each(&files, &[&large]), [Ok(large.coins.clone())]);
    // Large coins would do for the small block too: it is not known whose they are.
    assert_eq!(
        read_each(&files, &[&small]),
        [Err(UndoErrorKind::SeveralRecords)]
    );
}

/// A block that the node never added has no record, even when its sibling has one that looks the same.
#[test]
fn breaking_a_block_never_added_does_not_take_the_record_of_its_sibling() {
    let never_added = WrittenBlock::after(&tip(), &[spend(Locked::WitnessKeyHash(1), 70_000)], 1);
    let won = WrittenBlock::after(&tip(), &[spend(Locked::WitnessKeyHash(2), 70_000)], 2);
    let files = NodeFiles::new("never-added", &[&never_added, &won], &[&won]);
    let read = read_each(&files, &[&never_added, &won]);
    assert_eq!(read, [Err(UndoErrorKind::NoRecord), Ok(won.coins.clone())]);
}

/// Where a signature is all that a block shows, nothing in the record of its sibling contradicts it. The coins are not given to
/// the block that was never added, nor to the other one before something tells: the record of the block that follows it does.
#[test]
fn breaking_a_record_that_two_blocks_may_claim_is_given_to_neither() {
    let kinds: [fn(u8) -> Locked; 2] = [Locked::Key, Locked::Taproot];
    for (number, kind) in kinds.into_iter().enumerate() {
        let never_added = WrittenBlock::after(&tip(), &[spend(kind(1), 70_000)], 1);
        let won = WrittenBlock::after(&tip(), &[spend(kind(2), 70_000)], 2);
        let next = WrittenBlock::after(&won.block, &[spend(kind(3), 70_000)], 3);
        let name = format!("claimed-{number}");
        let claimed = Err(UndoErrorKind::RecordClaimedByTwoBlocks);

        let files = NodeFiles::new(&name, &[&never_added, &won], &[&won]);
        let before_the_next = read_each(&files, &[&never_added, &won]);
        assert_eq!(before_the_next, [claimed.clone(), claimed.clone()]);

        files.write_blocks(&[&never_added, &won, &next]);
        files.write_records(&[&won, &next]);
        let after_it = read_each(&files, &[&never_added, &won, &next]);
        let expected = [claimed, Ok(won.coins.clone()), Ok(next.coins.clone())];
        assert_eq!(after_it, expected);
    }
}

/// Two blocks that spend the same coins in the same order have the same record: it is right for both, added or not.
#[test]
fn neutral_the_record_of_a_sibling_that_spends_the_same_coins_is_right_for_both() {
    let spends = [
        spend(Locked::Taproot(1), 70_000),
        spend(Locked::Key(2), 70_000),
    ];
    let never_added = WrittenBlock::after(&tip(), &spends, 1);
    let won = WrittenBlock::after(&tip(), &spends, 2);
    let files = NodeFiles::new("same-coins", &[&never_added, &won], &[&won]);
    let read = read_each(&files, &[&never_added, &won]);
    assert_eq!(read, [Ok(won.coins.clone()), Ok(won.coins.clone())]);
}

/// A block of another number of transactions cannot claim the record: one that it might be mistaken for is needed to doubt.
#[test]
fn inverse_a_sibling_of_another_shape_leaves_no_doubt() {
    let coins = [
        spend(Locked::Taproot(1), 70_000),
        spend(Locked::Taproot(2), 70_000),
    ];
    let won = WrittenBlock::after(&tip(), &coins[..1], 1);
    let never_added = WrittenBlock::after(&tip(), &coins, 2);
    let files = NodeFiles::new("other-shape", &[&never_added, &won], &[&won]);
    let read = read_each(&files, &[&never_added, &won]);
    assert_eq!(read, [Err(UndoErrorKind::NoRecord), Ok(won.coins.clone())]);
}

/// Three blocks of one parent. The coins of the small one do not pay for the large one, so the other record is that of the large one:
/// the third block, that spends in two transactions, has none of the two and leaves no doubt.
#[test]
fn derived_only_the_siblings_of_the_same_shape_are_counted() {
    let small = WrittenBlock::after(&tip(), &[spend(Locked::Key(1), 70_000)], 1);
    let large = WrittenBlock::after(&tip(), &[spend(Locked::Key(2), COINBASE_SATS)], 2);
    let coins = [spend(Locked::Key(3), 70_000), spend(Locked::Key(4), 70_000)];
    let other = WrittenBlock::after(&tip(), &coins, 3);
    let files = NodeFiles::new("three", &[&small, &large, &other], &[&small, &large]);
    assert_eq!(read_each(&files, &[&large]), [Ok(large.coins.clone())]);
}

/// The reader listed the files before the second block came, and no key tells: it looks at the files again, and does not give the only
/// record that it knows.
#[test]
fn breaking_a_record_is_doubted_when_a_sibling_was_written_since() {
    let lost = WrittenBlock::after(&tip(), &[spend(Locked::Key(1), 70_000)], 1);
    let never_added = WrittenBlock::after(&tip(), &[spend(Locked::Key(2), 70_000)], 2);
    let files = NodeFiles::new("claimed-since", &[&lost], &[&lost]);
    let directory = files.directory();
    let mut reader = UndoReader::new(&directory);
    let first = reader.read_undo(&indexed(&directory, &lost)).unwrap();
    assert_eq!(first.bytes, lost.coins);

    files.write_blocks(&[&lost, &never_added]);
    let second = reader.read_undo(&indexed(&directory, &never_added));
    assert_eq!(
        second.unwrap_err().kind,
        UndoErrorKind::RecordClaimedByTwoBlocks
    );
}

/// A sibling that cannot be read may be the one whose coins these are.
#[test]
fn breaking_a_sibling_that_is_damaged_keeps_the_doubt() {
    let won = WrittenBlock::after(&tip(), &[spend(Locked::WitnessKeyHash(1), 70_000)], 1);
    let other = WrittenBlock::after(&tip(), &[spend(Locked::WitnessKeyHash(2), 70_000)], 2);
    let files = NodeFiles::new("damaged-sibling", &[&other, &won], &[&won]);
    assert_eq!(read_each(&files, &[&won]), [Ok(won.coins.clone())]);

    let mut damaged = other.block.encode(TransactionEncoding::WithWitness);
    // The count of its transactions, after its header.
    damaged[80] += 1;
    let mut encoded: Vec<Vec<u8>> = chain_blocks()
        .iter()
        .map(|block| block.encode(TransactionEncoding::WithWitness))
        .collect();
    encoded.push(damaged);
    encoded.push(won.block.encode(TransactionEncoding::WithWitness));
    fs::write(files.0.join("blk00000.dat"), obfuscated_file(&encoded, KEY)).unwrap();
    assert_eq!(
        read_each(&files, &[&won]),
        [Err(UndoErrorKind::RecordClaimedByTwoBlocks)]
    );
}

/// The second transaction spends what the first one makes. The block itself says how much that is, and the coins of its sibling,
/// where it is more, are not its own: no key tells, and there are enough of them.
#[test]
fn breaking_a_coin_made_in_the_block_has_the_amount_that_it_was_made_with() {
    let made_and_spent = |amount_sats: u64, mark: u8| {
        let first = spend(Locked::Key(mark), amount_sats + FEE_SATS);
        let second = spend(Locked::Key(mark), amount_sats);
        let mut written = WrittenBlock::after(&tip(), &[first, second], mark);
        let made = written.block.transactions[1].txid();
        let spender = &mut written.block.transactions[2];
        spender.inputs[0].previous_output.txid = made;
        // It gives less than either block takes.
        spender.outputs[0].value = SerializedAmount(1_000);
        written.block.header.merkle_root = written.block.compute_merkle_root().root();
        written
    };
    let never_added = made_and_spent(50_000, 1);
    let won = made_and_spent(60_000, 2);
    let files = NodeFiles::new("made-here", &[&never_added, &won], &[&won]);
    let read = read_each(&files, &[&never_added, &won]);
    assert_eq!(read, [Err(UndoErrorKind::NoRecord), Ok(won.coins.clone())]);
}

/// The node takes a block back, then adds it again: it has two records, of the same coins.
#[test]
fn neutral_a_block_added_twice_has_its_coins() {
    let first = WrittenBlock::after(&tip(), &[spend(Locked::Key(1), 70_000)], 1);
    let empty = WrittenBlock::after(&tip(), &[], 2);
    let files = NodeFiles::new("twice", &[&first, &empty], &[&first, &empty, &first]);
    let read = read_each(&files, &[&first, &empty]);
    assert_eq!(read, [Ok(first.coins.clone()), Ok(empty.coins.clone())]);
}

/// A running node writes a second block after the same one while the reader is open: the reader listed
/// the files before, and does not give the record it knows.
#[test]
fn inverse_a_sibling_written_since_is_not_given_the_record_already_listed() {
    let lost = WrittenBlock::after(&tip(), &[spend(Locked::WitnessKeyHash(1), 70_000)], 1);
    let won = WrittenBlock::after(&tip(), &[spend(Locked::WitnessKeyHash(2), 70_000)], 2);
    let files = NodeFiles::new("since", &[&lost], &[&lost]);
    let directory = files.directory();
    let mut reader = UndoReader::new(&directory);
    let first = reader.read_undo(&indexed(&directory, &lost)).unwrap();
    assert_eq!(first.bytes, lost.coins);

    files.write_blocks(&[&lost, &won]);
    files.write_records(&[&lost, &won]);
    let second = reader.read_undo(&indexed(&directory, &won)).unwrap();
    assert_eq!(second.bytes, won.coins);
}

/// Inputs, coins made by the block itself, transactions of several inputs: each has to agree.
#[test]
fn derived_a_record_of_another_shape_is_not_that_of_the_block() {
    let coins = [spend(Locked::Key(1), 70_000), spend(Locked::Key(2), 80_000)];
    let mut joined = WrittenBlock::after(&tip(), &coins, 1);
    // One transaction with the two inputs, and an empty one's place taken by a copy of the first.
    let second_input = joined.block.transactions[2].inputs[0].clone();
    joined.block.transactions[1].inputs.push(second_input);
    joined.block.transactions[2] = spend(Locked::Key(3), 90_000).transaction();
    joined.coins = [vec![2, 2], coins[0].coin(), coins[1].coin(), vec![1]].concat();
    joined.coins.extend(spend(Locked::Key(3), 90_000).coin());
    joined.block.header.merkle_root = joined.block.compute_merkle_root().root();
    let apart = WrittenBlock::after(&tip(), &coins, 2);
    let files = NodeFiles::new("shapes", &[&joined, &apart], &[&joined, &apart]);
    let read = read_each(&files, &[&apart, &joined]);
    assert_eq!(read, [Ok(apart.coins.clone()), Ok(joined.coins.clone())]);
}
