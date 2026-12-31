// Copyright 2026 Mounir R'Quiba
// SPDX-License-Identifier: Apache-2.0

//! The whole chain of a node, each block with its height: what most programs want, in one call. A folder
//! that does not hold it is refused, with the reason.

use std::collections::HashMap;
use std::fmt;
use std::path::{Path, PathBuf};

use bitcoin2050_primitives::BlockHash;

use crate::chain::{ChainOrder, order_by_header_links, starts_at_the_first_block};
use crate::delivery::BlockReader;
use crate::directory::{BlockDirectory, DirectoryError, FileScanOutcome};
use crate::network::NetworkMagic;
use crate::proof_of_work::has_proof_of_work;
use crate::scan::{BlockFileNumber, FileEnd, IndexedBlock, ScanError, ScanErrorKind};
use crate::undo::UndoReader;

/// Why the files of a folder are not a whole chain.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum NodeChainError {
    /// The folder cannot be opened.
    Directory(DirectoryError),
    /// The folder has no block file.
    NoBlockFile {
        /// The folder.
        path: PathBuf,
    },
    /// The last block file is not there, and its undo file is: the chain would end earlier, without a word.
    LastFileMissing {
        /// The block file.
        missing: BlockFileNumber,
    },
    /// The files are those of another network.
    OtherNetwork {
        /// The network asked for.
        expected: NetworkMagic,
        /// The four bytes that the files start with. Of no network when the key `xor.dat` is missing or another's.
        found: NetworkMagic,
    },
    /// A file is damaged: the blocks after the damage would be missing without a word. A node that is
    /// running may be writing its last block: try again.
    Damaged(ScanError),
    /// The blocks do not make one chain from the first block: the node prunes, it is still downloading, or a
    /// file is missing. [`order_by_header_links`] gives the pieces.
    NotWhole {
        /// How many pieces of chain the files hold.
        piece_count: usize,
        /// Where the piece that starts at the first block of the network ends; `None` when that block is not there.
        last_height: Option<u32>,
    },
}

impl fmt::Display for NodeChainError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            NodeChainError::Directory(error) => error.fmt(formatter),
            NodeChainError::NoBlockFile { path } => write!(
                formatter,
                "{} has no blk*.dat file: give the folder `blocks` of the node",
                path.display()
            ),
            NodeChainError::LastFileMissing { missing } => write!(
                formatter,
                "{missing} is missing: {}, which goes with it, is there",
                missing.undo_file_name()
            ),
            NodeChainError::OtherNetwork { expected, found } => {
                let (found_name, expected_name) = (found.name(), expected.name());
                write!(
                    formatter,
                    "the files are of {found_name}, not of {expected_name}"
                )?;
                if found.known_name().is_none() {
                    formatter.write_str(
                        ". Were they copied without the file xor.dat of their folder? It holds the key that masks them",
                    )?;
                }
                Ok(())
            }
            NodeChainError::Damaged(error) => error.fmt(formatter),
            NodeChainError::NotWhole {
                last_height: None, ..
            } => formatter.write_str(
                "the first block of the network is not in the files: the node deletes its old blocks, or blk00000.dat is missing",
            ),
            NodeChainError::NotWhole {
                last_height: Some(last_height),
                ..
            } => write!(
                formatter,
                "the chain stops at block {last_height}, and other blocks of the files do not follow it: the node is \
                 still downloading, or a block is missing"
            ),
        }
    }
}

impl std::error::Error for NodeChainError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            NodeChainError::Directory(error) => Some(error),
            NodeChainError::Damaged(error) => Some(error),
            NodeChainError::NoBlockFile { .. }
            | NodeChainError::LastFileMissing { .. }
            | NodeChainError::OtherNetwork { .. }
            | NodeChainError::NotWhole { .. } => None,
        }
    }
}

/// The chain that the files of a node hold, from the first block. The bytes of the blocks stay on the disk.
#[derive(Debug, Clone)]
pub struct NodeChain {
    directory: BlockDirectory,
    blocks: Vec<IndexedBlock>,
    height_by_hash: HashMap<BlockHash, u32>,
    stale_blocks: Vec<IndexedBlock>,
    leftovers: Vec<(BlockFileNumber, u64)>,
}

