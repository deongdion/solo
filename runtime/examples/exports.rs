//! Lists what a `.so` offers to be called: its exported function symbols (the ELF dynamic symbol
//! table) and every native method it binds at load time through `RegisterNatives` inside
//! `JNI_OnLoad`. The second list is the one that matters for a protected library -- its real entry
//! points are usually registered by name at runtime, not left as exported symbols.
//!
//! Usage: `cargo run -p runtime --example exports -- <arm64|arm32> <lib.so>`.

use std::path::PathBuf;

use backend::Arch;
use device::Profile;
use runtime::{Emulator, Options};

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.len() < 3 {
        eprintln!("usage: exports <arm64|arm32> <lib.so>");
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
    let mut options = Options::new(arch);
    options.library_dirs = dirs;
    options.kernel.echo_output = false;
    let mut emu = Emulator::new(options).expect("emulator");

    let libc = emu.load("libc.so").ok();
    if let Some(libc) = libc {
        let parch = if arch == Arch::Arm64 { device::profile::Arch::Arm64 } else { device::profile::Arch::Arm32 };
        emu.install_device_profile(libc, Profile::nexus5x(parch)).expect("device profile");
    }

    let name = target.file_name().unwrap().to_string_lossy().into_owned();
    println!("== {name} ({arch:?}) ==\n");

    // Running load_and_init is what makes JNI_OnLoad execute, so the RegisterNatives bindings exist.
    match emu.load_and_init(&name) {
        Ok((_, ver)) => println!("loaded + JNI_OnLoad ran (returned {ver:?})\n"),
        Err(e) => println!("note: load/init did not fully complete: {e}\n"),
    }

    // 1) Exported function symbols from the dynamic symbol table (what `nm -D` would show).
    let module = emu.linker.modules.iter().find(|m| m.name == name).expect("target module loaded");
    let mut funcs: Vec<String> = Vec::new();
    let mut objects = 0usize;
    for i in 0..module.symbols.len() {
        let Some(sym) = module.symbols.symbol(i) else { continue };
        if !sym.is_defined() || !sym.is_exported() {
            continue;
        }
        let sname = String::from_utf8_lossy(module.symbols.name(sym.name)).into_owned();
        if sname.is_empty() {
            continue;
        }
        match sym.kind() {
            2 => funcs.push(sname), // STT_FUNC
            1 => objects += 1,      // STT_OBJECT (exported data)
            _ => {}
        }
    }
    funcs.sort();
    funcs.dedup();
    println!("exported functions: {} (plus {objects} exported data symbols)", funcs.len());
    for f in &funcs {
        println!("  {f}");
    }

    // 2) Natives bound at runtime via RegisterNatives -- the real callable entry points by Java name.
    let natives = emu.registered_natives();
    println!("\nRegisterNatives bindings: {}", natives.len());
    for (class, method, addr) in &natives {
        println!("  {class}.{method}  @ {addr:#x}");
    }
}
