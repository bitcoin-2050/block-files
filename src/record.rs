// Copyright 2026 Mounir R'Quiba
// SPDX-License-Identifier: Apache-2.0

//! The framing of one record: network magic (4 bytes), size (4 bytes, little-endian), then the
//! serialized block in a `blk*.dat` file, or the coins it spent and a checksum in a `rev*.dat` file.

use std::fmt;
use std::ops::RangeInclusive;

use bitcoin2050_primitives::constants::{BLOCK_HEADER_SIZE_BYTES, MAX_BLOCK_WEIGHT_UNITS};

use crate::network::{NETWORK_MAGIC_SIZE_BYTES, NetworkMagic};
use crate::scan::ScanErrorKind;

/// Size of the size field, in bytes.
pub(crate) const SIZE_FIELD_SIZE_BYTES: usize = 4;

/// Magic and size, written before each block.
pub const RECORD_HEADER_SIZE_BYTES: usize = NETWORK_MAGIC_SIZE_BYTES + SIZE_FIELD_SIZE_BYTES;

/// The smallest block: a header alone.
#[expect(
    clippy::cast_possible_truncation,
    reason = "80 fits in u32, checked by the assertion below"
)]
pub const MIN_BLOCK_SIZE_BYTES: u32 = BLOCK_HEADER_SIZE_BYTES as u32;

/// The largest serialized block consensus allows: every byte weighs at least one weight unit
/// (BIP141), so the size never exceeds the weight limit.
#[expect(
    clippy::cast_possible_truncation,
    reason = "the weight limit fits in u32, checked by the assertion below"
)]
pub const MAX_BLOCK_SIZE_BYTES: u32 = MAX_BLOCK_WEIGHT_UNITS as u32;

const _: () = assert!(
    MAX_BLOCK_WEIGHT_UNITS <= u32::MAX as u64,
    "the block size field is 32 bits wide"
);
const _: () = assert!(
    BLOCK_HEADER_SIZE_BYTES <= u32::MAX as usize,
    "a header size fits the block size field"
);

/// What the records of one kind of file have in common.
pub(crate) struct RecordFormat {
    /// The sizes that what a record holds may have.
    pub(crate) payload_sizes_bytes: RangeInclusive<u32>,
    /// Bytes after what the record holds, which its size does not count.
    pub(crate) trailer_size_bytes: u64,
    /// What is wrong with a size outside the range.
    pub(crate) size_fault: fn(u32) -> ScanErrorKind,
}

impl RecordFormat {
    /// True when a record may hold this many bytes.
    pub(crate) fn is_size_in_range(&self, payload_size_bytes: u32) -> bool {
        self.payload_sizes_bytes.contains(&payload_size_bytes)
    }

    /// The whole record, from its magic to its last byte.
    pub(crate) fn record_size_bytes(&self, payload_size_bytes: u32) -> u64 {
        RECORD_HEADER_SIZE_BYTES as u64 + u64::from(payload_size_bytes) + self.trailer_size_bytes
    }
}

/// The records of a `blk*.dat` file.
pub(crate) static BLOCK_RECORD: RecordFormat = RecordFormat {
    payload_sizes_bytes: MIN_BLOCK_SIZE_BYTES..=MAX_BLOCK_SIZE_BYTES,
    trailer_size_bytes: 0,
    size_fault: |announced_size_bytes| ScanErrorKind::BlockSizeOutOfRange {
        announced_size_bytes,
    },
};

/// The decoded record header.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct RecordHeader {
    pub(crate) magic: [u8; NETWORK_MAGIC_SIZE_BYTES],
    pub(crate) payload_size_bytes: u32,
}

impl RecordHeader {
    /// Splits the 8 deobfuscated bytes into magic and size.
    pub(crate) fn from_bytes(bytes: [u8; RECORD_HEADER_SIZE_BYTES]) -> RecordHeader {
        let (magic, size) = bytes.split_at(NETWORK_MAGIC_SIZE_BYTES);
        let mut magic_bytes = [0; NETWORK_MAGIC_SIZE_BYTES];
        magic_bytes.copy_from_slice(magic);
        let mut size_bytes = [0; SIZE_FIELD_SIZE_BYTES];
        size_bytes.copy_from_slice(size);
        RecordHeader {
            magic: magic_bytes,
            payload_size_bytes: u32::from_le_bytes(size_bytes),
        }
    }
}

/// True when a block of this size may appear in a valid chain.
pub(crate) fn is_block_size_in_range(block_size_bytes: u32) -> bool {
    BLOCK_RECORD.is_size_in_range(block_size_bytes)
}

/// Why a record could not be written.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RecordError {
    /// No node stores a block of this size, and the scanner would refuse it.
    BlockSizeOutOfRange {
        /// The size of the block given to encode.
        block_size_bytes: usize,
    },
}

impl fmt::Display for RecordError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let RecordError::BlockSizeOutOfRange { block_size_bytes } = self;
        write!(
            formatter,
            "a block of {block_size_bytes} bytes, not of {MIN_BLOCK_SIZE_BYTES} to {MAX_BLOCK_SIZE_BYTES}"
        )
    }
}

impl std::error::Error for RecordError {}

/// One record, not masked: magic, size and block. Mask it with
/// [`ObfuscationKey::apply`](crate::ObfuscationKey::apply) at the offset where it is written.
///
/// Records may hold something else than blocks. The first 80 bytes of each are then read as the header of a
/// block, and [`BlockDirectory::scan_one_file`](crate::BlockDirectory::scan_one_file) takes the last one for a
/// block half written, waited for half a second when the file is recent: read such files with
/// [`scan_file`](crate::scan_file).
///
/// # Errors
///
/// [`RecordError::BlockSizeOutOfRange`] outside `MIN_BLOCK_SIZE_BYTES..=MAX_BLOCK_SIZE_BYTES`.
pub fn encode_record(magic: NetworkMagic, block_bytes: &[u8]) -> Result<Vec<u8>, RecordError> {
    let out_of_range = RecordError::BlockSizeOutOfRange {
        block_size_bytes: block_bytes.len(),
    };
    let block_size_bytes = u32::try_from(block_bytes.len()).map_err(|_| out_of_range)?;
    if !is_block_size_in_range(block_size_bytes) {
        return Err(out_of_range);
    }
    Ok(framed(magic, block_size_bytes, block_bytes))
}

/// The magic, `payload_size_bytes` and the payload.
pub(crate) fn framed(magic: NetworkMagic, payload_size_bytes: u32, payload: &[u8]) -> Vec<u8> {
    let mut record = Vec::with_capacity(RECORD_HEADER_SIZE_BYTES + payload.len());
    record.extend_from_slice(magic.as_bytes());
    record.extend_from_slice(&payload_size_bytes.to_le_bytes());
    record.extend_from_slice(payload);
    record
}
