use super::block_id::BlockId;
use super::command::{self, Command};
use super::expr::{self, ObjBone, ObjPair};
use super::pointer::Pointer;
use crate::common::VecText;
use crate::event::serialize::{
    self, DeserializeEvent, EventSerializer, SerializeEvent, SerializedValue, SimpleDeserializer,
    SimpleSerializer,
};
use bitflags::bitflags;
use derive_more::From;
use thiserror::Error;

/// The result type for block operations.
pub type Result<T> = std::result::Result<T, Error>;

/// The error type for block operations.
#[derive(Error, Debug)]
#[non_exhaustive]
pub enum Error {
    #[error(transparent)]
    Command(Box<command::Error>),

    #[error(transparent)]
    Expr(Box<expr::Error>),

    #[error(transparent)]
    Serialize(Box<serialize::Error>),
}

from_error_boxed!(Error::Serialize, serialize::Error);

impl From<command::Error> for Error {
    fn from(err: command::Error) -> Self {
        match err {
            command::Error::Expr(inner) => Self::Expr(inner),
            command::Error::Serialize(inner) => Self::Serialize(inner),
            _ => Self::Command(Box::from(err)),
        }
    }
}

impl From<expr::Error> for Error {
    fn from(err: expr::Error) -> Self {
        match err {
            expr::Error::Serialize(s) => Self::Serialize(s),
            _ => Self::Expr(Box::from(err)),
        }
    }
}

bitflags! {
    /// Flags which provide hints about the purpose of a block.
    #[derive(Default)]
    pub struct BlockHints: u8 {
        /// The block is not reachable from any entry point.
        const UNUSED = 1 << 0;
        /// The block contains bytes which are known to be invalid code.
        const INVALID = 1 << 1;
    }
}

/// Data that can be contained in a block.
#[derive(Debug, Clone, PartialEq, Eq, Default, From)]
pub enum BlockContents {
    /// Nothing.
    #[default]
    Empty,
    /// A sequence of commands.
    Code(Vec<Command>),
    /// An array of signed 8-bit integers.
    I8Array(Vec<i8>),
    /// An array of unsigned 8-bit integers.
    U8Array(Vec<u8>),
    /// An array of signed 16-bit integers.
    I16Array(Vec<i16>),
    /// An array of unsigned 16-bit integers.
    U16Array(Vec<u16>),
    /// An array of signed 32-bit integers.
    I32Array(Vec<i32>),
    /// An array of unsigned 32-bit integers.
    U32Array(Vec<u32>),
    /// An array of pointers, usually terminated by a null pointer.
    PointerArray(Vec<Pointer>),
    /// A path to a bone.
    ObjBone(ObjBone),
    /// A pair of object IDs.
    ObjPair(ObjPair),
    /// Text data.
    String(VecText),
}

impl BlockContents {
    /// Returns true if this block is empty (`BlockContents::Empty`).
    #[must_use]
    pub fn is_empty(&self) -> bool {
        matches!(self, Self::Empty)
    }

    /// Returns true if this block is a code block.
    #[must_use]
    pub fn is_code(&self) -> bool {
        matches!(self, Self::Code(_))
    }

    /// Returns true if this block is a data block.
    #[must_use]
    pub fn is_data(&self) -> bool {
        !matches!(self, Self::Empty | Self::Code(_))
    }

    /// If this block is a code block, returns a reference to the commands.
    #[must_use]
    pub fn commands(&self) -> Option<&Vec<Command>> {
        match self {
            Self::Code(c) => Some(c),
            _ => None,
        }
    }

    /// If this block is a code block, returns a mutable reference to the commands.
    #[must_use]
    pub fn commands_mut(&mut self) -> Option<&mut Vec<Command>> {
        match self {
            Self::Code(c) => Some(c),
            _ => None,
        }
    }

    /// If this block carries a list of values, splits the array off starting at index `at`. The
    /// returned block will contain elements `[at, len)` and the split-from block will contain
    /// elements `[0, at)`. Returns `None` if the block does not hold a list.
    pub fn split_off(&mut self, at: usize) -> Option<Self> {
        match self {
            Self::Code(commands) => Some(Self::Code(commands.split_off(at))),
            Self::I8Array(items) => Some(Self::I8Array(items.split_off(at))),
            Self::U8Array(items) => Some(Self::U8Array(items.split_off(at))),
            Self::I16Array(items) => Some(Self::I16Array(items.split_off(at))),
            Self::U16Array(items) => Some(Self::U16Array(items.split_off(at))),
            Self::I32Array(items) => Some(Self::I32Array(items.split_off(at))),
            Self::U32Array(items) => Some(Self::U32Array(items.split_off(at))),
            Self::PointerArray(items) => Some(Self::PointerArray(items.split_off(at))),
            Self::String(_) => None, // TODO
            Self::Empty | Self::ObjBone(_) | Self::ObjPair(_) => None,
        }
    }
}

