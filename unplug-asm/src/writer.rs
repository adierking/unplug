use crate::Result;
use crate::label::{LabelId, LabelMap};
use crate::opcodes::{AsmMsgOp, DirOp, NamedOpcode};
use crate::program::{
    Block, BlockContent, BlockFlags, CodeOperation, EntryPoint, Located, Operand, Operation,
    Program, Target,
};
use crate::span::Span;
use smallvec::SmallVec;
use std::collections::HashMap;
use std::fmt::{self, Write as FmtWrite};
use std::io::{self, Write};
use std::num::NonZeroU64;
use unplug::common::{Text, VecText};
use unplug::data::Resource;
use unplug::event::block::BlockHints;
use unplug::event::opcodes::{CmdOp, ExprOp, MsgOp};
use unplug::event::serialize::{Enum, EventSerializer, Result as SerResult, SerializeEvent};
use unplug::event::{BlockId, Pointer, Script};
use unplug::globals::Libs;
use unplug::stage::{Event, Stage};

/// The optimal tab size for viewing a script, used to determine if a name is too long to fit in
/// the opcode column. The VSCode extension sets the tab size to 8.
const TAB_SIZE: u64 = 8;

/// The default maximum length of lines to write in columns.
const DEFAULT_MAX_COLUMNS: u64 = 100;

/// Vertical tab character (`\v`).
const VT: char = '\x0b';

/// `EventSerializer` implementation which transforms event data into assembly instructions.
struct AsmSerializer<'a> {
    /// The script which commands are part of.
    script: &'a Script,
    /// The global label map.
    labels: &'a mut LabelMap,
    /// The operation to add new operands to.
    operation: Option<CodeOperation>,
    /// The stack to save the current operation to when beginning a sub-operation.
    stack: Vec<CodeOperation>,
    /// The resulting block.
    result: Option<BlockContent>,
}

impl<'a> AsmSerializer<'a> {
    fn new(script: &'a Script, labels: &'a mut LabelMap) -> Self {
        Self { script, labels, operation: None, stack: vec![], result: None }
    }

    /// Consumes this serializer, returning the built assembly code (if any).
    fn finish(self) -> Option<BlockContent> {
        assert!(self.stack.is_empty());
        match self.operation {
            Some(CodeOperation::Command(_)) => panic!("unterminated command"),
            Some(CodeOperation::Expr(_)) => panic!("unterminated expression"),
            Some(CodeOperation::MsgCommand(_)) => panic!("unterminated message command"),
            None => self.result,
        }
    }

    /// Pushes a new operand onto the current operation.
    fn push_operand(&mut self, operand: Operand) {
        if let Some(op) = &mut self.operation {
            op.push_operand(operand.into());
        } else {
            match self.result.get_or_insert(BlockContent::Data(vec![])) {
                BlockContent::Data(data) => data.push(operand.into()),
                _ => panic!("Unexpected operand: {:?}", operand),
            }
        }
    }

    /// Converts `ptr` into an operand which references it and declares a new label if necessary.
    fn make_reference(&mut self, ptr: Pointer) -> Operand {
        if ptr.is_in_header() {
            Operand::Offset(ptr.offset().unwrap())
        } else {
            let block = self.script.block_at_pointer(ptr).unwrap();
            let offset = self
                .script
                .block(block)
                .offset
                .map(|o| o as usize)
                .unwrap_or_else(|| block.index());

            let label = match self.labels.find_block(block).first() {
                Some(&label) => label,
                None => {
                    self.labels.insert_new(format!("loc_{offset:05x}"), block, Span::EMPTY).unwrap()
                }
            };

            // If this command is if-like, use an ElseLabel so that "else" is displayed before it.
            // This should improve readability because it clarifies what the reference is for.
            match &self.operation {
                Some(CodeOperation::Command(c)) if c.opcode.is_if() => Operand::ElseLabel(label),
                _ => Operand::Label(label),
            }
        }
    }

