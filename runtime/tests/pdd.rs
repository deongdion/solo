//! Drives libpdd_secure.so (Pinduoduo) DeviceNative.info(Context, long):String end to end on the
//! built-in Android framework models. The native collects device identity by calling back into
//! Context.getSystemService, Settings.Secure.getString, the Build fields, TelephonyManager,
//! Debug.isDebuggerConnected, UUID and String.replaceAll, then returns an encrypted blob. Running
//! under the default Stop policy, any framework callback the models do not answer fails the call,
//! so this asserts the whole callback surface is covered. There is no unidbg reference for this
//! library (unidbg ships no libpdd test), so the assertion is completion, not a fixed value.

mod common;

use std::path::PathBuf;

use backend::Arch;
use runtime::{Emulator, Options, Profile, Value};

fn resources() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../bench/work/unidbg/unidbg-android/src")
}

fn device_info(method: &str) -> Option<String> {
    // libpdd_secure.so ships only as a 32-bit (armeabi-v7a) library.
    let file = resources().join("test/resources/example_binaries/libpdd_secure.so");
    let sdk = resources().join("main/resources/android/sdk23/lib");
    if !file.is_file() || !sdk.is_dir() {
        eprintln!("unidbg resources not present; skipped");
        return None;
    }
    let mut options = Options::new(Arch::Arm32);
    options.backend = common::backend();
    options.library_dirs = vec![sdk, file.parent().unwrap().to_path_buf()];
    options.kernel.echo_output = false;
    options.budget = 2_000_000_000;
    let mut emu = Emulator::new(options).expect("emulator");
    let libc = emu.load("libc.so").expect("libc");
    emu.install_device_profile(libc, Profile::nexus5x(device::profile::Arch::Arm32)).expect("device profile");
    emu.load_and_init("libpdd_secure.so").unwrap_or_else(|e| panic!("load/init: {e}\n{}", emu.summary()));

    let ctx_class = emu.vm.class("android/app/Application");
    let context = emu.vm.new_object(ctx_class);
    emu.vm.pin(context);
    let class = "com/xunmeng/pinduoduo/secure/DeviceNative";
    let v = emu
        .call_static(class, method, "(Landroid/content/Context;J)Ljava/lang/String;", &[Value::Object(context), Value::Long(0)])
        .unwrap_or_else(|e| panic!("{method}: {e}\n{}", emu.summary()));
    // Nothing in the framework callback chain was left unhandled.
    assert!(emu.vm.unhandled.is_empty(), "unhandled JNI: {:?}", emu.vm.unhandled.keys().collect::<Vec<_>>());
    let s = v.object().and_then(|id| emu.vm.string(id)).expect("String result");
    Some(s)
}

#[test]
fn device_native_info_runs() {
    let Some(s) = device_info("info") else { return };
    assert!(!s.is_empty(), "device info is empty");
}

#[test]
fn device_native_info2_runs() {
    let Some(s) = device_info("info2") else { return };
    assert!(!s.is_empty(), "device info2 is empty");
}
