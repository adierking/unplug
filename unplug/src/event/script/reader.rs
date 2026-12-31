use super::{Error, Result, Script};
use crate::common::{ReadSeek, VecText};
use crate::event::analysis::{Analysis, ArrayKind, ScriptAnalyzer, ValueKind};
use crate::event::bin::BinDeserializer;
use crate::event::block::{Block, BlockContents, BlockHints};
use crate::event::block_id::BlockId;
use crate::event::command::{self, Command};
use crate::event::expr::{ObjBone, ObjPair};
use crate::event::pointer::Pointer;
use crate::event::serialize::{self, DeserializeEvent, EventDeserializer};
use std::collections::{BTreeMap, VecDeque};
use std::convert::TryInto;
use std::io::{Seek, SeekFrom};
use std::mem;
use tracing::{debug, trace};

/// The kind of data in a block.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
enum BlockKind {
    #[default]
    Unassigned,
    Code,
    Array(ArrayKind),
    ObjBone,
    ObjPair,
    String,
}

impl BlockKind {
    /// Returns true if this is `BlockKind::Unassigned`.
    #[must_use]
    fn is_unassigned(&self) -> bool {
        matches!(self, Self::Unassigned)
    }

    /// Returns true if this is a code block.
    #[must_use]
    fn is_code(&self) -> bool {
        matches!(self, Self::Code)
    }

    /// Merges this type with another one if it is compatible and returns the new type.
    /// Returns `None` if the types are incompatible.
    #[must_use]
    fn merge(&self, other: Self) -> Option<Self> {
        if *self == other || self.is_unassigned() {
            Some(other)
        } else if other.is_unassigned() {
            Some(self.clone())
        } else if let (Self::Array(this_array), Self::Array(other_array)) = (self, other) {
            if other_array.is_pointer() || other_array.element_size() > this_array.element_size() {
                Some(Self::Array(other_array))
            } else {
                Some(Self::Array(this_array.clone()))
            }
        } else {
            None
        }
    }
}

/// Describes the layout of a block of data in a script.
struct BlockLayout {
    /// The kind of data in the block.
    kind: BlockKind,
    /// The offset of the first value in the block.
    start_offset: u32,
    /// The offset past the last value in the block, or `None` if unknown.
    end_offset: u32,
    /// The offset of each value in the block.
    value_offsets: Vec<u32>,
    /// False if the block has not been queued for analysis yet.
    analyzed: bool,
}

/// Reads event commands and builds a `Script` from them.
pub struct ScriptReader<'r, 'g> {
    /// The underlying deserializer.
    deserializer: BinDeserializer<'r>,
    /// The analyzer used to find references in code.
    analyzer: ScriptAnalyzer<'g>,
    /// The blocks in the tree. IDs refer to this list.
    blocks: Vec<Block>,
    /// The layout of each block. Runs parallel to `blocks`, so IDs can refer to this list too.
    layouts: Vec<BlockLayout>,
    /// The IDs of blocks in the tree ordered by offset.
    offset_map: BTreeMap<u32, BlockId>,
    /// A queue of subroutines that need to be analyzed.
    analysis_queue: VecDeque<BlockId>,
    /// The index of the first unread code block.
    current_code_block: usize,
    /// The index of the first unread pointer block.
    current_ptr_block: usize,
}

impl<'r, 'g> ScriptReader<'r, 'g> {
    /// Constructs a new `ScriptReader` which wraps a reader.
    /// Script data starts at `start_offset` and goes until `end_offset` (exclusive).
    pub fn new(reader: impl ReadSeek + 'r, start_offset: u32, end_offset: u32) -> Self {
        Self::new_impl(
            BinDeserializer::new(reader),
            ScriptAnalyzer::new(),
            start_offset,
            end_offset,
        )
    }

    /// Constructs a new `ScriptReader` which is aware of library function side-effects.
    /// This is required in order to support scripts which use the `lib` command.
    /// Script data starts at `start_offset` and goes until `end_offset` (exclusive).
    pub fn with_globals(
        reader: impl ReadSeek + 'r,
        globals: &'g Analysis,
        start_offset: u32,
        end_offset: u32,
    ) -> Self {
        Self::new_impl(
            BinDeserializer::new(reader),
            ScriptAnalyzer::with_globals(globals),
            start_offset,
            end_offset,
        )
    }

