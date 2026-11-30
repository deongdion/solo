//! A Dalvik bytecode interpreter (F10): runs a dex method's code item, calling other dex methods
//! recursively and routing native (or otherwise undefined) methods out through an `Invoker` — in
//! the emulator that invoker resolves the native in the loaded library and calls it through the
//! JNI layer, so a plugin dex drives `doCommandNative` with no hand-written orchestration.
//!
//! Scope of this interpreter: 32-bit integer registers and the opcodes a signing orchestrator
//! uses — const, move, the int arithmetic families (binop, /2addr, /lit8, /lit16), the if/goto
//! branches, invoke-static/direct, move-result and return. Wide (64-bit) and object values and
//! the field/array/new-instance opcodes are not yet handled; an unsupported opcode stops with a
//! clear error naming it, rather than silently misbehaving.

use crate::dex::{Dex, DexError, Proto, ACC_NATIVE};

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
    #[error("call to {0} returned no value where one was expected")]
    VoidResult(String),
    #[error("{0}")]
    Invoke(String),
    #[error("division by zero at insn {0}")]
    DivByZero(usize),
}

type Result<T> = std::result::Result<T, DalvikError>;

/// How the interpreter calls a method the dex does not itself define with code: a native method,
/// or a framework method. Returns the result (None for a void method).
pub trait Invoker {
    fn invoke(&mut self, class: &str, name: &str, proto: &Proto, args: &[i32]) -> std::result::Result<Option<i32>, String>;
}

/// Runs dex methods from one dex against an invoker for everything the dex does not define.
pub struct Interpreter<'a> {
    dex: &'a Dex,
    invoker: &'a mut dyn Invoker,
    /// Guards against runaway bytecode (a plugin that loops forever).
    budget: u64,
}

