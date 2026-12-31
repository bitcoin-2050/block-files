// Copyright 2026 Mounir R'Quiba
// SPDX-License-Identifier: Apache-2.0

//! The coins of an undo record.
//!
//! ```text
//! count of the transactions but the first | for each: count of its inputs | for each: the coin
//! coin := height and coinbase flag | a version, when the height is not 0 | amount | script
//! ```
//!
//! The counts are `CompactSize`s; the numbers, the amount and the script are written as in the files of
//! a node (`bitcoin2050-compact-encoding`). The version is that of the transaction that created the
//! coin: old nodes wrote it, recent ones write 0. It is read and left out.

use std::fmt;

use bitcoin2050_compact_encoding::{
    NODE_SCRIPT_FORM_COUNT, NodeScriptForm, VarIntError, append_node_script, decompress_amount,
    read_var_int,
};
use bitcoin2050_primitives::constants::MAX_SCRIPT_SIZE_BYTES;
use bitcoin2050_primitives::{ByteReader, DecodeError, DecodeErrorKind};

use crate::undo_file::{MAX_INPUTS_PER_BLOCK, MAX_TRANSACTIONS_PER_BLOCK};

/// The fewest bytes a coin takes: a height of 0, an amount and an empty script, one byte each.
const MIN_COIN_SIZE_BYTES: usize = 3;
/// The fewest bytes a transaction takes: a count of zero inputs.
const MIN_TRANSACTION_ENTRY_SIZE_BYTES: usize = 1;

/// A coin that a block spent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpentCoin {
    /// The height of the block that created it. Nodes older than version 0.15 did not always know
    /// it, and then wrote 0.
    pub height: u32,
    /// True when a coinbase transaction created it.
    pub is_coinbase: bool,
    /// Its amount, in satoshis.
    pub amount_sats: u64,
    /// The script that locked it.
    pub script_pubkey: Vec<u8>,
}

/// Why the coins of a record cannot be read. Positions count bytes from the start of the coins.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SpentCoinsError {
    /// They end inside a value.
    EndsEarly {
        /// Where the value starts.
        position_bytes: usize,
    },
    /// A count is not in its shortest form, or bytes follow the last coin.
    Decode(DecodeError),
    /// More transactions than a block can hold.
    TransactionCountAboveBound {
        /// The count announced.
        transaction_count: u64,
    },
    /// More coins than a block can spend.
    InputCountAboveBound {
        /// How many were announced so far.
        input_count: u64,
    },
    /// A height, a version or the size of a script above 32 bits, or an amount above 64.
    NumberTooLarge {
        /// Where the number starts.
        position_bytes: usize,
    },
    /// The compressed amount stands for more than 21 million coins.
    AmountOutOfRange {
        /// Where it starts.
        position_bytes: usize,
    },
    /// A script longer than 10,000 bytes: its coin could not have been spent.
    ScriptTooLong {
        /// Where the size of the script is.
        position_bytes: usize,
        /// The size announced.
        size_bytes: u64,
    },
    /// The coordinate kept for a public key is that of no point of the curve.
    KeyNotOnCurve {
        /// Where the script starts.
        position_bytes: usize,
    },
}

impl fmt::Display for SpentCoinsError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            SpentCoinsError::EndsEarly { position_bytes } => write!(
                formatter,
                "the coins end inside the value at byte {position_bytes}"
            ),
            SpentCoinsError::Decode(error) => write!(formatter, "the coins do not decode: {error}"),
            SpentCoinsError::TransactionCountAboveBound { transaction_count } => write!(
                formatter,
                "the coins of {transaction_count} transactions, and a block holds \
                 {MAX_TRANSACTIONS_PER_BLOCK}"
            ),
            SpentCoinsError::InputCountAboveBound { input_count } => write!(
                formatter,
                "{input_count} coins, and a block spends {MAX_INPUTS_PER_BLOCK}"
            ),
            SpentCoinsError::NumberTooLarge { position_bytes } => {
                write!(
                    formatter,
                    "the number at byte {position_bytes} is too large"
                )
            }
            SpentCoinsError::AmountOutOfRange { position_bytes } => write!(
                formatter,
                "the amount at byte {position_bytes} is above 21 million coins"
            ),
            SpentCoinsError::ScriptTooLong {
                position_bytes,
                size_bytes,
            } => write!(
                formatter,
                "the script at byte {position_bytes} has {size_bytes} bytes, and a coin with more \
                 than {MAX_SCRIPT_SIZE_BYTES} is never spent"
            ),
            SpentCoinsError::KeyNotOnCurve { position_bytes } => write!(
                formatter,
                "the key of the script at byte {position_bytes} is not on the curve"
            ),
        }
    }
}

impl std::error::Error for SpentCoinsError {}

impl From<DecodeError> for SpentCoinsError {
    fn from(error: DecodeError) -> SpentCoinsError {
        if let DecodeErrorKind::UnexpectedEnd { .. } = error.kind {
            return SpentCoinsError::EndsEarly {
                position_bytes: error.position_bytes,
            };
        }
        SpentCoinsError::Decode(error)
    }
}

