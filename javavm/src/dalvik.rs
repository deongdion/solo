//! A Dalvik bytecode interpreter (F10): runs a dex method's code item, calling other dex methods
//! recursively and routing everything with a side effect — native calls and all heap access — out
//! through a `Runtime`. In the emulator that runtime resolves the native in the loaded library and
//! calls it through the JNI layer, and backs arrays and strings with the VM heap, so a plugin dex
//! drives `doCommandNative` with no hand-written orchestration.
//!
//! Register values are a 32-bit int or an object reference (`Slot`). Supported opcodes: const
//! (4/16/32/high16), move(/from16)/move-result(-object), the int arithmetic families (binop 23x,
//! /2addr, /lit8, /lit16 incl. rsub), the int-to-byte/char/short conversions, if-test/if-testz/
//! goto, invoke-static/direct, array-length, new-array and aget-byte/aput-byte for `byte[]`,
//! const-string, return(-object/-void). Wide (64-bit) values, cmp-long and the long arithmetic
//! families, new-instance/invoke-virtual/iget/iput for objects, sget/sput with an automatic
//! `<clinit>`, and throw/move-exception with the code item's try/catch table are handled too.
//! Object arrays and the float/double opcodes are not yet; an unsupported opcode stops with an
//! error naming it.

use std::collections::{HashMap, HashSet};

use crate::dex::{Dex, DexError, Proto, ACC_NATIVE};
use crate::ObjectId;

#[derive(Debug, thiserror::Error)]
pub enum DalvikError {
    #[error(transparent)]
    Dex(#[from] DexError),
    #[error("unsupported opcode {op:#04x} at insn {at}")]
    UnsupportedOpcode { op: u8, at: usize },
    #[error("program counter {at} out of range ({len} units)")]
    BadPc { at: usize, len: usize },
    #[error("register v{0} out of range")]
    BadRegister(u32),
    #[error("register v{reg} holds {held}, expected {want}")]
    Type { reg: u32, want: &'static str, held: &'static str },
    #[error("move-result with no pending result")]
    NoResult,
    #[error("division by zero at insn {0}")]
    DivByZero(usize),
    #[error("uncaught Java exception (object {0:?})")]
    Thrown(ObjectId),
    #[error("{0}")]
    Runtime(String),
}

type Result<T> = std::result::Result<T, DalvikError>;

/// The outcome of a call out to the runtime that can throw: a hard failure, or a Java exception the
/// interpreter may catch with a `try`/`catch` in the calling method.
#[derive(Debug)]
pub enum CallError {
    Throw(ObjectId),
    Fatal(String),
}

impl From<CallError> for DalvikError {
    fn from(e: CallError) -> DalvikError {
        match e {
            CallError::Throw(id) => DalvikError::Thrown(id),
            CallError::Fatal(s) => DalvikError::Runtime(s),
        }
    }
}

/// A Dalvik register value: a 32-bit primitive, a 64-bit (wide) primitive held in a register pair,
/// or an object reference (possibly null).
#[derive(Debug, Clone, Copy)]
pub enum Slot {
    Int(i32),
    Wide(i64),
    Obj(Option<ObjectId>),
}

impl Slot {
    fn kind(self) -> &'static str {
        match self {
            Slot::Int(_) => "int",
            Slot::Wide(_) => "wide",
            Slot::Obj(_) => "object",
        }
    }
    fn int(self, reg: u32) -> Result<i32> {
        match self {
            Slot::Int(i) => Ok(i),
            other => Err(DalvikError::Type { reg, want: "int", held: other.kind() }),
        }
    }
    fn wide(self, reg: u32) -> Result<i64> {
        match self {
            Slot::Wide(w) => Ok(w),
            other => Err(DalvikError::Type { reg, want: "wide", held: other.kind() }),
        }
    }
    fn obj(self, reg: u32) -> Result<Option<ObjectId>> {
        match self {
            Slot::Obj(o) => Ok(o),
            Slot::Int(0) => Ok(None), // a zero register is a null reference
            other => Err(DalvikError::Type { reg, want: "object", held: other.kind() }),
        }
    }
}