impl NodeChain {
    /// Reads the header of every block in `blocks_folder`, the folder `blocks` of a node, stopped or
    /// running, and puts them in order. Some 520 bytes of memory a block: half a gigabyte for the main network.
    ///
    /// # Errors
    ///
    /// [`NodeChainError`]: another folder, another network, or a chain that is not whole.
    pub fn open(blocks_folder: &Path, magic: NetworkMagic) -> Result<NodeChain, NodeChainError> {
        let directory =
            BlockDirectory::open(blocks_folder, magic).map_err(NodeChainError::Directory)?;
        if directory.file_numbers().is_empty() {
            return Err(NodeChainError::NoBlockFile {
                path: blocks_folder.to_path_buf(),
            });
        }
        if let Some(missing) = directory.last_file_missing() {
            return Err(NodeChainError::LastFileMissing { missing });
        }
        let files = directory.scan_all_files();
        refuse_damage(&files, magic)?;
        let leftover_of = |file: &FileScanOutcome| match file.scan.end {
            FileEnd::Leftover { offset_bytes } => Some((file.file_number, offset_bytes)),
            FileEnd::Complete | FileEnd::PreallocatedTail { .. } | FileEnd::Damaged(_) => None,
        };
        let leftovers = files.iter().filter_map(leftover_of).collect();
        let found = files.into_iter().flat_map(|file| file.scan.blocks);
        let (blocks, stale_blocks) = one_chain(order_by_header_links(found.collect()))?;
        let height_by_hash = (0_u32..)
            .zip(&blocks)
            .map(|(height, block)| (block.block_hash, height))
            .collect();
        let chain = NodeChain {
            directory,
            blocks,
            height_by_hash,
            stale_blocks,
            leftovers,
        };
        chain.refuse_a_changed_end()?;
        Ok(chain)
    }

    /// A header that changed breaks the link with the next block. The last one has none: only its work tells. Nor has a block
    /// that lost, and one as high as the last may have won before it changed.
    fn refuse_a_changed_end(&self) -> Result<(), NodeChainError> {
        let magic = self.directory.magic();
        let has_changed = |block: &&IndexedBlock| !has_proof_of_work(block, magic);
        let last = self.blocks.last();
        let changed = last.filter(has_changed).or_else(|| {
            let mut changed_stale_blocks = self.stale_blocks.iter().filter(has_changed);
            changed_stale_blocks.find(|block| self.is_as_high_as_the_last(block))
        });
        let Some(changed) = changed else {
            return Ok(());
        };
        Err(NodeChainError::Damaged(ScanError {
            file_number: changed.location.file_number,
            offset_bytes: changed.location.record_offset_bytes,
            kind: ScanErrorKind::ChangedHeader,
        }))
    }

    fn is_as_high_as_the_last(&self, stale_block: &IndexedBlock) -> bool {
        let mut blocks_above_the_chain = 1;
        let mut parent = stale_block.previous_block_hash;
        while !self.height_by_hash.contains_key(&parent) {
            let mut stale_blocks = self.stale_blocks.iter();
            let Some(below) = stale_blocks.find(|block| block.block_hash == parent) else {
                return false;
            };
            blocks_above_the_chain += 1;
            parent = below.previous_block_hash;
        }
        let parent_position = self.height_by_hash.get(&parent);
        let height = parent_position.and_then(|height| usize::try_from(*height).ok());
        height.is_some_and(|height| height + blocks_above_the_chain + 1 >= self.blocks.len())
    }

    /// Each block with its height, from the first to the last.
    pub fn blocks(&self) -> impl DoubleEndedIterator<Item = (u32, &IndexedBlock)> {
        let heights = 0..u32::try_from(self.blocks.len()).unwrap_or(u32::MAX);
        heights.zip(&self.blocks)
    }

    /// The block at `height`.
    #[must_use]
    pub fn block_at(&self, height: u32) -> Option<&IndexedBlock> {
        self.blocks.get(usize::try_from(height).ok()?)
    }

    /// The block called `block_hash`, with its height; `None` when it is not on the chain.
    #[must_use]
    pub fn find(&self, block_hash: &BlockHash) -> Option<(u32, &IndexedBlock)> {
        let height = *self.height_by_hash.get(block_hash)?;
        Some((height, self.block_at(height)?))
    }

    /// The blocks that lost: another took their place on the chain. The last ones may have as much work as it, and came
    /// later.
    #[must_use]
    pub fn stale_blocks(&self) -> &[IndexedBlock] {
        &self.stale_blocks
    }

    /// Where the bytes start that a killed node left after its last block, with their file: they are of no block that it
    /// still has. A program that shows the chain does well to say so.
    #[must_use]
    pub fn leftovers(&self) -> &[(BlockFileNumber, u64)] {
        &self.leftovers
    }

