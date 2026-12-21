use super::{Error, Result, Script};
use crate::common::WriteSeek;
use crate::event::bin::BinSerializer;
use crate::event::block::Block;
use crate::event::block_id::BlockId;
use crate::event::pointer::{Pointer, WritePointer};
use crate::event::serialize::SerializeEvent;
use byteorder::{LE, WriteBytesExt};
use std::io::{self, Cursor, Seek, SeekFrom, Write};
use std::num::NonZeroU32;
use tracing::debug;

/// Maps block IDs to their file offsets.
pub struct BlockOffsetMap {
    /// Each offset is stored as +1 so that 0 can be used for None
    offsets: Vec<Option<NonZeroU32>>,
}

impl BlockOffsetMap {
    /// Constructs a new `BlockOffsetMap` which can hold `len` block offsets.
    pub fn new(len: usize) -> Self {
        Self { offsets: vec![None; len] }
    }

    /// Inserts a block and its corresponding offset into the map.
    pub fn insert(&mut self, id: BlockId, offset: u32) {
        self.offsets[id.index()] = Some(NonZeroU32::new(offset + 1).expect("Invalid block offset"));
    }

    /// Gets a block's offset.
    /// ***Panics*** if the block is not in the map.
    pub fn get(&self, id: BlockId) -> u32 {
        match self.try_get(id) {
            Some(offset) => offset,
            None => panic!("block {:?} does not have an offset", id),
        }
    }

    /// Gets a block's offset if it has one.
    pub fn try_get(&self, id: BlockId) -> Option<u32> {
        id.get(&self.offsets).map(|o| o.get() - 1)
    }
}

/// A pending pointer fixup.
#[derive(Debug, Copy, Clone, PartialEq, Eq)]
enum Fixup {
    /// An offset to a block should be written.
    BlockOffset(Pointer),
    /// A relative offset should become an absolute offset.
    RelOffset(i32),
}

/// Wraps a writer with a WritePointer implementation.
/// When a pointer is written, it is saved to a `fixups` list to be filled in later.
struct BlockWriter<W: Write + Seek> {
    writer: W,
    /// A list of (offset, fixup) pairs for offsets which still need to be filled in.
    fixups: Vec<(u32, Fixup)>,
}

impl<W: Write + Seek> BlockWriter<W> {
    fn new(writer: W) -> Self {
        Self { writer, fixups: vec![] }
    }

    /// Go back and fix up offsets once the final base offset and offset map are known.
    fn fix_offsets(
        &mut self,
        script: &Script,
        offsets: &BlockOffsetMap,
        base_offset: u64,
    ) -> Result<()> {
        debug!("Applying {} offset fixups", self.fixups.len());
        for (offset, fixup) in self.fixups.drain(..) {
            self.writer.seek(SeekFrom::Start(offset.into()))?;
            match fixup {
                Fixup::BlockOffset(ptr) => {
                    let block = script.block_at_pointer(ptr)?;
                    let Some(target) = offsets.try_get(block) else {
                        panic!("No offset for block {}", block.index());
                    };
                    self.writer.write_u32::<LE>(target)?;
                }
                Fixup::RelOffset(relative) => {
                    let absolute = offset
                        .checked_add_signed(relative)
                        .ok_or(Error::InvalidRelativeOffset(relative))?;
                    let target = base_offset + absolute as u64;
                    let target32 = target.try_into().map_err(|_| Error::OffsetOverflow(target))?;
                    self.writer.write_u32::<LE>(target32)?;
                }
            }
        }
        Ok(())
    }

    fn write_placeholder(&mut self) -> io::Result<()> {
        // We can easily identify this if it ends up in a file
        self.writer.write_all(&[0xab, 0xab, 0xab, 0xab])
    }
}

impl<W: Write + Seek> Write for BlockWriter<W> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.writer.write(buf)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.writer.flush()
    }
}

impl<W: Write + Seek> Seek for BlockWriter<W> {
    fn seek(&mut self, pos: SeekFrom) -> io::Result<u64> {
        self.writer.seek(pos)
    }
}

impl<W: Write + Seek> WritePointer for BlockWriter<W> {
    fn write_pointer(&mut self, ptr: Pointer) -> io::Result<()> {
        if ptr.is_in_header() {
            // We can just directly write header offsets because they don't have blocks
            self.writer.write_u32::<LE>(ptr.offset().unwrap())
        } else {
            let base_offset = self.writer.stream_position()?.try_into().unwrap();
            self.fixups.push((base_offset, Fixup::BlockOffset(ptr)));
            self.write_placeholder()
        }
    }

    fn write_rel_offset(&mut self, offset: i32) -> io::Result<()> {
        let base_offset = self.writer.stream_position()?.try_into().unwrap();
        self.fixups.push((base_offset, Fixup::RelOffset(offset)));
        self.write_placeholder()
    }
}

/// Wraps a writer and writes script blocks to it.
pub struct ScriptWriter<'a> {
    /// The source script data.
    script: &'a Script,
    /// The buffer that data is written to.
    writer: BlockWriter<Cursor<Vec<u8>>>,
}

impl<'a> ScriptWriter<'a> {
    /// Constructs a new `ScriptWriter` which can write blocks from `script` to `writer`.
    pub fn new(script: &'a Script) -> Self {
        Self { script, writer: BlockWriter::new(Cursor::new(vec![])) }
    }

    /// Writes a block to the script.
    fn write_block(&mut self, block: &Block) -> Result<()> {
        let mut ser = BinSerializer::new(&mut self.writer);
        block.contents.serialize(&mut ser)?;
        Ok(())
    }

    /// Writes out the final script data and returns a map from block IDs to file offsets.
    pub fn write_to(&mut self, writer: &mut dyn WriteSeek) -> Result<BlockOffsetMap> {
        let base_offset = writer.stream_position()?;
        let mut offsets = BlockOffsetMap::new(self.script.len());
        for (id, block) in self.script.iter_blocks() {
            let offset = base_offset + self.writer.writer.position();
            offsets.insert(id, offset.try_into().map_err(|_| Error::OffsetOverflow(offset))?);
            self.write_block(block)?;
        }
        self.writer.fix_offsets(self.script, &offsets, base_offset)?;
        writer.write_all(self.writer.writer.get_ref())?;
        Ok(offsets)
    }
}
