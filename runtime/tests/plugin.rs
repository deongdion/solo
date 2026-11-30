//! F10 end to end: a dex loaded from memory drives a native in a loaded library through the JNI
//! layer. bench/dex/plugin.dex has `Orchestrator.sign`, a bytecode loop that calls the native
//! `Orchestrator.doCommand`; bench/dex/libplugin.so exports `Java_plugin_Orchestrator_doCommand`
//! (returns cmd*1000+arg). The interpreter runs the loop and each doCommand executes as real ARM
//! code in the emulator — no hand-written orchestration.

mod common;

use std::path::PathBuf;

use backend::Arch;
use runtime::{Dex, Emulator, Options, Value};

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("..")
}

fn setup(arch: Arch) -> Option<Emulator> {
    let dir = if arch == Arch::Arm64 { "arm64" } else { "arm32" };
    let lib = root().join("bench/dex").join(dir).join("libplugin.so");
    if !lib.is_file() {
        eprintln!("bench/dex/libplugin.so not built; skipped");
        return None;
    }
    let mut options = Options::new(arch);
    options.backend = common::backend();
    options.kernel.echo_output = false;
    options.budget = 200_000_000;
    let mut emu = Emulator::new(options).unwrap();
    // The library implementing the dex's native methods must be loaded first; doCommand is an
    // exported Java_ symbol, so no RegisterNatives/JNI_OnLoad is needed for this fixture.
    emu.load(lib.to_str().unwrap()).unwrap_or_else(|e| panic!("load libplugin: {e}"));
    Some(emu)
}

