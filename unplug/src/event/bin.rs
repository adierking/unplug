use super::opcodes::{CmdOp, ExprOp, Ggte, MsgOp, OpcodeMap};
use super::pointer::{Pointer, WritePointer};
use super::serialize::{Enum, Error, EventDeserializer, EventSerializer, Result};
use crate::common::{CText, ReadFrom, ReadSeek, VecText, WriteTo};
use byteorder::{BE, LE, ReadBytesExt, WriteBytesExt};
use std::io::{Read, Seek, SeekFrom, Write};

/// The maximum size of a serialized message command list in bytes.
const MAX_MSG_SIZE: u64 = 2048;

/// Variadic argument states.
#[derive(Debug, Copy, Clone, PartialEq, Eq)]
enum VariadicType {
    /// Arguments for an `anim`/`anim1`/`anim2` command.
    /// Stored as a list of expressions ending in -1.
    Anim,
    /// Arguments for a `call` command.
    /// Stored with a 16-bit argument list size in front.
    Call { start_offset: u64, size: u64 },
    /// Arguments for a `msg`/`select` command.
    /// Stored with a 32-bit absolute end offset in front.
    Msg { start_offset: u64, end_offset: u64 },
    /// Arguments for a `ptcl(@lead)` command.
    /// Stored with an argument count expression in front.
    PtclLead { count: u64 },
}

/// Event serializer for writing events to .bin files.
pub struct BinSerializer<W: Write + WritePointer + Seek> {
    writer: W,
    command: Option<CmdOp>,
    variadic: Option<VariadicType>,
}

impl<W: Write + WritePointer + Seek> BinSerializer<W> {
    /// Creates a new `BinSerializer` which wraps `writer`.
    pub fn new(writer: W) -> Self {
        Self { writer, command: None, variadic: None }
    }

    /// Consumes the serializer, returning the inner writer.
    pub fn into_inner(self) -> W {
        self.writer
    }

    /// Serializes an immediate value expression.
    fn serialize_imm_expr(&mut self, value: i32) -> Result<()> {
        if let Ok(value16) = value.try_into() {
            self.begin_expr(ExprOp::Imm16)?;
            self.serialize_i16(value16)?;
        } else {
            self.begin_expr(ExprOp::Imm32)?;
            self.serialize_i32(value)?;
        }
        self.end_expr()
    }
}

impl<W: Write + WritePointer + Seek> EventSerializer for BinSerializer<W> {
    fn serialize_i8(&mut self, val: i8) -> Result<()> {
        Ok(self.writer.write_i8(val)?)
    }

    fn serialize_u8(&mut self, val: u8) -> Result<()> {
        Ok(self.writer.write_u8(val)?)
    }

    fn serialize_i16(&mut self, val: i16) -> Result<()> {
        Ok(self.writer.write_i16::<LE>(val)?)
    }

    fn serialize_u16(&mut self, val: u16) -> Result<()> {
        Ok(self.writer.write_u16::<LE>(val)?)
    }

    fn serialize_i32(&mut self, val: i32) -> Result<()> {
        Ok(self.writer.write_i32::<LE>(val)?)
    }

    fn serialize_u32(&mut self, val: u32) -> Result<()> {
        Ok(self.writer.write_u32::<LE>(val)?)
    }

    fn serialize_pointer(&mut self, ptr: Pointer) -> Result<()> {
        Ok(ptr.write_to(&mut self.writer)?)
    }

    fn serialize_enum(&mut self, val: Enum) -> Result<()> {
        match val {
            Enum::Imm16(i) => {
                self.begin_expr(ExprOp::Imm16)?;
                self.serialize_i16(i)?;
            }
            Enum::Imm32(i) => {
                self.begin_expr(ExprOp::Imm32)?;
                self.serialize_i32(i)?;
            }
            Enum::Atom(a) => {
                self.begin_expr(ExprOp::Imm32)?;
                self.serialize_i32(Ggte::value(a).map_err(Error::UnsupportedAtom)?)?;
            }
        }
        self.end_expr()
    }

