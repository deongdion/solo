//! Byte-for-byte parity with unidbg on libttEncrypt.so (TikTok's TTEncrypt). unidbg's own
//! TTEncryptWorker calls `ttEncrypt(new byte[16], 16)`; running the same input through unidbg
//! 0.9.10 (Unicorn2) on 32-bit prints the 22-byte result asserted below. This drives the real
//! native crypto end to end (load, init, JNI_OnLoad, RegisterNatives, the ss_encrypt pipeline),
//! so a divergence anywhere in the emulator or the Java bridge would change these bytes.

mod common;

use std::path::PathBuf;

use backend::Arch;
use runtime::{Emulator, Options, Profile, Value};

/// unidbg's output for 16 zero bytes, length 16 (TTEncrypt magic 7463 03 ...).
const EXPECTED: &str = "7463030000019fd0866aa0cbd0323933d2d2fc8c20ec";

fn resources() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../bench/work/unidbg/unidbg-android/src")
}

fn ttencrypt(arch: Arch) -> Option<String> {
    let (abi, lib) = if arch == Arch::Arm64 { ("arm64-v8a", "lib64") } else { ("armeabi-v7a", "lib") };
    let file = resources().join("test/resources/example_binaries").join(abi).join("libttEncrypt.so");
    let sdk = resources().join("main/resources/android/sdk23").join(lib);
    if !file.is_file() || !sdk.is_dir() {
        eprintln!("unidbg resources not present; skipped");
        return None;
    }
    let mut options = Options::new(arch);
    options.backend = common::backend();
    options.library_dirs = vec![sdk, file.parent().unwrap().to_path_buf()];
    options.kernel.echo_output = false;
    options.budget = 2_000_000_000;
    let mut emu = Emulator::new(options).expect("emulator");
    let libc = emu.load("libc.so").expect("libc");
    let parch = if arch == Arch::Arm64 { device::profile::Arch::Arm64 } else { device::profile::Arch::Arm32 };
    emu.install_device_profile(libc, Profile::nexus5x(parch)).expect("device profile");
    emu.load_and_init("libttEncrypt.so").unwrap_or_else(|e| panic!("load/init: {e}\n{}", emu.summary()));

    let data = emu.vm.new_bytes(&[0u8; 16]);
    emu.vm.pin(data);
    let class = "com/bytedance/frameworks/core/encrypt/TTEncryptUtils";
    let v = emu
        .call_static(class, "ttEncrypt", "([BI)[B", &[Value::Object(data), Value::Int(16)])
        .unwrap_or_else(|e| panic!("ttEncrypt: {e}\n{}", emu.summary()));
    let bytes = v.object().and_then(|id| emu.vm.bytes(id).map(|b| b.to_vec())).expect("byte[] result");
    Some(bytes.iter().map(|b| format!("{b:02x}")).collect())
}

#[test]
fn ttencrypt_arm32_matches_unidbg() {
    let Some(hex) = ttencrypt(Arch::Arm32) else { return };
    assert_eq!(hex, EXPECTED, "arm32 ttEncrypt diverged from unidbg");
}

#[test]
fn ttencrypt_arm64_matches_unidbg() {
    // The crypto is architecture-independent, so arm64 must produce the same ciphertext.
    let Some(hex) = ttencrypt(Arch::Arm64) else { return };
    assert_eq!(hex, EXPECTED, "arm64 ttEncrypt diverged from unidbg");
}
