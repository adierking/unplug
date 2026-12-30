use super::Pointer;
use super::opcodes::{Atom, CmdOp, ExprOp, MsgOp};
use crate::common::text::{self, VecText};
use std::io;
use thiserror::Error;

/// The result type for (de)serialization operations.
pub type Result<T> = std::result::Result<T, Error>;

/// The error type for (de)serialization operations.
#[derive(Error, Debug)]
#[non_exhaustive]
pub enum Error {
    #[error("expected an immediate value, got {0:?}")]
    ExpectedImmediate(ExprOp),

    #[error("unrecognized expression opcode: {0}")]
    UnrecognizedExpr(u8),

    #[error("unsupported expression: {0:?}")]
    UnsupportedExpr(ExprOp),

    #[error("unrecognized command opcode: {0}")]
    UnrecognizedCommand(u8),

    #[error("unsupported command: {0:?}")]
    UnsupportedCommand(CmdOp),

    #[error("unrecognized atom: {0}")]
    UnrecognizedAtom(i32),

    #[error("unsupported atom: {0:?}")]
    UnsupportedAtom(Atom),

    #[error("expected an integer value")]
    ExpectedInteger,

    #[error("expected a pointer")]
    ExpectedPointer,

    #[error("expected an enum value (integer or atom)")]
    ExpectedEnum,

    #[error("expected text")]
    ExpectedText,

    #[error("expected a command")]
    ExpectedCommand,

    #[error("expected an expression")]
    ExpectedExpr,

    #[error("expected a message")]
    ExpectedMessage,

    #[error("unrecognized message character: {0}")]
    UnrecognizedMsgChar(u16),

    #[error("invalid message character: {0}")]
    InvalidMsgChar(u16),

    #[error("unsupported message character: {0:?}")]
    UnsupportedMsgChar(MsgOp),

    #[error("command does not support variadic arguments: {0:?}")]
    VariadicArgsNotSupported(CmdOp),

    #[error("no variadic argument list active")]
    NoVariadicArgList,

    #[error("unexpected end of data")]
    EndOfData,

    #[error("end offset of argument list ({end:#x}) is before the start offset ({start:#x})")]
    InvalidEndOffset { start: u64, end: u64 },

    #[error("invalid argument list size: {0:#x}")]
    InvalidArgListSize(u64),

    #[error("read past the end of an argument list ({offset:#x} > {end:#x})")]
    PassedEndOfArgList { offset: u64, end: u64 },

    #[error("message is too large ({len} > {max})")]
    MsgTooLarge { len: u64, max: u64 },

    #[error("{0}")]
    Custom(String),

    #[error(transparent)]
    Io(Box<io::Error>),

    #[error(transparent)]
    Text(Box<text::Error>),

    #[error(transparent)]
    Other(Box<dyn std::error::Error + Send + Sync>),
}

impl Error {
    /// Creates an error which wraps an arbitrary error object.
    pub fn other(error: impl std::error::Error + Send + Sync + 'static) -> Self {
        Self::Other(Box::from(error))
    }

    /// Creates an error which displays an arbitrary string.
    pub fn custom(s: impl Into<String>) -> Self {
        Self::Custom(s.into())
    }
}

from_error_boxed!(Error::Io, io::Error);
from_error_boxed!(Error::Text, text::Error);

/// An enum discriminant, which can be an integer or an atom.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Enum {
    Imm16(i16),
    Imm32(i32),
    Atom(Atom),
}

/// An object which can serialize event data.
pub trait EventSerializer {
    /// Serializes a signed 8-bit integer.
    fn serialize_i8(&mut self, val: i8) -> Result<()>;

    /// Serializes an unsigned 8-bit integer.
    fn serialize_u8(&mut self, val: u8) -> Result<()>;

    /// Serializes a signed 16-bit integer.
    fn serialize_i16(&mut self, val: i16) -> Result<()>;

    /// Serializes an unsigned 16-bit integer.
    fn serialize_u16(&mut self, val: u16) -> Result<()>;

    /// Serializes a signed 32-bit integer.
    fn serialize_i32(&mut self, val: i32) -> Result<()>;

    /// Serializes an unsigned 32-bit integer.
    fn serialize_u32(&mut self, val: u32) -> Result<()>;

    /// Serializes a pointer.
    fn serialize_pointer(&mut self, ptr: Pointer) -> Result<()>;

    /// Serializes an enum discriminant.
    fn serialize_enum(&mut self, val: Enum) -> Result<()>;

    /// Serializes a text string.
    fn serialize_text(&mut self, text: &VecText) -> Result<()>;

