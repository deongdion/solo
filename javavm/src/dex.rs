//! A reader for the Dalvik Executable (`.dex`) format (F10): enough to load a dex from memory,
//! enumerate its classes and methods, and hand each method's bytecode and constant pool to the
//! interpreter (`crate::dalvik`). unidbg has no dex loader or bytecode execution, so this is the
//! one feature built from nothing rather than improved; it is the piece a signing plugin needs,
//! where the orchestration that decides which commands reach `doCommandNative` lives in a dex
//! decrypted only in memory at run time.
//!
//! The whole file is parsed up front into owned tables (plugin dexes are small). Only the subset
//! the interpreter uses is kept: the string, type, proto, field and method pools, and per class
//! its direct and virtual methods with their code items. Debug info, annotations and encoded
//! values are skipped.

use crate::mutf8;

#[derive(Debug, thiserror::Error)]
pub enum DexError {
    #[error("dex is truncated: need {need} bytes at offset {at:#x}")]
    Truncated { at: usize, need: usize },
    #[error("not a dex file (bad magic)")]
    BadMagic,
    #[error("{what} index {index} out of range ({len} entries)")]
    Index { what: &'static str, index: u32, len: usize },
    #[error("unsupported dex feature: {0}")]
    Unsupported(&'static str),
}

type Result<T> = std::result::Result<T, DexError>;

/// A method prototype: its return type and parameter types, as type-pool indices.
#[derive(Debug, Clone)]
pub struct Proto {
    pub return_type: u32,
    pub params: Vec<u32>,
}

/// A `field_id`: the defining class, the field type and the name, as pool indices.
#[derive(Debug, Clone, Copy)]
pub struct FieldId {
    pub class: u32,
    pub ty: u32,
    pub name: u32,
}

/// A `method_id`: the defining class (a type index), the prototype and the name.
#[derive(Debug, Clone, Copy)]
pub struct MethodId {
    pub class: u32,
    pub proto: u32,
    pub name: u32,
}

/// A method's bytecode and register frame, from its `code_item`.
#[derive(Debug, Clone)]
pub struct Code {
    pub registers: u16,
    pub ins: u16,
    pub outs: u16,
    /// The instruction stream, as 16-bit code units.
    pub insns: Vec<u16>,
    /// Try regions and their catch handlers, for exception unwinding.
    pub tries: Vec<TryItem>,
}

/// A `try` region `[start, end)` in instruction-unit addresses, with the catch handlers that cover
/// it. A thrown exception caught here jumps to the first matching catch, or to `catch_all`.
#[derive(Debug, Clone)]
pub struct TryItem {
    pub start: u32,
    pub end: u32,
    pub catches: Vec<Catch>,
    pub catch_all: Option<u32>,
}

/// One typed catch: an exception of `type_idx` (a type-pool index) jumps to `addr`.
#[derive(Debug, Clone)]
pub struct Catch {
    pub type_idx: u32,
    pub addr: u32,
}

/// One method defined in a class: its `method_id` index, access flags and (unless abstract or
/// native) its code.
#[derive(Debug, Clone)]
pub struct Method {
    pub id: u32,
    pub access: u32,
    pub code: Option<Code>,
}

/// A defined class: its own type, superclass, access flags and the methods it defines.
#[derive(Debug, Clone)]
pub struct ClassDef {
    pub class_type: u32,
    pub access: u32,
    pub superclass: u32,
    pub direct_methods: Vec<Method>,
    pub virtual_methods: Vec<Method>,
}

/// A parsed dex file.
#[derive(Debug, Clone)]
pub struct Dex {
    strings: Vec<String>,
    type_ids: Vec<u32>,
    protos: Vec<Proto>,
    fields: Vec<FieldId>,
    methods: Vec<MethodId>,
    classes: Vec<ClassDef>,
}

/// `ACC_NATIVE`, set on a method implemented in native code (no dex code item).
pub const ACC_NATIVE: u32 = 0x0100;
/// `ACC_STATIC`, set on a static method or field.
pub const ACC_STATIC: u32 = 0x0008;

impl Dex {
    pub fn strings(&self) -> &[String] {
        &self.strings
    }
    pub fn classes(&self) -> &[ClassDef] {
        &self.classes
    }

    /// A string-pool entry.
    pub fn string(&self, index: u32) -> Result<&str> {
        self.strings.get(index as usize).map(String::as_str).ok_or(DexError::Index { what: "string", index, len: self.strings.len() })
    }

    /// A type descriptor, e.g. `Lfoo/Bar;`, `[I`, `I`.
    pub fn type_name(&self, index: u32) -> Result<&str> {
        let s = *self.type_ids.get(index as usize).ok_or(DexError::Index { what: "type", index, len: self.type_ids.len() })?;
        self.string(s)
    }

    pub fn proto(&self, index: u32) -> Result<&Proto> {
        self.protos.get(index as usize).ok_or(DexError::Index { what: "proto", index, len: self.protos.len() })
    }

    pub fn field(&self, index: u32) -> Result<FieldId> {
        self.fields.get(index as usize).copied().ok_or(DexError::Index { what: "field", index, len: self.fields.len() })
    }

    pub fn method(&self, index: u32) -> Result<MethodId> {
        self.methods.get(index as usize).copied().ok_or(DexError::Index { what: "method", index, len: self.methods.len() })
    }

    /// The defining class descriptor, name and prototype of a `method_id`.
    pub fn method_ref(&self, index: u32) -> Result<(&str, &str, &Proto)> {
        let m = self.method(index)?;
        Ok((self.type_name(m.class)?, self.string(m.name)?, self.proto(m.proto)?))
    }

    /// The defining class descriptor, name and type descriptor of a `field_id`.
    pub fn field_ref(&self, index: u32) -> Result<(&str, &str, &str)> {
        let f = self.field(index)?;
        Ok((self.type_name(f.class)?, self.string(f.name)?, self.type_name(f.ty)?))
    }

    /// Parses a dex from its bytes (a dex a plugin decrypted into memory, or one read from disk).
    pub fn parse(bytes: &[u8]) -> Result<Dex> {
        if bytes.len() < 0x70 || &bytes[..4] != b"dex\n" {
            return Err(DexError::BadMagic);
        }
        let mut r = Reader::new(bytes);
        // Header: skip to the pool sizes/offsets at offset 0x38 (magic, checksum, signature,
        // file_size, header_size, endian_tag, link_size/off, map_off are before it).
        let header_at = |off: usize| -> Result<u32> { Reader::at(bytes, off).u32() };
        let string_ids_size = header_at(0x38)?;
        let string_ids_off = header_at(0x3c)?;
        let type_ids_size = header_at(0x40)?;
        let type_ids_off = header_at(0x44)?;
        let proto_ids_size = header_at(0x48)?;
        let proto_ids_off = header_at(0x4c)?;
        let field_ids_size = header_at(0x50)?;
        let field_ids_off = header_at(0x54)?;
        let method_ids_size = header_at(0x58)?;
        let method_ids_off = header_at(0x5c)?;
        let class_defs_size = header_at(0x60)?;
        let class_defs_off = header_at(0x64)?;

        // Strings: each string_id is an offset to a uleb128 length (in UTF-16 code units) then
        // MUTF-8 bytes to a NUL. We decode the MUTF-8 and ignore the unit count.
        let mut strings = Vec::with_capacity(string_ids_size as usize);
        r.seek(string_ids_off as usize);
        let string_offs: Vec<u32> = (0..string_ids_size).map(|_| r.u32()).collect::<Result<_>>()?;
        for off in string_offs {
            let mut s = Reader::at(bytes, off as usize);
            let _units = s.uleb128()?;
            let start = s.pos;
            let end = bytes[start..].iter().position(|&b| b == 0).map(|n| start + n).unwrap_or(bytes.len());
            strings.push(String::from_utf16_lossy(&mutf8::decode(&bytes[start..end])));
        }

        // type_ids: u32 descriptor_idx into strings.
        r.seek(type_ids_off as usize);
        let type_ids: Vec<u32> = (0..type_ids_size).map(|_| r.u32()).collect::<Result<_>>()?;

        // proto_ids: shorty_idx(u32), return_type_idx(u32), parameters_off(u32) -> type_list.
        let mut protos = Vec::with_capacity(proto_ids_size as usize);
        r.seek(proto_ids_off as usize);
        let raw_protos: Vec<(u32, u32, u32)> = (0..proto_ids_size).map(|_| Ok((r.u32()?, r.u32()?, r.u32()?))).collect::<Result<_>>()?;
        for (_shorty, return_type, params_off) in raw_protos {
            let params = if params_off == 0 { Vec::new() } else { read_type_list(bytes, params_off as usize)? };
            protos.push(Proto { return_type, params });
        }

        // field_ids: class_idx(u16), type_idx(u16), name_idx(u32).
        r.seek(field_ids_off as usize);
        let fields: Vec<FieldId> =
            (0..field_ids_size).map(|_| Ok(FieldId { class: r.u16()? as u32, ty: r.u16()? as u32, name: r.u32()? })).collect::<Result<_>>()?;

        // method_ids: class_idx(u16), proto_idx(u16), name_idx(u32).
        r.seek(method_ids_off as usize);
        let methods: Vec<MethodId> =
            (0..method_ids_size).map(|_| Ok(MethodId { class: r.u16()? as u32, proto: r.u16()? as u32, name: r.u32()? })).collect::<Result<_>>()?;

        // class_defs: class_idx(u32), access(u32), superclass_idx(u32), interfaces_off(u32),
        // source_file_idx(u32), annotations_off(u32), class_data_off(u32), static_values_off(u32).
        r.seek(class_defs_off as usize);
        let raw_classes: Vec<[u32; 8]> =
            (0..class_defs_size).map(|_| { let mut a = [0u32; 8]; for x in &mut a { *x = r.u32()?; } Ok(a) }).collect::<Result<_>>()?;
        let mut classes = Vec::with_capacity(class_defs_size as usize);
        for c in raw_classes {
            let (class_type, access, superclass, class_data_off) = (c[0], c[1], c[2], c[6]);
            let (direct_methods, virtual_methods) = if class_data_off == 0 {
                (Vec::new(), Vec::new())
            } else {
                read_class_data(bytes, class_data_off as usize)?
            };
            classes.push(ClassDef { class_type, access, superclass, direct_methods, virtual_methods });
        }

        Ok(Dex { strings, type_ids, protos, fields, methods, classes })
    }
}

/// A `type_list`: u32 size, then that many u16 type indices (padded to 4 bytes, which we ignore).
fn read_type_list(bytes: &[u8], off: usize) -> Result<Vec<u32>> {
    let mut r = Reader::at(bytes, off);
    let size = r.u32()?;
    (0..size).map(|_| Ok(r.u16()? as u32)).collect()
}

/// A `class_data_item`: four uleb128 counts, then the static and instance fields (which we skip)
/// and the direct and virtual methods. Returns (direct, virtual) methods with their code.
fn read_class_data(bytes: &[u8], off: usize) -> Result<(Vec<Method>, Vec<Method>)> {
    let mut r = Reader::at(bytes, off);
    let static_fields = r.uleb128()?;
    let instance_fields = r.uleb128()?;
    let direct_methods = r.uleb128()?;
    let virtual_methods = r.uleb128()?;
    // encoded_field[]: field_idx_diff(uleb), access_flags(uleb). Skipped.
    for _ in 0..(static_fields + instance_fields) {
        r.uleb128()?;
        r.uleb128()?;
    }
    let read_methods = |r: &mut Reader, n: u32| -> Result<Vec<Method>> {
        let mut out = Vec::with_capacity(n as usize);
        let mut id = 0u32;
        for _ in 0..n {
            id += r.uleb128()?; // method_idx_diff, cumulative within the list
            let access = r.uleb128()?;
            let code_off = r.uleb128()?;
            let code = if code_off == 0 { None } else { Some(read_code(bytes, code_off as usize)?) };
            out.push(Method { id, access, code });
        }
        Ok(out)
    };
    let direct = read_methods(&mut r, direct_methods)?;
    let virt = read_methods(&mut r, virtual_methods)?;
    Ok((direct, virt))
}

/// A `code_item`: registers(u16), ins(u16), outs(u16), tries(u16), debug_off(u32), insns_size(u32),
/// then that many u16 instruction units. When there are try items, a u16 pad (only if insns_size is
/// odd) is followed by the try_item array and the encoded_catch_handler_list; debug info is skipped.
fn read_code(bytes: &[u8], off: usize) -> Result<Code> {
    let mut r = Reader::at(bytes, off);
    let registers = r.u16()?;
    let ins = r.u16()?;
    let outs = r.u16()?;
    let tries_size = r.u16()?;
    let _debug_off = r.u32()?;
    let insns_size = r.u32()?;
    let insns: Vec<u16> = (0..insns_size).map(|_| r.u16()).collect::<Result<_>>()?;
    let tries = if tries_size == 0 { Vec::new() } else { read_tries(&mut r, tries_size, insns_size)? };
    Ok(Code { registers, ins, outs, insns, tries })
}

/// Reads the `try_item` array and the `encoded_catch_handler_list` that follows it, resolving each
/// try item's `handler_off` (a byte offset into that list) into the catches it names.
fn read_tries(r: &mut Reader, tries_size: u16, insns_size: u32) -> Result<Vec<TryItem>> {
    if insns_size & 1 == 1 {
        r.u16()?; // padding to 4-byte alignment of the try_item array
    }
    // try_item: start_addr(u32), insn_count(u16), handler_off(u16).
    let raw: Vec<(u32, u16, u16)> = (0..tries_size).map(|_| Ok((r.u32()?, r.u16()?, r.u16()?))).collect::<Result<_>>()?;
    // The handler list begins here; a try item's handler_off is a byte offset from this point.
    let handlers_base = r.pos;
    let handler_count = r.uleb128()?;
    let mut handlers: std::collections::HashMap<u16, (Vec<Catch>, Option<u32>)> = std::collections::HashMap::new();
    for _ in 0..handler_count {
        let rel = (r.pos - handlers_base) as u16;
        let size = r.sleb128()?;
        let mut catches = Vec::new();
        for _ in 0..size.unsigned_abs() {
            let type_idx = r.uleb128()?;
            let addr = r.uleb128()?;
            catches.push(Catch { type_idx, addr });
        }
        let catch_all = if size <= 0 { Some(r.uleb128()?) } else { None };
        handlers.insert(rel, (catches, catch_all));
    }
    Ok(raw
        .into_iter()
        .map(|(start, count, handler_off)| {
            let (catches, catch_all) = handlers.get(&handler_off).cloned().unwrap_or_default();
            TryItem { start, end: start + count as u32, catches, catch_all }
        })
        .collect())
}

/// A little-endian byte cursor with checked reads and uleb128.
struct Reader<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> Reader<'a> {
    fn new(bytes: &'a [u8]) -> Reader<'a> {
        Reader { bytes, pos: 0 }
    }
    fn at(bytes: &'a [u8], pos: usize) -> Reader<'a> {
        Reader { bytes, pos }
    }
    fn seek(&mut self, pos: usize) {
        self.pos = pos;
    }
    fn take(&mut self, n: usize) -> Result<&'a [u8]> {
        let end = self.pos.checked_add(n).ok_or(DexError::Truncated { at: self.pos, need: n })?;
        let slice = self.bytes.get(self.pos..end).ok_or(DexError::Truncated { at: self.pos, need: n })?;
        self.pos = end;
        Ok(slice)
    }
    fn u16(&mut self) -> Result<u16> {
        let b = self.take(2)?;
        Ok(u16::from_le_bytes([b[0], b[1]]))
    }
    fn u32(&mut self) -> Result<u32> {
        let b = self.take(4)?;
        Ok(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }
    fn uleb128(&mut self) -> Result<u32> {
        let mut result = 0u32;
        let mut shift = 0;
        loop {
            let byte = *self.take(1)?.first().unwrap();
            result |= ((byte & 0x7f) as u32) << shift;
            if byte & 0x80 == 0 {
                return Ok(result);
            }
            shift += 7;
            if shift >= 32 {
                return Err(DexError::Unsupported("overlong uleb128"));
            }
        }
    }
    fn sleb128(&mut self) -> Result<i32> {
        let mut result = 0i32;
        let mut shift = 0;
        loop {
            let byte = *self.take(1)?.first().unwrap();
            result |= ((byte & 0x7f) as i32) << shift;
            shift += 7;
            if byte & 0x80 == 0 {
                if shift < 32 && byte & 0x40 != 0 {
                    result |= -1i32 << shift; // sign-extend
                }
                return Ok(result);
            }
            if shift >= 32 {
                return Err(DexError::Unsupported("overlong sleb128"));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // A hand-built uleb128 round trip is enough here; the format as a whole is exercised against a
    // real d8-produced dex in javavm/tests (dex_parse) and end to end in runtime (F10).
    #[test]
    fn reads_uleb128() {
        let mut r = Reader::at(&[0x00], 0);
        assert_eq!(r.uleb128().unwrap(), 0);
        let mut r = Reader::at(&[0x7f], 0);
        assert_eq!(r.uleb128().unwrap(), 127);
        let mut r = Reader::at(&[0x80, 0x01], 0);
        assert_eq!(r.uleb128().unwrap(), 128);
        let mut r = Reader::at(&[0xe5, 0x8e, 0x26], 0);
        assert_eq!(r.uleb128().unwrap(), 624485);
    }

    #[test]
    fn rejects_non_dex() {
        assert!(matches!(Dex::parse(b"not a dex file at all...."), Err(DexError::BadMagic)));
    }
}
