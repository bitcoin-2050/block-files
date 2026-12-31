// Copyright 2026 Mounir R'Quiba
// SPDX-License-Identifier: Apache-2.0

//! Whether the hash of a block is as low as its header says that it is. Chance gives that to no other bytes, but on a
//! network made for tests.

use bitcoin2050_primitives::ChainWork;

use crate::network::NetworkMagic;
use crate::scan::IndexedBlock;

/// Size of a hash, and of the number that it must not pass.
const HASH_SIZE_BYTES: usize = 32;
/// A target in its compact form: three bytes of value under one that says how many bytes the whole number takes.
const VALUE_SIZE_BYTES: usize = 3;

/// A number of 256 bits, its lowest byte first, as in a hash.
type Number = [u8; HASH_SIZE_BYTES];

/// Whether the hash of `block` is no higher than the target that its header states, and this one no higher than the network
/// of `magic` takes.
pub(crate) fn has_proof_of_work(block: &IndexedBlock, magic: NetworkMagic) -> bool {
    let Some(target) = target_of(block.bits) else {
        return false;
    };
    let easiest = magic.easiest_target_bits().and_then(target_of);
    let is_taken_by_the_network = easiest.is_none_or(|easiest| is_at_most(&target, &easiest));
    is_taken_by_the_network && is_at_most(block.block_hash.as_hash().as_bytes(), &target)
}

/// The number that a compact form stands for; `None` for zero, for one below zero, and for one of more than 256 bits, which no
/// block may state.
fn target_of(bits: u32) -> Option<Number> {
    if ChainWork::of_target(bits) == ChainWork::ZERO {
        return None;
    }
    let [value @ .., size_bytes] = bits.to_le_bytes();
    let mut target = [0; HASH_SIZE_BYTES];
    for (place, byte) in value.into_iter().enumerate() {
        // Below the first byte, what is cut off; above the last one, a zero: the number has 256 bits at most.
        let place = (place + usize::from(size_bytes)).checked_sub(VALUE_SIZE_BYTES);
        if let Some(held) = place.and_then(|place| target.get_mut(place)) {
            *held = byte;
        }
    }
    Some(target)
}

fn is_at_most(number: &Number, limit: &Number) -> bool {
    number.iter().rev().le(limit.iter().rev())
}

#[cfg(test)]
mod tests {
    use bitcoin2050_primitives::{BlockHash, Hash256};

    use super::*;
    use crate::scan::{BlockFileNumber, BlockLocation};

    /// The target of the first blocks of the main network, and the highest one that it takes.
    const FIRST_BITS: u32 = 0x1d00_ffff;
    /// A network without a name here: it says nothing of its easiest target.
    const OWN_NETWORK: NetworkMagic = NetworkMagic::from_bytes([1, 2, 3, 4]);

    /// A block of this hash, written with its highest digits first, as everywhere.
    fn block(hash: &str, bits: u32) -> IndexedBlock {
        IndexedBlock {
            block_hash: hash.parse().unwrap(),
            previous_block_hash: BlockHash::default(),
            bits,
            location: BlockLocation {
                file_number: BlockFileNumber(0),
                record_offset_bytes: 0,
                block_size_bytes: 285,
            },
        }
    }

    /// The hash that is `number`, whose lowest byte is first.
    fn block_of_number(number: Number, bits: u32) -> IndexedBlock {
        IndexedBlock {
            block_hash: BlockHash::from_hash(Hash256::from_bytes(number)),
            ..block(&"0".repeat(64), bits)
        }
    }

    #[test]
    fn passing_the_first_blocks_have_their_work() {
        for hash in [
            "000000000019d6689c085ae165831e934ff763ae46a2a6c172b3f1b60a8ce26f",
            "00000000839a8e6886ab5951d76f411475428afc90947ee320161bbf18eb6048",
        ] {
            assert!(has_proof_of_work(
                &block(hash, FIRST_BITS),
                NetworkMagic::MAINNET
            ));
        }
    }

