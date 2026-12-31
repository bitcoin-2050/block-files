// Copyright 2026 Mounir R'Quiba
// SPDX-License-Identifier: Apache-2.0

//! Indexes one block file by reading only the record header and the block header of each
//! record, and reports any damage with its file and byte offset.

use std::fmt;
use std::io;

use bitcoin2050_obfuscation::ObfuscationKey;
use bitcoin2050_primitives::constants::BLOCK_HEADER_SIZE_BYTES;
use bitcoin2050_primitives::{BlockHash, Hash256};

use crate::leftover::{HeldBlocks, is_leftover};
use crate::network::{NETWORK_MAGIC_SIZE_BYTES, NetworkMagic};
use crate::positioned::PositionedBytes;
use crate::record::{BLOCK_RECORD, RECORD_HEADER_SIZE_BYTES, RecordFormat, RecordHeader};
use crate::record_walk::RecordWalk;

/// Offset of the previous block hash inside the header (after the 4-byte version).
const PREVIOUS_HASH_OFFSET_BYTES: usize = 4;
/// Size of a block hash.
const BLOCK_HASH_SIZE_BYTES: usize = 32;
/// Offset of the compact target inside the header: after the version, two hashes and the time.
const BITS_OFFSET_BYTES: usize = PREVIOUS_HASH_OFFSET_BYTES + 2 * BLOCK_HASH_SIZE_BYTES + 4;
/// Size of the compact target.
const BITS_SIZE_BYTES: usize = 4;
/// Chunk used to check that a preallocated tail holds only zeros: nodes preallocate block files
/// in 16 MiB steps, so the tail is read in pieces.
const ZERO_TAIL_CHUNK_SIZE_BYTES: usize = 1 << 20;
/// `RECORD_HEADER_SIZE_BYTES` as a file offset.
const RECORD_HEADER_SIZE_OFFSET: u64 = RECORD_HEADER_SIZE_BYTES as u64;

/// The number `N` of a file `blkN.dat`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct BlockFileNumber(pub u32);

impl BlockFileNumber {
    /// The name of the file that holds the coins spent by the blocks of this one: `revN.dat`.
    #[must_use]
    pub fn undo_file_name(self) -> String {
        format!("rev{:05}.dat", self.0)
    }
}

impl fmt::Display for BlockFileNumber {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "blk{:05}.dat", self.0)
    }
}

/// Where a block's bytes sit.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct BlockLocation {
    /// The file that holds the block.
    pub file_number: BlockFileNumber,
    /// Offset of the record (its magic), not of the block.
    pub record_offset_bytes: u64,
    /// Size of the serialized block, as announced by its record header.
    pub block_size_bytes: u32,
}

impl BlockLocation {
    /// Offset of the first byte of the block, after the record header.
    #[must_use]
    pub fn block_offset_bytes(&self) -> u64 {
        // The scanner only records a block whose bytes all lie within the file, so
        // this sum is below the file length.
        self.record_offset_bytes
            .saturating_add(RECORD_HEADER_SIZE_OFFSET)
    }

    /// Offset of the byte after the last one of the block.
    pub(crate) fn end_offset_bytes(&self) -> u64 {
        self.block_offset_bytes()
            .saturating_add(u64::from(self.block_size_bytes))
    }
}

/// One block found by the scan.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IndexedBlock {
    /// Hash of the block header.
    pub block_hash: BlockHash,
    /// The parent hash in the header: the link that rebuilds the chain order.
    pub previous_block_hash: BlockHash,
    /// The target of the header, in its compact form: how hard the block was to find.
    pub bits: u32,
    /// Where the block's bytes sit.
    pub location: BlockLocation,
}

/// What stopped the scan of a file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ScanErrorKind {
    /// The record does not start with the network magic (wrong network, wrong key, or
    /// damaged bytes). `found` is the deobfuscated value.
    WrongMagic {
        /// The four bytes found, deobfuscated.
        found: [u8; NETWORK_MAGIC_SIZE_BYTES],
    },
    /// The announced block size is outside what consensus allows.
    BlockSizeOutOfRange {
        /// The size the record header announces.
        announced_size_bytes: u32,
    },
    /// What the record holds is no block of the announced size, and no other block follows it: a size that changed hides the
    /// blocks after it.
    NoBlockOfThatSize {
        /// The size the record header announces.
        announced_size_bytes: u32,
    },
    /// The announced size of an undo record is outside what consensus allows.
    UndoSizeOutOfRange {
        /// The size the record header announces.
        announced_size_bytes: u32,
    },
    /// The file ends inside the record.
    TruncatedRecord {
        /// Bytes the record needs from its offset.
        needed_bytes: u64,
        /// Bytes left in the file from that offset.
        available_bytes: u64,
    },
    /// The header of the block is not the one that was mined: its hash is above its target, or one byte of it has changed, as
    /// the names that the blocks give to one another tell. The blocks after it are given all the same.
    ChangedHeader,
    /// The file could not be read.
    Unreadable {
        /// What the operating system reported.
        reason: io::ErrorKind,
    },
}

