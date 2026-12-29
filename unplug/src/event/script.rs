mod reader;
mod writer;

pub use reader::ScriptReader;
pub use writer::ScriptWriter;

use super::analysis::{self, Analysis};
use super::block::{self, Block, BlockContents};
use super::block_id::{BlockId, BlockIdSet};
use super::command;
use super::expr;
use super::pointer::Pointer;
use super::serialize;
use std::collections::{HashMap, HashSet};
use std::io;
use std::iter::{ExactSizeIterator, FusedIterator};
use thiserror::Error;

/// The result type for script operations.
pub type Result<T> = std::result::Result<T, Error>;

/// The error type for script operations.
#[derive(Error, Debug)]
#[non_exhaustive]
pub enum Error {
    #[error("offset {0:#x} is not mapped to a block")]
    InvalidOffset(u32),

    #[error("ID {0:?} is not mapped to a block")]
    InvalidId(BlockId),

    #[error("cannot split block {0:?} at offset {1:#x}")]
    CannotSplit(BlockId, u32),

    #[error("multiple blocks at offset {0:#x}")]
    MultipleBlocksAtOffset(u32),

    #[error("block {0:?} has multiple ancestors")]
    MultipleAncestors(BlockId),

    #[error("block at {0:#x} has an inconsistent type")]
    InconsistentType(u32),

    #[error("offset is past the end of the file: {0:#x}")]
    OffsetOutOfRange(u32),

    #[error("file offset is larger than 32 bits: {0:#x}")]
    OffsetOverflow(u64),

    #[error("invalid relative offset: {0:#x}")]
    InvalidRelativeOffset(i32),

    #[error("blocks do not form a complete chain")]
    IncompleteChain,

    #[error("failed to read command at {offset:#x}")]
    ReadCommand { source: Box<command::Error>, offset: u32 },

    #[error(transparent)]
    Analysis(Box<analysis::Error>),

    #[error(transparent)]
    Command(Box<command::Error>),

    #[error(transparent)]
    Expr(Box<expr::Error>),

    #[error(transparent)]
    Io(Box<io::Error>),

    #[error(transparent)]
    Serialize(Box<serialize::Error>),
}

from_error_boxed!(Error::Analysis, analysis::Error);
from_error_boxed!(Error::Io, io::Error);
from_error_boxed!(Error::Serialize, serialize::Error);

impl From<block::Error> for Error {
    fn from(err: block::Error) -> Self {
        match err {
            block::Error::Command(inner) => Self::Command(inner),
            block::Error::Expr(inner) => Self::Expr(inner),
            block::Error::Serialize(inner) => Self::Serialize(inner),
        }
    }
}

/// Script insertion locations.
#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub enum InsertAt {
    /// The start of the script.
    Start,
    /// The end of the script.
    End,
    /// Before the given block.
    Before(BlockId),
    /// After the given block.
    After(BlockId),
}

/// An event script - essentially just a list of blocks.
///
/// Scripts enforce the following preconditions:
///
/// - Each block in the script appears at exactly one point in the total block order.
/// - The list of blocks is acyclic.
/// - No two blocks have the same file offset.
///
/// See the [`Block`] documentation for more information on what a block is here.
#[derive(Default, Clone)]
pub struct Script {
    /// The blocks in the script.
    blocks: Vec<Block>,
    /// The ID of the first block in the script in file order, or `None` if the script is empty.
    first_block: Option<BlockId>,
    /// The ID of the last block in the script in file order, or `None` if the script is empty.
    last_block: Option<BlockId>,
    /// The offset-to-block mapping used to resolve pointers.
    blocks_by_offset: HashMap<u32, BlockId>,
    /// The script's analysis results, if any.
    analysis: Option<Analysis>,
}

impl Script {
    /// Constructs an empty script.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Constructs a script from a list of blocks.
    ///
    /// The blocks must form a complete chain starting at `first_block` which touches each block
    /// exactly once. The `prev` pointer in each block is ignored and automatically overwritten
    /// while traversing the tree.
    ///
    /// Returns an error if any of the preconditions are violated.
    pub fn with_blocks(
        blocks: impl Into<Vec<Block>>,
        first_block: Option<BlockId>,
    ) -> Result<Self> {
        Self { blocks: blocks.into(), first_block, ..Default::default() }.init()
    }

    /// Constructs a script from a list of blocks and a completed analysis.
    /// See [`Script::with_blocks`].
    pub fn with_blocks_and_analysis(
        blocks: impl Into<Vec<Block>>,
        first_block: Option<BlockId>,
        analysis: Analysis,
    ) -> Result<Self> {
        Self { blocks: blocks.into(), first_block, analysis: Some(analysis), ..Default::default() }
            .init()
    }

    /// Constructs a script from a list of contents for each block.
    /// The blocks are chained together in the order they appear in the original list.
    pub fn with_block_contents(contents: impl IntoIterator<Item = BlockContents>) -> Self {
        let mut blocks: Vec<_> = contents
            .into_iter()
            .enumerate()
            .map(|(i, contents)| Block {
                next: Some(BlockId::new(i + 1)),
                contents,
                ..Default::default()
            })
            .collect();
        if let Some(last) = blocks.last_mut() {
            last.next = None;
            Self::with_blocks(blocks, Some(BlockId::new(0)))
                .expect("blocks were not chained correctly")
        } else {
            Self::new()
        }
    }