    fn new_impl(
        deserializer: BinDeserializer<'r>,
        analyzer: ScriptAnalyzer<'g>,
        start_offset: u32,
        end_offset: u32,
    ) -> Self {
        let mut result = Self {
            deserializer,
            analyzer,
            blocks: vec![],
            layouts: vec![],
            offset_map: BTreeMap::new(),
            analysis_queue: VecDeque::new(),
            current_code_block: 0,
            current_ptr_block: 0,
        };
        if end_offset > start_offset {
            // Insert a block covering the entire file. As we read new blocks, we will split them
            // off from this one so that every byte in the file is covered by a block.
            result.blocks.push(Block::with_offset_and_contents(start_offset, BlockContents::Empty));
            result.layouts.push(BlockLayout {
                kind: BlockKind::Unassigned,
                start_offset,
                end_offset,
                value_offsets: vec![],
                analyzed: false,
            });
            result.offset_map.insert(start_offset, BlockId::new(0));
        }
        result
    }

    /// Queues reading a library script starting at `start_offset` and returns the `BlockId`.
    /// Fails if the offset is outside the bounds of the script.
    pub fn add_lib(&mut self, index: usize, start_offset: u32) -> Result<BlockId> {
        let block_id = self.add_event(start_offset)?;
        self.analyzer.set_lib(index, block_id);
        trace!("Added lib {index} at {start_offset:#x}");
        Ok(block_id)
    }

    /// Queues reading an event script starting at `start_offset` and returns the `BlockId`.
    /// Fails if the offset is outside the bounds of the script.
    pub fn add_event(&mut self, start_offset: u32) -> Result<BlockId> {
        let block_id = self.split(start_offset, BlockKind::Code)?;
        let layout = block_id.get_mut(&mut self.layouts);
        if !layout.analyzed {
            self.analysis_queue.push_back(block_id);
            layout.analyzed = true;
        }
        Ok(block_id)
    }

    /// Finishes reading events and constructs the final script data.
    pub fn finish(mut self) -> Result<Script> {
        // Starting with known code locations helps us find more code and data, and pointer arrays
        // referenced by the code help us find even more things. Keep going and checking every
        // unread block until we have exhausted all of our ways to find references.
        while self.current_code_block < self.blocks.len()
            && self.current_ptr_block < self.blocks.len()
        {
            self.read_all_code()?;
            self.read_all_pointer_arrays()?;
        }

        // Read data blocks at the end now that we can guess how large they are.
        self.read_all_data()?;

        let analysis = self.analyzer.finish();
        debug!("Read {} script blocks", self.blocks.len());
        let first_block = if !self.blocks.is_empty() { Some(BlockId::new(0)) } else { None };
        Script::with_blocks_and_analysis(self.blocks, first_block, analysis)
    }

    /// Reads all code blocks until there are no more left.
    fn read_all_code(&mut self) -> Result<()> {
        let mut analysis_queue = VecDeque::new();
        while self.current_code_block < self.blocks.len() {
            // Check if any new blocks are code blocks and read as many as possible.
            while self.current_code_block < self.blocks.len() {
                let block_id = BlockId::new(self.current_code_block);
                self.current_code_block += 1;
                let layout = block_id.get(&self.layouts);
                if layout.value_offsets.is_empty() && layout.kind.is_code() {
                    self.read_block(block_id, Self::read_command)?;
                }
            }

            // Swap the analysis queue with our temporary one so that we only analyze subroutines we
            // already read.
            mem::swap(&mut self.analysis_queue, &mut analysis_queue);
            while let Some(block_id) = analysis_queue.pop_front() {
                self.analyzer.analyze_subroutine(&self.blocks, block_id)?;
                let mut references = self.analyzer.find_references(block_id);
                // References must be sorted to make the block order deterministic.
                references.sort_unstable_by_key(|(_, ptr)| *ptr);
                for (kind, ptr) in references {
                    self.process_reference(kind, ptr)?;
                }
            }
        }
        Ok(())
    }

    /// Reads all pointer array blocks until there are no more left.
    fn read_all_pointer_arrays(&mut self) -> Result<()> {
        while self.current_ptr_block < self.blocks.len() {
            let block_id = BlockId::new(self.current_ptr_block);
            self.current_ptr_block += 1;
            let kind = {
                let layout = block_id.get(&self.layouts);
                if !layout.value_offsets.is_empty() {
                    continue;
                }
                match &layout.kind {
                    BlockKind::Array(ArrayKind::Pointer(kind)) => (**kind).clone(),
                    _ => continue,
                }
            };
            self.read_block(block_id, |this, pointers, _offset| {
                this.read_pointer(pointers, kind.clone())
            })?;
        }
        Ok(())
    }

