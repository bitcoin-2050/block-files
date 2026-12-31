// Copyright 2026 Mounir R'Quiba
// SPDX-License-Identifier: Apache-2.0

//! The four bytes that start every record of a block file: the network's message start.

use std::fmt;

/// Size of the network magic, in bytes.
pub(crate) const NETWORK_MAGIC_SIZE_BYTES: usize = 4;

/// The message start of a network, written before each block in `blk*.dat`.
///
/// The same four bytes start every message of the network's peers. A signet of your own
/// (BIP325) derives its magic from its challenge script: build it with [`NetworkMagic::from_bytes`].
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct NetworkMagic([u8; NETWORK_MAGIC_SIZE_BYTES]);

impl NetworkMagic {
    /// Mainnet.
    pub const MAINNET: NetworkMagic = NetworkMagic([0xf9, 0xbe, 0xb4, 0xd9]);
    /// Testnet 3.
    pub const TESTNET3: NetworkMagic = NetworkMagic([0x0b, 0x11, 0x09, 0x07]);
    /// Testnet 4.
    pub const TESTNET4: NetworkMagic = NetworkMagic([0x1c, 0x16, 0x3f, 0x28]);
    /// The signet that nodes join by default (BIP325).
    pub const SIGNET: NetworkMagic = NetworkMagic([0x0a, 0x03, 0xcf, 0x40]);
    /// Regtest.
    pub const REGTEST: NetworkMagic = NetworkMagic([0xfa, 0xbf, 0xb5, 0xda]);

    /// A magic given as its four bytes, in file order.
    #[must_use]
    pub const fn from_bytes(bytes: [u8; NETWORK_MAGIC_SIZE_BYTES]) -> Self {
        NetworkMagic(bytes)
    }

    /// The four bytes, in file order.
    #[must_use]
    pub const fn as_bytes(&self) -> &[u8; NETWORK_MAGIC_SIZE_BYTES] {
        &self.0
    }
}

impl NetworkMagic {
    /// The name of the network, for a message; the four bytes of one that has none here.
    pub(crate) fn name(self) -> String {
        self.known_name().map_or_else(
            || format!("the network {:02x?}", self.0),
            ToString::to_string,
        )
    }

    /// The name of the network; `None` for one of its own making, or bytes that are of none.
    pub(crate) fn known_name(self) -> Option<&'static str> {
        self.known().map(|network| network.name)
    }

    /// The easiest target that the network takes, in its compact form; `None` for a network that has no name here.
    pub(crate) fn easiest_target_bits(self) -> Option<u32> {
        self.known().map(|network| network.easiest_target_bits)
    }

    fn known(self) -> Option<&'static KnownNetwork> {
        KNOWN_NETWORKS.iter().find(|network| network.magic == self)
    }
}

/// What is known of a network that its magic alone does not say.
struct KnownNetwork {
    magic: NetworkMagic,
    name: &'static str,
    /// The limit of the proof of work among the parameters of the network.
    easiest_target_bits: u32,
}

static KNOWN_NETWORKS: [KnownNetwork; 5] = [
    KnownNetwork {
        magic: NetworkMagic::MAINNET,
        name: "mainnet",
        easiest_target_bits: 0x1d00_ffff,
    },
    KnownNetwork {
        magic: NetworkMagic::TESTNET3,
        name: "testnet3",
        easiest_target_bits: 0x1d00_ffff,
    },
    KnownNetwork {
        magic: NetworkMagic::TESTNET4,
        name: "testnet4",
        easiest_target_bits: 0x1d00_ffff,
    },
    KnownNetwork {
        magic: NetworkMagic::SIGNET,
        name: "signet",
        easiest_target_bits: 0x1e03_77ae,
    },
    KnownNetwork {
        magic: NetworkMagic::REGTEST,
        name: "regtest",
        easiest_target_bits: 0x207f_ffff,
    },
];

impl fmt::Debug for NetworkMagic {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let [first, second, third, fourth] = self.0;
        write!(
            formatter,
            "NetworkMagic({first:02x}{second:02x}{third:02x}{fourth:02x})"
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The magic of a signet is the start of a hash of its challenge, which starts here with its size (BIP325). This
    /// is the challenge of the default one: one of two keys.
    #[test]
    fn derived_the_default_signet_is_named_after_its_challenge() {
        const CHALLENGE_HEX: &str = "4751\
            2103ad5e0edad18cb1f0fc0d28a3d4f1f3e445640337489abb10404f2d1e086be430\
            210359ef5021964fe22d6f8e05b2463c9540ce96883fe3b278760f048f5189f2e6c452ae";
        let digits = CHALLENGE_HEX.as_bytes().chunks(2);
        let challenge: Vec<u8> = digits
            .map(|pair| u8::from_str_radix(std::str::from_utf8(pair).unwrap(), 16).unwrap())
            .collect();

        let hash = bitcoin2050_primitives::Hash256::double_sha256(&challenge);

        assert_eq!(NetworkMagic::SIGNET.as_bytes()[..], hash.as_bytes()[..4]);
        assert_eq!(NetworkMagic::SIGNET.name(), "signet");
    }

    #[test]
    fn neutral_a_network_without_a_name_is_shown_by_its_bytes() {
        let own_signet = NetworkMagic::from_bytes([1, 2, 3, 0xff]);

        assert_eq!(own_signet.name(), "the network [01, 02, 03, ff]");
    }
}
