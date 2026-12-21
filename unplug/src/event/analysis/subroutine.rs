use super::value::{DefId, Label, Value, ValueKind};
use crate::event::script::Postorder;
use crate::event::{Block, BlockId, Command, Pointer};
use std::collections::{HashMap, HashSet};

pub(super) type SubroutineInfoMap = HashMap<BlockId, SubroutineInfo>;

/// Information about a subroutine's side effects which is needed to analyze calls to it.
#[derive(Debug, Clone, Default)]
pub struct SubroutineEffects {
    /// The kinds of each of the subroutine's inputs.
    pub input_kinds: HashMap<Label, ValueKind>,
    /// The values of each of the subroutine's outputs.
    pub outputs: HashSet<(Label, Value)>,
    /// The labels which are killed by this subroutine - i.e. assigned to another value.
    pub killed: HashSet<Label>,
}

impl SubroutineEffects {
    /// Constructs an empty `SubroutineEffects`.
    pub fn new() -> Self {
        Self::default()
    }
}

/// Information about a subroutine in a script.
#[derive(Debug, Clone)]
pub struct SubroutineInfo {
    /// The ID of the block where the subroutine starts.
    pub entry_point: BlockId,
    /// The IDs of the leaf blocks where the subroutine returns.
    pub exit_points: Vec<BlockId>,
    /// A postorder traversal of the blocks in the subroutine.
    pub postorder: Vec<BlockId>,
    /// The definitions for each of the subroutine's inputs.
    pub inputs: HashSet<DefId>,
    /// The offsets which are referenced by this subroutine.
    pub references: HashSet<(ValueKind, Pointer)>,
    /// The entry points of other subroutines called by this subroutine.
    pub calls: Vec<BlockId>,
    /// The subroutine's side effects.
    pub effects: SubroutineEffects,
}

impl SubroutineInfo {
    /// Constructs an empty `SubroutineInfo` for an entry point.
    pub fn new(entry_point: BlockId) -> Self {
        Self {
            entry_point,
            exit_points: vec![],
            postorder: vec![],
            inputs: HashSet::new(),
            references: HashSet::new(),
            calls: vec![],
            effects: SubroutineEffects::new(),
        }
    }

    /// Constructs a new `SubroutineInfo` by traversing the blocks reachable from an entry point.
    pub fn from_blocks(blocks: &[Block], entry_point: BlockId) -> Self {
        let mut result = Self::new(entry_point);
        result.find_blocks(blocks, entry_point);
        result.find_calls(blocks);
        result
    }

    /// Performs a postorder traversal from the entry point and populates the `postorder` and
    /// `exit_points` lists with the results.
    fn find_blocks(&mut self, blocks: &[Block], id: BlockId) {
        self.postorder.extend(Postorder::new(blocks, id));
        self.exit_points.extend(
            self.postorder.iter().filter(|id| id.get(blocks).logical_next().is_none()).copied(),
        );
    }

    /// Scans the subroutine's blocks for calls to other subroutines and populates the `calls` list
    /// with the results.
    fn find_calls(&mut self, blocks: &[Block]) {
        for &id in &self.postorder {
            let commands = id.get(blocks).commands().expect("expected a code block");
            for cmd in commands {
                if let Command::Run(ptr) = cmd {
                    if let Pointer::Block(entry_point) = *ptr {
                        if !self.calls.contains(&entry_point) {
                            self.calls.push(entry_point);
                        }
                    } else {
                        panic!("Unresolved subroutine pointer: {:?}", ptr);
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::event::command::IfArgs;
    use crate::event::{BlockContents, Expr};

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

    fn block_ids(indexes: &[usize]) -> Vec<BlockId> {
        indexes.iter().copied().map(BlockId::new).collect()
    }

    #[test]
    fn test_sub_from_blocks() {
        let blocks: &[Block] = &[
            /* 0 */ jump(1, Some(1)),
            /* 1 */ if_else(2, 3),
            /* 2 */ if_else(4, 5),
            /* 3 */ if_else(6, 7),
            /* 4 */ jump(8, Some(5)),
            /* 5 */ ret(Some(6)),
            /* 6 */ jump(8, Some(7)),
            /* 7 */ ret(Some(8)),
            /* 8 */ jump(0, Some(9)),
            /* 9 (unreachable) */ ret(None),
        ];
        let sub = SubroutineInfo::from_blocks(blocks, BlockId::new(0));
        assert_eq!(sub.entry_point, BlockId::new(0));
        assert_eq!(sub.exit_points, block_ids(&[7, 5]));
        assert_eq!(sub.postorder, block_ids(&[7, 8, 6, 3, 5, 4, 2, 1, 0]));
    }
}
