//! Loads a real `.so` and reports what the runtime could not handle: unhandled syscalls, missing
//! libraries, unresolved symbols, unhandled JNI, missing files/properties. A measurement tool for
//! finding concrete gaps to close against real protected libraries, not a test.
//!
//! Usage: `cargo run -p runtime --example probe -- <arm64|arm32> <lib.so> [extra_lib_dir ...]`.
//! libc.so and the target's own directory are on the search path; sdk23 is added automatically.

use std::path::PathBuf;

use backend::Arch;
use device::Profile;
use runtime::{Emulator, Options};

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.len() < 3 {
        eprintln!("usage: probe <arm64|arm32> <lib.so> [extra_lib_dir ...]");
        std::process::exit(2);
    }
    let arch = if args[1] == "arm32" { Arch::Arm32 } else { Arch::Arm64 };
    let target = PathBuf::from(&args[2]);
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("..");
    let sdk = root
        .join("bench/work/unidbg/unidbg-android/src/main/resources/android/sdk23")
        .join(if arch == Arch::Arm64 { "lib64" } else { "lib" });

    let mut dirs = vec![sdk];
    if let Some(parent) = target.parent() {
        dirs.push(parent.to_path_buf());
    }
    dirs.extend(args[3..].iter().map(PathBuf::from));

    let mut options = Options::new(arch);
    options.library_dirs = dirs;
    options.kernel.echo_output = false;
    options.budget = 2_000_000_000;
    let mut emu = Emulator::new(options).expect("emulator");

    // libc first so the target's libc imports resolve; its own init runs here too.
    let libc = match emu.load("libc.so") {
        Ok(m) => Some(m),
        Err(e) => {
            eprintln!("note: libc.so did not load cleanly: {e}");
            None
        }
    };
    // Install a device profile as real usage does, so property reads and /proc/cpuinfo are
    // answered from it rather than showing as probe artifacts.
    if let Some(libc) = libc {
        let parch = if arch == Arch::Arm64 { device::profile::Arch::Arm64 } else { device::profile::Arch::Arm32 };
        emu.install_device_profile(libc, Profile::nexus5x(parch)).expect("device profile");
    }

    let name = target.file_name().unwrap().to_string_lossy().into_owned();
    println!("== probing {name} ({arch:?}) ==");
    match emu.load_and_init(&name) {
        Ok((m, ver)) => println!("loaded module {m}, JNI_OnLoad version {ver:?}"),
        Err(e) => println!("load/init stopped: {e}"),
    }

    print!("{}", emu.summary());
}
