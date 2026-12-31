// Copyright 2026 Mounir R'Quiba
// SPDX-License-Identifier: Apache-2.0

//! The height that a block says it has: its first transaction starts with it (BIP34).
//!
//! The blocks of before that rule start with anything, mostly a number far higher than the chain ever was. Nothing is concluded
//! from the height of a block that a chain joins to the first one: the links say it.

use bitcoin2050_primitives::ByteReader;

use crate::delivery::BlockReader;
use crate::directory::BlockDirectory;
use crate::scan::IndexedBlock;

/// The instructions that push a number from 1 to 16 stand one after the other from this one.
const PUSH_OF_ONE: u8 = 0x51;
const PUSH_OF_SIXTEEN: u8 = 0x60;
/// The most bytes that a height of 32 bits takes, with room for its sign.
const LARGEST_HEIGHT_SIZE_BYTES: u8 = 5;

/// The height that the block states; `None` when it cannot be read, or states none.
pub(crate) fn stated_height(directory: &BlockDirectory, block: &IndexedBlock) -> Option<u32> {
    let mut reader = BlockReader::new(directory);
    let delivered = reader.read_block(block).ok()?;
    let decoded = delivered.decode().ok()?;
    let first_input = decoded.transactions.first()?.inputs().first()?;
    height_at_start_of(first_input.script_sig())
}

/// The number that a script pushes first.
fn height_at_start_of(script: &[u8]) -> Option<u32> {
    let mut reader = ByteReader::new(script);
    let push = reader.read_u8().ok()?;
    match push {
        0 => Some(0),
        PUSH_OF_ONE..=PUSH_OF_SIXTEEN => Some(u32::from(push - PUSH_OF_ONE) + 1),
        1..=LARGEST_HEIGHT_SIZE_BYTES => {
            let bytes = reader.read_bytes(usize::from(push)).ok()?;
            let mut number = [0; size_of::<u64>()];
            number.get_mut(..bytes.len())?.copy_from_slice(bytes);
            u32::try_from(u64::from_le_bytes(number)).ok()
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::height_at_start_of;

    /// Real ones: the block 227,931, the first under the rule, and the block 965,001.
    #[test]
    fn passing_the_height_is_the_first_number_pushed() {
        assert_eq!(
            height_at_start_of(&[3, 0x5b, 0x7a, 0x03, 0x06]),
            Some(227_931)
        );
        assert_eq!(height_at_start_of(&[3, 0x89, 0xb9, 0x0e]), Some(965_001));
    }

    /// The first blocks of a test network: a small number is an instruction of its own.
    #[test]
    fn neutral_a_small_height_is_read_in_its_two_forms() {
        assert_eq!(height_at_start_of(&[0x00]), Some(0));
        assert_eq!(height_at_start_of(&[0x51, 0x00]), Some(1));
        assert_eq!(height_at_start_of(&[0x60, 0x00]), Some(16));
        assert_eq!(height_at_start_of(&[1, 16]), Some(16));
        assert_eq!(height_at_start_of(&[1, 17]), Some(17));
    }

    /// The first bytes of the first block of the main network: the target, not a height.
    #[test]
    fn breaking_a_script_that_states_no_height_gives_none_or_one_never_reached() {
        const FIRST_SCRIPT: [u8; 7] = [4, 0xff, 0xff, 0x00, 0x1d, 1, 4];
        assert_eq!(height_at_start_of(&FIRST_SCRIPT), Some(0x1d00_ffff));
        for script in [&[][..], &[3, 1, 2], &[0x61], &[6, 1, 1, 1, 1, 1, 1]] {
            assert_eq!(height_at_start_of(script), None, "{script:?}");
        }
        assert_eq!(height_at_start_of(&[5, 0, 0, 0, 0, 1]), None);
    }

    /// The highest bit of a script number is its sign: a height that has it takes one byte more.
    #[test]
    fn inverse_a_height_with_its_highest_bit_set_keeps_its_value() {
        assert_eq!(height_at_start_of(&[2, 0x80, 0x00]), Some(128));
        assert_eq!(
            height_at_start_of(&[5, 0xff, 0xff, 0xff, 0xff, 0]),
            Some(u32::MAX)
        );
    }
}