impl fmt::Display for ScanErrorKind {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ScanErrorKind::WrongMagic { found } => write!(
                formatter,
                "the record starts with {found:02x?}, not with the network's magic"
            ),
            ScanErrorKind::BlockSizeOutOfRange {
                announced_size_bytes,
            } => write!(
                formatter,
                "the record announces a block of {announced_size_bytes} bytes, a size no block has"
            ),
            ScanErrorKind::NoBlockOfThatSize {
                announced_size_bytes,
            } => write!(
                formatter,
                "the record announces a block of {announced_size_bytes} bytes, and does not hold one"
            ),
            ScanErrorKind::UndoSizeOutOfRange {
                announced_size_bytes,
            } => write!(
                formatter,
                "the record announces the coins spent by a block in {announced_size_bytes} bytes, a size \
                 they never take"
            ),
            ScanErrorKind::TruncatedRecord {
                needed_bytes,
                available_bytes,
            } => write!(
                formatter,
                "the record needs {needed_bytes} bytes, the file has {available_bytes} left"
            ),
            ScanErrorKind::ChangedHeader => {
                formatter.write_str("the header of this block has changed since it was mined")
            }
            ScanErrorKind::Unreadable { reason } => {
                write!(formatter, "the file cannot be read: {reason}")
            }
        }
    }
}

impl std::error::Error for ScanErrorKind {}

/// A damaged record, with its exact position.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScanError {
    /// The damaged file.
    pub file_number: BlockFileNumber,
    /// Offset of the record where the damage was found.
    pub offset_bytes: u64,
    /// What is wrong with the record.
    pub kind: ScanErrorKind,
}

impl fmt::Display for ScanError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            formatter,
            "{} at byte {}: {}",
            self.file_number, self.offset_bytes, self.kind
        )?;
        // No disk damages the first record of a good file more often than its reader is given the wrong folder.
        if self.offset_bytes == 0 && matches!(self.kind, ScanErrorKind::WrongMagic { .. }) {
            formatter.write_str(" (is it the right network, and is `xor.dat` in the folder?)")?;
        }
        Ok(())
    }
}

impl std::error::Error for ScanError {}

/// How the scan of a file ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FileEnd {
    /// The last record ends exactly at the end of the file.
    Complete,
    /// Only zeros follow `offset_bytes`: the space a node preallocates in the file it is still
    /// writing.
    PreallocatedTail {
        /// Where the zeros start.
        offset_bytes: u64,
    },
    /// What follows `offset_bytes` was left there by an older writing: a node that was killed writes its last
    /// blocks again, over the old ones, and a piece of an old one may stand after them. No block is missing: these
    /// bytes are those of blocks that the files hold, or too few for a block. Any others are [`FileEnd::Damaged`].
    Leftover {
        /// Where it starts.
        offset_bytes: u64,
    },
    /// A damaged record; the blocks before it are kept.
    Damaged(ScanError),
}

/// The blocks of one file, in file order, and how the file ended.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct FileScan {
    /// The blocks found, in file order.
    pub blocks: Vec<IndexedBlock>,
    /// How the scan of the file ended.
    pub end: FileEnd,
}

/// What stays the same through one scan, of a block file or of an undo file.
pub(crate) struct ScanContext<'source, Source: PositionedBytes + ?Sized> {
    pub(crate) source: &'source Source,
    pub(crate) file_number: BlockFileNumber,
    pub(crate) file_length_bytes: u64,
    pub(crate) key: ObfuscationKey,
    pub(crate) magic: NetworkMagic,
    pub(crate) format: &'static RecordFormat,
}

impl<'source, Source: PositionedBytes + ?Sized> ScanContext<'source, Source> {
    /// The scan of `source`, whose records are in `format`.
    pub(crate) fn new(
        source: &'source Source,
        file_number: BlockFileNumber,
        key: ObfuscationKey,
        magic: NetworkMagic,
        format: &'static RecordFormat,
    ) -> Result<Self, ScanError> {
        let file_length_bytes = source
            .length_bytes()
            .map_err(|io_error| unreadable(file_number, 0, &io_error))?;
        Ok(ScanContext {
            source,
            file_number,
            file_length_bytes,
            key,
            magic,
            format,
        })
    }
}