    /// The numbers that no file has, before the last one. A node that prunes leaves some: it deletes a file when all its blocks are
    /// old enough, and keeps the one before for a single recent block. With any other node, a file is missing.
    ///
    /// When a block of the chain was in such a file, [`open`](NodeChain::open) refuses the folder. When all that it held was after
    /// the last block, or had lost, this is the only sign. Refuse it yourself if you know that your node does not prune:
    ///
    /// ```
    /// use std::path::Path;
    ///
    /// use bitcoin2050_block_files::{NetworkMagic, NodeChain};
    ///
    /// /// The chain of a node that keeps every block.
    /// fn open_every_block(folder: &Path) -> Result<NodeChain, Box<dyn std::error::Error>> {
    ///     let chain = NodeChain::open(folder, NetworkMagic::MAINNET)?;
    ///     if let Some(missing) = chain.missing_file_numbers().next() {
    ///         return Err(format!("{missing} is missing").into());
    ///     }
    ///     Ok(chain)
    /// }
    /// # let folder = std::env::temp_dir().join(format!("missing-file-number-{}", std::process::id()));
    /// # std::fs::create_dir_all(&folder)?;
    /// # let first_block = "0100000000000000000000000000000000000000000000000000000000000000000000003ba3edfd7a7b12b27ac72c3e\
    /// #     67768f617fc81bc3888a51323a9fb8aa4b1e5e4a29ab5f49ffff001d1dac2b7c01010000000100000000000000000000000000000000000000\
    /// #     00000000000000000000000000ffffffff4d04ffff001d0104455468652054696d65732030332f4a616e2f32303039204368616e63656c6c6f\
    /// #     72206f6e206272696e6b206f66207365636f6e64206261696c6f757420666f722062616e6b73ffffffff0100f2052a01000000434104678afd\
    /// #     b0fe5548271967f1a67130b7105cd6a828e03909a67962e0ea1f61deb649f6bc3f4cef38c4f35504e51ec112de5c384df7ba0b8d578a4c702b\
    /// #     6bf11d5fac00000000";
    /// # let digits: Vec<u8> = first_block.bytes().map(|digit| (digit as char).to_digit(16).unwrap() as u8).collect();
    /// # let block: Vec<u8> = digits.chunks(2).map(|pair| pair[0] << 4 | pair[1]).collect();
    /// # let record = bitcoin2050_block_files::encode_record(NetworkMagic::MAINNET, &block)?;
    /// # std::fs::write(folder.join("blk00000.dat"), record)?;
    ///
    /// // The folder has the files blk00000.dat and blk00002.dat.
    /// # std::fs::write(folder.join("blk00002.dat"), [])?;
    /// let refusal = open_every_block(&folder).unwrap_err();
    /// # std::fs::remove_dir_all(&folder)?;
    /// assert_eq!(refusal.to_string(), "blk00001.dat is missing");
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    pub fn missing_file_numbers(&self) -> impl Iterator<Item = BlockFileNumber> + '_ {
        let mut expected_number = 0;
        let file_numbers = self.directory.file_numbers().iter();
        // One range after the other, and no list: a file may have any number.
        file_numbers.flat_map(move |file_number| {
            let missing_before_it = expected_number..file_number.0;
            expected_number = file_number.0.saturating_add(1);
            missing_before_it.map(BlockFileNumber)
        })
    }

    /// What reads the bytes of these blocks.
    #[must_use]
    pub fn reader(&self) -> BlockReader<'_> {
        BlockReader::new(&self.directory)
    }

    /// What reads the coins that these blocks spent, from the files `rev*.dat`.
    #[must_use]
    pub fn undo_reader(&self) -> UndoReader<'_> {
        UndoReader::new(&self.directory)
    }

    /// The files.
    #[must_use]
    pub fn directory(&self) -> &BlockDirectory {
        &self.directory
    }
}

/// The first damage in the files. When the very first bytes are those of another network, nothing is
/// damaged: it is the wrong network.
fn refuse_damage(files: &[FileScanOutcome], expected: NetworkMagic) -> Result<(), NodeChainError> {
    let damaged = files.iter().find_map(|file| match &file.scan.end {
        FileEnd::Damaged(error) => Some(error),
        FileEnd::Complete | FileEnd::PreallocatedTail { .. } | FileEnd::Leftover { .. } => None,
    });
    let Some(error) = damaged else {
        return Ok(());
    };
    let has_blocks = files.iter().any(|file| !file.scan.blocks.is_empty());
    if let ScanErrorKind::WrongMagic { found } = &error.kind
        && !has_blocks
    {
        return Err(NodeChainError::OtherNetwork {
            expected,
            found: NetworkMagic::from_bytes(*found),
        });
    }
    Err(NodeChainError::Damaged(error.clone()))
}

/// The blocks of the chain, and those that lost.
fn one_chain(order: ChainOrder) -> Result<(Vec<IndexedBlock>, Vec<IndexedBlock>), NodeChainError> {
    let piece_count = order.segments.len();
    let mut segments = order.segments.into_iter();
    let chain = segments.find(|segment| starts_at_the_first_block(&segment.blocks));
    match chain {
        Some(chain) if piece_count == 1 => Ok((chain.blocks, order.stale_blocks)),
        chain => {
            let last_height = chain.and_then(|chain| u32::try_from(chain.blocks.len() - 1).ok());
            Err(NodeChainError::NotWhole {
                piece_count,
                last_height,
            })
        }
    }
}