    /// The target is 65,535 times 256 to the power of 26: the 27th and 28th bytes, counted from the lowest, are all ones.
    #[test]
    fn breaking_a_hash_one_above_the_target_has_no_work() {
        let mut target = [0; HASH_SIZE_BYTES];
        target[26] = 0xff;
        target[27] = 0xff;
        let mut one_above = target;
        one_above[0] = 1;
        let mut one_byte_higher = [0; HASH_SIZE_BYTES];
        one_byte_higher[28] = 1;

        assert!(has_proof_of_work(
            &block_of_number(target, FIRST_BITS),
            OWN_NETWORK
        ));
        for number in [one_above, one_byte_higher] {
            assert!(!has_proof_of_work(
                &block_of_number(number, FIRST_BITS),
                OWN_NETWORK
            ));
        }
    }

    /// Below zero, zero, and more than 256 bits: no hash is low enough, zero itself included.
    #[test]
    fn breaking_a_target_that_no_block_may_state_is_met_by_no_hash() {
        for bits in [
            0x1d80_ffff,
            0x1d00_0000,
            0,
            0x2101_0000,
            0x2300_0001,
            0xfd00_ffff,
        ] {
            let lowest = block_of_number([0; HASH_SIZE_BYTES], bits);
            assert!(!has_proof_of_work(&lowest, OWN_NETWORK), "{bits:#x}");
        }
    }

    /// A target of the tests, on the main network: the hash is low enough for what the header says, and the header is false.
    #[test]
    fn breaking_a_target_easier_than_the_network_takes_is_no_work() {
        let lowest = |bits| block_of_number([0; HASH_SIZE_BYTES], bits);
        for (magic, hardest_refused) in [
            (NetworkMagic::MAINNET, 0x1d01_0000),
            (NetworkMagic::TESTNET3, 0x1d01_0000),
            (NetworkMagic::TESTNET4, 0x1d01_0000),
            (NetworkMagic::SIGNET, 0x1e03_77af),
            (NetworkMagic::REGTEST, 0x2100_8000),
        ] {
            assert!(!has_proof_of_work(&lowest(hardest_refused), magic));
            assert!(has_proof_of_work(&lowest(hardest_refused), OWN_NETWORK));
        }
    }

    #[test]
    fn neutral_the_easiest_target_of_each_network_is_taken() {
        let lowest = |bits| block_of_number([0; HASH_SIZE_BYTES], bits);
        for (magic, bits) in [
            (NetworkMagic::MAINNET, FIRST_BITS),
            (NetworkMagic::TESTNET3, FIRST_BITS),
            (NetworkMagic::TESTNET4, FIRST_BITS),
            (NetworkMagic::SIGNET, 0x1e03_77ae),
            (NetworkMagic::REGTEST, 0x207f_ffff),
        ] {
            assert!(has_proof_of_work(&lowest(bits), magic), "{bits:#x}");
        }
    }

    /// The compact form keeps three bytes: a number of one or two has the others cut off.
    #[test]
    fn derived_a_target_of_one_byte_is_the_highest_of_the_three() {
        let mut expected = [0; HASH_SIZE_BYTES];
        expected[0] = 0x12;
        assert_eq!(target_of(0x0112_3456), Some(expected));
        expected[..2].copy_from_slice(&[0x34, 0x12]);
        assert_eq!(target_of(0x0212_3456), Some(expected));
    }

    /// The greatest target of all: the two highest bytes of the number, which the size puts at the 31st and 32nd.
    #[test]
    fn inverse_a_target_that_fills_the_256_bits_is_met_by_what_is_under_it() {
        const GREATEST_BITS: u32 = 0x2100_ffff;
        let mut under = [0xff; HASH_SIZE_BYTES];
        under[31] = 0xff;
        under[30] = 0xfe;
        assert!(has_proof_of_work(
            &block_of_number(under, GREATEST_BITS),
            OWN_NETWORK
        ));
        let above = [0xff; HASH_SIZE_BYTES];
        assert!(!has_proof_of_work(
            &block_of_number(above, GREATEST_BITS),
            OWN_NETWORK
        ));
    }
}