/// Everything the interpreter cannot do on its own: call a method it does not define (native or
/// framework) and create or access heap objects. The emulator implements this over its VM and JNI
/// layer; a test can implement it over a bare `Vm`.
pub trait Runtime {
    /// Call a static method the dex does not define with code, by its class descriptor, name and
    /// JVM method descriptor (e.g. `([B)[B`). Returns the result (None for void).
    fn invoke(&mut self, class: &str, name: &str, descriptor: &str, args: &[Slot]) -> std::result::Result<Option<Slot>, CallError>;
    /// Call an instance method the dex does not define with code (a superclass or framework
    /// method, such as `Object.<init>`) on `this`. `args` excludes the receiver.
    fn invoke_instance(&mut self, this: ObjectId, class: &str, name: &str, descriptor: &str, args: &[Slot]) -> std::result::Result<Option<Slot>, CallError>;
    /// Whether `obj` is an instance of the class named by a type descriptor (e.g.
    /// `Ljava/lang/IllegalStateException;`), for matching a `catch`.
    fn instance_of(&mut self, obj: ObjectId, class_descriptor: &str) -> bool;
    fn new_instance(&mut self, class: &str) -> std::result::Result<ObjectId, String>;
    fn new_byte_array(&mut self, len: i32) -> std::result::Result<ObjectId, String>;
    fn array_length(&mut self, array: ObjectId) -> std::result::Result<i32, String>;
    /// `byte[]` element, sign-extended to i32 (as `aget-byte`).
    fn aget_byte(&mut self, array: ObjectId, index: i32) -> std::result::Result<i32, String>;
    fn aput_byte(&mut self, array: ObjectId, index: i32, value: i32) -> std::result::Result<(), String>;
    fn new_string(&mut self, text: &str) -> std::result::Result<ObjectId, String>;
    /// An `int` instance field by name.
    fn iget_int(&mut self, obj: ObjectId, field: &str) -> std::result::Result<i32, String>;
    fn iput_int(&mut self, obj: ObjectId, field: &str, value: i32) -> std::result::Result<(), String>;
}

/// Runs dex methods from one dex against a runtime for everything the dex does not define itself.
pub struct Interpreter<'a> {
    dex: &'a Dex,
    rt: &'a mut dyn Runtime,
    budget: u64,
    /// Static fields of dex-defined classes, keyed `"class#field"`; persists across the calls of
    /// one run. The VM has no storage for a dex class's statics, so the interpreter holds them.
    statics: HashMap<String, Slot>,
    /// Classes whose `<clinit>` has run (or is running), so each initializes at most once.
    initialized: HashSet<String>,
}