/// What stands at one place of a file.
pub(crate) enum NextRecord {
    /// A record whose bytes are all in the file, with the size of what it holds.
    Record { payload_size_bytes: u32 },
    /// No more records.
    EndOfFile(FileEnd),
}

/// Indexes every record of one block file, in file order.
///
/// The scan stops at the first damaged record and keeps the blocks before it, so that a file
/// the node is still writing, or a damaged one, still yields what can be trusted.
///
/// It reads the frame of each record and its header. Nothing of what the record holds is checked: neither its Merkle root,
/// nor the link to the block before.
pub fn scan_file<Source: PositionedBytes + ?Sized>(
    source: &Source,
    file_number: BlockFileNumber,
    key: ObfuscationKey,
    magic: NetworkMagic,
) -> FileScan {
    let mut blocks = Vec::new();
    let end = ScanContext::new(source, file_number, key, magic, &BLOCK_RECORD)
        .and_then(|context| {
            index_blocks(&context, &mut blocks).or_else(|damage| {
                let held = HeldBlocks {
                    context: &context,
                    blocks: &blocks,
                };
                end_of_older_writing(&context, damage, &[held])
            })
        })
        .unwrap_or_else(FileEnd::Damaged);
    FileScan { blocks, end }
}

/// The scan of a file whose end alone was damage, once the blocks of the `next` file are known too: a node that
/// writes its last blocks again may have no room left for some, and goes on in another file.
pub(crate) fn scan_beside_next_file<Source: PositionedBytes + ?Sized>(
    scan: FileScan,
    (source, next_source): (&Source, &Source),
    next: &FileScan,
    (key, magic): (ObfuscationKey, NetworkMagic),
) -> FileScan {
    let (FileEnd::Damaged(damage), Some(next_block)) = (&scan.end, next.blocks.first()) else {
        return scan;
    };
    let next_number = next_block.location.file_number;
    let end = ScanContext::new(source, damage.file_number, key, magic, &BLOCK_RECORD).and_then(
        |context| {
            let next_context =
                ScanContext::new(next_source, next_number, key, magic, &BLOCK_RECORD)?;
            let held = [
                HeldBlocks {
                    context: &context,
                    blocks: &scan.blocks,
                },
                HeldBlocks {
                    context: &next_context,
                    blocks: &next.blocks,
                },
            ];
            end_of_older_writing(&context, damage.clone(), &held)
        },
    );
    match end {
        Ok(end) => FileScan { end, ..scan },
        Err(_) => scan,
    }
}

/// How the file ends when `damage` is only what an older writing of the blocks `held` left; the damage otherwise.
fn end_of_older_writing<Source: PositionedBytes + ?Sized>(
    context: &ScanContext<'_, Source>,
    damage: ScanError,
    held: &[HeldBlocks<'_, '_, Source>],
) -> Result<FileEnd, ScanError> {
    let offset_bytes = damage.offset_bytes;
    let ScanErrorKind::WrongMagic { found } = damage.kind else {
        return Err(damage);
    };
    // Zeros are no piece of a block: the system lost what stood there.
    let mut raw_found = found;
    context.key.apply(&mut raw_found, offset_bytes);
    if raw_found != [0; NETWORK_MAGIC_SIZE_BYTES] && is_leftover(context, offset_bytes, held)? {
        return Ok(FileEnd::Leftover { offset_bytes });
    }
    Err(damage)
}

/// Adds the blocks of the file to `blocks`, up to its end or to the first damage.
fn index_blocks<Source: PositionedBytes + ?Sized>(
    context: &ScanContext<'_, Source>,
    blocks: &mut Vec<IndexedBlock>,
) -> Result<FileEnd, ScanError> {
    let mut locations = Vec::new();
    let mut block_headers = Vec::new();
    let end = for_each_record(context, |walk, record_offset_bytes, block_size_bytes| {
        let location = BlockLocation {
            file_number: context.file_number,
            record_offset_bytes,
            block_size_bytes,
        };
        let mut block_header = [0; BLOCK_HEADER_SIZE_BYTES];
        walk.read_deobfuscated(&mut block_header, location.block_offset_bytes())?;
        locations.push(location);
        block_headers.push(block_header);
        Ok(())
    });
    // Several headers at once take the processor less time than one after the other.
    let header_hashes = Hash256::double_sha256_many(&block_headers);
    for ((block_header, header_hash), location) in
        block_headers.iter().zip(header_hashes).zip(locations)
    {
        blocks.push(linked_block(
            block_header,
            BlockHash::from_hash(header_hash),
            location,
        ));
    }
    end
}

