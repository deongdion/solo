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
use runtime::{ClockMode, Emulator, Options, Profile, Value};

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
    // Fixed clock and seed (F19) plus the per-Vm UUID counter make the device blob reproducible,
    // so the test can pin the exact bytes instead of only asserting non-empty.
    options.kernel.clock = ClockMode::Fixed { start_ns: 1_700_000_000_000_000_000, step_ns: 1_000_000 };
    options.kernel.random_seed = Some(0x5eed_1234_5678_9abc);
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

// The exact blobs the native returns for the fixed device (nexus5x Arm32), clock and seed above.
// Identical on dynarmic and unicorn, so they double as a cross-backend parity check; regenerate
// only when a deliberate change to the device models or profile is expected to move them.
const INFO: &str = "2ae3Ank7wqAH/hJGom3tdSfTxjzVPzpgpvloZGgJG5eI3PP90jNSJjrSmDDwaKb3fb8q7ssYTwAU34Vrq/W1RgEEbgmEvP+0kqbnVf/i1RRQwhwpkakHzergoK8jEyotFQZB47xbK/KelAo4TZqbHmAPK59YsgWoyhwMI9Pp+CXNLRHvCKPQyCfmCU+5Apw/NHRQbk7E5YczWDHWfzObT0Wuzahgx8nBp9TSz1sxu64g7Det60ha87BdBvuqdd94J9taSb+dYkCZcV6E+9oPbH/WGt5UVcChDfNHJ6b8zP6HH8iHchJahavkGWHUAi0+64BSuy91NsNvFmdVdGylWibVNJSlIUFFa6AgRYKkZXm87wS7Re0em7ChwvQto1wAAmGPQ8h2d0hiDgmFT92tfgrPQ==";
const INFO2: &str = "2afHAkM15P6rOkZcdqiktdhqcI91s6/6vZtmanMSvquBhbQmlxODsdDgMtNJGDyvfuoCdH/atOoBFmUn3rEN2T7m8VhEWhKjOX8J0kh0ucjFu+SFnx+SuGkp2xPqMqQompKjHoyc+3d9LUom56gWbUEsN76+Vfe0XdnbPFfsV1dJO7WkNSljGbyev5i7+a52OPor72J2W2hRK/tlpLo4LkFOXKJqgaHF2eC8fvMrKyW5BtuWxj+oiy6wDHAXpZVTZBG57IfAeIqfkxzovEFE2+x3Hj3hKUGZHjVf5jlKKiy5J3srT+P0QZeHYdD+BcuZHsvlwdX8/R9ng5oXuyXkGqzT2rf0V7sHmTIuuYDDEK2dgukhmlIrHziimM47JMMClh5BxXKdKwtmZZrZF5xQWALPA==";

#[test]
fn device_native_info_runs() {
    let Some(s) = device_info("info") else { return };
    assert_eq!(s, INFO);
}

#[test]
fn device_native_info2_runs() {
    let Some(s) = device_info("info2") else { return };
    assert_eq!(s, INFO2);
}