impl<'a> Interpreter<'a> {
    pub fn new(dex: &'a Dex, rt: &'a mut dyn Runtime) -> Interpreter<'a> {
        Interpreter { dex, rt, budget: 100_000_000, statics: HashMap::new(), initialized: HashSet::new() }
    }

    /// Runs a class's `<clinit>` the first time the class is used, so its static fields are set
    /// before any `sget`. Marks the class first, so a `<clinit>` that uses its own class does not
    /// recurse. A class the dex does not define (a framework class) needs no dex initializer.
    fn ensure_init(&mut self, class: &str) -> Result<()> {
        if self.initialized.contains(class) {
            return Ok(());
        }
        self.initialized.insert(class.to_string());
        let clinit = self
            .dex
            .classes()
            .iter()
            .filter(|c| self.dex.type_name(c.class_type).map(|t| t == class).unwrap_or(false))
            .flat_map(|c| c.direct_methods.iter())
            .find(|m| self.dex.method_ref(m.id).map(|(_, n, _)| n == "<clinit>").unwrap_or(false))
            .and_then(|m| m.code.clone());
        if let Some(code) = clinit {
            self.run(&code, &[])?;
        }
        Ok(())
    }

    fn static_default(type_name: &str) -> Slot {
        match type_name.chars().next() {
            Some('L') | Some('[') => Slot::Obj(None),
            Some('J') => Slot::Wide(0),
            _ => Slot::Int(0),
        }
    }

    /// Calls a static method defined in the dex by class descriptor and name. Must have code.
    pub fn call_static(&mut self, class: &str, name: &str, args: &[Slot]) -> Result<Option<Slot>> {
        let method = self
            .dex
            .classes()
            .iter()
            .filter(|c| self.dex.type_name(c.class_type).map(|t| t == class).unwrap_or(false))
            .flat_map(|c| c.direct_methods.iter().chain(&c.virtual_methods))
            .find(|m| self.dex.method_ref(m.id).map(|(_, n, _)| n == name).unwrap_or(false))
            .ok_or_else(|| DalvikError::Runtime(format!("no dex method {class}.{name}")))?;
        let code = method.code.clone().ok_or_else(|| DalvikError::Runtime(format!("{class}.{name} has no code")))?;
        self.ensure_init(class)?;
        self.run(&code, args)
    }

    /// Finds the catch address for an exception thrown at `pc` in `code`: the first typed catch of
    /// a covering `try` whose type the exception is an instance of, else the region's catch-all.
    fn find_handler(&mut self, code: &crate::dex::Code, pc: usize, exc: ObjectId) -> Option<u32> {
        for t in &code.tries {
            if (t.start as usize) <= pc && pc < (t.end as usize) {
                for c in &t.catches {
                    let ty = self.dex.type_name(c.type_idx).map(|s| s.to_string());
                    if let Ok(ty) = ty
                        && self.rt.instance_of(exc, &ty)
                    {
                        return Some(c.addr);
                    }
                }
                if let Some(addr) = t.catch_all {
                    return Some(addr);
                }
            }
        }
        None
    }

    fn run(&mut self, code: &crate::dex::Code, args: &[Slot]) -> Result<Option<Slot>> {
        let mut regs = vec![Slot::Int(0); code.registers as usize];
        let base = code.registers as usize - code.ins as usize;
        for (i, &a) in args.iter().enumerate() {
            if let Some(r) = regs.get_mut(base + i) {
                *r = a;
            }
        }
        let insns = &code.insns;
        let mut pc = 0usize;
        let mut result: Option<Slot> = None;
        // The exception a catch handler is about to bind with move-exception, if one just fired.
        let mut caught: Option<ObjectId> = None;

        let get = |regs: &Vec<Slot>, r: u32| -> Result<Slot> { regs.get(r as usize).copied().ok_or(DalvikError::BadRegister(r)) };
        let set = |regs: &mut Vec<Slot>, r: u32, v: Slot| -> Result<()> {
            *regs.get_mut(r as usize).ok_or(DalvikError::BadRegister(r))? = v;
            Ok(())
        };
        let geti = |regs: &Vec<Slot>, r: u32| -> Result<i32> { get(regs, r)?.int(r) };
        let getw = |regs: &Vec<Slot>, r: u32| -> Result<i64> { get(regs, r)?.wide(r) };
        // A wide value occupies the register pair (r, r+1); write both so a later read of either
        // sees the value and a stray non-wide read of the high half is caught.
        let setw = |regs: &mut Vec<Slot>, r: u32, v: i64| -> Result<()> {
            set(regs, r, Slot::Wide(v))?;
            set(regs, r + 1, Slot::Wide(v))
        };

        loop {
            if self.budget == 0 {
                return Err(DalvikError::Runtime("instruction budget exhausted".into()));
            }
            self.budget -= 1;
            let unit = *insns.get(pc).ok_or(DalvikError::BadPc { at: pc, len: insns.len() })?;
            let op = (unit & 0xff) as u8;
            let a_nib = ((unit >> 8) & 0xf) as u32;
            let b_nib = ((unit >> 12) & 0xf) as u32;
            let aa = (unit >> 8) as u32 & 0xff;

            match op {
                0x00 => pc += 1, // nop
                0x0d => {
                    // move-exception vAA: binds the just-caught exception at a handler's entry
                    let exc = caught.take().ok_or_else(|| DalvikError::Runtime("move-exception with no pending exception".into()))?;
                    set(&mut regs, aa, Slot::Obj(Some(exc)))?;
                    pc += 1;
                }
                0x27 => {
                    // throw vAA
                    let exc = get(&regs, aa)?.obj(aa)?.ok_or_else(|| DalvikError::Runtime("throw of null".into()))?;
                    match self.find_handler(code, pc, exc) {
                        Some(addr) => {
                            caught = Some(exc);
                            pc = addr as usize;
                        }
                        None => return Err(DalvikError::Thrown(exc)),
                    }
                }
                0x01 => {
                    let v = get(&regs, b_nib)?;
                    set(&mut regs, a_nib, v)?;
                    pc += 1;
                }
                0x02 => {
                    let v = get(&regs, insns[pc + 1] as u32)?;
                    set(&mut regs, aa, v)?;
                    pc += 2;
                }
                0x05 => {
                    // move-wide/from16 vAA, vBBBB
                    let v = getw(&regs, insns[pc + 1] as u32)?;
                    setw(&mut regs, aa, v)?;
                    pc += 2;
                }
                0x06 => {
                    // move-wide vA, vB
                    let v = getw(&regs, b_nib)?;
                    setw(&mut regs, a_nib, v)?;
                    pc += 1;
                }
                0x0a | 0x0c => {
                    // move-result / move-result-object vAA
                    let v = result.ok_or(DalvikError::NoResult)?;
                    set(&mut regs, aa, v)?;
                    pc += 1;
                }
                0x0b => {
                    // move-result-wide vAA
                    let v = result.ok_or(DalvikError::NoResult)?.wide(aa)?;
                    setw(&mut regs, aa, v)?;
                    pc += 1;
                }
                0x0e => return Ok(None),             // return-void
                0x0f | 0x11 => return Ok(Some(get(&regs, aa)?)), // return / return-object vAA
                0x10 => return Ok(Some(Slot::Wide(getw(&regs, aa)?))), // return-wide vAA
                0x12 => {
                    set(&mut regs, a_nib, Slot::Int(sign_extend(b_nib, 4)))?;
                    pc += 1;
                }
                0x13 => {
                    set(&mut regs, aa, Slot::Int(insns[pc + 1] as i16 as i32))?;
                    pc += 2;
                }
                0x14 => {
                    let v = ((insns[pc + 2] as u32) << 16) | insns[pc + 1] as u32;
                    set(&mut regs, aa, Slot::Int(v as i32))?;
                    pc += 3;
                }
                0x15 => {
                    set(&mut regs, aa, Slot::Int(((insns[pc + 1] as u32) << 16) as i32))?;
                    pc += 2;
                }
                0x16 => {
                    // const-wide/16 vAA, #+BBBB (sign-extended)
                    setw(&mut regs, aa, insns[pc + 1] as i16 as i64)?;
                    pc += 2;
                }
                0x17 => {
                    // const-wide/32 vAA, #+BBBBBBBB (sign-extended)
                    let v = ((insns[pc + 2] as u32) << 16) | insns[pc + 1] as u32;
                    setw(&mut regs, aa, v as i32 as i64)?;
                    pc += 3;
                }
                0x18 => {
                    // const-wide vAA, #+BBBBBBBBBBBBBBBB (full 64-bit)
                    let mut v: u64 = 0;
                    for k in 0..4 {
                        v |= (insns[pc + 1 + k] as u64) << (16 * k);
                    }
                    setw(&mut regs, aa, v as i64)?;
                    pc += 5;
                }
                0x19 => {
                    // const-wide/high16 vAA, #+BBBB000000000000
                    setw(&mut regs, aa, (insns[pc + 1] as u64).wrapping_shl(48) as i64)?;
                    pc += 2;
                }
                0x1a => {
                    // const-string vAA, string@BBBB
                    let text = self.dex.string(insns[pc + 1] as u32)?.to_string();
                    let id = self.rt.new_string(&text).map_err(DalvikError::Runtime)?;
                    set(&mut regs, aa, Slot::Obj(Some(id)))?;
                    pc += 2;
                }
                0x21 => {
                    // array-length vA, vB
                    let array = get(&regs, b_nib)?.obj(b_nib)?.ok_or_else(|| DalvikError::Runtime("array-length of null".into()))?;
                    let len = self.rt.array_length(array).map_err(DalvikError::Runtime)?;
                    set(&mut regs, a_nib, Slot::Int(len))?;
                    pc += 1;
                }
                0x23 => {
                    // new-array vA, vB, type@CCCC (only byte[] is handled)
                    let ty = self.dex.type_name(insns[pc + 1] as u32)?;
                    if ty != "[B" {
                        return Err(DalvikError::Runtime(format!("new-array of unsupported type {ty}")));
                    }
                    let len = geti(&regs, b_nib)?;
                    let id = self.rt.new_byte_array(len).map_err(DalvikError::Runtime)?;
                    set(&mut regs, a_nib, Slot::Obj(Some(id)))?;
                    pc += 2;
                }
                0x28 => pc = (pc as i64 + sign_extend(aa, 8) as i64) as usize, // goto +AA
                0x29 => pc = (pc as i64 + insns[pc + 1] as i16 as i64) as usize, // goto/16
                0x32..=0x37 => {
                    let off = insns[pc + 1] as i16 as i64;
                    if compare(op - 0x32, geti(&regs, a_nib)?, geti(&regs, b_nib)?) {
                        pc = (pc as i64 + off) as usize;
                    } else {
                        pc += 2;
                    }
                }
                0x38..=0x3d => {
                    let off = insns[pc + 1] as i16 as i64;
                    if compare(op - 0x38, geti(&regs, aa)?, 0) {
                        pc = (pc as i64 + off) as usize;
                    } else {
                        pc += 2;
                    }
                }
                0x48 => {
                    // aget-byte vAA, vBB, vCC
                    let array = get(&regs, (insns[pc + 1] & 0xff) as u32)?.obj((insns[pc + 1] & 0xff) as u32)?;
                    let array = array.ok_or_else(|| DalvikError::Runtime("aget-byte on null".into()))?;
                    let index = geti(&regs, (insns[pc + 1] >> 8) as u32)?;
                    let v = self.rt.aget_byte(array, index).map_err(DalvikError::Runtime)?;
                    set(&mut regs, aa, Slot::Int(v))?;
                    pc += 2;
                }
                0x4f => {
                    // aput-byte vAA, vBB, vCC
                    let value = geti(&regs, aa)?;
                    let array = get(&regs, (insns[pc + 1] & 0xff) as u32)?.obj((insns[pc + 1] & 0xff) as u32)?;
                    let array = array.ok_or_else(|| DalvikError::Runtime("aput-byte on null".into()))?;
                    let index = geti(&regs, (insns[pc + 1] >> 8) as u32)?;
                    self.rt.aput_byte(array, index, value).map_err(DalvikError::Runtime)?;
                    pc += 2;
                }
                0x22 => {
                    // new-instance vAA, type@BBBB
                    let class = self.dex.type_name(insns[pc + 1] as u32)?.to_string();
                    self.ensure_init(&class)?;
                    let id = self.rt.new_instance(&class).map_err(DalvikError::Runtime)?;
                    set(&mut regs, aa, Slot::Obj(Some(id)))?;
                    pc += 2;
                }
                0x52 => {
                    // iget vA, vB, field@CCCC (int)
                    let obj = get(&regs, b_nib)?.obj(b_nib)?.ok_or_else(|| DalvikError::Runtime("iget on null".into()))?;
                    let (_, field, _) = self.dex.field_ref(insns[pc + 1] as u32)?;
                    let field = field.to_string();
                    let v = self.rt.iget_int(obj, &field).map_err(DalvikError::Runtime)?;
                    set(&mut regs, a_nib, Slot::Int(v))?;
                    pc += 2;
                }
                0x59 => {
                    // iput vA, vB, field@CCCC (int)
                    let v = geti(&regs, a_nib)?;
                    let obj = get(&regs, b_nib)?.obj(b_nib)?.ok_or_else(|| DalvikError::Runtime("iput on null".into()))?;
                    let (_, field, _) = self.dex.field_ref(insns[pc + 1] as u32)?;
                    let field = field.to_string();
                    self.rt.iput_int(obj, &field, v).map_err(DalvikError::Runtime)?;
                    pc += 2;
                }
                0x60..=0x66 => {
                    // sget / sget-wide / sget-object / -boolean / -byte / -char / -short (21c)
                    let (class, field, ty) = self.dex.field_ref(insns[pc + 1] as u32)?;
                    let (key, ty, class) = (format!("{class}#{field}"), ty.to_string(), class.to_string());
                    self.ensure_init(&class)?;
                    let value = self.statics.get(&key).copied().unwrap_or_else(|| Self::static_default(&ty));
                    if op == 0x61 {
                        setw(&mut regs, aa, value.wide(aa)?)?;
                    } else {
                        set(&mut regs, aa, value)?;
                    }
                    pc += 2;
                }
                0x67..=0x6d => {
                    // sput / sput-wide / sput-object / -boolean / -byte / -char / -short (21c)
                    let (class, field, _) = self.dex.field_ref(insns[pc + 1] as u32)?;
                    let (key, class) = (format!("{class}#{field}"), class.to_string());
                    self.ensure_init(&class)?;
                    let value = if op == 0x68 { Slot::Wide(getw(&regs, aa)?) } else { get(&regs, aa)? };
                    self.statics.insert(key, value);
                    pc += 2;
                }
                0x6e..=0x72 => {
                    // invoke-virtual/super/direct/static/interface {regs}, meth@BBBB (35c)
                    let count = (unit >> 12) & 0xf;
                    let method = insns[pc + 1] as u32;
                    let regs_unit = insns[pc + 2];
                    let arg_regs = [
                        (regs_unit & 0xf) as u32,
                        ((regs_unit >> 4) & 0xf) as u32,
                        ((regs_unit >> 8) & 0xf) as u32,
                        ((regs_unit >> 12) & 0xf) as u32,
                        a_nib,
                    ];
                    let args: Vec<Slot> = arg_regs.iter().take(count as usize).map(|&r| get(&regs, r)).collect::<Result<_>>()?;
                    match self.invoke(method, &args, op == 0x71) {
                        Ok(r) => {
                            result = r;
                            pc += 3;
                        }
                        Err(DalvikError::Thrown(exc)) => match self.find_handler(code, pc, exc) {
                            Some(addr) => {
                                caught = Some(exc);
                                pc = addr as usize;
                            }
                            None => return Err(DalvikError::Thrown(exc)),
                        },
                        Err(e) => return Err(e),
                    }
                }
                0x31 => {
                    // cmp-long vAA, vBB, vCC: -1/0/1
                    let a = getw(&regs, (insns[pc + 1] & 0xff) as u32)?;
                    let b = getw(&regs, (insns[pc + 1] >> 8) as u32)?;
                    set(&mut regs, aa, Slot::Int(a.cmp(&b) as i32))?;
                    pc += 2;
                }
                0x81 => {
                    // int-to-long vA, vB
                    let v = geti(&regs, b_nib)?;
                    setw(&mut regs, a_nib, v as i64)?;
                    pc += 1;
                }
                0x84 => {
                    // long-to-int vA, vB
                    let v = getw(&regs, b_nib)?;
                    set(&mut regs, a_nib, Slot::Int(v as i32))?;
                    pc += 1;
                }
                // long binop vAA, vBB, vCC (23x): add,sub,mul,div,rem,and,or,xor,shl,shr,ushr
                0x9b..=0xa5 => {
                    let b = getw(&regs, (insns[pc + 1] & 0xff) as u32)?;
                    let c_reg = (insns[pc + 1] >> 8) as u32;
                    let v = long_binop(op - 0x9b, b, get(&regs, c_reg)?, c_reg, pc)?;
                    setw(&mut regs, aa, v)?;
                    pc += 2;
                }
                // long binop/2addr vA, vB (12x)
                0xbb..=0xc5 => {
                    let a = getw(&regs, a_nib)?;
                    let v = long_binop(op - 0xbb, a, get(&regs, b_nib)?, b_nib, pc)?;
                    setw(&mut regs, a_nib, v)?;
                    pc += 1;
                }
                // int-to-byte/char/short vA, vB
                0x8d..=0x8f => {
                    let v = geti(&regs, b_nib)?;
                    let v = match op {
                        0x8d => v as i8 as i32,
                        0x8e => v as u16 as i32,
                        _ => v as i16 as i32,
                    };
                    set(&mut regs, a_nib, Slot::Int(v))?;
                    pc += 1;
                }
                0x90..=0x9a => {
                    let v = int_binop(op - 0x90, geti(&regs, (insns[pc + 1] & 0xff) as u32)?, geti(&regs, (insns[pc + 1] >> 8) as u32)?, pc)?;
                    set(&mut regs, aa, Slot::Int(v))?;
                    pc += 2;
                }
                0xb0..=0xba => {
                    let v = int_binop(op - 0xb0, geti(&regs, a_nib)?, geti(&regs, b_nib)?, pc)?;
                    set(&mut regs, a_nib, Slot::Int(v))?;
                    pc += 1;
                }
                0xd0..=0xd7 => {
                    let v = int_lit(op - 0xd0, geti(&regs, b_nib)?, insns[pc + 1] as i16 as i32, pc)?;
                    set(&mut regs, a_nib, Slot::Int(v))?;
                    pc += 2;
                }
                0xd8..=0xe2 => {
                    let v = int_lit(op - 0xd8, geti(&regs, (insns[pc + 1] & 0xff) as u32)?, (insns[pc + 1] >> 8) as i8 as i32, pc)?;
                    set(&mut regs, aa, Slot::Int(v))?;
                    pc += 2;
                }
                _ => return Err(DalvikError::UnsupportedOpcode { op, at: pc }),
            }
        }
    }

    fn invoke(&mut self, method_index: u32, args: &[Slot], is_static: bool) -> Result<Option<Slot>> {
        let (class, name, _) = self.dex.method_ref(method_index)?;
        let (class, name) = (class.to_string(), name.to_string());
        let defined = self
            .dex
            .classes()
            .iter()
            .filter(|c| self.dex.type_name(c.class_type).map(|t| t == class).unwrap_or(false))
            .flat_map(|c| c.direct_methods.iter().chain(&c.virtual_methods))
            .find(|m| m.id == method_index)
            .cloned();
        // A method the dex defines with code runs here, receiver (if any) already in args[0].
        if let Some(m) = &defined
            && m.access & ACC_NATIVE == 0
            && let Some(code) = &m.code
        {
            let code = code.clone();
            self.ensure_init(&class)?;
            return self.run(&code, args);
        }
        // Otherwise out to the runtime: native and static through `invoke`, an instance method on
        // a superclass or framework class (e.g. Object.<init>) through `invoke_instance`.
        let descriptor = self.descriptor(self.dex.method_ref(method_index)?.2)?;
        if is_static {
            self.rt.invoke(&class, &name, &descriptor, args).map_err(DalvikError::from)
        } else {
            let this = args.first().and_then(|s| s.obj(0).ok().flatten()).ok_or_else(|| DalvikError::Runtime(format!("instance call {class}.{name} with no receiver")))?;
            self.rt.invoke_instance(this, &class, &name, &descriptor, &args[1..]).map_err(DalvikError::from)
        }
    }

    /// The JVM method descriptor for a prototype, e.g. `(II)I` or `([B)[B`, from the dex type pool.
    fn descriptor(&self, proto: &Proto) -> Result<String> {
        let mut s = String::from("(");
        for &p in &proto.params {
            s.push_str(self.dex.type_name(p)?);
        }
        s.push(')');
        s.push_str(self.dex.type_name(proto.return_type)?);
        Ok(s)
    }
}