fn run(arch: Arch) {
    let Some(mut emu) = setup(arch) else { return };
    let bytes = std::fs::read(root().join("bench/dex/plugin.dex")).unwrap();
    let dex = Dex::parse(&bytes).expect("parse plugin.dex");

    // sign(5): acc = acc*31 + doCommand(i+1, 5+i) for i in 0..4, with doCommand = cmd*1000+arg.
    let result = emu
        .run_dex_static(&dex, "Lplugin/Orchestrator;", "sign", &[Value::Int(5)])
        .unwrap_or_else(|e| panic!("{e}\n{}", emu.summary()));
    assert_eq!(result.unwrap().as_i32(), 31964946, "dex-driven native orchestration");

    // A pure-bytecode method needs no native at all.
    let add = emu.run_dex_static(&dex, "Lplugin/Orchestrator;", "add", &[Value::Int(20), Value::Int(22)]).unwrap();
    assert_eq!(add.unwrap().as_i32(), 42);

    // transform(byte[]): each byte passes through the native; out[i] = (byte)((in[i]&0xff)*1000+i).
    // The dex allocates the result byte[] in the VM heap and we read it back.
    let input = emu.vm.new_bytes(&[1, 2, 3]);
    emu.vm.pin(input);
    let out = emu
        .run_dex_static(&dex, "Lplugin/Orchestrator;", "transform", &[Value::Object(input)])
        .unwrap_or_else(|e| panic!("{e}\n{}", emu.summary()))
        .expect("byte[] result")
        .object()
        .expect("object");
    let bytes = emu.vm.bytes(out).unwrap();
    assert_eq!(bytes, vec![1000u32 as u8, 2001u32 as u8, 3002u32 as u8]);

    // digest(byte[]): a 64-bit rolling hash folding the native results; exercises long registers,
    // long arithmetic and int-to-long widening, returned as a Value::Long.
    let data = emu.vm.new_bytes(&[1, 2, 3]);
    emu.vm.pin(data);
    let expected = {
        let mut h: i64 = 1125899906842597;
        for i in 0..3i32 {
            h = h.wrapping_mul(31).wrapping_add(((i + 1) * 1000 + i) as i64);
        }
        h
    };
    let digest = emu
        .run_dex_static(&dex, "Lplugin/Orchestrator;", "digest", &[Value::Object(data)])
        .unwrap_or_else(|e| panic!("{e}\n{}", emu.summary()));
    assert_eq!(digest.unwrap().as_i64(), expected);

    // collect(byte[]): allocates a dex-defined Accumulator, calls its instance methods and reads
    // its field. Exercises new-instance, invoke-direct <init>, invoke-virtual and iget/iput.
    let data = emu.vm.new_bytes(&[1, 2, 3]);
    emu.vm.pin(data);
    let collect = emu
        .run_dex_static(&dex, "Lplugin/Orchestrator;", "collect", &[Value::Object(data)])
        .unwrap_or_else(|e| panic!("{e}\n{}", emu.summary()));
    assert_eq!(collect.unwrap().as_i32(), 6003); // 1000 + 2001 + 3002

    // label(int): builds "cmd-" + doCommand(n,0) with the VM's StringBuilder/String models driven
    // from bytecode (new-instance + <init> + append + toString routed through the VM handler).
    let label = emu
        .run_dex_static(&dex, "Lplugin/Orchestrator;", "label", &[Value::Int(7)])
        .unwrap_or_else(|e| panic!("{e}\n{}", emu.summary()))
        .expect("String result")
        .object()
        .expect("object");
    assert_eq!(emu.vm.string(label).as_deref(), Some("cmd-7000")); // doCommand(7,0) = 7000

    // reverse(String): a String in and out, read through String.length/charAt and rebuilt with
    // StringBuilder — the model methods a plugin uses to canonicalize its input, from bytecode.
    let input = emu.vm.new_string("abc123");
    emu.vm.pin(input);
    let reversed = emu
        .run_dex_static(&dex, "Lplugin/Orchestrator;", "reverse", &[Value::Object(input)])
        .unwrap_or_else(|e| panic!("{e}\n{}", emu.summary()))
        .expect("String result")
        .object()
        .expect("object");
    assert_eq!(emu.vm.string(reversed).as_deref(), Some("321cba"));

    // withBase(7): base is a config constant set in <clinit> (1000), calls a counter bumped at run
    // time. Exercises class init, sget and sput. 1000 + doCommand(7,0) + calls(=1) = 8001.
    let with_base = emu
        .run_dex_static(&dex, "Lplugin/Orchestrator;", "withBase", &[Value::Int(7)])
        .unwrap_or_else(|e| panic!("{e}\n{}", emu.summary()));
    assert_eq!(with_base.unwrap().as_i32(), 8001);

    // guarded(n): try/catch around the native. guarded(5) runs doCommand(5,0) = 5000; guarded(-1)
    // throws IllegalStateException, which the catch turns into -1. Exercises new-instance/throw of
    // an exception model, the try/catch table, move-exception and instance_of matching.
    let ok = emu.run_dex_static(&dex, "Lplugin/Orchestrator;", "guarded", &[Value::Int(5)]).unwrap_or_else(|e| panic!("{e}\n{}", emu.summary()));
    assert_eq!(ok.unwrap().as_i32(), 5000);
    let caught = emu.run_dex_static(&dex, "Lplugin/Orchestrator;", "guarded", &[Value::Int(-1)]).unwrap_or_else(|e| panic!("{e}\n{}", emu.summary()));
    assert_eq!(caught.unwrap().as_i32(), -1);

    // widen(byte[]): an int[] result (new-array [I, aput-int, aget-byte), full 32-bit values kept.
    let data = emu.vm.new_bytes(&[1, 2, 3]);
    emu.vm.pin(data);
    let widen = emu
        .run_dex_static(&dex, "Lplugin/Orchestrator;", "widen", &[Value::Object(data)])
        .unwrap_or_else(|e| panic!("{e}\n{}", emu.summary()))
        .expect("int[] result")
        .object()
        .expect("object");
    let ints = match emu.vm.array(widen) {
        Some(runtime::javavm::Array::Int(v)) => v.clone(),
        other => panic!("not an int[]: {other:?}"),
    };
    assert_eq!(ints, vec![1000, 2001, 3002]);

    // names(3): a String[] (new-array of a reference type, aput-object), each built from a native.
    let names = emu
        .run_dex_static(&dex, "Lplugin/Orchestrator;", "names", &[Value::Int(3)])
        .unwrap_or_else(|e| panic!("{e}\n{}", emu.summary()))
        .expect("String[] result")
        .object()
        .expect("object");
    let elements = match emu.vm.array(names) {
        Some(runtime::javavm::Array::Object(v)) => v.clone(),
        other => panic!("not an object[]: {other:?}"),
    };
    let texts: Vec<String> = elements.iter().map(|&e| emu.vm.string(e.expect("element")).expect("string")).collect();
    assert_eq!(texts, ["cmd-0", "cmd-1000", "cmd-2000"]);

    // boxed(byte[], tag): a dex object with a wide field (iget/iput-wide) and a reference field
    // (iput-object, then iget-object read back through String.length). 6003 + len("xy") = 6005.
    let data = emu.vm.new_bytes(&[1, 2, 3]);
    emu.vm.pin(data);
    let tag = emu.vm.new_string("xy");
    emu.vm.pin(tag);
    let boxed = emu
        .run_dex_static(&dex, "Lplugin/Orchestrator;", "boxed", &[Value::Object(data), Value::Object(tag)])
        .unwrap_or_else(|e| panic!("{e}\n{}", emu.summary()));
    assert_eq!(boxed.unwrap().as_i64(), 6005);

    // favg(byte[]): float arithmetic internally (int-to-float, add-float, div-float, float-to-int).
    // sum = 1000+2001+3002 = 6003; 6003 / 3 = 2001.0 -> 2001.
    let data = emu.vm.new_bytes(&[1, 2, 3]);
    emu.vm.pin(data);
    let favg = emu
        .run_dex_static(&dex, "Lplugin/Orchestrator;", "favg", &[Value::Object(data)])
        .unwrap_or_else(|e| panic!("{e}\n{}", emu.summary()));
    assert_eq!(favg.unwrap().as_i32(), 2001);

    // dscale(4): double arithmetic (int-to-double, mul-double, add-double, double-to-int).
    // doCommand(4,0) = 4000; 4000 * 2.5 + 0.5 = 10000.5 -> 10000.
    let dscale = emu
        .run_dex_static(&dex, "Lplugin/Orchestrator;", "dscale", &[Value::Int(4)])
        .unwrap_or_else(|e| panic!("{e}\n{}", emu.summary()));
    assert_eq!(dscale.unwrap().as_i32(), 10000);

    // dispatch(cmd): a dense switch (packed-switch) routing to a native call. dispatch(2) ->
    // doCommand(30,2) = 30002; a key with no case takes the default, -1.
    let d2 = emu.run_dex_static(&dex, "Lplugin/Orchestrator;", "dispatch", &[Value::Int(2)]).unwrap_or_else(|e| panic!("{e}\n{}", emu.summary()));
    assert_eq!(d2.unwrap().as_i32(), 30002);
    let d_def = emu.run_dex_static(&dex, "Lplugin/Orchestrator;", "dispatch", &[Value::Int(5)]).unwrap_or_else(|e| panic!("{e}\n{}", emu.summary()));
    assert_eq!(d_def.unwrap().as_i32(), -1);

    // classify(n): sparse, non-contiguous keys (sparse-switch). classify(100) = 200; a miss -> 0.
    let c = emu.run_dex_static(&dex, "Lplugin/Orchestrator;", "classify", &[Value::Int(100)]).unwrap_or_else(|e| panic!("{e}\n{}", emu.summary()));
    assert_eq!(c.unwrap().as_i32(), 200);
    let c_def = emu.run_dex_static(&dex, "Lplugin/Orchestrator;", "classify", &[Value::Int(7)]).unwrap_or_else(|e| panic!("{e}\n{}", emu.summary()));
    assert_eq!(c_def.unwrap().as_i32(), 0);

    // wide6(10): a six-argument call compiles to invoke-static/range. 10+11+12+13+14+15 = 75.
    let w6 = emu.run_dex_static(&dex, "Lplugin/Orchestrator;", "wide6", &[Value::Int(10)]).unwrap_or_else(|e| panic!("{e}\n{}", emu.summary()));
    assert_eq!(w6.unwrap().as_i32(), 75);

    // catchNpe(null): array-length on a null array raises a NullPointerException the dex catches ->
    // 42 (a fault turned into a catchable Java exception, not a hard stop).
    let npe = emu.run_dex_static(&dex, "Lplugin/Orchestrator;", "catchNpe", &[Value::from_object(None)]).unwrap_or_else(|e| panic!("{e}\n{}", emu.summary()));
    assert_eq!(npe.unwrap().as_i32(), 42);

    // catchAioobe([1,2,3]): data[100] raises a catchable ArrayIndexOutOfBoundsException -> 7.
    let data = emu.vm.new_bytes(&[1, 2, 3]);
    emu.vm.pin(data);
    let aioobe = emu.run_dex_static(&dex, "Lplugin/Orchestrator;", "catchAioobe", &[Value::Object(data)]).unwrap_or_else(|e| panic!("{e}\n{}", emu.summary()));
    assert_eq!(aioobe.unwrap().as_i32(), 7);
}