/// Reads the coins that a block spent: a list for each transaction but the first, each in the order
/// of the inputs.
///
/// # Errors
///
/// [`SpentCoinsError`]: the first thing wrong.
pub fn decode_spent_coins(coins: &[u8]) -> Result<Vec<Vec<SpentCoin>>, SpentCoinsError> {
    let mut reader = ByteReader::new(coins);
    let transaction_count = reader.read_compact_size()?;
    if transaction_count > MAX_TRANSACTIONS_PER_BLOCK {
        return Err(SpentCoinsError::TransactionCountAboveBound { transaction_count });
    }
    let capacity = reservable(transaction_count, &reader, MIN_TRANSACTION_ENTRY_SIZE_BYTES);
    let mut transactions = Vec::with_capacity(capacity);
    let mut input_total = 0_u64;
    for _ in 0..transaction_count {
        let input_count = reader.read_compact_size()?;
        input_total = input_total.saturating_add(input_count);
        if input_total > MAX_INPUTS_PER_BLOCK {
            return Err(SpentCoinsError::InputCountAboveBound {
                input_count: input_total,
            });
        }
        transactions.push(read_coins(&mut reader, input_count)?);
    }
    reader.expect_end()?;
    Ok(transactions)
}

fn read_coins(
    reader: &mut ByteReader<'_>,
    coin_count: u64,
) -> Result<Vec<SpentCoin>, SpentCoinsError> {
    let mut coins = Vec::with_capacity(reservable(coin_count, reader, MIN_COIN_SIZE_BYTES));
    for _ in 0..coin_count {
        coins.push(read_coin(reader)?);
    }
    Ok(coins)
}

/// The capacity to reserve for a count that was announced: no more than the bytes left can hold.
fn reservable(announced: u64, reader: &ByteReader<'_>, min_size_bytes: usize) -> usize {
    let fitting = reader.unread_byte_count() / min_size_bytes;
    usize::try_from(announced).map_or(fitting, |announced| announced.min(fitting))
}

fn read_coin(reader: &mut ByteReader<'_>) -> Result<SpentCoin, SpentCoinsError> {
    let height_and_flag = read_number_of_32_bits(reader)?;
    let height = height_and_flag >> 1;
    if height > 0 {
        read_number_of_32_bits(reader)?;
    }
    Ok(SpentCoin {
        height,
        is_coinbase: height_and_flag & 1 == 1,
        amount_sats: read_amount(reader)?,
        script_pubkey: read_script(reader)?,
    })
}

fn read_number(reader: &mut ByteReader<'_>, largest: u64) -> Result<u64, SpentCoinsError> {
    let position_bytes = reader.consumed_bytes();
    read_var_int(reader, largest).map_err(|error| match error {
        VarIntError::Truncated => SpentCoinsError::EndsEarly { position_bytes },
        VarIntError::AboveLargest { .. } => SpentCoinsError::NumberTooLarge { position_bytes },
    })
}

fn read_number_of_32_bits(reader: &mut ByteReader<'_>) -> Result<u32, SpentCoinsError> {
    let position_bytes = reader.consumed_bytes();
    let number = read_number(reader, u64::from(u32::MAX))?;
    u32::try_from(number).map_err(|_| SpentCoinsError::NumberTooLarge { position_bytes })
}

fn read_amount(reader: &mut ByteReader<'_>) -> Result<u64, SpentCoinsError> {
    let position_bytes = reader.consumed_bytes();
    let compressed = read_number(reader, u64::MAX)?;
    decompress_amount(compressed).map_err(|_| SpentCoinsError::AmountOutOfRange { position_bytes })
}

fn read_script(reader: &mut ByteReader<'_>) -> Result<Vec<u8>, SpentCoinsError> {
    let position_bytes = reader.consumed_bytes();
    let size_code = u64::from(read_number_of_32_bits(reader)?);
    if let Some(form) = NodeScriptForm::from_size_code(size_code) {
        let payload = reader.read_bytes(form.payload_size_bytes())?;
        let mut script = Vec::new();
        append_node_script(form, payload, &mut script)
            .map_err(|_| SpentCoinsError::KeyNotOnCurve { position_bytes })?;
        return Ok(script);
    }
    // Every number below `NODE_SCRIPT_FORM_COUNT` names a form.
    let size_bytes = size_code.saturating_sub(NODE_SCRIPT_FORM_COUNT);
    let script_size_bytes = usize::try_from(size_bytes)
        .ok()
        .filter(|size| *size <= MAX_SCRIPT_SIZE_BYTES)
        .ok_or(SpentCoinsError::ScriptTooLong {
            position_bytes,
            size_bytes,
        })?;
    Ok(reader.read_bytes(script_size_bytes)?.to_vec())
}

#[cfg(test)]
mod tests {
    use bitcoin2050_primitives::ByteReader;

    use super::{MIN_COIN_SIZE_BYTES, reservable};

    /// A few bytes may announce any count: only what follows them says how much memory to take.
    #[test]
    fn breaking_a_count_above_what_the_bytes_hold_reserves_what_they_hold() {
        let three_coins = [0; 3 * MIN_COIN_SIZE_BYTES + 1];
        let reader = ByteReader::new(&three_coins);
        assert_eq!(reservable(u64::MAX, &reader, MIN_COIN_SIZE_BYTES), 3);
        assert_eq!(reservable(4, &reader, MIN_COIN_SIZE_BYTES), 3);
    }

    #[test]
    fn passing_a_count_that_the_bytes_hold_is_reserved_whole() {
        let three_coins = [0; 3 * MIN_COIN_SIZE_BYTES];
        let reader = ByteReader::new(&three_coins);
        assert_eq!(reservable(2, &reader, MIN_COIN_SIZE_BYTES), 2);
    }
}
