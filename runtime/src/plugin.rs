//! Running a plugin dex against the emulator (F10): the glue that lets the Dalvik interpreter
//! (`javavm::dalvik`) call the natives bound in a loaded library through the same JNI layer the
//! host uses, and back its arrays and strings with the VM heap. A signing plugin's orchestration
//! lives in a dex decrypted into memory at run time; with this, that dex drives `doCommandNative`
//! directly, with no hand-written reconstruction of which commands it would have issued.

use javavm::dalvik::{CallError, Interpreter, Runtime, Slot};
use javavm::dex::Dex;

use crate::{Emulator, Error, ObjectId, Value};

/// Bridges the interpreter's effects to the emulator: a native is resolved in the loaded library
/// and run through `call_static`, and arrays and strings live in the VM heap. Objects the
/// interpreter creates are pinned for the run, so a native call that triggers a GC does not
/// collect an array the bytecode still holds in a register (the interpreter's registers are roots
/// the VM does not otherwise know about).
struct EmuRuntime<'a> {
    emu: &'a mut Emulator,
    pinned: &'a mut Vec<ObjectId>,
}

impl EmuRuntime<'_> {
    fn pin(&mut self, id: ObjectId) -> ObjectId {
        self.emu.vm.pin(id);
        self.pinned.push(id);
        id
    }
}

impl Runtime for EmuRuntime<'_> {
    fn invoke(&mut self, class: &str, name: &str, descriptor: &str, args: &[Slot]) -> Result<Option<Slot>, CallError> {
        let internal = class.strip_prefix('L').and_then(|c| c.strip_suffix(';')).unwrap_or(class);
        let values: Vec<Value> = args.iter().map(slot_to_value).collect();
        returned(self.emu.call_static(internal, name, descriptor, &values))
    }
    fn invoke_instance(&mut self, this: ObjectId, class: &str, name: &str, descriptor: &str, args: &[Slot]) -> Result<Option<Slot>, CallError> {
        // java.lang.Object's constructor does nothing observable; a dex <init> chain bottoms out
        // here, and the VM has no model for it, so treat it as a no-op.
        if class == "Ljava/lang/Object;" && name == "<init>" {
            return Ok(None);
        }
        let internal = class.strip_prefix('L').and_then(|c| c.strip_suffix(';')).unwrap_or(class).to_string();
        let values: Vec<Value> = args.iter().map(slot_to_value).collect();
        // A guest-native instance method (bound in the library) runs through call_method, the same
        // JNI path the host uses. A method with no native — the VM's built-in models (String,
        // StringBuilder, boxed primitives, collections, …), the way a plugin builds a token —
        // runs through the VM handler, with <init> dispatched as a constructor so a model sets up
        // its backing data on `this`.
        if self.emu.find_native(&internal, name, descriptor, false, Some(this)).is_some() {
            return returned(self.emu.call_method(this, &internal, name, descriptor, &values));
        }
        let kind = if name == "<init>" { javavm::CallKind::Constructor } else { javavm::CallKind::Virtual };
        let class_id = self.emu.vm.class(&internal);
        let index = self.emu.vm.method_id(class_id, name, descriptor, false).ok_or_else(|| CallError::Fatal(format!("bad descriptor {descriptor}")))?;
        let method = self.emu.vm.method(index).ok_or_else(|| CallError::Fatal("no such method".into()))?.clone();
        // The JNI call path coerces arguments to the declared parameter types as it reads them; a
        // direct handler call must do the same, so a model sees e.g. append(C) with a Value::Char
        // rather than the raw int the interpreter holds in the register.
        let values: Vec<Value> = values.into_iter().zip(&method.sig.params).map(|(v, t)| v.coerce(t)).collect();
        let result = self.emu.vm.invoke(kind, &method, Some(this), &values).map_err(|e| CallError::Fatal(e.to_string()))?;
        if let Some(exc) = self.emu.vm.pending.take() {
            return Err(CallError::Throw(exc));
        }
        Ok(match result {
            _ if kind == javavm::CallKind::Constructor => None,
            Value::Void => None,
            v => Some(value_to_slot(v)),
        })
    }
    fn instance_of(&mut self, obj: ObjectId, class_descriptor: &str) -> bool {
        let internal = class_descriptor.strip_prefix('L').and_then(|c| c.strip_suffix(';')).unwrap_or(class_descriptor);
        let Some(obj_class) = self.emu.vm.heap.get(obj).map(|o| o.class) else {
            return false;
        };
        match self.emu.vm.find_class(internal) {
            Some(target) => self.emu.vm.is_assignable(obj_class, target),
            None => false,
        }
    }
    fn new_instance(&mut self, class: &str) -> Result<ObjectId, String> {
        let internal = class.strip_prefix('L').and_then(|c| c.strip_suffix(';')).unwrap_or(class);
        let cls = self.emu.vm.class(internal);
        let id = self.emu.vm.new_object(cls);
        Ok(self.pin(id))
    }
    fn iget_int(&mut self, obj: ObjectId, field: &str) -> Result<i32, String> {
        Ok(self.emu.vm.heap.get(obj).and_then(|o| o.fields.get(field)).map(|v| v.as_i32()).unwrap_or(0))
    }
    fn iput_int(&mut self, obj: ObjectId, field: &str, value: i32) -> Result<(), String> {
        self.emu.vm.heap.get_mut(obj).ok_or("no object")?.fields.insert(field.into(), Value::Int(value));
        Ok(())
    }
    fn new_byte_array(&mut self, len: i32) -> Result<ObjectId, String> {
        let id = self.emu.vm.new_bytes(&vec![0u8; len.max(0) as usize]);
        Ok(self.pin(id))
    }
    fn array_length(&mut self, array: ObjectId) -> Result<i32, String> {
        self.emu.vm.array(array).map(|a| a.len() as i32).ok_or_else(|| "not an array".into())
    }
    fn aget_byte(&mut self, array: ObjectId, index: i32) -> Result<i32, String> {
        let bytes = self.emu.vm.bytes(array).ok_or("not a byte[]")?;
        bytes.get(index as usize).map(|&b| b as i8 as i32).ok_or_else(|| format!("index {index} out of bounds"))
    }
    fn aput_byte(&mut self, array: ObjectId, index: i32, value: i32) -> Result<(), String> {
        match self.emu.vm.array_mut(array) {
            Some(javavm::heap::Array::Byte(v)) => {
                *v.get_mut(index as usize).ok_or_else(|| format!("index {index} out of bounds"))? = value as i8;
                Ok(())
            }
            _ => Err("not a byte[]".into()),
        }
    }
    fn new_string(&mut self, text: &str) -> Result<ObjectId, String> {
        let id = self.emu.vm.new_string(text);
        Ok(self.pin(id))
    }
}