impl SerializeEvent for BlockContents {
    type Error = Error;
    fn serialize(&self, ser: &mut dyn EventSerializer) -> Result<()> {
        match self {
            Self::Empty => (),
            Self::Code(commands) => commands.iter().try_for_each(|c| c.serialize(ser))?,
            Self::I8Array(arr) => arr.iter().try_for_each(|&i| ser.serialize_i8(i))?,
            Self::U8Array(arr) => arr.iter().try_for_each(|&i| ser.serialize_u8(i))?,
            Self::I16Array(arr) => arr.iter().try_for_each(|&i| ser.serialize_i16(i))?,
            Self::U16Array(arr) => arr.iter().try_for_each(|&i| ser.serialize_u16(i))?,
            Self::I32Array(arr) => arr.iter().try_for_each(|&i| ser.serialize_i32(i))?,
            Self::U32Array(arr) => arr.iter().try_for_each(|&i| ser.serialize_u32(i))?,
            Self::PointerArray(arr) => {
                arr.iter().try_for_each(|&i| ser.serialize_pointer(i))?;
            }
            Self::ObjBone(bone) => bone.serialize(ser)?,
            Self::ObjPair(pair) => pair.serialize(ser)?,
            Self::String(text) => text.serialize(ser)?,
        }
        Ok(())
    }
}

/// A block of code or data in a script.
///
/// In the actual game files, scripts are just mixed binary blobs of code and data. To execute code,
/// the game just points at a file offset and starts interpreting bytes as script commands from that
/// point.
///
/// This would not be a very useful representation to work with, so instead we view scripts as a
/// linked list of [basic blocks] which contain high-level representations of code or data, and
/// blocks are linked together in the order they appear in the file. This makes for easy control
/// flow analysis and allows you to edit/insert code/data anywhere in the file without invalidating
/// any pointers.
///
/// Blocks are typically referred to by an ID number (`BlockId`) assigned based on their index in an
/// internal array of blocks.
///
/// [basic blocks]: https://en.wikipedia.org/wiki/Basic_block
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Block {
    /// The block whose data follows this one in file order, if any.
    pub next: Option<BlockId>,
    /// The block whose data precedes this one in file order, if any.
    pub prev: Option<BlockId>,
    /// The offset of the block in its original file, if any.
    pub offset: Option<u32>,
    /// Hints about the block's purpose. These are populated while reading the script and are meant
    /// for downstream consumers. They do not affect how the block is read or written.
    pub hints: BlockHints,
    /// The block's contents.
    pub contents: BlockContents,
}

impl Block {
    /// Constructs an empty block.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Constructs a block with the given list of commands.
    #[must_use]
    pub fn with_commands(commands: impl Into<Vec<Command>>) -> Self {
        Self { contents: BlockContents::Code(commands.into()), ..Default::default() }
    }

    /// Constructs a block with the given contents.
    pub fn with_contents(contents: BlockContents) -> Self {
        Self { contents, ..Default::default() }
    }

    /// Constructs a block with the given offset and contents.
    pub fn with_offset_and_contents(offset: u32, contents: BlockContents) -> Self {
        Self { offset: Some(offset), contents, ..Default::default() }
    }

    /// If this block is a code block, returns a reference to the commands.
    #[must_use]
    pub fn commands(&self) -> Option<&Vec<Command>> {
        self.contents.commands()
    }

    /// If this block is a code block, returns a mutable reference to the commands.
    #[must_use]
    pub fn commands_mut(&mut self) -> Option<&mut Vec<Command>> {
        self.contents.commands_mut()
    }

    /// Returns true if the block has no contents (`BlockContents::Empty`).
    pub fn is_empty(&self) -> bool {
        self.contents.is_empty()
    }

    /// Returns a pointer to the block that runs after this one in execution order.
    ///
    /// For non-code blocks, this always returns `None`. If the last command in the block is a goto,
    /// this returns the goto target. Otherwise, if the command is not terminal, this returns a
    /// pointer to the next block in the file.
    #[must_use]
    pub fn logical_next(&self) -> Option<Pointer> {
        let commands = self.contents.commands()?;
        match commands.last() {
            Some(Command::Abort | Command::Return) => None,
            Some(Command::Goto(p) | Command::EndIf(p) | Command::Break(p)) => Some(*p),
            _ => self.next.map(Pointer::Block),
        }
    }