fn sign_extend(v: u32, bits: u32) -> i32 {
    let shift = 32 - bits;
    ((v << shift) as i32) >> shift
}

fn compare(kind: u8, a: i32, b: i32) -> bool {
    match kind {
        0 => a == b,
        1 => a != b,
        2 => a < b,
        3 => a >= b,
        4 => a > b,
        _ => a <= b,
    }
}

fn int_binop(kind: u8, a: i32, b: i32, pc: usize) -> Result<i32> {
    Ok(match kind {
        0 => a.wrapping_add(b),
        1 => a.wrapping_sub(b),
        2 => a.wrapping_mul(b),
        3 => {
            if b == 0 {
                return Err(DalvikError::DivByZero(pc));
            }
            a.wrapping_div(b)
        }
        4 => {
            if b == 0 {
                return Err(DalvikError::DivByZero(pc));
            }
            a.wrapping_rem(b)
        }
        5 => a & b,
        6 => a | b,
        7 => a ^ b,
        8 => a.wrapping_shl(b as u32 & 31),
        9 => a.wrapping_shr(b as u32 & 31),
        _ => ((a as u32) >> (b as u32 & 31)) as i32,
    })
}

/// The long binops (add,sub,mul,div,rem,and,or,xor,shl,shr,ushr). Shifts take the amount from an
/// int operand (low 6 bits); the rest take a wide operand.
fn long_binop(kind: u8, a: i64, c: Slot, c_reg: u32, pc: usize) -> Result<i64> {
    Ok(match kind {
        0 => a.wrapping_add(c.wide(c_reg)?),
        1 => a.wrapping_sub(c.wide(c_reg)?),
        2 => a.wrapping_mul(c.wide(c_reg)?),
        3 => {
            let b = c.wide(c_reg)?;
            if b == 0 {
                return Err(DalvikError::DivByZero(pc));
            }
            a.wrapping_div(b)
        }
        4 => {
            let b = c.wide(c_reg)?;
            if b == 0 {
                return Err(DalvikError::DivByZero(pc));
            }
            a.wrapping_rem(b)
        }
        5 => a & c.wide(c_reg)?,
        6 => a | c.wide(c_reg)?,
        7 => a ^ c.wide(c_reg)?,
        8 => a.wrapping_shl(c.int(c_reg)? as u32 & 63),
        9 => a.wrapping_shr(c.int(c_reg)? as u32 & 63),
        _ => ((a as u64) >> (c.int(c_reg)? as u32 & 63)) as i64,
    })
}