/// The real F10 shape: the dex is not read from disk by the host but lies in guest memory (as a
/// plugin that decrypted it would leave it), and is parsed straight from there.
fn from_memory(arch: Arch) {
    let dir = if arch == Arch::Arm64 { "arm64" } else { "arm32" };
    let lib = root().join("bench/dex").join(dir).join("libplugin.so");
    let sdk = root().join("bench/work/unidbg/unidbg-android/src/main/resources/android").join("sdk23").join(if arch == Arch::Arm64 { "lib64" } else { "lib" });
    if !lib.is_file() || !sdk.is_dir() {
        eprintln!("fixtures or sdk23 not present; skipped");
        return;
    }
    let mut options = Options::new(arch);
    options.backend = common::backend();
    options.kernel.echo_output = false;
    options.budget = 200_000_000;
    options.library_dirs = vec![sdk];
    let mut emu = Emulator::new(options).unwrap();
    let libc = emu.load("libc.so").unwrap();
    emu.load(lib.to_str().unwrap()).unwrap();

    // Place the dex bytes in guest memory via the guest's own malloc, then parse from there.
    let dex_bytes = std::fs::read(root().join("bench/dex/plugin.dex")).unwrap();
    let malloc = emu.symbol(libc, "malloc").unwrap();
    let buf = emu.call(malloc, &[dex_bytes.len() as u64]).unwrap();
    emu.cpu.memory_mut().write(buf, &dex_bytes).unwrap();

    let dex = emu.load_dex(buf, dex_bytes.len()).expect("parse dex from guest memory");
    let r = emu.run_dex_static(&dex, "Lplugin/Orchestrator;", "sign", &[Value::Int(5)]).unwrap_or_else(|e| panic!("{e}\n{}", emu.summary()));
    assert_eq!(r.unwrap().as_i32(), 31964946);
}