    /// Returns a pointer to the block that runs after this one in execution order if a branch
    /// fails.
    ///
    /// For non-code blocks or blocks which do not end in a conditional branch, this always returns
    /// `None`.
    #[must_use]
    pub fn logical_else(&self) -> Option<Pointer> {
        let commands = self.contents.commands()?;
        commands.last().and_then(|c| c.if_args().map(|args| args.else_target))
    }

    /// Rebases pointers in the block by adding `base_id` to each block pointer contained within it.
    /// Pointers to offsets are left unchanged. If the block contains commands, this requires
    /// serializing them, editing the serialized data, and then deserializing them again.
    #[must_use]
    pub fn rebase(self, base_id: BlockId) -> Self {
        let rebase_id = |id: BlockId| BlockId::new(id.index() + base_id.index());

        let contents = match self.contents {
            BlockContents::Code(mut commands) => {
                // Pointers can exist anywhere, so flatten out the commands into a list of values,
                // then edit the pointers and deserialize the new commands.
                let mut ser = SimpleSerializer::new();
                for command in &commands {
                    // Serialization should not fail unless there is a bug somewhere.
                    command
                        .serialize(&mut ser)
                        .expect("Failed to serialize command during relocation");
                }
                let mut values = ser.into_values();
                let mut rebased = false;
                for val in &mut values {
                    if let SerializedValue::Pointer(Pointer::Block(id)) = val {
                        *id = rebase_id(*id);
                        rebased = true;
                    }
                }
                if rebased {
                    let mut de = SimpleDeserializer::new(values);
                    for command in &mut commands {
                        // Deserialization should not fail unless there is a bug somewhere.
                        *command = Command::deserialize(&mut de)
                            .expect("Failed to deserialize command during relocation");
                    }
                }
                BlockContents::Code(commands)
            }

            BlockContents::PointerArray(mut ptrs) => {
                for ptr in &mut ptrs {
                    if let Pointer::Block(id) = ptr {
                        *id = rebase_id(*id);
                    }
                }
                BlockContents::PointerArray(ptrs)
            }

            BlockContents::Empty
            | BlockContents::I8Array(_)
            | BlockContents::U8Array(_)
            | BlockContents::I16Array(_)
            | BlockContents::U16Array(_)
            | BlockContents::I32Array(_)
            | BlockContents::U32Array(_)
            | BlockContents::ObjBone(_)
            | BlockContents::ObjPair(_)
            | BlockContents::String(_) => self.contents,
        };

        Self {
            next: self.next.map(rebase_id),
            prev: self.prev.map(rebase_id),
            offset: self.offset,
            hints: self.hints,
            contents,
        }
    }
}