    /// Makes `op` the current operation, saving the old operation onto the stack.
    fn begin_operation(&mut self, op: impl Into<CodeOperation>) {
        if let Some(prev) = self.operation.take() {
            self.stack.push(prev);
        }
        self.operation = Some(op.into());
    }

    /// Returns the current operation and pops the parent operation.
    fn end_operation(&mut self) -> CodeOperation {
        let result = self.operation.take().unwrap();
        if let Some(prev) = self.stack.pop() {
            self.operation = Some(prev);
        }
        result
    }

    /// Postprocess a command.
    fn postprocess_command(cmd: &mut Operation<CmdOp>) {
        if *cmd.opcode == CmdOp::Set {
            // set() puts the destination second; reverse the operands
            cmd.operands.reverse();
        }
    }

    /// Postprocess an expression, turning it into an operand.
    fn postprocess_expr(mut expr: Operation<ExprOp>) -> Operand {
        match *expr.opcode {
            // We have enough information to determine these from the operand
            ExprOp::Imm16 | ExprOp::Imm32 | ExprOp::AddressOf => {
                Located::into_inner(expr.operands.remove(0))
            }
            // Reverse binary operation order
            ExprOp::Equal
            | ExprOp::NotEqual
            | ExprOp::Less
            | ExprOp::LessEqual
            | ExprOp::Greater
            | ExprOp::GreaterEqual
            | ExprOp::Add
            | ExprOp::Subtract
            | ExprOp::Multiply
            | ExprOp::Divide
            | ExprOp::Modulo
            | ExprOp::BitAnd
            | ExprOp::BitOr
            | ExprOp::BitXor
            | ExprOp::AddAssign
            | ExprOp::SubtractAssign
            | ExprOp::MultiplyAssign
            | ExprOp::DivideAssign
            | ExprOp::ModuloAssign
            | ExprOp::BitAndAssign
            | ExprOp::BitOrAssign
            | ExprOp::BitXorAssign => {
                expr.operands.reverse();
                Operand::Expr(expr.into())
            }
            _ => Operand::Expr(expr.into()),
        }
    }
}