    /// Serializes an RGBA color value.
    fn serialize_rgba(&mut self, rgba: u32) -> Result<()>;

    /// Begin serializing an expression with opcode `expr`.
    fn begin_expr(&mut self, expr: ExprOp) -> Result<()>;

    /// Finishes serializing an expression.
    fn end_expr(&mut self) -> Result<()>;

    /// Begins serializing a command with opcode `command`.
    fn begin_command(&mut self, command: CmdOp) -> Result<()>;

    /// Finishes serializing a command.
    fn end_command(&mut self) -> Result<()>;

    /// Begins serializing a variable-length argument list.
    fn begin_variadic_args(&mut self, count: usize) -> Result<()>;

    /// Finishes serializing a variable-length argument list.
    fn end_variadic_args(&mut self) -> Result<()>;

    /// Serializes a single message character.
    fn serialize_msg_char(&mut self, ch: MsgOp) -> Result<()>;
}

/// An object which can deserialize event data.
pub trait EventDeserializer {
    /// Deserializes a signed 8-bit integer and returns it.
    fn deserialize_i8(&mut self) -> Result<i8>;

    /// Deserializes an unsigned 8-bit integer and returns it.
    fn deserialize_u8(&mut self) -> Result<u8>;

    /// Deserializes a signed 16-bit integer and returns it.
    fn deserialize_i16(&mut self) -> Result<i16>;

    /// Deserializes an unsigned 16-bit integer and returns it.
    fn deserialize_u16(&mut self) -> Result<u16>;

    /// Deserializes a signed 32-bit integer and returns it.
    fn deserialize_i32(&mut self) -> Result<i32>;

    /// Deserializes an unsigned 32-bit integer and returns it.
    fn deserialize_u32(&mut self) -> Result<u32>;

    /// Deserializes a pointer and returns it.
    fn deserialize_pointer(&mut self) -> Result<Pointer>;

    /// Deserializes an enum discriminant and returns it.
    fn deserialize_enum(&mut self) -> Result<Enum>;

    /// Deserializes a text string and returns it.
    fn deserialize_text(&mut self) -> Result<VecText>;

    /// Deserializes an RGBA color value and returns it.
    fn deserialize_rgba(&mut self) -> Result<u32>;

    /// Begins deserializing an expression and returns its opcode.
    fn begin_expr(&mut self) -> Result<ExprOp>;

    /// Finishes deserializing an expression.
    fn end_expr(&mut self) -> Result<()>;

    /// Begins deserializing a command and returns its opcode.
    fn begin_command(&mut self) -> Result<CmdOp>;

    /// Finishes deserializing a command.
    fn end_command(&mut self) -> Result<()>;

    /// Begins deserializing a variable-length argument list.
    fn begin_variadic_args(&mut self) -> Result<()>;

    /// Checks whether more variadic arguments are available to be read.
    fn have_variadic_arg(&mut self) -> Result<bool>;

    /// Finishes deserializing a variable-length argument list.
    fn end_variadic_args(&mut self) -> Result<()>;

    /// Deserializes a single message character and returns it.
    fn deserialize_msg_char(&mut self) -> Result<MsgOp>;
}

/// An object which can be serialized to an `EventSerializer`.
pub trait SerializeEvent: Sized {
    /// The error type returned from `serialize()`.
    type Error: From<Error>;

    /// Serialize this object's event data.
    fn serialize(&self, ser: &mut dyn EventSerializer) -> std::result::Result<(), Self::Error>;
}

/// An object which can be deserialized from an `EventDeserializer`.
pub trait DeserializeEvent: Sized {
    /// The error type returned from `deserialize()`.
    type Error: From<Error>;

    /// Deserialize this type and return it.
    fn deserialize(de: &mut dyn EventDeserializer) -> std::result::Result<Self, Self::Error>;
}

/// Implements serialization for a value type.
macro_rules! impl_serialize {
    ($type:ty, $sfunc:ident, $dfunc:ident $(,$deref:tt)?) => {
        impl SerializeEvent for $type {
            type Error = Error;
            fn serialize(&self, ser: &mut dyn EventSerializer) -> Result<()> {
                ser.$sfunc($($deref)? self)
            }
        }
        impl DeserializeEvent for $type {
            type Error = Error;
            fn deserialize(de: &mut dyn EventDeserializer) -> Result<Self> {
                de.$dfunc()
            }
        }
    };
}
impl_serialize!(i8, serialize_i8, deserialize_i8, *);
impl_serialize!(u8, serialize_u8, deserialize_u8, *);
impl_serialize!(i16, serialize_i16, deserialize_i16, *);
impl_serialize!(u16, serialize_u16, deserialize_u16, *);
impl_serialize!(i32, serialize_i32, deserialize_i32, *);
impl_serialize!(u32, serialize_u32, deserialize_u32, *);
impl_serialize!(Pointer, serialize_pointer, deserialize_pointer, *);
impl_serialize!(Enum, serialize_enum, deserialize_enum, *);
impl_serialize!(VecText, serialize_text, deserialize_text);