impl From<BlockContents> for Block {
    fn from(contents: BlockContents) -> Self {
        Self::with_contents(contents)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::event::command::{IfArgs, SetArgs};
    use crate::event::expr::BinaryOp;
    use crate::event::{Expr, SetExpr};

    fn block(next: usize, commands: impl Into<Vec<Command>>) -> Block {
        Block {
            next: Some(BlockId::new(next)),
            contents: BlockContents::Code(commands.into()),
            ..Default::default()
        }
    }

    fn if_args(else_target: usize) -> IfArgs {
        IfArgs { condition: Expr::Imm16(1), else_target: BlockId::new(else_target).into() }
    }

    #[test]
    fn test_logical_next_no_branch() {
        assert_eq!(Block::new().logical_next(), None);
        assert_eq!(block(1, []).logical_next(), Some(Pointer::Block(BlockId::new(1))));
        assert_eq!(block(1, [Command::Lib(0)]).logical_next(), Some(Pointer::Block(1.into())));
        assert_eq!(
            block(1, [Command::Run(BlockId::new(2).into())]).logical_next(),
            Some(Pointer::Block(1.into()))
        );
        assert_eq!(Block::with_contents(BlockContents::U8Array(vec![])).logical_next(), None);
    }

    #[test]
    fn test_logical_next_terminal() {
        assert_eq!(block(1, [Command::Lib(0), Command::Abort]).logical_next(), None);
        assert_eq!(block(1, [Command::Lib(0), Command::Return]).logical_next(), None);
    }

    #[test]
    fn test_logical_next_goto() {
        assert_eq!(
            block(1, [Command::Lib(0), Command::Goto(BlockId::new(2).into())]).logical_next(),
            Some(Pointer::Block(2.into()))
        );
        assert_eq!(
            block(1, [Command::Lib(0), Command::EndIf(BlockId::new(2).into())]).logical_next(),
            Some(Pointer::Block(2.into()))
        );
        assert_eq!(
            block(1, [Command::Lib(0), Command::Break(BlockId::new(2).into())]).logical_next(),
            Some(Pointer::Block(2.into()))
        );
    }

    #[test]
    fn test_logical_next_if() {
        assert_eq!(
            block(1, [Command::Lib(0), Command::If(if_args(2).into())]).logical_next(),
            Some(Pointer::Block(1.into()))
        );
        assert_eq!(
            block(1, [Command::Lib(0), Command::Elif(if_args(2).into())]).logical_next(),
            Some(Pointer::Block(1.into()))
        );
        assert_eq!(
            block(1, [Command::Lib(0), Command::Case(if_args(2).into())]).logical_next(),
            Some(Pointer::Block(1.into()))
        );
        assert_eq!(
            block(1, [Command::Lib(0), Command::Expr(if_args(2).into())]).logical_next(),
            Some(Pointer::Block(1.into()))
        );
        assert_eq!(
            block(1, [Command::Lib(0), Command::While(if_args(2).into())]).logical_next(),
            Some(Pointer::Block(1.into()))
        );
    }

    #[test]
    fn test_logical_else_non_if() {
        assert_eq!(Block::new().logical_else(), None);
        assert_eq!(block(1, []).logical_else(), None);
        assert_eq!(block(1, [Command::Lib(0)]).logical_else(), None);
        assert_eq!(
            block(1, [Command::Lib(0), Command::Goto(BlockId::new(2).into())]).logical_else(),
            None
        );
        assert_eq!(Block::with_contents(BlockContents::U8Array(vec![])).logical_else(), None);
    }

    #[test]
    fn test_logical_else_if() {
        let expected = Some(Pointer::Block(BlockId::new(2)));
        assert_eq!(
            block(1, [Command::Lib(0), Command::If(if_args(2).into())]).logical_else(),
            expected
        );
        assert_eq!(
            block(1, [Command::Lib(0), Command::Elif(if_args(2).into())]).logical_else(),
            expected
        );
        assert_eq!(
            block(1, [Command::Lib(0), Command::Case(if_args(2).into())]).logical_else(),
            expected
        );
        assert_eq!(
            block(1, [Command::Lib(0), Command::Expr(if_args(2).into())]).logical_else(),
            expected
        );
        assert_eq!(
            block(1, [Command::Lib(0), Command::While(if_args(2).into())]).logical_else(),
            expected
        );
    }

    #[test]
    fn test_rebase_code() {
        let original = Block {
            next: Some(BlockId::new(2)),
            prev: Some(BlockId::new(1)),
            offset: Some(100),
            hints: BlockHints::empty(),
            contents: BlockContents::Code(vec![
                Command::Run(Pointer::Block(BlockId::new(5))),
                Command::Run(Pointer::Offset(200)),
                Command::Set(Box::new(SetArgs {
                    value: Expr::Add(Box::new(BinaryOp::new(
                        Expr::AddressOf(Pointer::Block(BlockId::new(3))),
                        Expr::Imm16(1),
                    ))),
                    target: SetExpr::Variable(Expr::Imm16(0)),
                })),
            ]),
        };
        let expected = Block {
            next: Some(BlockId::new(12)),
            prev: Some(BlockId::new(11)),
            offset: Some(100),
            hints: BlockHints::empty(),
            contents: BlockContents::Code(vec![
                Command::Run(Pointer::Block(BlockId::new(15))),
                Command::Run(Pointer::Offset(200)),
                Command::Set(Box::new(SetArgs {
                    value: Expr::Add(Box::new(BinaryOp::new(
                        Expr::AddressOf(Pointer::Block(BlockId::new(13))),
                        Expr::Imm16(1),
                    ))),
                    target: SetExpr::Variable(Expr::Imm16(0)),
                })),
            ]),
        };
        assert_eq!(original.rebase(BlockId::new(10)), expected);
    }

    #[test]
    fn test_rebase_data() {
        let original = Block {
            next: Some(BlockId::new(2)),
            prev: Some(BlockId::new(1)),
            offset: Some(100),
            hints: BlockHints::empty(),
            contents: BlockContents::PointerArray(vec![
                Pointer::Block(BlockId::new(3)),
                Pointer::Offset(200),
                Pointer::Block(BlockId::new(4)),
            ]),
        };
        let expected = Block {
            next: Some(BlockId::new(12)),
            prev: Some(BlockId::new(11)),
            offset: Some(100),
            hints: BlockHints::empty(),
            contents: BlockContents::PointerArray(vec![
                Pointer::Block(BlockId::new(13)),
                Pointer::Offset(200),
                Pointer::Block(BlockId::new(14)),
            ]),
        };
        assert_eq!(original.rebase(BlockId::new(10)), expected);
    }
}
