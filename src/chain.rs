// Copyright 2026 Mounir R'Quiba
// SPDX-License-Identifier: Apache-2.0

//! Rebuilds the chain order from the previous-block link of each header, without the block
//! index of the node.
//!
//! The indexed blocks form a forest: each block points to its parent by hash. A block whose
//! parent is not in the files starts a tree (the genesis block, or the first block kept by a
//! pruned node). In each tree the branch with the most work is the chain, as for a node. Of two with as much, it
//! is the one whose blocks were all there first: a node stays on it until another has more. The other branches are
//! stale blocks the node also stored.
//!
//! The work is the one the headers claim: nothing here checks that a hash meets its target. A node
//! stores no other block, and the validator checks it again.

use std::collections::HashMap;
use std::collections::hash_map::Entry;

use bitcoin2050_primitives::{BlockHash, ChainWork};

use crate::scan::IndexedBlock;

/// Blocks linked to one another, parent before child.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct ChainSegment {
    /// The first block's parent is not in the files; each next block's parent is the
    /// block before it.
    pub blocks: Vec<IndexedBlock>,
}

/// The result of ordering.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[non_exhaustive]
pub struct ChainOrder {
    /// One segment per tree, ordered by the location of its first block.
    pub segments: Vec<ChainSegment>,
    /// Blocks on a branch with less work than the chain of their tree, or as much and whole later.
    pub stale_blocks: Vec<IndexedBlock>,
    /// A second copy of a block already indexed (a node may store a block twice, for instance
    /// when it downloads again one it pruned). The first copy is kept.
    pub duplicate_blocks: Vec<IndexedBlock>,
}

/// The blocks as a forest: who is the child of whom. The lists go by position in `blocks`.
struct BlockForest {
    blocks: Vec<IndexedBlock>,
    /// The parent of each block; `None` for a root.
    parents: Vec<Option<usize>>,
    /// One child of each block. The others are its siblings, one after the other.
    first_children: Vec<Option<usize>>,
    next_siblings: Vec<Option<usize>>,
    root_positions: Vec<usize>,
}

impl BlockForest {
    /// The positions of the children of the block at `position`, in no order.
    fn children_of(&self, position: usize) -> impl Iterator<Item = usize> + '_ {
        let first_child = self.first_children.get(position).copied().flatten();
        std::iter::successors(first_child, |child| {
            self.next_siblings.get(*child).copied().flatten()
        })
    }

    /// The positions from the root to the block at `position`.
    fn branch_to(&self, position: usize) -> Vec<usize> {
        let mut positions: Vec<usize> = std::iter::successors(Some(position), |position| {
            self.parents.get(*position).copied().flatten()
        })
        .collect();
        positions.reverse();
        positions
    }
}

/// Orders the blocks of every scanned file into chain segments.
#[must_use]
pub fn order_by_header_links(indexed_blocks: Vec<IndexedBlock>) -> ChainOrder {
    let (unique_blocks, duplicate_blocks) = separate_duplicates(indexed_blocks);
    let forest = build_forest(unique_blocks);
    let mut is_on_chain = vec![false; forest.blocks.len()];
    let mut segments = Vec::with_capacity(forest.root_positions.len());
    for root_position in &forest.root_positions {
        let chain_positions = best_branch_from(&forest, *root_position);
        for position in &chain_positions {
            if let Some(flag) = is_on_chain.get_mut(*position) {
                *flag = true;
            }
        }
        segments.push(segment_at(&forest.blocks, &chain_positions));
    }
    let stale_blocks = forest
        .blocks
        .iter()
        .zip(&is_on_chain)
        .filter(|(_, is_chain_block)| !**is_chain_block)
        .map(|(block, _)| *block);
    ChainOrder {
        segments,
        stale_blocks: stale_blocks.collect(),
        duplicate_blocks,
    }
}

/// Whether these blocks, parent before child, are the chain of a network from its first block: the header of that one
/// names no block before it, 32 zeros.
pub(crate) fn starts_at_the_first_block(blocks: &[IndexedBlock]) -> bool {
    let first = blocks.first();
    first.is_some_and(|block| block.previous_block_hash == BlockHash::default())
}

/// Blocks that all differ, in location order, and the position of each by its hash.
struct UniqueBlocks {
    blocks: Vec<IndexedBlock>,
    position_by_hash: HashMap<BlockHash, usize>,
}