    /// Returns a reference to the script's analysis if it has one.
    /// Typically this is only available for scripts read from a file.
    pub fn analysis(&self) -> Option<&Analysis> {
        self.analysis.as_ref()
    }

    /// Returns a reference to a block by ID.
    /// ***Panics*** if the block ID points past the end of the script's block list.
    #[must_use]
    pub fn block(&self, id: BlockId) -> &Block {
        id.get(&self.blocks)
    }

    /// Returns a slice containing the blocks in the script ordered by ID.
    #[must_use]
    pub fn blocks(&self) -> &[Block] {
        &self.blocks
    }

    /// Returns a reference to a block's contents by ID.
    /// ***Panics*** if the block ID points past the end of the script's block list.
    #[must_use]
    pub fn block_contents(&self, id: BlockId) -> &BlockContents {
        &id.get(&self.blocks).contents
    }

    /// Returns a mutable reference to a block's contents by ID.
    ///
    /// This is the only way to get a mutable reference to a block, because providing a
    /// `block_mut()` would allow cycles to be created in the graph.
    ///
    /// ***Panics*** if the block ID points past the end of the script's block list.
    #[must_use]
    pub fn block_contents_mut(&mut self, id: BlockId) -> &mut BlockContents {
        &mut id.get_mut(&mut self.blocks).contents
    }

    /// Returns the ID of the first block in the script, or `None` if the script is empty.
    pub fn first_block_id(&self) -> Option<BlockId> {
        self.first_block
    }

    /// Returns the ID of the last block in the script, or `None` if the script is empty.
    pub fn last_block_id(&self) -> Option<BlockId> {
        self.last_block
    }

