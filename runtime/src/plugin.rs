//! Running a plugin dex against the emulator (F10): the glue that lets the Dalvik interpreter
//! (`javavm::dalvik`) call the natives bound in a loaded library through the same JNI layer the
//! host uses. A signing plugin's orchestration lives in a dex decrypted into memory at run time;
//! with this, that dex drives `doCommandNative` directly, with no hand-written reconstruction of
//! which commands it would have issued.

use javavm::dalvik::{Interpreter, Invoker};
use javavm::dex::{Dex, Proto};

use crate::{Emulator, Error, Value};

/// Bridges the interpreter's out-calls to the emulator: a native method the dex declares is
/// resolved in the loaded library (a `RegisterNatives` binding or an exported `Java_` symbol) and
/// run through `call_static`, exactly as a host-made JNI call would be.
struct EmuInvoker<'a> {
    emu: &'a mut Emulator,
    dex: &'a Dex,
}

impl Invoker for EmuInvoker<'_> {
    fn invoke(&mut self, class: &str, name: &str, proto: &Proto, args: &[i32]) -> Result<Option<i32>, String> {
        let descriptor = method_descriptor(self.dex, proto).map_err(|e| e.to_string())?;
        // "Lplugin/Orchestrator;" -> "plugin/Orchestrator"
        let internal = class.strip_prefix('L').and_then(|c| c.strip_suffix(';')).unwrap_or(class);
        let values: Vec<Value> = args.iter().map(|&a| Value::Int(a)).collect();
        match self.emu.call_static(internal, name, &descriptor, &values) {
            Ok(Value::Void) => Ok(None),
            Ok(v) => Ok(Some(v.as_i32())),
            Err(e) => Err(e.to_string()),
        }
    }
}

/// The JVM method descriptor for a dex prototype, e.g. `(II)I`, built from the dex's type pool.
fn method_descriptor(dex: &Dex, proto: &Proto) -> Result<String, javavm::dex::DexError> {
    let mut s = String::from("(");
    for &p in &proto.params {
        s.push_str(dex.type_name(p)?);
    }
    s.push(')');
    s.push_str(dex.type_name(proto.return_type)?);
    Ok(s)
}

impl Emulator {
    /// Runs a static method of a dex loaded into memory, interpreting its bytecode and calling the
    /// natives it invokes in the already-loaded library (F10). Integer arguments and result only
    /// (the plugin orchestration this targets is integer-valued); a void method returns `None`.
    ///
    /// `class` is the dex class descriptor (`Lplugin/Orchestrator;`). The library that implements
    /// the dex's native methods must already be loaded (and its `JNI_OnLoad` run if it binds
    /// through `RegisterNatives`).
    pub fn run_dex_static(&mut self, dex: &Dex, class: &str, name: &str, args: &[i32]) -> Result<Option<i32>, Error> {
        let mut invoker = EmuInvoker { emu: self, dex };
        let mut interp = Interpreter::new(dex, &mut invoker);
        interp.call_static(class, name, args).map_err(|e| Error::Plugin(e.to_string()))
    }
}