    fn serialize_text(&mut self, text: &VecText) -> Result<()> {
        self.writer.write_all(text.as_raw_bytes())?;
        self.writer.write_u8(0)?;
        Ok(())
    }

    fn serialize_rgba(&mut self, rgba: u32) -> Result<()> {
        Ok(self.writer.write_u32::<BE>(rgba)?)
    }

    fn begin_expr(&mut self, expr: ExprOp) -> Result<()> {
        let opcode = Ggte::value(expr).map_err(Error::UnsupportedExpr)?;
        self.serialize_u8(opcode)
    }

    fn end_expr(&mut self) -> Result<()> {
        Ok(())
    }

    fn begin_command(&mut self, command: CmdOp) -> Result<()> {
        let opcode = Ggte::value(command).map_err(Error::UnsupportedCommand)?;
        self.serialize_u8(opcode)?;
        self.command = Some(command);
        Ok(())
    }

    fn end_command(&mut self) -> Result<()> {
        self.command = None;
        Ok(())
    }

    fn begin_variadic_args(&mut self, count: usize) -> Result<()> {
        assert!(self.variadic.is_none(), "Cannot nest variadic argument lists");
        self.variadic = Some(match self.command {
            Some(CmdOp::Anim | CmdOp::Anim1 | CmdOp::Anim2) => VariadicType::Anim,
            Some(CmdOp::Call) => {
                // Write a command size of 0 for now
                let start_offset = self.writer.stream_position()?;
                self.serialize_i16(0)?;
                VariadicType::Call { start_offset, size: 0 }
            }
            Some(CmdOp::Msg | CmdOp::Select) => {
                // Write an end offset of 0 for now
                let start_offset = self.writer.stream_position()?;
                self.serialize_i32(0)?;
                VariadicType::Msg { start_offset, end_offset: 0 }
            }
            Some(CmdOp::Ptcl) => {
                self.serialize_imm_expr(count.try_into().expect("ptcl(@lead) arg count overflow"))?;
                VariadicType::PtclLead { count: count as u64 }
            }
            _ => return Err(Error::VariadicArgsNotSupported(self.command.unwrap_or_default())),
        });
        Ok(())
    }

    fn end_variadic_args(&mut self) -> Result<()> {
        match self.variadic.take() {
            Some(VariadicType::Anim) => {
                self.serialize_imm_expr(-1)?;
            }
            Some(VariadicType::Call { start_offset, .. }) => {
                // Go back and fill in the command size
                let end_offset = self.writer.stream_position()?;
                assert!(end_offset > start_offset, "Invalid call command end offset");
                let command_size =
                    i16::try_from(end_offset - start_offset).expect("Call command size overflow");
                self.writer.seek(SeekFrom::Start(start_offset))?;
                self.serialize_i16(command_size)?;
                self.writer.seek(SeekFrom::Start(end_offset))?;
            }
            Some(VariadicType::Msg { start_offset, .. }) => {
                // Ensure we don't overflow the game's message buffer
                let end_offset = self.writer.stream_position()?;
                let msg_size = end_offset - start_offset;
                if msg_size > MAX_MSG_SIZE {
                    return Err(Error::MsgTooLarge { len: msg_size, max: MAX_MSG_SIZE });
                }
                // Now go back and fill in the end offset
                self.writer.seek(SeekFrom::Start(start_offset))?;
                self.writer.write_rel_offset((end_offset - start_offset).try_into().unwrap())?;
                self.writer.seek(SeekFrom::Start(end_offset))?;
            }
            Some(VariadicType::PtclLead { .. }) => (),
            None => return Err(Error::NoVariadicArgList),
        }
        Ok(())
    }

    fn serialize_msg_char(&mut self, ch: MsgOp) -> Result<()> {
        let b = Ggte::value(ch).map_err(Error::UnsupportedMsgChar)?;
        if let MsgOp::Char(_) = ch
            && Ggte::get(b) != Ok(ch)
        {
            return Err(Error::InvalidMsgChar(b as u16));
        }
        self.serialize_u8(b)
    }
}