/// Keeps the first copy of each block hash.
fn separate_duplicates(indexed_blocks: Vec<IndexedBlock>) -> (UniqueBlocks, Vec<IndexedBlock>) {
    let mut position_by_hash = HashMap::with_capacity(indexed_blocks.len());
    let mut unique_blocks = Vec::with_capacity(indexed_blocks.len());
    let mut duplicate_blocks = Vec::new();
    let mut blocks_in_location_order = indexed_blocks;
    blocks_in_location_order.sort_by_key(|block| block.location);
    for block in blocks_in_location_order {
        match position_by_hash.entry(block.block_hash) {
            Entry::Vacant(place) => {
                place.insert(unique_blocks.len());
                unique_blocks.push(block);
            }
            Entry::Occupied(_) => duplicate_blocks.push(block),
        }
    }
    let unique = UniqueBlocks {
        blocks: unique_blocks,
        position_by_hash,
    };
    (unique, duplicate_blocks)
}

/// Links each block to its parent and its children; blocks whose parent is absent become roots, in location order.
fn build_forest(unique: UniqueBlocks) -> BlockForest {
    let UniqueBlocks {
        blocks,
        position_by_hash,
    } = unique;
    let mut parents = Vec::with_capacity(blocks.len());
    let mut first_children = vec![None; blocks.len()];
    let mut next_siblings = Vec::with_capacity(blocks.len());
    let mut root_positions = Vec::new();
    for (position, block) in blocks.iter().enumerate() {
        let parent = position_by_hash.get(&block.previous_block_hash).copied();
        let first_child = parent.and_then(|parent| first_children.get_mut(parent));
        next_siblings.push(first_child.and_then(|first_child| first_child.replace(position)));
        parents.push(parent);
        if parent.is_none() {
            root_positions.push(position);
        }
    }
    BlockForest {
        blocks,
        parents,
        first_children,
        next_siblings,
        root_positions,
    }
}

/// The easiest target of any network: two tries.
const EASIEST_TARGET: u32 = 0x207f_ffff;

/// What makes a branch the chain: its work, then how early the node had all of it.
#[derive(Clone, Copy)]
struct Branch {
    position: usize,
    work: ChainWork,
    /// The last written block of the branch. Before it, the node could not go to the end.
    whole_since: usize,
}

impl Branch {
    /// Whether a node leaves `other` for this one. Of two with as much work, it stays on the one that it had whole first.
    fn wins_over(&self, other: &Branch) -> bool {
        if self.work != other.work {
            return self.work > other.work;
        }
        (self.whole_since, self.position) < (other.whole_since, other.position)
    }
}

/// Positions of the branch that is the chain, starting at `root_position`, root first.
fn best_branch_from(forest: &BlockForest, root_position: usize) -> Vec<usize> {
    let mut works = BlockWorks::default();
    let mut best = Branch {
        position: root_position,
        work: works.work_of(forest.blocks.get(root_position)),
        whole_since: root_position,
    };
    // Not by calls of calls: the chain of the main network is far deeper than any stack.
    let mut waiting = vec![best];
    while let Some(branch) = waiting.pop() {
        for child in forest.children_of(branch.position) {
            waiting.push(Branch {
                position: child,
                work: branch.work.plus(works.work_of(forest.blocks.get(child))),
                whole_since: branch.whole_since.max(child),
            });
        }
        if branch.wins_over(&best) {
            best = branch;
        }
    }
    forest.branch_to(best.position)
}

/// The work of one block after the other. Two thousand blocks in a row have the same target on most networks: its work
/// is computed once for them all.
struct BlockWorks {
    last_bits: u32,
    last_work: ChainWork,
}

impl Default for BlockWorks {
    fn default() -> Self {
        BlockWorks {
            last_bits: EASIEST_TARGET,
            last_work: ChainWork::of_target(EASIEST_TARGET),
        }
    }
}

impl BlockWorks {
    /// A damaged header may state no target at all. Its block still comes after its parent, and whoever checks it says so:
    /// its work is that of the easiest target.
    fn work_of(&mut self, block: Option<&IndexedBlock>) -> ChainWork {
        let bits = block.map_or(EASIEST_TARGET, |block| block.bits);
        if bits != self.last_bits {
            self.last_bits = bits;
            self.last_work = ChainWork::of_target(bits).max(ChainWork::of_target(EASIEST_TARGET));
        }
        self.last_work
    }
}

fn segment_at(blocks: &[IndexedBlock], chain_positions: &[usize]) -> ChainSegment {
    let segment_blocks = chain_positions
        .iter()
        .filter_map(|position| blocks.get(*position).copied());
    ChainSegment {
        blocks: segment_blocks.collect(),
    }
}
