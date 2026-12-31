// Copyright 2026 Mounir R'Quiba
// SPDX-License-Identifier: Apache-2.0

//! Whether a record holds the coins that one block spent.
//!
//! The checksum of a record covers the hash of the block before, and nothing of the block itself: two
//! blocks that follow the same one pass it both. That is what a reorganization leaves. The block tells
//! them apart: it has as many inputs, it gives no more than it takes, and it shows the keys and the scripts
//! whose hashes lock its coins.

use std::collections::HashMap;

use bitcoin2050_compact_encoding::{decompress_amount, read_var_int};
use bitcoin2050_primitives::{
    Block, ByteReader, OutPoint, Sha256, Transaction, TransactionInput, TransactionOutput,
    ripemd160,
};

/// The most a number of a coin takes, but its amount.
const LARGEST_NUMBER: u64 = u32::MAX as u64;
/// The size codes that name a form of script instead of a size: a key hash, a script hash, and four forms of
/// one key, which are not told apart here.
const KEY_HASH_CODE: u64 = 0;
const SCRIPT_HASH_CODE: u64 = 1;
const LAST_KEY_CODE: u64 = 5;
const FORM_COUNT: u64 = 6;
const HASH160_SIZE_BYTES: usize = 20;
const KEY_COORDINATE_SIZE_BYTES: usize = 32;

/// A coin of a record: its amount, and what locks it.
struct RecordedCoin<'record> {
    amount_sats: u64,
    lock: Lock<'record>,
}

/// What must be shown to spend a coin.
enum Lock<'record> {
    /// Something of this hash, last: a public key, or a script.
    Hash160(&'record [u8]),
    /// A signature by a key that the script holds: nothing here tells whose.
    Key,
    /// What this whole script asks.
    Script(&'record [u8]),
}

/// Whether `coins`, the bytes of a record, are the coins that `block` spent, as far as the block can tell.
pub(crate) fn holds_the_coins_of(coins: &[u8], block: &Block) -> bool {
    let mut reader = ByteReader::new(coins);
    let mut created_before: HashMap<OutPoint, &TransactionOutput> = HashMap::new();
    let mut spending_transactions = 0_u64;
    let Ok(recorded_transactions) = reader.read_compact_size() else {
        return false;
    };
    for (position, transaction) in block.transactions.iter().enumerate() {
        if position > 0 {
            spending_transactions += 1;
            let is_held = coins_of_one_match(&mut reader, transaction, &created_before);
            if is_held != Some(true) {
                return false;
            }
        }
        let txid = transaction.txid();
        for (output_index, output) in (0..).zip(&transaction.outputs) {
            created_before.insert(OutPoint { txid, output_index }, output);
        }
    }
    recorded_transactions == spending_transactions && reader.unread_byte_count() == 0
}

/// Whether the two blocks spend the same coins in the same order: their records are then the same.
pub(crate) fn spend_the_same_coins(block: &Block, other: &Block) -> bool {
    coins_named_by(block).eq(coins_named_by(other))
}

/// The coins that each transaction spends. The first one spends nothing.
fn coins_named_by(block: &Block) -> impl Iterator<Item = Vec<OutPoint>> {
    let spending_transactions = block.transactions.iter().skip(1);
    spending_transactions.map(|transaction| {
        let inputs = transaction.inputs.iter();
        inputs.map(|input| input.previous_output).collect()
    })
}

/// Whether the next coins of the record are those of `transaction`; `None` when they cannot be read.
fn coins_of_one_match(
    reader: &mut ByteReader<'_>,
    transaction: &Transaction,
    created_before: &HashMap<OutPoint, &TransactionOutput>,
) -> Option<bool> {
    let coin_count = reader.read_compact_size().ok()?;
    if usize::try_from(coin_count).ok()? != transaction.inputs.len() {
        return Some(false);
    }
    let mut taken_sats = 0_u64;
    for input in &transaction.inputs {
        let coin = read_coin(reader)?;
        // A coin made by the block itself is in it, amount included.
        let made_here = created_before.get(&input.previous_output);
        if made_here.is_some_and(|output| u64::try_from(output.value.0) != Ok(coin.amount_sats)) {
            return Some(false);
        }
        if !may_open(input, &coin.lock) {
            return Some(false);
        }
        taken_sats = taken_sats.checked_add(coin.amount_sats)?;
    }
    let mut given_sats = 0_u64;
    for output in &transaction.outputs {
        given_sats = given_sats.checked_add(u64::try_from(output.value.0).ok()?)?;
    }
    Some(given_sats <= taken_sats)
}

fn read_coin<'record>(reader: &mut ByteReader<'record>) -> Option<RecordedCoin<'record>> {
    let height_and_flag = read_var_int(reader, LARGEST_NUMBER).ok()?;
    let has_version = height_and_flag >> 1 > 0;
    if has_version {
        read_var_int(reader, LARGEST_NUMBER).ok()?;
    }
    let amount_sats = decompress_amount(read_var_int(reader, u64::MAX).ok()?).ok()?;
    let size_code = read_var_int(reader, LARGEST_NUMBER).ok()?;
    let lock = match size_code {
        KEY_HASH_CODE | SCRIPT_HASH_CODE => {
            Lock::Hash160(reader.read_bytes(HASH160_SIZE_BYTES).ok()?)
        }
        ..=LAST_KEY_CODE => {
            reader.read_bytes(KEY_COORDINATE_SIZE_BYTES).ok()?;
            Lock::Key
        }
        _ => {
            let size_bytes = usize::try_from(size_code - FORM_COUNT).ok()?;
            Lock::Script(reader.read_bytes(size_bytes).ok()?)
        }
    };
    Some(RecordedCoin { amount_sats, lock })
}

/// Whether `input` may open `lock`: false only when what it shows is something else. The signatures are not
/// checked, the node did it.
fn may_open(input: &TransactionInput, lock: &Lock<'_>) -> bool {
    let last_of_witness = input.witness.items().last();
    match lock {
        Lock::Hash160(hash) => {
            last_push(&input.script_sig).is_none_or(|shown| hash160(shown) == **hash)
        }
        Lock::Script([0x00, 0x14, hash @ ..]) if hash.len() == HASH160_SIZE_BYTES => {
            last_of_witness.is_none_or(|shown| hash160(shown) == *hash)
        }
        Lock::Script([0x00, 0x20, hash @ ..]) if hash.len() == KEY_COORDINATE_SIZE_BYTES => {
            last_of_witness.is_none_or(|shown| Sha256::digest(shown) == *hash)
        }
        // Taproot shows a key only for some of its spends; other scripts ask anything.
        Lock::Key | Lock::Script(_) => true,
    }
}

fn hash160(bytes: &[u8]) -> [u8; HASH160_SIZE_BYTES] {
    ripemd160(&Sha256::digest(bytes))
}

/// What a script that only pushes data leaves last; `None` for any other one, and for an empty one.
fn last_push(script: &[u8]) -> Option<&[u8]> {
    let mut last = None;
    let mut reader = ByteReader::new(script);
    while let Ok(opcode) = reader.read_u8() {
        let size_bytes = match opcode {
            0..=75 => usize::from(opcode),
            76 => usize::from(reader.read_u8().ok()?),
            77 => usize::from(reader.read_u16_le().ok()?),
            78 => usize::try_from(reader.read_u32_le().ok()?).ok()?,
            _ => return None,
        };
        last = Some(reader.read_bytes(size_bytes).ok()?);
    }
    last
}