    /// Reads all data blocks until there are no more left.
    fn read_all_data(&mut self) -> Result<()> {
        let mut current = 0;
        while current < self.blocks.len() {
            let block_id = BlockId::new(current);
            current += 1;
            let kind = {
                let layout = block_id.get(&self.layouts);
                if !layout.value_offsets.is_empty() {
                    continue;
                }
                layout.kind.clone()
            };
            match kind {
                BlockKind::ObjBone => self.read_simple_block::<ObjBone>(block_id)?,
                BlockKind::ObjPair => self.read_simple_block::<ObjPair>(block_id)?,
                BlockKind::String => self.read_simple_block::<VecText>(block_id)?,
                BlockKind::Array(ArrayKind::U8) => self.read_array::<u8>(block_id)?,
                BlockKind::Array(ArrayKind::I8) => self.read_array::<i8>(block_id)?,
                BlockKind::Array(ArrayKind::U16) => self.read_array::<u16>(block_id)?,
                BlockKind::Array(ArrayKind::I16) => self.read_array::<i16>(block_id)?,
                BlockKind::Array(ArrayKind::U32) => self.read_array::<u32>(block_id)?,
                BlockKind::Array(ArrayKind::I32) => self.read_array::<i32>(block_id)?,
                BlockKind::Unassigned => {
                    self.read_array::<u8>(block_id)?;
                    block_id.get_mut(&mut self.blocks).hints.insert(BlockHints::UNUSED);
                }
                BlockKind::Code | BlockKind::Array(ArrayKind::Pointer(_)) => (),
            }
        }
        Ok(())
    }

    /// Reads a command from the deserializer and appends it to `commands`. Returns true if more
    /// commands should be read, false if this should be the last command in the block.
    fn read_command(&mut self, commands: &mut Vec<Command>, offset: u32) -> Result<bool> {
        let mut command = match Command::deserialize(&mut self.deserializer) {
            Ok(c) => c,
            Err(e) => return Err(Error::ReadCommand { source: e.into(), offset }),
        };
        // Split new blocks for any edges and convert control flow targets to block IDs for the
        // analyzer.
        let keep_going = if let Some(target) = command.goto_target_mut() {
            // A goto command ends the block and jumps to the offset given in the command.
            let offset = target.offset().expect("Goto target is not an offset");
            *target = self.split(offset, BlockKind::Code)?.into();
            false
        } else if let Some(args) = command.if_args_mut() {
            // A conditional ends the block and either continues execution or branches.
            let next_offset = self.offset()?;
            let else_offset = args.else_target.offset().expect("Else target is not an offset");
            self.split(next_offset, BlockKind::Code)?;
            args.else_target = self.split(else_offset, BlockKind::Code)?.into();
            false
        } else if let Command::Run(target) = &mut command {
            // Subroutine calls mark new blocks but do not end the current block.
            let offset = target.offset().expect("Run target is not an offset");
            *target = self.add_event(offset)?.into();
            true
        } else if let Command::Abort | Command::Return = command {
            // Abort and return end the block.
            false
        } else {
            true
        };
        commands.push(command);
        Ok(keep_going)
    }

    fn read_pointer(&mut self, pointers: &mut Vec<Pointer>, kind: ValueKind) -> Result<bool> {
        let pointer = self.deserializer.deserialize_pointer()?;
        pointers.push(pointer);
        let offset = pointer.offset().expect("Pointer is not an offset");
        if offset >= self.layouts[0].start_offset {
            self.process_reference(kind, pointer)?;
        }
        // Stop if the pointer is null.
        Ok(!pointer.is_zero())
    }

    fn read_array<V>(&mut self, block_id: BlockId) -> Result<()>
    where
        V: DeserializeEvent,
        Vec<V>: Into<BlockContents>,
        Error: From<V::Error>,
    {
        self.read_block(block_id, |this, values: &mut Vec<V>, _offset| {
            values.push(V::deserialize(&mut this.deserializer)?);
            Ok(true)
        })
    }

    fn read_simple_block<V>(&mut self, block_id: BlockId) -> Result<()>
    where
        V: DeserializeEvent + Into<BlockContents> + Default,
        Error: From<V::Error>,
    {
        self.read_block(block_id, |this, value: &mut V, _offset| {
            *value = V::deserialize(&mut this.deserializer)?;
            Ok(false)
        })
    }