/// Maps a JNI call result to the interpreter's: a thrown Java exception becomes a catchable
/// `CallError::Throw` carrying the exception object, any other error a fatal.
fn returned(r: Result<Value, Error>) -> Result<Option<Slot>, CallError> {
    match r {
        Ok(Value::Void) => Ok(None),
        Ok(v) => Ok(Some(value_to_slot(v))),
        Err(Error::JavaException { exception, .. }) => Err(CallError::Throw(exception)),
        Err(e) => Err(CallError::Fatal(e.to_string())),
    }
}

fn slot_to_value(s: &Slot) -> Value {
    match *s {
        Slot::Int(i) => Value::Int(i),
        Slot::Wide(w) => Value::Long(w),
        Slot::Obj(o) => Value::from_object(o),
    }
}

fn value_to_slot(v: Value) -> Slot {
    match v {
        Value::Long(w) => Slot::Wide(w),
        Value::Object(_) => match v.object() {
            Some(id) => Slot::Obj(Some(id)),
            None => Slot::Obj(None),
        },
        _ => Slot::Int(v.as_i32()),
    }
}

impl Emulator {
    /// Parses a dex straight from guest memory — the F10 scenario, where a plugin decrypts its dex
    /// into a buffer at run time (an `InMemoryDexClassLoader`). `addr`/`len` is that buffer in the
    /// guest address space; the bytes are read out and parsed. The returned `Dex` is independent of
    /// the buffer, so the guest may free or overwrite it afterwards.
    pub fn load_dex(&mut self, addr: u64, len: usize) -> Result<Dex, Error> {
        let bytes = self.cpu.memory().read_vec(addr, len).map_err(|e| Error::Plugin(format!("reading dex at {addr:#x}: {e}")))?;
        Dex::parse(&bytes).map_err(|e| Error::Plugin(e.to_string()))
    }

    /// Runs a static method of a dex loaded into memory, interpreting its bytecode and calling the
    /// natives it invokes in the already-loaded library (F10). Arguments and the result are
    /// `Value`s (integers and object references such as `byte[]`); a void method returns `None`.
    ///
    /// `class` is the dex class descriptor (`Lplugin/Orchestrator;`). The library implementing the
    /// dex's native methods must already be loaded (and its `JNI_OnLoad` run if it binds through
    /// `RegisterNatives`). Object arguments and any objects the bytecode creates are pinned for the
    /// duration, so a native call that collects the heap cannot free them mid-run.
    pub fn run_dex_static(&mut self, dex: &Dex, class: &str, name: &str, args: &[Value]) -> Result<Option<Value>, Error> {
        let mut pinned: Vec<ObjectId> = Vec::new();
        let slots: Vec<Slot> = args
            .iter()
            .map(|v| match v.object() {
                Some(id) => {
                    self.vm.pin(id);
                    pinned.push(id);
                    Slot::Obj(Some(id))
                }
                None => Slot::Int(v.as_i32()),
            })
            .collect();
        let result = {
            let mut rt = EmuRuntime { emu: self, pinned: &mut pinned };
            let mut interp = Interpreter::new(dex, &mut rt);
            interp.call_static(class, name, &slots)
        };
        for id in &pinned {
            self.vm.unpin(*id);
        }
        let slot = result.map_err(|e| Error::Plugin(e.to_string()))?;
        Ok(slot.map(|s| slot_to_value(&s)))
    }
}
