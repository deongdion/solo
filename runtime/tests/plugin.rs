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
}

#[test]
fn plugin_arm64() {
    run(Arch::Arm64);
}

#[test]
fn plugin_arm32() {
    run(Arch::Arm32);
}