    /// Reads into an existing block by calling `read` in a loop until it returns false or the end
    /// of the block is reached.
    fn read_block<R, V>(&mut self, block_id: BlockId, mut read: R) -> Result<()>
    where
        R: FnMut(&mut Self, &mut V, u32) -> Result<bool>,
        V: Default + Into<BlockContents>,
    {
        if block_id.get(&self.blocks).is_empty() {
            let mut contents = V::default();
            self.read_block_impl(block_id, &mut |this, offset| read(this, &mut contents, offset))?;
            block_id.get_mut(&mut self.blocks).contents = contents.into();
        }
        Ok(())
    }

    fn read_block_impl(
        &mut self,
        block_id: BlockId,
        read: &mut dyn FnMut(&mut Self, u32) -> Result<bool>,
    ) -> Result<()> {
        let (mut offset, end_offset) = {
            let layout = block_id.get(&self.layouts);
            trace!(
                "Reading {:?} at {:#x}-{:#x}",
                layout.kind, layout.start_offset, layout.end_offset
            );
            (layout.start_offset, layout.end_offset)
        };
        self.deserializer.seek(SeekFrom::Start(offset.into()))?;
        let mut offsets = vec![];
        let mut keep_going = true;
        while keep_going && offset < end_offset {
            keep_going = match read(self, offset) {
                Ok(k) => k,
                Err(e) => {
                    self.try_recover(e)?;
                    let error_block_id = self.split(offset, BlockKind::Array(ArrayKind::U8))?;
                    error_block_id.get_mut(&mut self.blocks).hints.insert(BlockHints::INVALID);
                    break;
                }
            };
            offsets.push(offset);
            offset = self.offset()?;
        }
        if offset < end_offset {
            // Shrink this block to where we stopped reading.
            self.split(offset, BlockKind::Unassigned)?;
        }
        block_id.get_mut(&mut self.layouts).value_offsets = offsets;
        Ok(())
    }

    /// Processes a block referenced by another block.
    fn process_reference(&mut self, kind: ValueKind, ptr: Pointer) -> Result<()> {
        // Some scripts read values directly out of the stage header and object table. We don't want
        // to create blocks for these, so just ignore anything up to and including the offset of the
        // object table. This isn't technically correct for the globals script, but that will start
        // with the library table anyway.
        if ptr.is_in_header() {
            return Ok(());
        }
        let offset = ptr.offset().expect("Reference is not an offset");
        match kind {
            ValueKind::Event => self.add_event(offset)?,
            ValueKind::Array(kind) => self.split(offset, BlockKind::Array(kind))?,
            ValueKind::String => self.split(offset, BlockKind::String)?,
            ValueKind::ObjBone => self.split(offset, BlockKind::ObjBone)?,
            ValueKind::ObjPair => self.split(offset, BlockKind::ObjPair)?,
        };
        Ok(())
    }

    /// Returns a `(before, middle, after)` tuple of the blocks before, at, and after `offset`.
    fn surrounding(&self, offset: u32) -> (Option<BlockId>, Option<BlockId>, Option<BlockId>) {
        let mut before_range = self.offset_map.range(..offset);
        let mut after_range = self.offset_map.range(offset..);
        let before = before_range.next_back().map(|(_, &v)| v);
        let after1 = after_range.next().map(|(_, &v)| v);
        let after2 = after_range.next().map(|(_, &v)| v);
        if let Some(after1) = after1
            && after1.get(&self.layouts).start_offset == offset
        {
            (before, Some(after1), after2)
        } else {
            (before, None, after1)
        }
    }