    /// Returns `true` if the script does not contain any blocks.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.blocks.is_empty()
    }

    /// Returns the number of blocks in the script.
    #[must_use]
    pub fn len(&self) -> usize {
        self.blocks.len()
    }

    /// Inserts `contents` at the end of the script as a new block and returns its ID.
    /// Equivalent to `insert(InsertAt::End, contents)`.
    pub fn push(&mut self, contents: BlockContents) -> BlockId {
        self.do_insert(InsertAt::End, None, contents)
            .expect("Block insertion without an offset should not fail")
    }

    /// Inserts `contents` at the end of the script as a new block and returns its ID.
    /// The block's offset is set to `offset`, and it must be unique or else this will fail.
    /// Equivalent to `insert_with_offset(InsertAt::End, contents, offset)`.
    pub fn push_with_offset(&mut self, contents: BlockContents, offset: u32) -> Result<BlockId> {
        self.do_insert(InsertAt::End, Some(offset), contents)
    }

    /// Inserts `contents` into the script as a new block at `location` and returns its ID.
    pub fn insert(&mut self, location: InsertAt, contents: BlockContents) -> BlockId {
        self.do_insert(location, None, contents)
            .expect("Block insertion without an offset should not fail")
    }

    /// Inserts `contents` into the script as a new block at `location` and returns its ID.
    /// The block's offset is set to `offset`, and it must be unique or else this will fail.
    pub fn insert_with_offset(
        &mut self,
        location: InsertAt,
        contents: BlockContents,
        offset: u32,
    ) -> Result<BlockId> {
        self.do_insert(location, Some(offset), contents)
    }

    /// Inserts an entire script into this script at `location`. On success, returns the new ID of
    /// the first block (or `None` if there was nothing to insert). Fails if the inserted script
    /// contains blocks with file offsets that already exist in the inserted-into script.
    ///
    /// Blocks in the inserted script are rebuilt so that all pointers refer to new block IDs
    /// instead of old ones.
    pub fn insert_script(&mut self, location: InsertAt, other: Script) -> Result<Option<BlockId>> {
        if other.is_empty() {
            return Ok(None);
        }

        // Check offsets first so that we don't make any changes if there's a conflict.
        for block in &other.blocks {
            if let Some(offset) = block.offset
                && self.blocks_by_offset.contains_key(&offset)
            {
                return Err(Error::MultipleBlocksAtOffset(offset));
            }
        }

        // Put all the blocks at the end of the list so that the IDs line up.
        let base_id = BlockId::new(self.blocks.len());
        self.blocks.reserve(other.blocks.len());
        for (i, block) in other.blocks.into_iter().enumerate() {
            if let Some(offset) = block.offset {
                let id = BlockId::new(base_id.index() + i);
                self.blocks_by_offset.insert(offset, id);
            }
            self.blocks.push(block.rebase(base_id));
        }

        // Finally, correct the block order.
        let first_id = BlockId::new(other.first_block.unwrap().index() + base_id.index());
        let last_id = BlockId::new(other.last_block.unwrap().index() + base_id.index());
        self.insert_block_order(location, first_id, last_id);
        Ok(Some(first_id))
    }

    fn do_insert(
        &mut self,
        location: InsertAt,
        offset: Option<u32>,
        contents: BlockContents,
    ) -> Result<BlockId> {
        use std::collections::hash_map::Entry;
        let id = BlockId::new(self.blocks.len());
        if let Some(o) = offset {
            match self.blocks_by_offset.entry(o) {
                Entry::Vacant(e) => e.insert(id),
                Entry::Occupied(_) => return Err(Error::MultipleBlocksAtOffset(o)),
            };
        }
        self.blocks.push(Block { offset, contents, ..Default::default() });
        self.insert_block_order(location, id, id);
        Ok(id)
    }

    /// Adjusts list pointers to insert a chain of blocks (`first` through `last`) at `location`.
    /// The inserted blocks must be disjoint from the rest of the list.
    fn insert_block_order(&mut self, location: InsertAt, first: BlockId, last: BlockId) {
        assert!(first.get(&self.blocks).prev.is_none(), "First inserted block has a prev pointer");
        assert!(last.get(&self.blocks).next.is_none(), "Last inserted block has a next pointer");

        let after = match location {
            InsertAt::Start => None,
            InsertAt::End => self.last_block,
            InsertAt::Before(b) => b.get(&self.blocks).prev,
            InsertAt::After(b) => Some(b),
        };

        // Make the inserted-after block link forwards to the first block.
        let next = match after {
            Some(after_id) => after_id.get_mut(&mut self.blocks).next.replace(first),
            None => self.first_block.replace(first),
        };

        // Make the inserted-before block link backwards to the last block.
        if let Some(next_id) = next {
            next_id.get_mut(&mut self.blocks).prev = Some(last);
        } else {
            self.last_block = Some(last);
        };

        first.get_mut(&mut self.blocks).prev = after;
        last.get_mut(&mut self.blocks).next = next;
    }

    /// Returns an iterator over the blocks in the script in file order.
    /// Each item is a `(BlockId, &Block)` tuple.
    pub fn iter_blocks(&self) -> BlocksOrdered<'_> {
        BlocksOrdered { blocks: &self.blocks, front: self.first_block, back: self.last_block }
    }

    /// Returns an iterator over the contents of each block in the script in file order.
    pub fn iter_block_contents(
        &self,
    ) -> impl DoubleEndedIterator<Item = (BlockId, &'_ BlockContents)> {
        self.iter_blocks().map(|(id, block)| (id, &block.contents))
    }

    /// Returns a mutable iterator over the contents of each block in the script in file order.
    pub fn iter_block_contents_mut(
        &mut self,
    ) -> impl DoubleEndedIterator<Item = (BlockId, &'_ mut BlockContents)> {
        BlocksOrderedMut {
            blocks: &mut self.blocks,
            front: self.first_block,
            back: self.last_block,
        }
        .map(|(id, block)| (id, &mut block.contents))
    }

    /// Returns a postorder iterator over a tree of blocks starting from `root`.
    pub fn postorder(&self, root: BlockId) -> Postorder<'_> {
        Postorder::new(&self.blocks, root)
    }

    /// Returns a reverse postorder ordering of a tree of blocks starting from `root`.
    pub fn reverse_postorder(&self, root: BlockId) -> Vec<BlockId> {
        let mut postorder: Vec<_> = Postorder::new(&self.blocks, root).collect();
        postorder.reverse();
        postorder
    }

    /// Looks up the ID of the block at an offset in the original file, if any.
    pub fn block_at_offset(&self, offset: u32) -> Result<BlockId> {
        self.blocks_by_offset.get(&offset).copied().ok_or(Error::InvalidOffset(offset))
    }

    /// Looks up the ID of the block that a pointer points to, if any.
    pub fn block_at_pointer(&self, ptr: Pointer) -> Result<BlockId> {
        match ptr {
            Pointer::Block(id) if id.index() < self.len() => Ok(id),
            Pointer::Block(id) => Err(Error::InvalidId(id)),
            Pointer::Offset(offset) => self.block_at_offset(offset),
        }
    }

    /// Initializes fields and checks that the script is valid.
    fn init(mut self) -> Result<Self> {
        use std::collections::hash_map::Entry;

        let num_blocks = self.blocks.len();
        self.blocks_by_offset = HashMap::with_capacity(num_blocks);

        // Visit each block in the chain. We must hit every block in the script exactly once or else
        // it is invalid.
        let mut prev = None;
        let mut current = self.first_block;
        let mut num_visited = 0;
        let mut visited = BlockIdSet::new(num_blocks);
        while let Some(id) = current {
            if id.index() >= num_blocks {
                return Err(Error::InvalidId(id));
            }
            if !visited.insert(id) {
                return Err(Error::MultipleAncestors(id));
            }
            num_visited += 1;

            let block = id.get_mut(&mut self.blocks);
            if let Some(offset) = block.offset {
                match self.blocks_by_offset.entry(offset) {
                    Entry::Vacant(e) => e.insert(id),
                    Entry::Occupied(_) => return Err(Error::MultipleBlocksAtOffset(offset)),
                };
            }

            // Overwrite the prev pointers so that they don't have to be set manually.
            block.prev = prev;
            prev = current;
            current = block.next;
        }
        self.last_block = prev;
        if num_visited == num_blocks { Ok(self) } else { Err(Error::IncompleteChain) }
    }
}

/// An iterator over the blocks in a script in file order.
#[derive(Clone)]
pub struct BlocksOrdered<'a> {
    blocks: &'a [Block],
    front: Option<BlockId>,
    back: Option<BlockId>,
}

