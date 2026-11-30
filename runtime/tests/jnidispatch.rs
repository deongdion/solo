//! Loads libjnidispatch.so (JNA) and runs JNI_OnLoad on the built-in Java models alone. JNA's
//! JNI_OnLoad reads the primitive-type Class fields (Void.TYPE, ...) and System.getProperty; this
//! checks both are answered, so JNA — a dependency of many apps — loads with nothing unhandled.

mod common;

use std::path::PathBuf;

use backend::Arch;
use runtime::{Emulator, Options};

fn resources() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../bench/work/unidbg/unidbg-android/src")
}

fn check(arch: Arch) {
    let (abi, lib) = if arch == Arch::Arm64 { ("arm64-v8a", "lib64") } else { ("armeabi-v7a", "lib") };
    let file = resources().join("test/resources/example_binaries").join(abi).join("libjnidispatch.so");
    let sdk = resources().join("main/resources/android/sdk23").join(lib);
    if !file.is_file() || !sdk.is_dir() {
        eprintln!("unidbg resources not present; skipped");
        return;
    }
    let mut options = Options::new(arch);
    options.backend = common::backend();
    options.library_dirs = vec![sdk];
    options.kernel.echo_output = false;
    options.budget = 2_000_000_000;
    let mut emu = Emulator::new(options).expect("emulator");
    let module = match emu.load(file.to_str().unwrap()) {
        Ok(m) => m,
        Err(e) => panic!("load: {e}\n{}", emu.summary()),
    };
    let version = emu.call_jni_onload(module).unwrap_or_else(|e| panic!("JNI_OnLoad: {e}\n{}", emu.summary()));
    assert_eq!(version, Some(0x10004), "JNI_OnLoad version (JNI_VERSION_1_4)");
    assert!(emu.vm.unhandled.is_empty(), "unhandled JNI: {:?}", emu.vm.unhandled.keys().collect::<Vec<_>>());
    let summary = emu.summary();
    assert!(summary.unresolved_symbols.is_empty(), "unresolved: {:?}", summary.unresolved_symbols);
    assert!(summary.missing_libraries.is_empty(), "missing libraries: {:?}", summary.missing_libraries);
}

#[test]
fn jnidispatch_arm64() {
    check(Arch::Arm64);
}

#[test]
fn jnidispatch_arm32() {
    check(Arch::Arm32);
}