/// A value used by `SimpleSerializer` and `SimpleDeserializer`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SerializedValue {
    I8(i8),
    U8(u8),
    I16(i16),
    U16(u16),
    I32(i32),
    U32(u32),
    Pointer(Pointer),
    Enum(Enum),
    Text(VecText),
    BeginExpr(ExprOp),
    EndExpr,
    BeginCommand(CmdOp),
    EndCommand,
    BeginVariadic,
    EndVariadic,
    MsgChar(MsgOp),
}

/// A simple serializer implementation that appends to a list when each serialization method is
/// called. This makes it easy to flatten an expression tree, inspect/edit it, and then build a new
/// tree from it using `SimpleDeserializer`.
#[derive(Debug, Clone)]
pub struct SimpleSerializer {
    values: Vec<SerializedValue>,
}

impl SimpleSerializer {
    /// Creates a new serializer.
    pub fn new() -> Self {
        Self { values: vec![] }
    }

    /// Consumes the serializer and returns the list of values it serialized.
    pub fn into_values(self) -> Vec<SerializedValue> {
        self.values
    }
}

impl Default for SimpleSerializer {
    fn default() -> Self {
        Self::new()
    }
}

impl EventSerializer for SimpleSerializer {
    fn serialize_i8(&mut self, val: i8) -> Result<()> {
        self.values.push(SerializedValue::I8(val));
        Ok(())
    }

    fn serialize_u8(&mut self, val: u8) -> Result<()> {
        self.values.push(SerializedValue::U8(val));
        Ok(())
    }

    fn serialize_i16(&mut self, val: i16) -> Result<()> {
        self.values.push(SerializedValue::I16(val));
        Ok(())
    }

    fn serialize_u16(&mut self, val: u16) -> Result<()> {
        self.values.push(SerializedValue::U16(val));
        Ok(())
    }

    fn serialize_i32(&mut self, val: i32) -> Result<()> {
        self.values.push(SerializedValue::I32(val));
        Ok(())
    }

    fn serialize_u32(&mut self, val: u32) -> Result<()> {
        self.values.push(SerializedValue::U32(val));
        Ok(())
    }

    fn serialize_pointer(&mut self, ptr: Pointer) -> Result<()> {
        self.values.push(SerializedValue::Pointer(ptr));
        Ok(())
    }

    fn serialize_enum(&mut self, val: Enum) -> Result<()> {
        self.values.push(SerializedValue::Enum(val));
        Ok(())
    }

    fn serialize_text(&mut self, text: &VecText) -> Result<()> {
        self.values.push(SerializedValue::Text(text.clone()));
        Ok(())
    }

    fn serialize_rgba(&mut self, rgba: u32) -> Result<()> {
        self.serialize_u32(rgba)
    }

    fn begin_expr(&mut self, expr: ExprOp) -> Result<()> {
        self.values.push(SerializedValue::BeginExpr(expr));
        Ok(())
    }

    fn end_expr(&mut self) -> Result<()> {
        self.values.push(SerializedValue::EndExpr);
        Ok(())
    }

    fn begin_command(&mut self, command: CmdOp) -> Result<()> {
        self.values.push(SerializedValue::BeginCommand(command));
        Ok(())
    }

    fn end_command(&mut self) -> Result<()> {
        self.values.push(SerializedValue::EndCommand);
        Ok(())
    }

    fn begin_variadic_args(&mut self, _count: usize) -> Result<()> {
        self.values.push(SerializedValue::BeginVariadic);
        Ok(())
    }

    fn end_variadic_args(&mut self) -> Result<()> {
        self.values.push(SerializedValue::EndVariadic);
        Ok(())
    }

    fn serialize_msg_char(&mut self, ch: MsgOp) -> Result<()> {
        self.values.push(SerializedValue::MsgChar(ch));
        Ok(())
    }
}

/// A simple deserializer implementation that reads from an iterator when each deserialization
/// method is called. This does not perform any automatic conversion - each method expects the next
/// value to be exactly the required type or else it fails.
pub struct SimpleDeserializer<I: IntoIterator<Item = SerializedValue>> {
    iter: I::IntoIter,
    next: Option<SerializedValue>,
}