impl<'a> Iterator for BlocksOrdered<'a> {
    type Item = (BlockId, &'a Block);

    fn next(&mut self) -> Option<Self::Item> {
        match (self.front, self.back) {
            (Some(front), Some(back)) => {
                let block = front.get(self.blocks);
                self.front = if front != back { block.next } else { None };
                Some((front, block))
            }
            _ => None,
        }
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        (0, Some(self.blocks.len()))
    }
}

impl<'a> DoubleEndedIterator for BlocksOrdered<'a> {
    fn next_back(&mut self) -> Option<Self::Item> {
        match (self.front, self.back) {
            (Some(front), Some(back)) => {
                let block = back.get(self.blocks);
                self.back = if front != back { block.prev } else { None };
                Some((back, block))
            }
            _ => None,
        }
    }
}

impl ExactSizeIterator for BlocksOrdered<'_> {}

impl FusedIterator for BlocksOrdered<'_> {}

/// A mutable iterator over the blocks in a script in file order.
// Not exposed publicly because giving out mutable references to blocks allows the graph
// preconditions to be violated.
struct BlocksOrderedMut<'a> {
    blocks: &'a mut [Block],
    front: Option<BlockId>,
    back: Option<BlockId>,
}

impl<'a> Iterator for BlocksOrderedMut<'a> {
    type Item = (BlockId, &'a mut Block);

    fn next(&mut self) -> Option<Self::Item> {
        match (self.front, self.back) {
            (Some(front), Some(back)) => {
                // SAFETY: Script methods guarantee that there cannot be cycles in the block graph,
                // so this cannot return a reference to any block more than once.
                let block = unsafe {
                    let ptr: *mut Block = front.get_mut(self.blocks);
                    &mut *ptr
                };
                self.front = if front != back { block.next } else { None };
                Some((front, block))
            }
            _ => None,
        }
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        (0, Some(self.blocks.len()))
    }
}

impl<'a> DoubleEndedIterator for BlocksOrderedMut<'a> {
    fn next_back(&mut self) -> Option<Self::Item> {
        match (self.front, self.back) {
            (Some(front), Some(back)) => {
                // SAFETY: Script methods guarantee that there cannot be cycles in the block graph,
                // so this cannot return a reference to any block more than once.
                let block = unsafe {
                    let ptr: *mut Block = back.get_mut(self.blocks);
                    &mut *ptr
                };
                self.back = if front != back { block.prev } else { None };
                Some((back, block))
            }
            _ => None,
        }
    }
}

impl ExactSizeIterator for BlocksOrderedMut<'_> {}

impl FusedIterator for BlocksOrderedMut<'_> {}

/// A postorder iterator over a tree of blocks in a script.
pub struct Postorder<'a> {
    blocks: &'a [Block],
    current: Option<BlockId>,
    prev: BlockId,
    stack: Vec<BlockId>,
    visited: HashSet<BlockId>,
}

impl<'a> Postorder<'a> {
    /// Constructs a new postorder iterator over `blocks` starting at `start`.
    pub fn new(blocks: &'a [Block], start: BlockId) -> Self {
        Self { blocks, current: Some(start), prev: start, stack: vec![], visited: HashSet::new() }
    }
}

impl Iterator for Postorder<'_> {
    type Item = BlockId;

    fn next(&mut self) -> Option<Self::Item> {
        loop {
            if let Some(current) = self.current {
                if !self.visited.insert(current) {
                    self.current = None;
                    self.prev = current;
                    continue;
                }

                // Move to else_block first. This ensures that the reverse postorder representation
                // puts the "true" branch first.
                self.stack.push(current);
                self.current = current
                    .get(self.blocks)
                    .logical_else()
                    .map(|i| i.block().expect("logical_else() block is not resolved"));
            } else if let Some(&peek) = self.stack.last() {
                // If we didn't just come from next_block, then it hasn't been visited yet.
                let block = peek.get(self.blocks);
                if let Some(Pointer::Block(next_block)) = block.logical_next()
                    && self.prev != next_block
                {
                    self.current = Some(next_block);
                    continue;
                }

                // Visit this node and go up the stack
                self.prev = peek;
                self.stack.pop();
                return Some(peek);
            } else {
                // No more unvisited blocks in the tree
                return None;
            }
        }
    }
}