impl EventSerializer for AsmSerializer<'_> {
    fn serialize_i8(&mut self, val: i8) -> SerResult<()> {
        self.push_operand(Operand::I8(val));
        Ok(())
    }

    fn serialize_u8(&mut self, val: u8) -> SerResult<()> {
        self.push_operand(Operand::U8(val));
        Ok(())
    }

    fn serialize_i16(&mut self, val: i16) -> SerResult<()> {
        self.push_operand(Operand::I16(val));
        Ok(())
    }

    fn serialize_u16(&mut self, val: u16) -> SerResult<()> {
        self.push_operand(Operand::U16(val));
        Ok(())
    }

    fn serialize_i32(&mut self, val: i32) -> SerResult<()> {
        self.push_operand(Operand::I32(val));
        Ok(())
    }

    fn serialize_u32(&mut self, val: u32) -> SerResult<()> {
        self.push_operand(Operand::U32(val));
        Ok(())
    }

    fn serialize_pointer(&mut self, ptr: Pointer) -> SerResult<()> {
        let reference = self.make_reference(ptr);
        self.push_operand(reference);
        Ok(())
    }

    fn serialize_enum(&mut self, val: Enum) -> SerResult<()> {
        match val {
            Enum::Imm16(i) => self.push_operand(Operand::I16(i)),
            Enum::Imm32(i) => self.push_operand(Operand::I32(i)),
            Enum::Atom(a) => self.push_operand(Operand::Atom(a)),
        }
        Ok(())
    }

    fn serialize_text(&mut self, text: &VecText) -> SerResult<()> {
        self.push_operand(Operand::Text(text.clone()));
        Ok(())
    }

    fn serialize_rgba(&mut self, rgba: u32) -> SerResult<()> {
        self.serialize_u32(rgba)
    }

    fn begin_expr(&mut self, expr: ExprOp) -> SerResult<()> {
        self.begin_operation(Operation::new(expr.into()));
        Ok(())
    }

    fn end_expr(&mut self) -> SerResult<()> {
        let expr = self.end_operation().into_expr();
        self.push_operand(Self::postprocess_expr(expr));
        Ok(())
    }

    fn begin_command(&mut self, command: CmdOp) -> SerResult<()> {
        self.begin_operation(Operation::new(command.into()));
        Ok(())
    }

    fn end_command(&mut self) -> SerResult<()> {
        let mut command = self.end_operation().into_command();
        Self::postprocess_command(&mut command);
        match self.result.get_or_insert(BlockContent::Code(vec![])) {
            BlockContent::Code(code) => code.push(command),
            _ => panic!("Unexpected command"),
        }
        Ok(())
    }

    fn begin_variadic_args(&mut self, _count: usize) -> SerResult<()> {
        Ok(())
    }

    fn end_variadic_args(&mut self) -> SerResult<()> {
        if let Some(CodeOperation::MsgCommand(_)) = &self.operation {
            let op = self.end_operation().into_msg_command();
            self.push_operand(Operand::MsgCommand(op.into()));
        }
        Ok(())
    }

    fn serialize_msg_char(&mut self, mut ch: MsgOp) -> SerResult<()> {
        // For readability purposes, consider newlines to be part of text operands rather than being
        // separate commands.
        ch = match ch {
            MsgOp::Newline => MsgOp::Char(b'\n'),
            MsgOp::NewlineVt => MsgOp::Char(11),
            _ => ch,
        };

        if let Some(CodeOperation::MsgCommand(cmd)) = &mut self.operation {
            let op = *cmd.opcode;
            if op == AsmMsgOp::Text || op == AsmMsgOp::Format {
                // Coalesce characters into newline-terminated text strings.
                if let MsgOp::Char(b) = ch {
                    if let Operand::Text(text) = &mut *cmd.operands[0] {
                        let last = text.to_bytes().last().copied().unwrap_or(0);
                        if last != b'\n' && last != VT as u8 {
                            text.push(b).unwrap();
                            return Ok(());
                        }
                    } else {
                        panic!("text command does not have a text operand");
                    }
                }
            }
            let finished = self.end_operation().into_msg_command();
            self.push_operand(Operand::MsgCommand(finished.into()));

            // Format text is surrounded by format opcodes. Hide the second one because we push the
            // text onto the first one as an operand.
            if op == AsmMsgOp::Format && ch == MsgOp::Format {
                return Ok(());
            }
        }

        let cmd = match ch {
            MsgOp::End => return Ok(()),
            MsgOp::Speed => AsmMsgOp::Speed,
            MsgOp::Wait => AsmMsgOp::Wait,
            MsgOp::Anim => AsmMsgOp::Anim,
            MsgOp::Sfx => AsmMsgOp::Sfx,
            MsgOp::Voice => AsmMsgOp::Voice,
            MsgOp::Default => AsmMsgOp::Default,
            MsgOp::Format => AsmMsgOp::Format,
            MsgOp::Size => AsmMsgOp::Size,
            MsgOp::Color => AsmMsgOp::Color,
            MsgOp::Rgba => AsmMsgOp::Rgba,
            MsgOp::Layout => AsmMsgOp::Layout,
            MsgOp::Icon => AsmMsgOp::Icon,
            MsgOp::Shake => AsmMsgOp::Shake,
            MsgOp::Center => AsmMsgOp::Center,
            MsgOp::Rotate => AsmMsgOp::Rotate,
            MsgOp::Scale => AsmMsgOp::Scale,
            MsgOp::NumInput => AsmMsgOp::NumInput,
            MsgOp::Question => AsmMsgOp::Question,
            MsgOp::Stay => AsmMsgOp::Stay,
            MsgOp::Char(_) | MsgOp::Newline | MsgOp::NewlineVt => AsmMsgOp::Text,
            MsgOp::Invalid => AsmMsgOp::Invalid,
        };
        self.begin_operation(Operation::new(cmd.into()));
        match ch {
            MsgOp::Char(b) => self.push_operand(Operand::Text(Text::from_bytes(vec![b]).unwrap())),
            MsgOp::Format => self.push_operand(Operand::Text(Text::default())),
            _ => (),
        }
        Ok(())
    }
}