impl<I: IntoIterator<Item = SerializedValue>> SimpleDeserializer<I> {
    /// Creates a new deserializer that reads from `iterable`.
    pub fn new(iterable: I) -> Self {
        let mut iter = iterable.into_iter();
        let next = iter.next();
        Self { iter, next }
    }

    /// Matches the value at the current cursor position by passing it to `matcher`, and if
    /// successful, advances to the next one and returns it.
    fn read<T, F>(&mut self, matcher: F) -> Option<T>
    where
        F: FnOnce(SerializedValue) -> std::result::Result<T, SerializedValue>,
    {
        // The iterator may not be fused, so take care to never call next() once it returns None.
        match matcher(self.next.take()?) {
            Ok(val) => {
                self.next = self.iter.next();
                Some(val)
            }
            Err(val) => {
                self.next = Some(val);
                None
            }
        }
    }
}

impl<I: IntoIterator<Item = SerializedValue>> EventDeserializer for SimpleDeserializer<I> {
    fn deserialize_i8(&mut self) -> Result<i8> {
        self.read(|v| match v {
            SerializedValue::I8(i) => Ok(i),
            other => Err(other),
        })
        .ok_or(Error::ExpectedInteger)
    }

    fn deserialize_u8(&mut self) -> Result<u8> {
        self.read(|v| match v {
            SerializedValue::U8(i) => Ok(i),
            other => Err(other),
        })
        .ok_or(Error::ExpectedInteger)
    }

    fn deserialize_i16(&mut self) -> Result<i16> {
        self.read(|v| match v {
            SerializedValue::I16(i) => Ok(i),
            other => Err(other),
        })
        .ok_or(Error::ExpectedInteger)
    }

    fn deserialize_u16(&mut self) -> Result<u16> {
        self.read(|v| match v {
            SerializedValue::U16(i) => Ok(i),
            other => Err(other),
        })
        .ok_or(Error::ExpectedInteger)
    }

    fn deserialize_i32(&mut self) -> Result<i32> {
        self.read(|v| match v {
            SerializedValue::I32(i) => Ok(i),
            other => Err(other),
        })
        .ok_or(Error::ExpectedInteger)
    }

    fn deserialize_u32(&mut self) -> Result<u32> {
        self.read(|v| match v {
            SerializedValue::U32(i) => Ok(i),
            other => Err(other),
        })
        .ok_or(Error::ExpectedInteger)
    }

    fn deserialize_pointer(&mut self) -> Result<Pointer> {
        self.read(|v| match v {
            SerializedValue::Pointer(p) => Ok(p),
            other => Err(other),
        })
        .ok_or(Error::ExpectedPointer)
    }

    fn deserialize_enum(&mut self) -> Result<Enum> {
        self.read(|v| match v {
            SerializedValue::Enum(e) => Ok(e),
            other => Err(other),
        })
        .ok_or(Error::ExpectedEnum)
    }

    fn deserialize_text(&mut self) -> Result<VecText> {
        self.read(|v| match v {
            SerializedValue::Text(t) => Ok(t),
            other => Err(other),
        })
        .ok_or(Error::ExpectedText)
    }

    fn deserialize_rgba(&mut self) -> Result<u32> {
        self.deserialize_u32()
    }

    fn begin_expr(&mut self) -> Result<ExprOp> {
        self.read(|v| match v {
            SerializedValue::BeginExpr(op) => Ok(op),
            other => Err(other),
        })
        .ok_or(Error::ExpectedExpr)
    }

    fn end_expr(&mut self) -> Result<()> {
        self.read(|v| match v {
            SerializedValue::EndExpr => Ok(()),
            other => Err(other),
        })
        .ok_or(Error::ExpectedExpr)
    }

    fn begin_command(&mut self) -> Result<CmdOp> {
        self.read(|v| match v {
            SerializedValue::BeginCommand(op) => Ok(op),
            other => Err(other),
        })
        .ok_or(Error::ExpectedCommand)
    }

    fn end_command(&mut self) -> Result<()> {
        self.read(|v| match v {
            SerializedValue::EndCommand => Ok(()),
            other => Err(other),
        })
        .ok_or(Error::ExpectedCommand)
    }

    fn begin_variadic_args(&mut self) -> Result<()> {
        self.read(|v| match v {
            SerializedValue::BeginVariadic => Ok(()),
            other => Err(other),
        })
        .ok_or(Error::NoVariadicArgList)
    }

    fn have_variadic_arg(&mut self) -> Result<bool> {
        Ok(self.next.is_some() && !matches!(self.next, Some(SerializedValue::EndVariadic)))
    }