/// Calls `visit` with the offset of each record and the size of what it holds, up to the end of the
/// file or to the first damage.
pub(crate) fn for_each_record<Source: PositionedBytes + ?Sized>(
    context: &ScanContext<'_, Source>,
    mut visit: impl FnMut(&mut RecordWalk<'_, '_, Source>, u64, u32) -> Result<(), ScanError>,
) -> Result<FileEnd, ScanError> {
    let mut walk = RecordWalk::new(context);
    let mut record_offset_bytes = 0;
    loop {
        match next_record(&mut walk, record_offset_bytes)? {
            NextRecord::Record { payload_size_bytes } => {
                visit(&mut walk, record_offset_bytes, payload_size_bytes)?;
                // The record was checked to lie within the file length.
                record_offset_bytes = record_offset_bytes
                    .saturating_add(context.format.record_size_bytes(payload_size_bytes));
            }
            NextRecord::EndOfFile(end) => return Ok(end),
        }
    }
}

/// Looks at the record header at `record_offset_bytes`.
fn next_record<Source: PositionedBytes + ?Sized>(
    walk: &mut RecordWalk<'_, '_, Source>,
    record_offset_bytes: u64,
) -> Result<NextRecord, ScanError> {
    let context = walk.context;
    let available_bytes = context
        .file_length_bytes
        .saturating_sub(record_offset_bytes);
    if available_bytes == 0 {
        return Ok(NextRecord::EndOfFile(FileEnd::Complete));
    }
    let raw_start = read_raw_record_start(walk, record_offset_bytes, available_bytes)?;
    let starts_with_zeros = raw_start.iter().all(|byte| *byte == 0);
    if starts_with_zeros && is_zero_tail(context, record_offset_bytes)? {
        let end = FileEnd::PreallocatedTail {
            offset_bytes: record_offset_bytes,
        };
        return Ok(NextRecord::EndOfFile(end));
    }
    let record_header =
        check_record_header(context, raw_start, record_offset_bytes, available_bytes)?;
    Ok(NextRecord::Record {
        payload_size_bytes: record_header.payload_size_bytes,
    })
}

/// The raw (still obfuscated) bytes of a record header; when fewer than 8 bytes remain,
/// those bytes followed by zeros.
fn read_raw_record_start<Source: PositionedBytes + ?Sized>(
    walk: &mut RecordWalk<'_, '_, Source>,
    record_offset_bytes: u64,
    available_bytes: u64,
) -> Result<[u8; RECORD_HEADER_SIZE_BYTES], ScanError> {
    let mut raw_start = [0; RECORD_HEADER_SIZE_BYTES];
    let readable_bytes = available_bytes.min(RECORD_HEADER_SIZE_OFFSET);
    let readable_length = usize::try_from(readable_bytes).unwrap_or(RECORD_HEADER_SIZE_BYTES);
    if let Some(readable_part) = raw_start.get_mut(..readable_length) {
        walk.read_raw(readable_part, record_offset_bytes)?;
    }
    Ok(raw_start)
}

/// Deobfuscates the record header and checks its length, magic and size.
fn check_record_header<Source: PositionedBytes + ?Sized>(
    context: &ScanContext<'_, Source>,
    mut header_bytes: [u8; RECORD_HEADER_SIZE_BYTES],
    record_offset_bytes: u64,
    available_bytes: u64,
) -> Result<RecordHeader, ScanError> {
    let error_here = |kind| ScanError {
        file_number: context.file_number,
        offset_bytes: record_offset_bytes,
        kind,
    };
    if available_bytes < RECORD_HEADER_SIZE_OFFSET {
        return Err(error_here(ScanErrorKind::TruncatedRecord {
            needed_bytes: RECORD_HEADER_SIZE_OFFSET,
            available_bytes,
        }));
    }
    context.key.apply(&mut header_bytes, record_offset_bytes);
    let record_header = RecordHeader::from_bytes(header_bytes);
    if record_header.magic != *context.magic.as_bytes() {
        return Err(error_here(ScanErrorKind::WrongMagic {
            found: record_header.magic,
        }));
    }
    let payload_size_bytes = record_header.payload_size_bytes;
    if !context.format.is_size_in_range(payload_size_bytes) {
        let size_fault = context.format.size_fault;
        return Err(error_here(size_fault(payload_size_bytes)));
    }
    let needed_bytes = context.format.record_size_bytes(payload_size_bytes);
    if available_bytes < needed_bytes {
        return Err(error_here(ScanErrorKind::TruncatedRecord {
            needed_bytes,
            available_bytes,
        }));
    }
    Ok(record_header)
}

