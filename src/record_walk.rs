// Copyright 2026 Mounir R'Quiba
// SPDX-License-Identifier: Apache-2.0

//! The reads of a scan, which goes from one record to the next.
//!
//! A scan needs a few bytes of each record. The first hundred thousand blocks of the chain take a few hundred bytes
//! each: asked of the system one by one, their headers cost more time than all the rest of the scan. A run of small
//! records is therefore read in one go, and of a large record nothing but its start.

use crate::positioned::PositionedBytes;
use crate::scan::{ScanContext, ScanError, read_raw};

/// What is read of a run of small records in one go.
const RUN_SIZE_BYTES: usize = 1 << 16;
/// The start of a large record: its header and that of its block, or the first coins of an undo record.
const START_SIZE_BYTES: usize = 128;
/// A record that starts this far from the last bytes read, or farther, follows a large one. Nearer, copying the run
/// from the system takes less time than asking for each start.
const FAR_BYTES: u64 = 1 << 12;

/// Reads the records of one file in the order they are written.
pub(crate) struct RecordWalk<'context, 'source, Source: PositionedBytes + ?Sized> {
    pub(crate) context: &'context ScanContext<'source, Source>,
    /// The last bytes read, still masked.
    held: Vec<u8>,
    held_offset_bytes: u64,
}

impl<'context, 'source, Source: PositionedBytes + ?Sized> RecordWalk<'context, 'source, Source> {
    pub(crate) fn new(context: &'context ScanContext<'source, Source>) -> Self {
        RecordWalk {
            context,
            held: Vec::new(),
            held_offset_bytes: 0,
        }
    }

    /// Fills `buffer` with the bytes at `offset_bytes`, deobfuscated.
    pub(crate) fn read_deobfuscated(
        &mut self,
        buffer: &mut [u8],
        offset_bytes: u64,
    ) -> Result<(), ScanError> {
        self.read_raw(buffer, offset_bytes)?;
        self.context.key.apply(buffer, offset_bytes);
        Ok(())
    }

    /// Fills `buffer` with the bytes at `offset_bytes` as they are, still masked.
    pub(crate) fn read_raw(
        &mut self,
        buffer: &mut [u8],
        offset_bytes: u64,
    ) -> Result<(), ScanError> {
        if self.held_at(offset_bytes, buffer.len()).is_none() {
            self.hold_from(offset_bytes);
        }
        if let Some(bytes) = self.held_at(offset_bytes, buffer.len()) {
            buffer.copy_from_slice(bytes);
            return Ok(());
        }
        // More than a start, or a part of the file cannot be read: this read says whether these very bytes can.
        read_raw(self.context, buffer, offset_bytes)
    }

    fn held_at(&self, offset_bytes: u64, size_bytes: usize) -> Option<&[u8]> {
        let start = usize::try_from(offset_bytes.checked_sub(self.held_offset_bytes)?).ok()?;
        self.held.get(start..start.checked_add(size_bytes)?)
    }

    /// Holds what the file has from `offset_bytes`; nothing when it cannot be read.
    fn hold_from(&mut self, offset_bytes: u64) {
        let held_size_bytes = u64::try_from(self.held.len()).unwrap_or(u64::MAX);
        let held_end_bytes = self.held_offset_bytes.saturating_add(held_size_bytes);
        let wanted_bytes = if offset_bytes.abs_diff(held_end_bytes) < FAR_BYTES {
            RUN_SIZE_BYTES
        } else {
            START_SIZE_BYTES
        };
        let left_bytes = self.context.file_length_bytes.saturating_sub(offset_bytes);
        let size_bytes =
            usize::try_from(left_bytes).map_or(wanted_bytes, |left| left.min(wanted_bytes));
        self.held_offset_bytes = offset_bytes;
        self.held.resize(size_bytes, 0);
        let source = self.context.source;
        if source.read_exact_at(&mut self.held, offset_bytes).is_err() {
            self.held.clear();
        }
    }
}