impl FusedIterator for Postorder<'_> {}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::event::command::IfArgs;
    use crate::event::{Command, Expr};
    use std::sync::LazyLock;

    fn empty(next: Option<usize>) -> Block {
        Block { next: next.map(BlockId::new), ..Default::default() }
    }

    fn empty_with_prev(next: Option<usize>, prev: Option<usize>) -> Block {
        Block { next: next.map(BlockId::new), prev: prev.map(BlockId::new), ..Default::default() }
    }

    fn empty_with_offset(next: Option<usize>, offset: Option<u32>) -> Block {
        Block { next: next.map(BlockId::new), offset, ..Default::default() }
    }

    fn if_else(true_block: usize, false_block: usize) -> Block {
        Block {
            next: Some(true_block.into()),
            contents: BlockContents::Code(vec![Command::If(
                IfArgs { condition: Expr::imm(1), else_target: Pointer::Block(false_block.into()) }
                    .into(),
            )]),
            ..Default::default()
        }
    }

    fn jump(to: usize, next: Option<usize>) -> Block {
        Block {
            next: next.map(BlockId::new),
            contents: BlockContents::Code(vec![Command::Goto(Pointer::Block(to.into()))]),
            ..Default::default()
        }
    }

    fn ret(next: Option<usize>) -> Block {
        Block {
            next: next.map(BlockId::new),
            contents: BlockContents::Code(vec![Command::Return]),
            ..Default::default()
        }
    }

    static TEST_SCRIPT: LazyLock<Script> = LazyLock::new(|| {
        Script::with_blocks(
            vec![
                /* 0 */ empty_with_offset(None, Some(400)),
                /* 1 */ empty_with_offset(Some(0), Some(300)),
                /* 2 */ empty_with_offset(Some(3), Some(100)),
                /* 3 */ empty_with_offset(Some(1), Some(200)),
            ],
            Some(BlockId::new(2)),
        )
        .unwrap()
    });

    #[test]
    fn test_new() {
        let script = Script::new();
        assert!(script.is_empty());
        assert_eq!(script.len(), 0);
        assert_eq!(script.first_block_id(), None);
        assert_eq!(script.last_block_id(), None);
    }

    #[test]
    fn test_with_block_contents() {
        let script = Script::with_block_contents(vec![
            BlockContents::Empty,
            BlockContents::Empty,
            BlockContents::Empty,
        ]);
        assert_eq!(script.len(), 3);
        assert_eq!(script.first_block_id(), Some(BlockId::new(0)));
        assert_eq!(script.last_block_id(), Some(BlockId::new(2)));

        let blocks = script.blocks();
        assert_eq!(blocks[0].prev, None);
        assert_eq!(blocks[0].next, Some(BlockId::new(1)));
        assert_eq!(blocks[1].prev, Some(BlockId::new(0)));
        assert_eq!(blocks[1].next, Some(BlockId::new(2)));
        assert_eq!(blocks[2].prev, Some(BlockId::new(1)));
        assert_eq!(blocks[2].next, None);
    }

    #[test]
    fn test_with_block_contents_empty() {
        let script = Script::with_block_contents(vec![]);
        assert!(script.is_empty());
        assert_eq!(script.len(), 0);
        assert_eq!(script.first_block_id(), None);
        assert_eq!(script.last_block_id(), None);
    }

    #[test]
    fn test_with_blocks_empty() {
        let script = Script::with_blocks([], None).unwrap();
        assert!(script.is_empty());
        assert_eq!(script.len(), 0);
        assert_eq!(script.first_block_id(), None);
        assert_eq!(script.last_block_id(), None);
    }

    #[test]
    fn test_with_blocks_single() {
        let script = Script::with_blocks(vec![empty(None)], Some(BlockId::new(0))).unwrap();
        assert!(!script.is_empty());
        assert_eq!(script.len(), 1);
        assert_eq!(script.first_block_id(), Some(BlockId::new(0)));
        assert_eq!(script.last_block_id(), Some(BlockId::new(0)));
        let blocks = script.blocks();
        assert_eq!(blocks[0].prev, None);
        assert_eq!(blocks[0].next, None);
    }

    #[test]
    fn test_with_blocks_multiple() {
        let script = Script::with_blocks(
            vec![
                /* 0 */ empty(None),
                /* 1 */ empty(Some(0)),
                /* 2 */ empty(Some(3)),
                /* 3 */ empty(Some(1)),
            ],
            Some(BlockId::new(2)),
        )
        .unwrap();

        assert!(!script.is_empty());
        assert_eq!(script.len(), 4);
        assert_eq!(script.first_block_id(), Some(BlockId::new(2)));
        assert_eq!(script.last_block_id(), Some(BlockId::new(0)));

        let blocks = script.blocks();
        assert_eq!(blocks[2].prev, None);
        assert_eq!(blocks[2].next, Some(BlockId::new(3)));
        assert_eq!(blocks[3].prev, Some(BlockId::new(2)));
        assert_eq!(blocks[3].next, Some(BlockId::new(1)));
        assert_eq!(blocks[1].prev, Some(BlockId::new(3)));
        assert_eq!(blocks[1].next, Some(BlockId::new(0)));
        assert_eq!(blocks[0].prev, Some(BlockId::new(1)));
        assert_eq!(blocks[0].next, None);
    }

    #[test]
    fn test_with_blocks_incomplete() {
        let result = Script::with_blocks(
            vec![
                /* 0 */ empty(None),
                /* 1 */ empty(Some(0)),
                /* 2 */ empty(Some(3)),
                /* 3 */ empty(Some(1)),
            ],
            Some(BlockId::new(3)),
        );
        assert!(result.is_err());
        assert!(
            matches!(result, Err(Error::IncompleteChain)),
            "result = {:?}",
            result.err().unwrap()
        );

        let result = Script::with_blocks(
            vec![
                /* 0 */ empty(None),
                /* 1 */ empty(Some(0)),
                /* 2 */ empty(Some(3)),
                /* 3 */ empty(Some(1)),
            ],
            None,
        );
        assert!(result.is_err());
        assert!(
            matches!(result, Err(Error::IncompleteChain)),
            "result = {:?}",
            result.err().unwrap()
        );
    }

    #[test]
    fn test_with_blocks_short_cycle() {
        let result = Script::with_blocks(
            vec![
                /* 0 */ empty(None),
                /* 1 */ empty(Some(0)),
                /* 2 */ empty(Some(3)),
                /* 3 */ empty(Some(3)),
            ],
            Some(BlockId::new(2)),
        );
        let Err(Error::MultipleAncestors(id)) = result else {
            panic!("result = {:?}", result.err().unwrap())
        };
        assert_eq!(id, BlockId::new(3));
    }

    #[test]
    fn test_with_blocks_long_cycle() {
        let result = Script::with_blocks(
            vec![
                /* 0 */ empty(Some(2)),
                /* 1 */ empty(Some(0)),
                /* 2 */ empty(Some(3)),
                /* 3 */ empty(Some(1)),
            ],
            Some(BlockId::new(2)),
        );
        let Err(Error::MultipleAncestors(id)) = result else {
            panic!("result = {:?}", result.err().unwrap())
        };
        assert_eq!(id, BlockId::new(2));
    }

    #[test]
    fn test_with_blocks_invalid_next_id() {
        let result = Script::with_blocks(vec![/* 0 */ empty(Some(1))], Some(BlockId::new(0)));
        let Err(Error::InvalidId(id)) = result else {
            panic!("result = {:?}", result.err().unwrap())
        };
        assert_eq!(id, BlockId::new(1));
    }

    #[test]
    fn test_with_blocks_invalid_first_id() {
        let result = Script::with_blocks(vec![/* 0 */ empty(None)], Some(BlockId::new(1)));
        let Err(Error::InvalidId(id)) = result else {
            panic!("result = {:?}", result.err().unwrap())
        };
        assert_eq!(id, BlockId::new(1));
    }

    #[test]
    fn test_with_blocks_ignores_prev() {
        let script = Script::with_blocks(
            vec![
                /* 0 */ empty_with_prev(None, Some(100)),
                /* 1 */ empty_with_prev(Some(0), Some(200)),
                /* 2 */ empty_with_prev(Some(3), Some(300)),
                /* 3 */ empty_with_prev(Some(1), Some(400)),
            ],
            Some(BlockId::new(2)),
        )
        .unwrap();

        assert_eq!(script.len(), 4);
        let blocks = script.blocks();
        assert_eq!(blocks[2].prev, None);
        assert_eq!(blocks[3].prev, Some(BlockId::new(2)));
        assert_eq!(blocks[1].prev, Some(BlockId::new(3)));
        assert_eq!(blocks[0].prev, Some(BlockId::new(1)));
    }

    #[test]
    fn test_with_blocks_offsets() {
        let script = Script::with_blocks(
            vec![
                /* 0 */ empty_with_offset(None, Some(40)),
                /* 1 */ empty_with_offset(Some(0), Some(30)),
                /* 2 */ empty_with_offset(Some(3), Some(10)),
                /* 3 */ empty_with_offset(Some(1), Some(20)),
            ],
            Some(BlockId::new(2)),
        )
        .unwrap();

        assert_eq!(script.len(), 4);
        assert_eq!(script.block_at_pointer(Pointer::Offset(10)).unwrap(), BlockId::new(2));
        assert_eq!(script.block_at_pointer(Pointer::Offset(20)).unwrap(), BlockId::new(3));
        assert_eq!(script.block_at_pointer(Pointer::Offset(30)).unwrap(), BlockId::new(1));
        assert_eq!(script.block_at_pointer(Pointer::Offset(40)).unwrap(), BlockId::new(0));
    }

    #[test]
    fn test_with_blocks_overlapping_offsets() {
        let result = Script::with_blocks(
            vec![
                /* 0 */ empty_with_offset(None, Some(10)),
                /* 1 */ empty_with_offset(Some(0), Some(30)),
                /* 2 */ empty_with_offset(Some(3), Some(10)),
                /* 3 */ empty_with_offset(Some(1), Some(20)),
            ],
            Some(BlockId::new(2)),
        );
        let Err(Error::MultipleBlocksAtOffset(offset)) = result else {
            panic!("result = {:?}", result.err().unwrap())
        };
        assert_eq!(offset, 10);
    }

    #[test]
    fn test_block_at_offset() {
        assert_eq!(TEST_SCRIPT.block_at_offset(100).unwrap(), BlockId::new(2));
        assert_eq!(TEST_SCRIPT.block_at_offset(200).unwrap(), BlockId::new(3));
        assert_eq!(TEST_SCRIPT.block_at_offset(300).unwrap(), BlockId::new(1));
        assert_eq!(TEST_SCRIPT.block_at_offset(400).unwrap(), BlockId::new(0));
        assert!(TEST_SCRIPT.block_at_offset(101).is_err());
    }

    #[test]
    fn test_block_at_pointer() {
        assert_eq!(TEST_SCRIPT.block_at_pointer(Pointer::Offset(100)).unwrap(), BlockId::new(2));
        assert!(TEST_SCRIPT.block_at_pointer(Pointer::Offset(101)).is_err());
        assert_eq!(
            TEST_SCRIPT.block_at_pointer(Pointer::Block(BlockId::new(2))).unwrap(),
            BlockId::new(2)
        );
        assert!(TEST_SCRIPT.block_at_pointer(Pointer::Block(BlockId::new(5))).is_err());
    }

    #[test]
    fn test_iter_blocks() {
        assert_eq!(
            TEST_SCRIPT.iter_blocks().collect::<Vec<_>>(),
            vec![
                (BlockId::new(2), TEST_SCRIPT.block(2.into())),
                (BlockId::new(3), TEST_SCRIPT.block(3.into())),
                (BlockId::new(1), TEST_SCRIPT.block(1.into())),
                (BlockId::new(0), TEST_SCRIPT.block(0.into())),
            ]
        );
    }

    #[test]
    fn test_iter_blocks_rev() {
        assert_eq!(
            TEST_SCRIPT.iter_blocks().rev().collect::<Vec<_>>(),
            vec![
                (BlockId::new(0), TEST_SCRIPT.block(0.into())),
                (BlockId::new(1), TEST_SCRIPT.block(1.into())),
                (BlockId::new(3), TEST_SCRIPT.block(3.into())),
                (BlockId::new(2), TEST_SCRIPT.block(2.into())),
            ]
        );
    }

    #[test]
    fn test_iter_blocks_bidirectional() {
        let mut iter = TEST_SCRIPT.iter_blocks();
        assert_eq!(iter.next(), Some((BlockId::new(2), TEST_SCRIPT.block(2.into()))));
        assert_eq!(iter.next_back(), Some((BlockId::new(0), TEST_SCRIPT.block(0.into()))));
        assert_eq!(iter.next(), Some((BlockId::new(3), TEST_SCRIPT.block(3.into()))));
        assert_eq!(iter.next_back(), Some((BlockId::new(1), TEST_SCRIPT.block(1.into()))));
        assert_eq!(iter.next(), None);
        assert_eq!(iter.next_back(), None);
    }

    #[test]
    fn test_push() {
        let mut script = TEST_SCRIPT.clone();
        let contents = BlockContents::U8Array(vec![1, 2, 3]);
        let id = script.push(contents.clone());
        // 2 -> 3 -> 1 -> 0 -> [4]
        assert_eq!(id, BlockId::new(4));
        assert_eq!(script.len(), 5);
        assert_eq!(script.first_block_id(), Some(2.into()));
        assert_eq!(script.last_block_id(), Some(id));
        assert_eq!(script.block(0.into()).next, Some(id));
        assert_eq!(script.block(0.into()).prev, Some(1.into()));
        assert_eq!(script.block(id).next, None);
        assert_eq!(script.block(id).prev, Some(0.into()));
        assert_eq!(script.block(id).contents, contents);
    }

    #[test]
    fn test_push_empty() {
        let mut script = Script::new();
        let contents = BlockContents::U8Array(vec![1, 2, 3]);
        let id = script.push(contents.clone());
        assert_eq!(id, BlockId::new(0));
        assert!(!script.is_empty());
        assert_eq!(script.len(), 1);
        assert_eq!(script.first_block_id(), Some(id));
        assert_eq!(script.last_block_id(), Some(id));
        assert_eq!(script.block(id).next, None);
        assert_eq!(script.block(id).prev, None);
        assert_eq!(script.block(id).contents, contents);
    }

    #[test]
    fn test_push_with_offset() {
        let mut script = TEST_SCRIPT.clone();
        let contents = BlockContents::U8Array(vec![1, 2, 3]);
        let id = script.push_with_offset(contents.clone(), 500).unwrap();
        assert_eq!(id, BlockId::new(4));
        assert_eq!(script.len(), 5);
        // 2 -> 3 -> 1 -> 0 -> [4]
        assert_eq!(script.first_block_id(), Some(2.into()));
        assert_eq!(script.last_block_id(), Some(id));
        assert_eq!(script.block(0.into()).next, Some(id));
        assert_eq!(script.block(0.into()).prev, Some(1.into()));
        assert_eq!(script.block(id).next, None);
        assert_eq!(script.block(id).prev, Some(0.into()));
        assert_eq!(script.block(id).offset, Some(500));
        assert_eq!(script.block(id).contents, contents);
        assert_eq!(script.block_at_offset(500).unwrap(), id);
    }

    #[test]
    fn test_push_with_offset_existing() {
        let mut script = TEST_SCRIPT.clone();
        let result = script.push_with_offset(BlockContents::Empty, 400);
        let Err(Error::MultipleBlocksAtOffset(offset)) = result else {
            panic!("result = {:?}", result.err().unwrap())
        };
        assert_eq!(offset, 400);
    }

    #[test]
    fn test_insert_after_middle() {
        let mut script = TEST_SCRIPT.clone();
        let contents = BlockContents::U8Array(vec![1, 2, 3]);
        let id = script.insert(InsertAt::After(3.into()), contents.clone());
        assert_eq!(id, BlockId::new(4));
        assert_eq!(script.len(), 5);
        // 2 -> 3 -> [4] -> 1 -> 0
        assert_eq!(script.first_block_id(), Some(2.into()));
        assert_eq!(script.last_block_id(), Some(0.into()));
        assert_eq!(script.block(3.into()).next, Some(id));
        assert_eq!(script.block(3.into()).prev, Some(2.into()));
        assert_eq!(script.block(id).next, Some(1.into()));
        assert_eq!(script.block(id).prev, Some(3.into()));
        assert_eq!(script.block(id).contents, contents);
        assert_eq!(script.block(1.into()).next, Some(0.into()));
        assert_eq!(script.block(1.into()).prev, Some(id));
    }

    #[test]
    fn test_insert_before_middle() {
        let mut script = TEST_SCRIPT.clone();
        let contents = BlockContents::U8Array(vec![1, 2, 3]);
        let id = script.insert(InsertAt::Before(3.into()), contents.clone());
        assert_eq!(id, BlockId::new(4));
        assert_eq!(script.len(), 5);
        // 2 -> [4] -> 3 -> 1 -> 0
        assert_eq!(script.first_block_id(), Some(2.into()));
        assert_eq!(script.last_block_id(), Some(0.into()));
        assert_eq!(script.block(2.into()).next, Some(id));
        assert_eq!(script.block(2.into()).prev, None);
        assert_eq!(script.block(id).next, Some(3.into()));
        assert_eq!(script.block(id).prev, Some(2.into()));
        assert_eq!(script.block(id).contents, contents);
        assert_eq!(script.block(3.into()).next, Some(1.into()));
        assert_eq!(script.block(3.into()).prev, Some(id));
    }

    #[test]
    fn test_insert_before_start() {
        let mut script = TEST_SCRIPT.clone();
        let contents = BlockContents::U8Array(vec![1, 2, 3]);
        let id = script.insert(InsertAt::Start, contents.clone());
        assert_eq!(id, BlockId::new(4));
        assert_eq!(script.len(), 5);
        // [4] -> 2 -> 3 -> 1 -> 0
        assert_eq!(script.first_block_id(), Some(4.into()));
        assert_eq!(script.last_block_id(), Some(0.into()));
        assert_eq!(script.block(id).next, Some(2.into()));
        assert_eq!(script.block(id).prev, None);
        assert_eq!(script.block(id).contents, contents);
        assert_eq!(script.block(2.into()).next, Some(3.into()));
        assert_eq!(script.block(2.into()).prev, Some(id));
    }

    #[test]
    fn test_insert_script_empty() {
        let mut script = TEST_SCRIPT.clone();
        assert_eq!(script.insert_script(InsertAt::End, Script::new()).unwrap(), None);
        assert_eq!(script.len(), 4);
    }

    #[test]
    fn test_insert_script_complex() {
        let mut script = TEST_SCRIPT.clone();
        let inserted = Script::with_blocks(
            vec![
                Block {
                    prev: Some(BlockId::new(1)),
                    offset: Some(600),
                    contents: BlockContents::Code(vec![Command::Return]),
                    ..Default::default()
                },
                Block {
                    next: Some(BlockId::new(0)),
                    offset: Some(500),
                    contents: BlockContents::Code(vec![Command::Goto(Pointer::Block(
                        BlockId::new(0),
                    ))]),
                    ..Default::default()
                },
            ],
            Some(BlockId::new(1)),
        )
        .unwrap();

        assert_eq!(
            script.insert_script(InsertAt::After(BlockId::new(3)), inserted).unwrap(),
            Some(BlockId::new(5))
        );

        // 2 -> 3 -> [5 -> 4] -> 1 -> 0
        let blocks = script.blocks();
        assert_eq!(blocks[3].prev, Some(BlockId::new(2)));
        assert_eq!(blocks[3].next, Some(BlockId::new(5)));
        assert_eq!(blocks[5].prev, Some(BlockId::new(3)));
        assert_eq!(blocks[5].next, Some(BlockId::new(4)));
        assert_eq!(blocks[4].prev, Some(BlockId::new(5)));
        assert_eq!(blocks[4].next, Some(BlockId::new(1)));
        assert_eq!(blocks[1].prev, Some(BlockId::new(4)));
        assert_eq!(blocks[1].next, Some(BlockId::new(0)));

        // Block contents must have rebased pointers
        assert_eq!(
            blocks[5].contents,
            BlockContents::Code(vec![Command::Goto(Pointer::Block(BlockId::new(4)))])
        );
        assert_eq!(blocks[4].contents, BlockContents::Code(vec![Command::Return]));

        // Offsets must be searchable
        assert_eq!(script.block_at_offset(500).unwrap(), BlockId::new(5));
        assert_eq!(script.block_at_offset(600).unwrap(), BlockId::new(4));
    }

    #[test]
    fn test_insert_script_with_conflicting_offsets() {
        let mut script = TEST_SCRIPT.clone();
        let inserted = Script::with_blocks(
            vec![
                Block {
                    next: Some(BlockId::new(1)),
                    offset: Some(500),
                    contents: BlockContents::Empty,
                    ..Default::default()
                },
                Block {
                    prev: Some(BlockId::new(0)),
                    offset: Some(400),
                    contents: BlockContents::Empty,
                    ..Default::default()
                },
            ],
            Some(BlockId::new(0)),
        )
        .unwrap();

        let result = script.insert_script(InsertAt::End, inserted);
        let Err(Error::MultipleBlocksAtOffset(400)) = result else {
            panic!("result = {:?}", result.err().unwrap())
        };

        // The script must not be updated.
        assert_eq!(script.len(), 4);
        assert!(script.block_at_offset(500).is_err());
    }

    static TREE_SCRIPT: LazyLock<Script> = LazyLock::new(||
        //     0 <-+
        //    /|   |
        //   1 |   |
        //  / \|   |
        // 2   3   |
        // |  / \  |
        // 4 5   6 |
        //   |     |
        //   +-----+
        Script::with_blocks(vec![
            /* 0 */ if_else(1, 3),
            /* 1 */ if_else(2, 3),
            /* 2 */ jump(4, Some(3)),
            /* 3 */ if_else(5, 6),
            /* 4 */ ret(Some(6)),
            /* 5 */ jump(0, Some(4)),
            /* 6 */ ret(None),
        ], Some(BlockId::new(0))).unwrap());

    #[test]
    fn test_postorder() -> Result<()> {
        let order: Vec<_> = TREE_SCRIPT.postorder(BlockId::new(0)).map(|b| b.index()).collect();
        assert_eq!(order, [6, 5, 3, 4, 2, 1, 0]);
        Ok(())
    }

    #[test]
    fn test_reverse_postorder() -> Result<()> {
        let order: Vec<_> =
            TREE_SCRIPT.reverse_postorder(BlockId::new(0)).into_iter().map(|b| b.index()).collect();
        assert_eq!(order, [0, 1, 2, 4, 3, 5, 6]);
        Ok(())
    }
}