/// Builds up a program from script data.
pub struct ProgramBuilder<'a> {
    script: &'a Script,
    stage: Option<&'a Stage>,
    program: Program,
}

impl<'a> ProgramBuilder<'a> {
    pub fn new(target: Option<Target>, script: &'a Script) -> Self {
        Self::new_impl(target, script, None)
    }

    pub fn with_stage(name: impl Into<String>, stage: &'a Stage) -> Self {
        Self::new_impl(Some(Target::Stage(name.into())), &stage.script, Some(stage))
    }

    fn new_impl(target: Option<Target>, script: &'a Script, stage: Option<&'a Stage>) -> Self {
        let blocks = vec![Block::new(); script.len()];
        let mut program = Program::with_blocks(blocks, script.first_block_id());
        program.target = target.map(Located::new);
        Self { script, stage, program }
    }

    /// Adds a script entry point of type `kind` beginning at `block_id` to the program.
    pub fn add_entry_point(&mut self, kind: EntryPoint, block_id: BlockId) -> Result<()> {
        self.program.entry_points.insert(kind, Located::new(block_id));
        let block = block_id.get_mut(&mut self.program.blocks);
        if !block.flags.contains(BlockFlags::ENTRY_POINT) {
            block.flags.insert(BlockFlags::ENTRY_POINT);
            let name = match kind {
                EntryPoint::Lib(index) => format!("lib_{index}"),
                EntryPoint::Event(Event::Prologue) => "evt_prologue".to_owned(),
                EntryPoint::Event(Event::Startup) => "evt_startup".to_owned(),
                EntryPoint::Event(Event::Dead) => "evt_dead".to_owned(),
                EntryPoint::Event(Event::Pose) => "evt_pose".to_owned(),
                EntryPoint::Event(Event::TimeCycle) => "evt_time_cycle".to_owned(),
                EntryPoint::Event(Event::TimeUp) => "evt_time_up".to_owned(),
                EntryPoint::Event(Event::Interact(id)) => {
                    if let Some(stage) = self.stage {
                        let object = stage.object(id).unwrap().id.name();
                        format!("evt_{object}_{id}")
                    } else {
                        format!("evt_interact_{id}")
                    }
                }
            };
            match self.program.labels.find_block(block_id).first() {
                Some(&label) => self.program.labels.rename(label, name)?,
                None => self.program.labels.insert_new(name, block_id, Span::EMPTY)?,
            };
        }
        Ok(())
    }

    /// Finishes building the program, consumes this builder, and returns the built program if
    /// successful.
    pub fn finish(mut self) -> Result<Program> {
        for (pblock, sblock) in self.program.blocks.iter_mut().zip(self.script.blocks()) {
            let mut ser = AsmSerializer::new(self.script, &mut self.program.labels);
            sblock.contents.serialize(&mut ser)?;
            pblock.content = ser.finish();
            if sblock.hints.contains(BlockHints::UNUSED) {
                pblock.flags.insert(BlockFlags::UNUSED);
            }
            if sblock.hints.contains(BlockHints::INVALID) {
                pblock.flags.insert(BlockFlags::INVALID);
            }
            pblock.next = sblock.next;
        }
        self.program.mark_subroutines();
        for (i, block) in self.program.blocks.iter_mut().enumerate() {
            let name_prefix = if block.flags.contains(BlockFlags::UNUSED) {
                Some("unused")
            } else if block.is_code()
                && block.flags.contains(BlockFlags::SUBROUTINE)
                && !block.flags.contains(BlockFlags::ENTRY_POINT)
            {
                Some("sub")
            } else {
                None
            };
            if let Some(name_prefix) = name_prefix {
                let id = BlockId::new(i);
                let offset =
                    self.script.block(id).offset.map(|o| o as usize).unwrap_or_else(|| id.index());
                let name = format!("{name_prefix}_{offset:05x}");
                match self.program.labels.find_block(id).first() {
                    Some(&label) => self.program.labels.rename(label, name)?,
                    None => self.program.labels.insert_new(name, id, Span::EMPTY)?,
                };
            }
        }
        Ok(self.program)
    }
}