fn int_lit(kind: u8, v: i32, lit: i32, pc: usize) -> Result<i32> {
    match kind {
        1 => Ok(lit.wrapping_sub(v)), // rsub-int
        _ => int_binop(kind, v, lit, pc),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dex::Dex;
    use crate::Vm;

    /// A runtime backed by a bare VM: arrays and strings live in its heap; the only native is a
    /// fake doCommand.
    struct TestRuntime {
        vm: Vm,
    }
    impl Runtime for TestRuntime {
        fn invoke(&mut self, class: &str, name: &str, _: &str, args: &[Slot]) -> std::result::Result<Option<Slot>, CallError> {
            match (class, name) {
                ("Lplugin/Orchestrator;", "doCommand") => {
                    let (a, b) = (args[0].int(0).map_err(|e| CallError::Fatal(e.to_string()))?, args[1].int(1).map_err(|e| CallError::Fatal(e.to_string()))?);
                    Ok(Some(Slot::Int(a * 1000 + b)))
                }
                _ => Err(CallError::Fatal(format!("unexpected {class}.{name}"))),
            }
        }
        fn invoke_instance(&mut self, _: ObjectId, class: &str, name: &str, _: &str, _: &[Slot]) -> std::result::Result<Option<Slot>, CallError> {
            match (class, name) {
                ("Ljava/lang/Object;", "<init>") => Ok(None), // no-op base constructor
                _ => Err(CallError::Fatal(format!("unexpected instance {class}.{name}"))),
            }
        }
        fn instance_of(&mut self, obj: ObjectId, class_descriptor: &str) -> bool {
            let internal = class_descriptor.strip_prefix('L').and_then(|c| c.strip_suffix(';')).unwrap_or(class_descriptor);
            let Some(obj_class) = self.vm.heap.get(obj).map(|o| o.class) else {
                return false;
            };
            self.vm.find_class(internal).is_some_and(|t| self.vm.is_assignable(obj_class, t))
        }
        fn new_instance(&mut self, class: &str) -> std::result::Result<ObjectId, String> {
            let internal = class.strip_prefix('L').and_then(|c| c.strip_suffix(';')).unwrap_or(class);
            let c = self.vm.class(internal);
            Ok(self.vm.new_object(c))
        }
        fn iget_int(&mut self, obj: ObjectId, field: &str) -> std::result::Result<i32, String> {
            Ok(self.vm.heap.get(obj).and_then(|o| o.fields.get(field)).map(|v| v.as_i32()).unwrap_or(0))
        }
        fn iput_int(&mut self, obj: ObjectId, field: &str, value: i32) -> std::result::Result<(), String> {
            self.vm.heap.get_mut(obj).ok_or("no object")?.fields.insert(field.into(), crate::Value::Int(value));
            Ok(())
        }
        fn new_byte_array(&mut self, len: i32) -> std::result::Result<ObjectId, String> {
            Ok(self.vm.new_bytes(&vec![0u8; len.max(0) as usize]))
        }
        fn array_length(&mut self, array: ObjectId) -> std::result::Result<i32, String> {
            self.vm.array(array).map(|a| a.len() as i32).ok_or_else(|| "not an array".into())
        }
        fn aget_byte(&mut self, array: ObjectId, index: i32) -> std::result::Result<i32, String> {
            let b = self.vm.bytes(array).ok_or("not a byte[]")?;
            b.get(index as usize).map(|&x| x as i8 as i32).ok_or_else(|| "index out of bounds".into())
        }
        fn aput_byte(&mut self, array: ObjectId, index: i32, value: i32) -> std::result::Result<(), String> {
            match self.vm.array_mut(array) {
                Some(crate::heap::Array::Byte(v)) => {
                    *v.get_mut(index as usize).ok_or("index out of bounds")? = value as i8;
                    Ok(())
                }
                _ => Err("not a byte[]".into()),
            }
        }
        fn new_string(&mut self, text: &str) -> std::result::Result<ObjectId, String> {
            Ok(self.vm.new_string(text))
        }
    }

    fn plugin() -> Option<Dex> {
        let path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../bench/dex/plugin.dex");
        Dex::parse(&std::fs::read(path).ok()?).ok()
    }

    fn runtime() -> TestRuntime {
        TestRuntime { vm: Vm::new(0x1_0000_0000, 0x2_0000_0000) }
    }

    #[test]
    fn runs_pure_arithmetic() {
        let Some(dex) = plugin() else {
            return;
        };
        let mut rt = runtime();
        let mut interp = Interpreter::new(&dex, &mut rt);
        let r = interp.call_static("Lplugin/Orchestrator;", "add", &[Slot::Int(20), Slot::Int(22)]).unwrap();
        assert!(matches!(r, Some(Slot::Int(42))));
    }

    #[test]
    fn runs_loop_and_native_calls() {
        let Some(dex) = plugin() else {
            return;
        };
        let expected = {
            let mut acc: i32 = 0;
            for i in 0..4 {
                acc = acc.wrapping_mul(31).wrapping_add((i + 1) * 1000 + (5 + i));
            }
            acc
        };
        let mut rt = runtime();
        let mut interp = Interpreter::new(&dex, &mut rt);
        let r = interp.call_static("Lplugin/Orchestrator;", "sign", &[Slot::Int(5)]).unwrap();
        assert!(matches!(r, Some(Slot::Int(v)) if v == expected));
        assert_eq!(expected, 31964946);
    }

    #[test]
    fn runs_static_fields_and_clinit() {
        let Some(dex) = plugin() else {
            return;
        };
        let mut rt = runtime();
        let mut interp = Interpreter::new(&dex, &mut rt);
        // base is set in <clinit> (1000), calls bumped in the method; doCommand(7,0) = 7000.
        let r = interp.call_static("Lplugin/Orchestrator;", "withBase", &[Slot::Int(7)]).unwrap();
        assert!(matches!(r, Some(Slot::Int(8001))), "got {r:?}"); // 1000 + 7000 + 1
    }

    #[test]
    fn runs_object_and_fields() {
        let Some(dex) = plugin() else {
            return;
        };
        let mut rt = runtime();
        let data = rt.vm.new_bytes(&[1, 2, 3]);
        rt.vm.pin(data);
        let mut interp = Interpreter::new(&dex, &mut rt);
        // collect allocates an Accumulator, calls add() for each native result, returns get().
        let r = interp.call_static("Lplugin/Orchestrator;", "collect", &[Slot::Obj(Some(data))]).unwrap();
        assert!(matches!(r, Some(Slot::Int(6003))), "got {r:?}"); // 1000 + 2001 + 3002
    }

    #[test]
    fn runs_long_arithmetic() {
        let Some(dex) = plugin() else {
            return;
        };
        let input = {
            let mut rt = runtime();
            let id = rt.vm.new_bytes(&[1, 2, 3]);
            rt.vm.pin(id);
            (rt, id)
        };
        let (mut rt, data) = input;
        let expected = {
            let mut h: i64 = 1125899906842597;
            for i in 0..3i32 {
                h = h.wrapping_mul(31).wrapping_add(((i + 1) * 1000 + i) as i64);
            }
            h
        };
        let mut interp = Interpreter::new(&dex, &mut rt);
        let r = interp.call_static("Lplugin/Orchestrator;", "digest", &[Slot::Obj(Some(data))]).unwrap();
        assert!(matches!(r, Some(Slot::Wide(v)) if v == expected), "got {r:?}, expected {expected}");
    }

    #[test]
    fn runs_byte_array_transform() {
        let Some(dex) = plugin() else {
            return;
        };
        let mut rt = runtime();
        let input = rt.vm.new_bytes(&[1, 2, 3]);
        rt.vm.pin(input);
        let out = {
            let mut interp = Interpreter::new(&dex, &mut rt);
            match interp.call_static("Lplugin/Orchestrator;", "transform", &[Slot::Obj(Some(input))]).unwrap() {
                Some(Slot::Obj(Some(id))) => id,
                other => panic!("{other:?}"),
            }
        };
        // out[i] = (byte)((data[i] & 0xff) * 1000 + i): 1000, 2001, 3002 -> low 8 bits.
        let bytes = rt.vm.bytes(out).unwrap();
        assert_eq!(bytes, vec![1000u32 as u8, 2001u32 as u8, 3002u32 as u8]);
    }
}