/// The dex's native is bound at load time by `JNI_OnLoad` through `RegisterNatives` (libpluginreg.so)
/// instead of an exported `Java_` symbol (libplugin.so) — the way a protected library really binds.
/// Running `JNI_OnLoad`, then the dex, proves the interpreter's native out-calls resolve a
/// RegisterNatives binding, not only a `Java_` export.
fn via_register_natives(arch: Arch) {
    let dir = if arch == Arch::Arm64 { "arm64" } else { "arm32" };
    let lib = root().join("bench/dex").join(dir).join("libpluginreg.so");
    if !lib.is_file() {
        eprintln!("bench/dex/libpluginreg.so not built; skipped");
        return;
    }
    let mut options = Options::new(arch);
    options.backend = common::backend();
    options.kernel.echo_output = false;
    options.budget = 200_000_000;
    options.library_dirs = vec![lib.parent().unwrap().to_path_buf()];
    let mut emu = Emulator::new(options).unwrap();
    // load_and_init runs JNI_OnLoad, which binds doCommand through RegisterNatives.
    emu.load_and_init("libpluginreg.so").unwrap_or_else(|e| panic!("load/init libpluginreg: {e}\n{}", emu.summary()));
    let natives = emu.registered_natives();
    assert!(
        natives.iter().any(|(c, m, _)| c == "plugin/Orchestrator" && m.starts_with("doCommand")),
        "doCommand was not bound by RegisterNatives: {natives:?}"
    );
    // The same orchestration as `run`, now driving a RegisterNatives-bound native.
    let bytes = std::fs::read(root().join("bench/dex/plugin.dex")).unwrap();
    let dex = Dex::parse(&bytes).unwrap();
    let r = emu.run_dex_static(&dex, "Lplugin/Orchestrator;", "sign", &[Value::Int(5)]).unwrap_or_else(|e| panic!("{e}\n{}", emu.summary()));
    assert_eq!(r.unwrap().as_i32(), 31964946, "dex driven through a RegisterNatives-bound native");
}

#[test]
fn plugin_via_register_natives_arm64() {
    via_register_natives(Arch::Arm64);
}

#[test]
fn plugin_via_register_natives_arm32() {
    via_register_natives(Arch::Arm32);
}

#[test]
fn plugin_from_memory_arm64() {
    from_memory(Arch::Arm64);
}

#[test]
fn plugin_from_memory_arm32() {
    from_memory(Arch::Arm32);
}

#[test]
fn plugin_arm64() {
    run(Arch::Arm64);
}

#[test]
fn plugin_arm32() {
    run(Arch::Arm32);
}