/// Gets the directive corresponding to a data operand.
fn operand_type(op: &Operand) -> DirOp {
    match op {
        Operand::I8(_) | Operand::U8(_) | Operand::Text(_) => DirOp::Byte,
        Operand::I16(_) | Operand::U16(_) => DirOp::Word,
        Operand::I32(_) | Operand::U32(_) | Operand::Atom(_) => DirOp::Dword,
        Operand::Label(_) | Operand::Offset(_) => DirOp::Dword,
        Operand::ElseLabel(_) | Operand::Expr(_) | Operand::MsgCommand(_) | Operand::Error => {
            panic!("Invalid data operand: {:?}", op);
        }
    }
}

/// Gets the new column position if `s` is printed at column `start`.
fn add_columns(start: u64, s: &str) -> u64 {
    let mut new_column = start;
    for ch in s.chars() {
        if ch == '\t' {
            new_column += TAB_SIZE;
            new_column -= new_column % TAB_SIZE;
        } else if ch == '\n' {
            panic!("Unexpected newline");
        } else {
            new_column += 1;
        }
    }
    new_column
}

/// Number formats for operands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum NumberFormat {
    /// Suffixed decimal - e.g. `42.b`
    Suffixed,
    /// Unsuffixed decimal - e.g. `42`
    Unsuffixed,
    /// Unsuffixed hexadecimal - e.g. `0x2a`
    UnsuffixedHex,
}

impl NumberFormat {
    fn write_i8(self, mut writer: impl FmtWrite, value: i8) -> fmt::Result {
        match self {
            Self::Suffixed => write!(writer, "{value}.b"),
            Self::Unsuffixed => write!(writer, "{value}"),
            Self::UnsuffixedHex => write!(writer, "0x{:02x}", value.cast_unsigned()),
        }
    }

    fn write_u8(self, mut writer: impl FmtWrite, value: u8) -> fmt::Result {
        match self {
            Self::Suffixed => write!(writer, "{value}.b"),
            Self::Unsuffixed => write!(writer, "{value}"),
            Self::UnsuffixedHex => write!(writer, "0x{value:02x}"),
        }
    }

    fn write_i16(self, mut writer: impl FmtWrite, value: i16) -> fmt::Result {
        match self {
            Self::Suffixed => write!(writer, "{value}.w"),
            Self::Unsuffixed => write!(writer, "{value}"),
            Self::UnsuffixedHex => write!(writer, "0x{:04x}", value.cast_unsigned()),
        }
    }

    fn write_u16(self, mut writer: impl FmtWrite, value: u16) -> fmt::Result {
        match self {
            Self::Suffixed => write!(writer, "{value}.w"),
            Self::Unsuffixed => write!(writer, "{value}"),
            Self::UnsuffixedHex => write!(writer, "0x{value:04x}"),
        }
    }

    fn write_i32(self, mut writer: impl FmtWrite, value: i32) -> fmt::Result {
        match self {
            Self::Suffixed => write!(writer, "{value}.d"),
            Self::Unsuffixed => write!(writer, "{value}"),
            Self::UnsuffixedHex => write!(writer, "0x{:08x}", value.cast_unsigned()),
        }
    }

    fn write_u32(self, mut writer: impl FmtWrite, value: u32) -> fmt::Result {
        match self {
            Self::Suffixed => write!(writer, "{value}.d"),
            Self::Unsuffixed => write!(writer, "{value}"),
            Self::UnsuffixedHex => write!(writer, "0x{value:08x}"),
        }
    }
}

/// Options that control how assembly code is written.
#[derive(Debug, Clone)]
pub struct Options {
    include_unused: bool,
    max_columns: Option<NonZeroU64>,
}

impl Options {
    pub fn new() -> Self {
        Self { include_unused: true, max_columns: NonZeroU64::new(DEFAULT_MAX_COLUMNS) }
    }

