// Copyright 2026 Mounir R'Quiba
// SPDX-License-Identifier: Apache-2.0

//! Who follows whom among the blocks of every file, and how high each one stands: all of it from the names that the
//! headers give to the block before, without putting the blocks in order.

use std::collections::HashMap;

use bitcoin2050_primitives::BlockHash;

use crate::scan::IndexedBlock;

/// What the links say of one block.
#[derive(Clone, Copy)]
enum Standing {
    /// Its parent is there, and was not looked at yet.
    NotYetKnown,
    /// A block is missing between the first one of the network and this one.
    Unlinked,
    /// Every block is there under this one, down to the first: this many.
    Height(u32),
}

impl Standing {
    fn of_a_child(self) -> Standing {
        match self {
            Standing::Height(height) => Standing::Height(height.saturating_add(1)),
            Standing::NotYetKnown | Standing::Unlinked => Standing::Unlinked,
        }
    }
}

/// The links between the blocks of every file.
pub(crate) struct BlockLinks {
    position_by_hash: HashMap<BlockHash, usize>,
    standings: Vec<Standing>,
    is_followed: Vec<bool>,
}

impl BlockLinks {
    pub(crate) fn among<'scan>(
        blocks: impl Iterator<Item = &'scan IndexedBlock> + Clone,
    ) -> BlockLinks {
        let block_count = blocks.clone().count();
        let mut position_by_hash = HashMap::with_capacity(block_count);
        for (position, block) in blocks.clone().enumerate() {
            position_by_hash.insert(block.block_hash, position);
        }
        let mut parents = Vec::with_capacity(block_count);
        let mut standings = Vec::with_capacity(block_count);
        for block in blocks {
            let parent = position_by_hash.get(&block.previous_block_hash).copied();
            standings.push(match parent {
                Some(_) => Standing::NotYetKnown,
                // The first block names 32 zeros as the one before it.
                None if block.previous_block_hash == BlockHash::default() => Standing::Height(0),
                None => Standing::Unlinked,
            });
            parents.push(parent);
        }
        let mut is_followed = vec![false; block_count];
        for parent in parents.iter().flatten() {
            if let Some(flag) = is_followed.get_mut(*parent) {
                *flag = true;
            }
        }
        look_down_to_the_first_block(&parents, &mut standings);
        BlockLinks {
            position_by_hash,
            standings,
            is_followed,
        }
    }

    /// The height of the block called `hash`; `None` when it is not there, or when a block is missing under it.
    pub(crate) fn height_of(&self, hash: &BlockHash) -> Option<u32> {
        let position = *self.position_by_hash.get(hash)?;
        match self.standings.get(position)? {
            Standing::Height(height) => Some(*height),
            Standing::NotYetKnown | Standing::Unlinked => None,
        }
    }

    /// Whether another block names this one as the block before it.
    pub(crate) fn is_followed(&self, hash: &BlockHash) -> bool {
        let position = self.position_by_hash.get(hash);
        let flag = position.and_then(|position| self.is_followed.get(*position));
        flag.is_some_and(|is_followed| *is_followed)
    }

    /// Whether no block is missing under any other.
    pub(crate) fn join_every_block(&self) -> bool {
        let is_joined = |standing: &Standing| matches!(standing, Standing::Height(_));
        self.standings.iter().all(is_joined)
    }

    /// The height of the highest block.
    pub(crate) fn highest(&self) -> Option<u32> {
        let height_of = |standing: &Standing| match standing {
            Standing::Height(height) => Some(*height),
            Standing::NotYetKnown | Standing::Unlinked => None,
        };
        self.standings.iter().filter_map(height_of).max()
    }
}

/// Says how high each block stands, from its parent. Not by calls of calls: the chain of the main network is far deeper
/// than any stack.
fn look_down_to_the_first_block(parents: &[Option<usize>], standings: &mut [Standing]) {
    let mut above = Vec::new();
    for start in 0..parents.len() {
        let mut position = start;
        while let Some(Standing::NotYetKnown) = standings.get(position)
            && let Some(parent) = parents.get(position).copied().flatten()
        {
            above.push(position);
            position = parent;
        }
        let mut standing = standings
            .get(position)
            .copied()
            .unwrap_or(Standing::Unlinked);
        while let Some(child) = above.pop() {
            standing = standing.of_a_child();
            if let Some(standing_of_child) = standings.get_mut(child) {
                *standing_of_child = standing;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use bitcoin2050_primitives::Hash256;

    use super::*;
    use crate::scan::{BlockFileNumber, BlockLocation};

    /// The hash of the block that this number names; 0 is the one that the first block names, 32 zeros.
    fn hash(number: u8) -> BlockHash {
        BlockHash::from_hash(Hash256::from_bytes([number; 32]))
    }

    /// The blocks of these numbers, each with the number of the one before it.
    fn links_of(numbers: &[(u8, u8)]) -> BlockLinks {
        let block = |(number, before): &(u8, u8)| IndexedBlock {
            block_hash: hash(*number),
            previous_block_hash: hash(*before),
            bits: 0,
            location: BlockLocation {
                file_number: BlockFileNumber(0),
                record_offset_bytes: 0,
                block_size_bytes: 80,
            },
        };
        let blocks: Vec<IndexedBlock> = numbers.iter().map(block).collect();
        BlockLinks::among(blocks.iter())
    }

    /// In no order, with a branch.
    #[test]
    fn passing_each_block_has_its_height_whatever_the_order() {
        let links = links_of(&[(4, 3), (2, 1), (9, 2), (3, 2), (1, 0)]);
        let heights = [1, 2, 3, 4, 9].map(|number| links.height_of(&hash(number)));
        assert_eq!(heights, [Some(0), Some(1), Some(2), Some(3), Some(2)]);
        assert!(links.join_every_block());
        assert_eq!(links.highest(), Some(3));
    }

    /// The block 3 is missing: those above it have no height, however many they are.
    #[test]
    fn breaking_no_block_above_a_missing_one_has_a_height() {
        let links = links_of(&[(6, 5), (1, 0), (5, 4), (2, 1), (4, 3)]);
        let heights = [1, 2, 3, 4, 5, 6].map(|number| links.height_of(&hash(number)));
        assert_eq!(heights, [Some(0), Some(1), None, None, None, None]);
        assert!(!links.join_every_block());
        assert_eq!(links.highest(), Some(1));
    }

    /// Only the ends are followed by nobody, joined to the first block or not.
    #[test]
    fn inverse_a_block_is_followed_when_another_names_it() {
        let links = links_of(&[(1, 0), (2, 1), (9, 1), (4, 3), (5, 4)]);
        let is_followed = [1, 2, 9, 4, 5].map(|number| links.is_followed(&hash(number)));
        assert_eq!(is_followed, [true, false, false, true, false]);
        assert!(!links.is_followed(&hash(7)));
    }

    /// A node may have the same block twice.
    #[test]
    fn neutral_a_block_that_is_there_twice_has_one_height() {
        let links = links_of(&[(1, 0), (2, 1), (2, 1), (3, 2)]);
        assert_eq!(links.height_of(&hash(3)), Some(2));
        assert!(links.join_every_block());
        assert!(links.is_followed(&hash(2)));
    }

    /// No block at all is joined, and has no highest one.
    #[test]
    fn derived_an_empty_folder_misses_nothing() {
        let links = links_of(&[]);
        assert!(links.join_every_block());
        assert_eq!(links.highest(), None);
    }
}