/// Event deserializer for reading events from .bin files.
pub struct BinDeserializer<'r> {
    reader: Box<dyn ReadSeek + 'r>,
    command: Option<CmdOp>,
    variadic: Option<VariadicType>,
    expr_level: usize,
}

impl<'r> BinDeserializer<'r> {
    /// Creates a new `BinDeserializer` which wraps `reader`.
    pub fn new(reader: impl ReadSeek + 'r) -> Self {
        Self { reader: Box::from(reader), command: None, variadic: None, expr_level: 0 }
    }

    /// Deserializes an immediate value expression. Fails with `ExpectedImmediate` if the expression
    /// is not an immediate value.
    fn deserialize_imm_expr(&mut self) -> Result<i32> {
        let expr = self.begin_expr()?;
        self.end_expr()?;
        match expr {
            ExprOp::Imm16 => Ok(self.deserialize_i16()?.into()),
            ExprOp::Imm32 => self.deserialize_i32(),
            expr => Err(Error::ExpectedImmediate(expr)),
        }
    }
}

impl EventDeserializer for BinDeserializer<'_> {
    fn deserialize_i8(&mut self) -> Result<i8> {
        Ok(self.reader.read_i8()?)
    }

    fn deserialize_u8(&mut self) -> Result<u8> {
        Ok(self.reader.read_u8()?)
    }

    fn deserialize_i16(&mut self) -> Result<i16> {
        Ok(self.reader.read_i16::<LE>()?)
    }

    fn deserialize_u16(&mut self) -> Result<u16> {
        Ok(self.reader.read_u16::<LE>()?)
    }

    fn deserialize_i32(&mut self) -> Result<i32> {
        Ok(self.reader.read_i32::<LE>()?)
    }

    fn deserialize_u32(&mut self) -> Result<u32> {
        Ok(self.reader.read_u32::<LE>()?)
    }

    fn deserialize_pointer(&mut self) -> Result<Pointer> {
        Ok(Pointer::read_from(&mut self.reader)?)
    }

    fn deserialize_enum(&mut self) -> Result<Enum> {
        let op = self.begin_expr()?;
        self.end_expr()?;
        match op {
            ExprOp::Imm16 => Ok(Enum::Imm16(self.deserialize_i16()?)),
            ExprOp::Imm32 => {
                let val = self.deserialize_i32()?;
                match Ggte::get(val) {
                    Ok(atom) => Ok(Enum::Atom(atom)),
                    Err(_) => Ok(Enum::Imm32(val)),
                }
            }
            _ => Err(Error::ExpectedEnum),
        }
    }

    fn deserialize_text(&mut self) -> Result<VecText> {
        Ok(CText::read_from(&mut self.reader)?.convert().unwrap())
    }

    fn deserialize_rgba(&mut self) -> Result<u32> {
        Ok(self.reader.read_u32::<BE>()?)
    }

    fn begin_expr(&mut self) -> Result<ExprOp> {
        let opcode = self.reader.read_u8()?;
        let expr = Ggte::get(opcode).map_err(Error::UnrecognizedExpr)?;
        self.expr_level += 1;
        if self.expr_level == 1
            && let Some(VariadicType::PtclLead { count }) = &mut self.variadic
        {
            assert!(*count > 0, "Too many ptcl(@lead) arguments");
            *count -= 1;
        }
        Ok(expr)
    }

    fn end_expr(&mut self) -> Result<()> {
        assert!(self.expr_level > 0, "Not in an expression");
        self.expr_level -= 1;
        Ok(())
    }

    fn begin_command(&mut self) -> Result<CmdOp> {
        assert!(self.expr_level == 0, "Unbalanced expression level: {}", self.expr_level);
        let opcode = self.reader.read_u8()?;
        let command = Ggte::get(opcode).map_err(Error::UnrecognizedCommand)?;
        self.command = Some(command);
        Ok(command)
    }

    fn end_command(&mut self) -> Result<()> {
        self.command = None;
        Ok(())
    }

    fn begin_variadic_args(&mut self) -> Result<()> {
        assert!(self.variadic.is_none(), "Cannot nest variadic argument lists");
        self.variadic = Some(match self.command {
            Some(CmdOp::Anim | CmdOp::Anim1 | CmdOp::Anim2) => VariadicType::Anim,
            Some(CmdOp::Call) => {
                let start_offset = self.reader.stream_position()?;
                let size = self.reader.read_i16::<LE>()? as u64;
                let end_offset = start_offset.wrapping_add(size);
                if end_offset <= start_offset {
                    return Err(Error::InvalidArgListSize(size));
                }
                VariadicType::Call { start_offset, size }
            }
            Some(CmdOp::Msg | CmdOp::Select) => {
                let end_offset = self.reader.read_i32::<LE>()? as u64;
                let start_offset = self.reader.stream_position()?;
                if end_offset <= start_offset {
                    return Err(Error::InvalidEndOffset { start: start_offset, end: end_offset });
                }
                VariadicType::Msg { start_offset, end_offset }
            }
            Some(CmdOp::Ptcl) => {
                let count = self.deserialize_imm_expr()?;
                if count < 0 {
                    return Err(Error::InvalidArgListSize(count as u64));
                }
                VariadicType::PtclLead { count: count as u64 }
            }
            _ => return Err(Error::VariadicArgsNotSupported(self.command.unwrap_or_default())),
        });
        Ok(())
    }

    fn have_variadic_arg(&mut self) -> Result<bool> {
        match self.variadic {
            Some(VariadicType::Anim) => {
                // Look ahead at the next expression
                // TODO: Can we do this without seeking?
                let start_offset = self.reader.stream_position()?;
                let value = match self.deserialize_imm_expr() {
                    Ok(x) => x,
                    Err(Error::ExpectedImmediate(_)) => 0,
                    Err(e) => return Err(e),
                };
                self.reader.seek(SeekFrom::Start(start_offset))?;
                Ok(value >= 0)
            }
            Some(VariadicType::Call { start_offset, size }) => {
                let end_offset = start_offset + size;
                Ok(self.reader.stream_position()? < end_offset)
            }
            Some(VariadicType::Msg { end_offset, .. }) => {
                Ok(self.reader.stream_position()? < end_offset)
            }
            // The count is decremented in begin_expr()
            Some(VariadicType::PtclLead { count }) => Ok(count > 0),
            None => Err(Error::NoVariadicArgList),
        }
    }

    fn end_variadic_args(&mut self) -> Result<()> {
        match self.variadic.take() {
            Some(VariadicType::Anim) => {
                let value = self.deserialize_imm_expr()?;
                assert!(value < 0, "Too many anim arguments");
            }
            Some(VariadicType::Call { start_offset, size }) => {
                let end_offset = start_offset + size;
                let offset = self.reader.stream_position()?;
                if offset != end_offset {
                    return Err(Error::PassedEndOfArgList { offset, end: end_offset });
                }
                assert_eq!(self.reader.stream_position()?, end_offset);
            }
            Some(VariadicType::Msg { end_offset, .. }) => {
                let offset = self.reader.stream_position()?;
                self.reader.seek(SeekFrom::Start(end_offset))?;
                if offset > end_offset {
                    return Err(Error::PassedEndOfArgList { offset, end: end_offset });
                }
            }
            Some(VariadicType::PtclLead { count }) => {
                assert_eq!(count, 0, "Too many ptcl(@lead) arguments");
            }
            None => return Err(Error::NoVariadicArgList),
        }
        Ok(())
    }

    fn deserialize_msg_char(&mut self) -> Result<MsgOp> {
        let b = self.reader.read_u8()?;
        Ggte::get(b).map_err(|b| Error::UnrecognizedMsgChar(b as u16))
    }
}

impl Read for BinDeserializer<'_> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        self.reader.read(buf)
    }
}

impl Seek for BinDeserializer<'_> {
    fn seek(&mut self, pos: SeekFrom) -> std::io::Result<u64> {
        self.reader.seek(pos)
    }
}