    /// If true, include unused blocks in the output, otherwise ignore them. Defaults to true in
    /// order to preserve the original script as much as possible.
    #[must_use]
    pub fn include_unused(self, include_unused: bool) -> Self {
        Self { include_unused, ..self }
    }

    /// The suggested maximum length of each line in columns. This is not a hard limit, because
    /// lines are only split at top-level operands. Defaults to 100.
    #[must_use]
    pub fn max_columns(self, max_columns: Option<NonZeroU64>) -> Self {
        Self { max_columns, ..self }
    }
}

impl Default for Options {
    fn default() -> Self {
        Self::new()
    }
}

type EntryPointVec = SmallVec<[EntryPoint; 1]>;

/// Writes out a program as human-readable assembly code.
struct ProgramWriter<'a, W: Write> {
    writer: W,
    program: &'a Program,
    block_entries: HashMap<BlockId, EntryPointVec>,
    options: Options,
    line: String,
}

impl<'a, W: Write> ProgramWriter<'a, W> {
    fn new(writer: W, program: &'a Program, options: Options) -> Self {
        // Reverse the program's event map
        let mut block_entries = HashMap::<BlockId, EntryPointVec>::new();
        for (&kind, &block) in &program.entry_points {
            block_entries.entry(*block).or_default().push(kind);
        }
        Self { writer, program, block_entries, options, line: String::new() }
    }

    fn write(mut self) -> io::Result<()> {
        self.write_target()?;
        let mut current = self.program.first_block;
        let mut first = true;
        while let Some(id) = current {
            let block = id.get(&self.program.blocks);
            current = block.next;
            if block.is_empty() {
                continue;
            }
            // To help organize things better, print two empty lines before valid data blocks,
            // subroutines, and unused blocks preceding a subroutine. Unused blocks in the middle of
            // a subroutine should not have separators or else this makes the code harder to read.
            let write_separator = if block.flags.contains(BlockFlags::UNUSED) {
                if !self.options.include_unused {
                    continue;
                }
                if let Some(next_id) = block.next {
                    next_id.get(&self.program.blocks).flags.contains(BlockFlags::SUBROUTINE)
                } else {
                    false
                }
            } else {
                block.flags.contains(BlockFlags::SUBROUTINE)
                    || (block.is_data() && !block.flags.contains(BlockFlags::INVALID))
            };
            if !first && write_separator {
                self.write_line()?;
                self.write_line()?;
            }
            self.write_block(id, block)?;
            first = false;
        }
        self.writer.flush()
    }

    fn write_target(&mut self) -> io::Result<()> {
        let op = match self.program.target.as_deref() {
            Some(Target::Globals) => Operation::new(DirOp::Globals.into()),
            Some(Target::Stage(path)) => Operation::with_operands(
                DirOp::Stage.into(),
                [Located::new(Text::encode(path).unwrap().into())],
            ),
            None => return Ok(()),
        };
        self.write_directive(&op)?;
        self.write_line()?;
        self.write_line()?;
        Ok(())
    }

    fn write_block(&mut self, id: BlockId, block: &Block) -> io::Result<()> {
        let labels = self.program.labels.find_block(id);
        if !labels.is_empty() {
            if block.flags.contains(BlockFlags::ENTRY_POINT)
                && let Some(mut entry_points) = self.block_entries.remove(&id)
            {
                entry_points.sort_unstable();
                for &kind in &entry_points {
                    self.write_entry_directive(kind, labels[0])?;
                }
            }
            for &label in labels {
                self.ensure_new_line()?;
                write!(self.line, "{}:", self.program.labels.get(label).name).unwrap();
                self.write_line()?;
            }
        }
        match &block.content {
            None => Ok(()),
            Some(BlockContent::Code(code)) => self.write_code(code),
            Some(BlockContent::Data(data)) => self.write_data(data),
        }
    }

    fn write_code(&mut self, code: &[Operation<CmdOp>]) -> io::Result<()> {
        code.iter().try_for_each(|c| self.write_command(c))
    }