/// What the chain is rebuilt from: the hash of a block, that of its parent, and its target.
pub(crate) fn index_block(
    header_bytes: &[u8; BLOCK_HEADER_SIZE_BYTES],
    location: BlockLocation,
) -> IndexedBlock {
    let block_hash = BlockHash::from_hash(Hash256::double_sha256(header_bytes));
    linked_block(header_bytes, block_hash, location)
}

/// The same, for a header whose hash is known.
fn linked_block(
    header_bytes: &[u8; BLOCK_HEADER_SIZE_BYTES],
    block_hash: BlockHash,
    location: BlockLocation,
) -> IndexedBlock {
    let mut previous_hash_bytes = [0; BLOCK_HASH_SIZE_BYTES];
    let previous_hash_end = PREVIOUS_HASH_OFFSET_BYTES + BLOCK_HASH_SIZE_BYTES;
    if let Some(previous_hash) = header_bytes.get(PREVIOUS_HASH_OFFSET_BYTES..previous_hash_end) {
        previous_hash_bytes.copy_from_slice(previous_hash);
    }
    let mut bits_bytes = [0; BITS_SIZE_BYTES];
    let bits_end = BITS_OFFSET_BYTES + BITS_SIZE_BYTES;
    if let Some(bits) = header_bytes.get(BITS_OFFSET_BYTES..bits_end) {
        bits_bytes.copy_from_slice(bits);
    }
    IndexedBlock {
        block_hash,
        previous_block_hash: BlockHash::from_hash(Hash256::from_bytes(previous_hash_bytes)),
        bits: u32::from_le_bytes(bits_bytes),
        location,
    }
}

/// Fills `buffer` with the bytes at `offset_bytes`, deobfuscated.
pub(crate) fn read_deobfuscated<Source: PositionedBytes + ?Sized>(
    context: &ScanContext<'_, Source>,
    buffer: &mut [u8],
    offset_bytes: u64,
) -> Result<(), ScanError> {
    read_raw(context, buffer, offset_bytes)?;
    context.key.apply(buffer, offset_bytes);
    Ok(())
}

/// Reads bytes of the file as they are, still masked.
pub(crate) fn read_raw<Source: PositionedBytes + ?Sized>(
    context: &ScanContext<'_, Source>,
    buffer: &mut [u8],
    offset_bytes: u64,
) -> Result<(), ScanError> {
    context
        .source
        .read_exact_at(buffer, offset_bytes)
        .map_err(|io_error| unreadable(context.file_number, offset_bytes, &io_error))
}

/// True when every raw byte from `offset_bytes` to the end of the file is zero. A node writes
/// zeros only through preallocation: an obfuscated record is never all zeros because its magic
/// is not the key.
fn is_zero_tail<Source: PositionedBytes + ?Sized>(
    context: &ScanContext<'_, Source>,
    offset_bytes: u64,
) -> Result<bool, ScanError> {
    let mut chunk = Vec::new();
    let mut chunk_offset_bytes = offset_bytes;
    while chunk_offset_bytes < context.file_length_bytes {
        let remaining_bytes = context.file_length_bytes - chunk_offset_bytes;
        let chunk_size_bytes = usize::try_from(remaining_bytes)
            .map_or(ZERO_TAIL_CHUNK_SIZE_BYTES, |remaining| {
                remaining.min(ZERO_TAIL_CHUNK_SIZE_BYTES)
            });
        chunk.resize(chunk_size_bytes, 0);
        context
            .source
            .read_exact_at(&mut chunk, chunk_offset_bytes)
            .map_err(|io_error| unreadable(context.file_number, chunk_offset_bytes, &io_error))?;
        if chunk.iter().any(|byte| *byte != 0) {
            return Ok(false);
        }
        chunk_offset_bytes += u64::try_from(chunk_size_bytes).unwrap_or(u64::MAX);
    }
    Ok(true)
}

fn unreadable(file_number: BlockFileNumber, offset_bytes: u64, io_error: &io::Error) -> ScanError {
    ScanError {
        file_number,
        offset_bytes,
        kind: ScanErrorKind::Unreadable {
            reason: io_error.kind(),
        },
    }
}