impl<'a> Interpreter<'a> {
    pub fn new(dex: &'a Dex, invoker: &'a mut dyn Invoker) -> Interpreter<'a> {
        Interpreter { dex, invoker, budget: 100_000_000 }
    }

    pub fn with_budget(dex: &'a Dex, invoker: &'a mut dyn Invoker, budget: u64) -> Interpreter<'a> {
        Interpreter { dex, invoker, budget }
    }

    /// Calls a method defined in the dex by its class descriptor, name and parameter descriptors,
    /// with integer arguments. The method must have code (not be native).
    pub fn call_static(&mut self, class: &str, name: &str, args: &[i32]) -> Result<Option<i32>> {
        let method = self
            .dex
            .classes()
            .iter()
            .filter(|c| self.dex.type_name(c.class_type).map(|t| t == class).unwrap_or(false))
            .flat_map(|c| c.direct_methods.iter().chain(&c.virtual_methods))
            .find(|m| self.dex.method_ref(m.id).map(|(_, n, _)| n == name).unwrap_or(false))
            .ok_or_else(|| DalvikError::Invoke(format!("no dex method {class}.{name}")))?;
        let code = method
            .code
            .clone()
            .ok_or_else(|| DalvikError::Invoke(format!("{class}.{name} has no code (abstract or native)")))?;
        self.run(&code, args)
    }

    /// Runs one code item with the given integer arguments placed in the incoming registers.
    fn run(&mut self, code: &crate::dex::Code, args: &[i32]) -> Result<Option<i32>> {
        let mut regs = vec![0i32; code.registers as usize];
        // Arguments occupy the last `ins` registers (Dalvik's calling convention).
        let base = code.registers as usize - code.ins as usize;
        for (i, &a) in args.iter().enumerate() {
            if let Some(r) = regs.get_mut(base + i) {
                *r = a;
            }
        }
        let insns = &code.insns;
        let mut pc = 0usize;
        let mut result_reg: Option<i32> = None; // value staged by the last call, for move-result
        loop {
            if self.budget == 0 {
                return Err(DalvikError::Invoke("instruction budget exhausted".into()));
            }
            self.budget -= 1;
            let unit = *insns.get(pc).ok_or(DalvikError::BadPc { at: pc, len: insns.len() })?;
            let op = (unit & 0xff) as u8;
            // Common field decodings for this unit.
            let a_nib = ((unit >> 8) & 0xf) as u32;
            let b_nib = ((unit >> 12) & 0xf) as u32;
            let aa = (unit >> 8) as u32 & 0xff;

            let get = |regs: &Vec<i32>, r: u32| -> Result<i32> { regs.get(r as usize).copied().ok_or(DalvikError::BadRegister(r)) };
            let set = |regs: &mut Vec<i32>, r: u32, v: i32| -> Result<()> {
                *regs.get_mut(r as usize).ok_or(DalvikError::BadRegister(r))? = v;
                Ok(())
            };

            match op {
                0x00 => pc += 1, // nop (and payload spacers, which control flow never falls into)
                0x01 => {
                    // move vA, vB (12x)
                    let v = get(&regs, b_nib)?;
                    set(&mut regs, a_nib, v)?;
                    pc += 1;
                }
                0x02 => {
                    // move/from16 vAA, vBBBB
                    let src = insns[pc + 1] as u32;
                    let v = get(&regs, src)?;
                    set(&mut regs, aa, v)?;
                    pc += 2;
                }
                0x0a => {
                    // move-result vAA
                    let v = result_reg.ok_or_else(|| DalvikError::Invoke("move-result with no pending result".into()))?;
                    set(&mut regs, aa, v)?;
                    pc += 1;
                }
                0x0e => return Ok(None),       // return-void
                0x0f => return Ok(Some(get(&regs, aa)?)), // return vAA
                0x12 => {
                    // const/4 vA, #+B (signed 4-bit)
                    set(&mut regs, a_nib, sign_extend(b_nib, 4))?;
                    pc += 1;
                }
                0x13 => {
                    // const/16 vAA, #+BBBB
                    set(&mut regs, aa, insns[pc + 1] as i16 as i32)?;
                    pc += 2;
                }
                0x14 => {
                    // const vAA, #+BBBBBBBB
                    let lo = insns[pc + 1] as u32;
                    let hi = insns[pc + 2] as u32;
                    set(&mut regs, aa, ((hi << 16) | lo) as i32)?;
                    pc += 3;
                }
                0x15 => {
                    // const/high16 vAA, #+BBBB0000
                    set(&mut regs, aa, ((insns[pc + 1] as u32) << 16) as i32)?;
                    pc += 2;
                }
                0x28 => {
                    // goto +AA (signed 8-bit); offset 0 is not valid, so no need to guard
                    pc = (pc as i64 + sign_extend(aa, 8) as i64) as usize;
                }
                0x29 => {
                    // goto/16 +AAAA
                    pc = (pc as i64 + insns[pc + 1] as i16 as i64) as usize;
                }
                0x32..=0x37 => {
                    // if-test vA, vB, +CCCC (eq,ne,lt,ge,gt,le)
                    let off = insns[pc + 1] as i16 as i64;
                    if compare(op - 0x32, get(&regs, a_nib)?, get(&regs, b_nib)?) {
                        pc = (pc as i64 + off) as usize;
                    } else {
                        pc += 2;
                    }
                }
                0x38..=0x3d => {
                    // if-testz vAA, +CCCC (eqz,nez,ltz,gez,gtz,lez)
                    let off = insns[pc + 1] as i16 as i64;
                    if compare(op - 0x38, get(&regs, aa)?, 0) {
                        pc = (pc as i64 + off) as usize;
                    } else {
                        pc += 2;
                    }
                }
                0x70 | 0x71 => {
                    // invoke-direct / invoke-static {regs}, meth@BBBB (35c)
                    let count = (unit >> 12) & 0xf;
                    let method = insns[pc + 1] as u32;
                    let regs_unit = insns[pc + 2];
                    let g = a_nib; // the 5th register, if count == 5
                    let arg_regs = [
                        (regs_unit & 0xf) as u32,
                        ((regs_unit >> 4) & 0xf) as u32,
                        ((regs_unit >> 8) & 0xf) as u32,
                        ((regs_unit >> 12) & 0xf) as u32,
                        g,
                    ];
                    let args: Vec<i32> = arg_regs.iter().take(count as usize).map(|&r| get(&regs, r)).collect::<Result<_>>()?;
                    result_reg = self.invoke(method, &args)?;
                    pc += 3;
                }
                // int binop vAA, vBB, vCC (23x): add,sub,mul,div,rem,and,or,xor,shl,shr,ushr
                0x90..=0x9a => {
                    let bb = (insns[pc + 1] & 0xff) as u32;
                    let cc = (insns[pc + 1] >> 8) as u32;
                    let v = int_binop(op - 0x90, get(&regs, bb)?, get(&regs, cc)?, pc)?;
                    set(&mut regs, aa, v)?;
                    pc += 2;
                }
                // int binop/2addr vA, vB (12x)
                0xb0..=0xba => {
                    let v = int_binop(op - 0xb0, get(&regs, a_nib)?, get(&regs, b_nib)?, pc)?;
                    set(&mut regs, a_nib, v)?;
                    pc += 1;
                }
                // int binop/lit16 vA, vB, #+CCCC (22s): add,rsub,mul,div,rem,and,or,xor
                0xd0..=0xd7 => {
                    let lit = insns[pc + 1] as i16 as i32;
                    let v = int_lit(op - 0xd0, get(&regs, b_nib)?, lit, pc)?;
                    set(&mut regs, a_nib, v)?;
                    pc += 2;
                }
                // int binop/lit8 vAA, vBB, #+CC (22b): add,rsub,mul,div,rem,and,or,xor,shl,shr,ushr
                0xd8..=0xe2 => {
                    let bb = (insns[pc + 1] & 0xff) as u32;
                    let lit = (insns[pc + 1] >> 8) as i8 as i32;
                    let v = int_lit(op - 0xd8, get(&regs, bb)?, lit, pc)?;
                    set(&mut regs, aa, v)?;
                    pc += 2;
                }
                _ => return Err(DalvikError::UnsupportedOpcode { op, at: pc }),
            }
        }
    }

    /// Invokes a method by its `method_id` index: runs it here if the dex defines its code, else
    /// hands it to the invoker (native and framework methods).
    fn invoke(&mut self, method_index: u32, args: &[i32]) -> Result<Option<i32>> {
        let (class, name, _) = self.dex.method_ref(method_index)?;
        let (class, name) = (class.to_string(), name.to_string());
        // A method defined in this dex with code is run by the interpreter.
        let defined = self
            .dex
            .classes()
            .iter()
            .filter(|c| self.dex.type_name(c.class_type).map(|t| t == class).unwrap_or(false))
            .flat_map(|c| c.direct_methods.iter().chain(&c.virtual_methods))
            .find(|m| m.id == method_index)
            .cloned();
        if let Some(m) = &defined
            && m.access & ACC_NATIVE == 0
            && let Some(code) = &m.code
        {
            return self.run(code, args);
        }
        // Otherwise (native, or not defined here): out through the invoker.
        let proto = self.dex.method_ref(method_index)?.2.clone();
        self.invoker.invoke(&class, &name, &proto, args).map_err(DalvikError::Invoke)
    }
}