    fn write_data(&mut self, data: &[Located<Operand>]) -> io::Result<()> {
        let mut current_op: Option<Operation<DirOp>> = None;
        for operand in data {
            let ty = operand_type(operand);
            let op = current_op.get_or_insert_with(|| Operation::new(ty.into()));
            if *op.opcode != ty {
                self.write_directive(op)?;
                op.opcode = ty.into();
                op.operands.clear();
            }
            op.operands.push(operand.clone());
        }
        if let Some(op) = current_op.take() {
            self.write_directive(&op)?;
        }
        Ok(())
    }

    fn write_command(&mut self, command: &Operation<CmdOp>) -> io::Result<()> {
        self.ensure_new_line()?;
        write!(self.line, "\t{}", command.opcode.name()).unwrap();
        if !command.operands.is_empty() {
            self.line.push('\t');
            self.write_operands(&command.operands, NumberFormat::Suffixed);
        }
        self.write_line()?;
        Ok(())
    }

    fn write_entry_directive(&mut self, kind: EntryPoint, label: LabelId) -> io::Result<()> {
        let mut dir = Operation::new(kind.directive().into());
        match kind {
            EntryPoint::Lib(lib) => dir.operands.push(Operand::I16(lib).into()),
            EntryPoint::Event(Event::Interact(obj)) => dir.operands.push(Operand::I32(obj).into()),
            _ => (),
        }
        dir.operands.push(Operand::Label(label).into());
        self.write_directive(&dir)
    }

    fn write_directive(&mut self, dir: &Operation<DirOp>) -> io::Result<()> {
        self.ensure_new_line()?;
        let name = dir.opcode.name();
        write!(self.line, "\t{}", name).unwrap();
        if !dir.operands.is_empty() {
            if name.len() + 1 < (TAB_SIZE as usize) {
                self.line.push('\t');
            } else {
                self.line.push_str("  ");
            }
            let format = match *dir.opcode {
                // Display `.db` directives using hex for easier reading.
                DirOp::Byte => NumberFormat::UnsuffixedHex,
                // Suffixes are never necessary for directives.
                _ => NumberFormat::Unsuffixed,
            };
            self.write_operands(&dir.operands, format);
        }
        self.write_line()?;
        Ok(())
    }

    fn write_operands(&mut self, operands: &[Located<Operand>], format: NumberFormat) {
        for (i, operand) in operands.iter().enumerate() {
            if i > 0 {
                self.line.push_str(", ");
            }
            self.write_operand(operand, format);
        }
    }

    fn write_operand(&mut self, operand: &Operand, format: NumberFormat) {
        match operand {
            Operand::I8(i) => format.write_i8(&mut self.line, *i).unwrap(),
            Operand::U8(i) => format.write_u8(&mut self.line, *i).unwrap(),
            Operand::I16(i) => format.write_i16(&mut self.line, *i).unwrap(),
            Operand::U16(i) => format.write_u16(&mut self.line, *i).unwrap(),
            Operand::I32(i) => format.write_i32(&mut self.line, *i).unwrap(),
            Operand::U32(i) => format.write_u32(&mut self.line, *i).unwrap(),
            Operand::Text(text) => {
                let decoded = text.decode().unwrap();
                let escaped = decoded.replace('\n', "\\n").replace(VT, "\\v");
                write!(self.line, "\"{}\"", escaped).unwrap();
            }
            Operand::Label(label) => {
                write!(self.line, "*{}", self.program.labels.get(*label).name).unwrap();
            }
            Operand::ElseLabel(label) => {
                write!(self.line, "else *{}", self.program.labels.get(*label).name).unwrap();
            }
            Operand::Offset(off) => write!(self.line, "*0x{:x}", off).unwrap(),
            Operand::Atom(ty) => self.line.push_str(ty.name()),
            Operand::Expr(expr) => self.write_expr(expr),
            Operand::MsgCommand(cmd) => self.write_msg_command(cmd),
            Operand::Error => self.line.push('!'),
        }
    }