    /// Splits the file at an offset, and on success, returns the ID of the new or existing block at
    /// the offset. The block's type will be set to `kind`. Fails if the offset is outside any
    /// existing block, a block cannot be split at the offset, or the type is incompatible with a
    /// block already at the offset.
    fn split(&mut self, offset: u32, kind: BlockKind) -> Result<BlockId> {
        let (left, middle, right) = self.surrounding(offset);
        if let Some(middle) = middle {
            // A block already exists at this offset. Make sure its type is compatible.
            let layout = middle.get_mut(&mut self.layouts);
            if layout.kind == kind {
                Ok(middle)
            } else if layout.value_offsets.is_empty()
                && let Some(merged) = layout.kind.merge(kind)
            {
                // The block has not been read yet and the types are compatible, so we can just
                // merge them.
                layout.kind = merged;
                // Code and pointer blocks need to be re-read.
                if layout.kind.is_code() {
                    self.current_code_block = self.current_code_block.min(middle.index());
                } else if let BlockKind::Array(ArrayKind::Pointer(_)) = &layout.kind {
                    self.current_ptr_block = self.current_ptr_block.min(middle.index());
                }
                Ok(middle)
            } else {
                Err(Error::InconsistentType(offset))
            }
        } else if let Some(left) = left {
            // A block exists before this offset, so we'll have to split it.
            let left_layout = left.get_mut(&mut self.layouts);
            assert!(offset > left_layout.start_offset);
            if offset >= left_layout.end_offset {
                return Err(Error::OffsetOutOfRange(offset));
            }
            let left_block = left.get_mut(&mut self.blocks);
            let end_offset = left_layout.end_offset;
            let (contents, value_offsets) = match left_layout.value_offsets.binary_search(&offset) {
                Ok(i) => {
                    // Splitting at an exact boundary - the new block contains the remaining
                    // values as long as the types are identical.
                    if left_layout.kind != kind {
                        return Err(Error::CannotSplit(left, offset));
                    }
                    let Some(new_contents) = left_block.contents.split_off(i) else {
                        return Err(Error::CannotSplit(left, offset));
                    };
                    (new_contents, left_layout.value_offsets.split_off(i))
                }
                Err(i) => {
                    if i < left_layout.value_offsets.len() {
                        return Err(Error::CannotSplit(left, offset));
                    }
                    // Splitting past the last value - the new block remains unread.
                    (BlockContents::Empty, vec![])
                }
            };

            // Shrink the existing block and insert a new block after it.
            left_layout.end_offset = offset;
            assert!(self.layouts.len() == self.blocks.len());
            let new_id = BlockId::new(self.blocks.len());
            self.layouts.push(BlockLayout {
                kind,
                start_offset: offset,
                end_offset,
                value_offsets,
                analyzed: false,
            });
            self.blocks.push(Block {
                next: right,
                prev: Some(left),
                offset: Some(offset),
                hints: BlockHints::empty(),
                contents,
            });
            left.get_mut(&mut self.blocks).next = Some(new_id);
            self.offset_map.insert(offset, new_id);
            Ok(new_id)
        } else {
            Err(Error::OffsetOutOfRange(offset))
        }
    }

    /// Tries to recover from a known error in script bytecode. Fails if the error is not known
    /// (returning the original error) or the attempted recovery failed.
    fn try_recover(&mut self, err: Error) -> Result<()> {
        // This is a workaround for stage06 (the bedroom) actually having invalid code in it. Around
        // this offset, we see these byte sequences:
        //
        //   00013cea 1b 18 46 01 00 00 17 00 00
        //   00013cf3 24 18 5e 01 00 00 17 00 00
        //   00013cfc 1b 18 2d 4e 00 00 17 00 00
        //
        // The bytes at 0x13cea read as Dir(Imm32(326), Imm16(0)). We know this is correct because
        // this command appears again in a nearby block. Therefore a command must start after it at
        // 0x13cf3. Going value-by-value:
        //
        //   00013cf3 Opcode: 24 -> CMD_POS
        //   00013cf4 PosArgs.obj: 18 5e 01 00 00 -> Imm32(350)
        //   00013cf9 PosArgs.x: 17 00 00 -> Imm16(0)
        //   00013cfc PosArgs.y: 1b 18 -> ParentStack(24)
        //   00013cfe PosArgs.z: 2d -> Invalid expression opcode (45)
        //
        // Things start to look obviously wrong at 0x13cfc because ParentStack() doesn't make any
        // sense here. Judging by context, it seems like the opcode at 0x13cf3 should have been
        // CMD_DIR (0x1b), because then the code reads correctly and also makes sense. Perhaps the
        // developers made a copy-and-paste error which their compiler didn't detect, and this block
        // just never happens to run? Experimentally, forcing the game to execute this block results
        // in a crash.
        if let Error::ReadCommand { source, offset } = &err
            && let command::Error::Serialize(err) = &**source
            && matches!(**err, serialize::Error::UnrecognizedExpr(45))
        {
            // We can't hardcode the offset here because otherwise editing something else in the
            // file will prevent us from recovering.
            debug!("Skipping over known-bad command at {offset:#x}");
            self.split(offset + 9, BlockKind::Code)?;
            Ok(())
        } else {
            Err(err)
        }
    }

    /// Returns the current file offset.
    fn offset(&mut self) -> Result<u32> {
        let offset64 = self.deserializer.stream_position()?;
        offset64.try_into().map_err(|_| Error::OffsetOverflow(offset64))
    }
}