/// Sign-extends the low `bits` of `v` to i32.
fn sign_extend(v: u32, bits: u32) -> i32 {
    let shift = 32 - bits;
    ((v << shift) as i32) >> shift
}

/// The six `if-test` comparisons, indexed by `op - 0x32` (eq,ne,lt,ge,gt,le).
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

/// The int binops, indexed by offset from the add opcode in each family
/// (add,sub,mul,div,rem,and,or,xor,shl,shr,ushr).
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

/// The literal int binops (add,rsub,mul,div,rem,and,or,xor,shl,shr,ushr); rsub is `lit - v`.
fn int_lit(kind: u8, v: i32, lit: i32, pc: usize) -> Result<i32> {
    Ok(match kind {
        1 => lit.wrapping_sub(v), // rsub-int
        _ => int_binop(if kind == 0 { 0 } else { kind }, v, lit, pc)?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dex::Dex;

    struct NoNatives;
    impl Invoker for NoNatives {
        fn invoke(&mut self, class: &str, name: &str, _: &Proto, _: &[i32]) -> std::result::Result<Option<i32>, String> {
            Err(format!("unexpected native {class}.{name}"))
        }
    }

    fn plugin() -> Option<Dex> {
        let path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../bench/dex/plugin.dex");
        Dex::parse(&std::fs::read(path).ok()?).ok()
    }

    #[test]
    fn runs_pure_arithmetic() {
        let Some(dex) = plugin() else {
            eprintln!("plugin.dex not built; skipped");
            return;
        };
        let mut inv = NoNatives;
        let mut interp = Interpreter::new(&dex, &mut inv);
        assert_eq!(interp.call_static("Lplugin/Orchestrator;", "add", &[20, 22]).unwrap(), Some(42));
    }

    /// The signing orchestrator: a bytecode loop that calls the native doCommand four times and
    /// folds the results. This is F10's shape — dex drives the native with no hand-written glue.
    struct FakeNative;
    impl Invoker for FakeNative {
        fn invoke(&mut self, class: &str, name: &str, _: &Proto, args: &[i32]) -> std::result::Result<Option<i32>, String> {
            match (class, name) {
                ("Lplugin/Orchestrator;", "doCommand") => Ok(Some(args[0] * 1000 + args[1])),
                _ => Err(format!("unexpected {class}.{name}")),
            }
        }
    }

    #[test]
    fn runs_loop_and_native_calls() {
        let Some(dex) = plugin() else {
            eprintln!("plugin.dex not built; skipped");
            return;
        };
        // Reference computed by hand from the Java: acc = acc*31 + doCommand(i+1, seed+i), i in 0..4.
        let expected = {
            let mut acc: i32 = 0;
            for i in 0..4 {
                let r = (i + 1) * 1000 + (5 + i);
                acc = acc.wrapping_mul(31).wrapping_add(r);
            }
            acc
        };
        let mut inv = FakeNative;
        let mut interp = Interpreter::new(&dex, &mut inv);
        assert_eq!(interp.call_static("Lplugin/Orchestrator;", "sign", &[5]).unwrap(), Some(expected));
        assert_eq!(expected, 31964946);
    }
}