    fn end_variadic_args(&mut self) -> Result<()> {
        self.read(|v| match v {
            SerializedValue::EndVariadic => Ok(()),
            other => Err(other),
        })
        .ok_or(Error::NoVariadicArgList)
    }

    fn deserialize_msg_char(&mut self) -> Result<MsgOp> {
        self.read(|v| match v {
            SerializedValue::MsgChar(ch) => Ok(ch),
            other => Err(other),
        })
        .ok_or(Error::ExpectedMessage)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::LazyLock;

    static VALUES: LazyLock<Vec<SerializedValue>> = LazyLock::new(|| {
        vec![
            SerializedValue::I8(1),
            SerializedValue::U8(2),
            SerializedValue::I16(3),
            SerializedValue::U16(4),
            SerializedValue::I32(5),
            SerializedValue::U32(6),
            SerializedValue::Pointer(Pointer::Offset(7)),
            SerializedValue::Enum(Enum::Atom(Atom::Color)),
            SerializedValue::Text(VecText::encode("Hello!").unwrap()),
            SerializedValue::U32(8),
            SerializedValue::BeginExpr(ExprOp::Result1),
            SerializedValue::EndExpr,
            SerializedValue::BeginCommand(CmdOp::Return),
            SerializedValue::EndCommand,
            SerializedValue::BeginVariadic,
            SerializedValue::I8(9),
            SerializedValue::EndVariadic,
            SerializedValue::MsgChar(MsgOp::Char(b'A')),
        ]
    });

    #[test]
    fn test_simple_serializer() {
        let mut ser = SimpleSerializer::new();
        ser.serialize_i8(1).unwrap();
        ser.serialize_u8(2).unwrap();
        ser.serialize_i16(3).unwrap();
        ser.serialize_u16(4).unwrap();
        ser.serialize_i32(5).unwrap();
        ser.serialize_u32(6).unwrap();
        ser.serialize_pointer(Pointer::Offset(7)).unwrap();

        ser.serialize_enum(Enum::Atom(Atom::Color)).unwrap();
        ser.serialize_text(&VecText::encode("Hello!").unwrap()).unwrap();
        ser.serialize_rgba(8).unwrap();

        ser.begin_expr(ExprOp::Result1).unwrap();
        ser.end_expr().unwrap();

        ser.begin_command(CmdOp::Return).unwrap();
        ser.end_command().unwrap();

        ser.begin_variadic_args(0).unwrap();
        ser.serialize_i8(9).unwrap();
        ser.end_variadic_args().unwrap();

        ser.serialize_msg_char(MsgOp::Char(b'A')).unwrap();

        let values = ser.into_values();
        assert_eq!(values, *VALUES);
    }

    #[test]
    fn test_simple_deserializer() {
        let mut de = SimpleDeserializer::new(VALUES.clone());
        assert_eq!(de.deserialize_i8().unwrap(), 1);
        assert_eq!(de.deserialize_u8().unwrap(), 2);
        assert_eq!(de.deserialize_i16().unwrap(), 3);
        assert_eq!(de.deserialize_u16().unwrap(), 4);
        assert_eq!(de.deserialize_i32().unwrap(), 5);
        assert_eq!(de.deserialize_u32().unwrap(), 6);
        assert_eq!(de.deserialize_pointer().unwrap(), Pointer::Offset(7));

        // Make sure errors don't desync the stream.
        assert!(de.deserialize_i8().is_err());

        assert_eq!(de.deserialize_enum().unwrap(), Enum::Atom(Atom::Color));
        assert_eq!(de.deserialize_text().unwrap(), VecText::encode("Hello!").unwrap());
        assert_eq!(de.deserialize_rgba().unwrap(), 8);

        assert_eq!(de.begin_expr().unwrap(), ExprOp::Result1);
        assert!(de.end_expr().is_ok());

        assert_eq!(de.begin_command().unwrap(), CmdOp::Return);
        assert!(de.end_command().is_ok());

        assert!(de.begin_variadic_args().is_ok());
        assert!(de.have_variadic_arg().unwrap());
        assert_eq!(de.deserialize_i8().unwrap(), 9);
        assert!(!de.have_variadic_arg().unwrap());
        assert!(de.end_variadic_args().is_ok());

        assert_eq!(de.deserialize_msg_char().unwrap(), MsgOp::Char(b'A'));

        // Make sure we properly handle being at the end.
        assert!(!de.have_variadic_arg().unwrap());
        assert!(de.deserialize_i8().is_err());
    }
}