    fn write_expr(&mut self, expr: &Operation<ExprOp>) {
        write!(self.line, "{}", expr.opcode.name()).unwrap();
        if !expr.operands.is_empty() {
            write!(self.line, "(").unwrap();
            self.write_operands(&expr.operands, NumberFormat::Suffixed);
            write!(self.line, ")").unwrap();
        }
    }

    fn write_msg_command(&mut self, cmd: &Operation<AsmMsgOp>) {
        match *cmd.opcode {
            AsmMsgOp::Text => self.write_operand(&cmd.operands[0], NumberFormat::Unsuffixed),
            _ => {
                write!(self.line, "{}", cmd.opcode.name()).unwrap();
                if !cmd.operands.is_empty() {
                    write!(self.line, "(").unwrap();
                    // Unsuffixed because message commands have no value size ambiguity.
                    self.write_operands(&cmd.operands, NumberFormat::Unsuffixed);
                    write!(self.line, ")").unwrap();
                }
            }
        }
    }

    fn ensure_new_line(&mut self) -> io::Result<()> {
        if !self.line.is_empty() {
            self.write_line()?;
        }
        Ok(())
    }

    fn write_line(&mut self) -> io::Result<()> {
        let Some(max_columns) = self.options.max_columns else {
            writeln!(self.writer, "{}", self.line)?;
            self.line.clear();
            return Ok(());
        };

        // The parser only supports splitting lines at commas, and splitting inside expressions is
        // awkward, so do a rudimentary parse where we look for commas that are not inside strings
        // or parentheses.
        let mut start = 0;
        let mut end = 0;
        let mut level = 0;
        let mut in_string = false;
        let mut column = 0;
        for ch in self.line.chars() {
            end += ch.len_utf8();
            let part = &self.line[start..end];
            if end == self.line.len() || (ch == ',' && level == 0 && !in_string) {
                let next_column = add_columns(column, part);
                if next_column > max_columns.get() && start > 0 {
                    let trimmed = part.trim_start();
                    write!(self.writer, "\n\t\t{}", trimmed)?;
                    column = add_columns(0, "\t\t");
                    column = add_columns(column, trimmed);
                } else {
                    write!(self.writer, "{}", part)?;
                    column = next_column;
                }
                start = end;
            } else if in_string {
                if ch == '"' && !part.ends_with("\\\"") {
                    in_string = false;
                }
            } else if ch == '"' {
                in_string = true;
            } else if ch == '(' {
                level += 1;
            } else if ch == ')' {
                level -= 1;
            }
        }
        writeln!(self.writer)?;
        self.line.clear();
        Ok(())
    }
}

/// Disassembles the script for `globals` into a `Program`.
pub fn disassemble_globals(globals: &Libs) -> Result<Program> {
    let mut builder = ProgramBuilder::new(Some(Target::Globals), &globals.script);
    for (i, &block) in globals.entry_points.iter().enumerate() {
        builder.add_entry_point(EntryPoint::Lib(i as i16), block)?;
    }
    builder.finish()
}

/// Disassembles the script for a `stage` named `name` into a `Program`.
pub fn disassemble_stage(stage: &Stage, name: &str) -> Result<Program> {
    let mut builder = ProgramBuilder::with_stage(name, stage);
    for (event, block) in stage.events() {
        builder.add_entry_point(EntryPoint::Event(event), block)?;
    }
    builder.finish()
}

/// Writes `program` as assembly program text to `writer` using default options.
pub fn write_program(program: &Program, mut writer: impl Write) -> io::Result<()> {
    write_program_impl(program, &mut writer, Options::default())
}

/// Writes `program` as assembly program text to `writer` using options from `options`.
pub fn write_program_with_options(
    program: &Program,
    mut writer: impl Write,
    options: Options,
) -> io::Result<()> {
    write_program_impl(program, &mut writer, options)
}

fn write_program_impl(
    program: &Program,
    writer: &mut dyn Write,
    options: Options,
) -> io::Result<()> {
    ProgramWriter::new(writer, program, options).write()
}
