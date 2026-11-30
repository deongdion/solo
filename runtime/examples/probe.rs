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
    options.kernel.trace_files = std::env::var("PROBE_TRACE").is_ok();
    // PROBE_SYSCALLS traces every guest syscall (name, args, PC): the way to see what a library did
    // right before it aborted, since a bare "killed by signal N" names neither the call nor the PC.
    options.kernel.trace_syscalls = std::env::var("PROBE_SYSCALLS").is_ok();
    // PROBE_PACKAGE sets the app's package/process name, which a protector that validates its own
    // load path (/data/app/<package>-1/...) keys on; the default placeholder trips such a check.
    if let Ok(pkg) = std::env::var("PROBE_PACKAGE") {
        options.kernel.process_name = pkg.clone();
        options.kernel.package = pkg;
    }
    options.budget = 2_000_000_000;
    let record_and_continue = std::env::var("PROBE_ZERO").is_ok();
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
    if record_and_continue {
        // Enumerate the whole framework callback surface in one run instead of stopping at the first
        // gap: every unanswered callback is recorded and returns zero, then listed in the summary.
        emu.vm.policy = javavm::UnhandledPolicy::Zero;
    }
    // PROBE_TRACE_CODE keeps a ring of the last instructions and prints them if load/init stops
    // abnormally: the way to see which frame in the target led into an abort. Slower (the run loop
    // single-steps while a trace is live), so it is off by default.
    let trace_code = std::env::var("PROBE_TRACE_CODE").is_ok();
    if trace_code {
        emu.start_trace(runtime::TraceConfig { capacity: 20000, registers: true, ..Default::default() });
    }
    // PROBE_COUNT=0xADDR counts how many times one PC executes over the whole run (no ring): used to
    // tell a genuine resource exhaustion from a leak (e.g. how many times pthread_key_create runs).
    let counter = std::sync::Arc::new(std::sync::atomic::AtomicU64::new(0));
    if let Ok(pc) = std::env::var("PROBE_COUNT") {
        let pc = u64::from_str_radix(pc.trim_start_matches("0x"), 16).expect("hex PC");
        let c = counter.clone();
        emu.start_trace(runtime::TraceConfig {
            ranges: vec![(pc, pc + 4)],
            capacity: 0,
            registers: false,
            sink: Some(std::sync::Arc::new(move |_: &_| { c.fetch_add(1, std::sync::atomic::Ordering::Relaxed); })),
        });
    }
    match emu.load_and_init(&name) {
        Ok((m, ver)) => println!("loaded module {m}, JNI_OnLoad version {ver:?}"),
        Err(e) => {
            println!("load/init stopped: {e}");
            if let Some(trace) = emu.stop_trace() {
                let tail: Vec<_> = trace.ring.iter().rev().take(20000).collect();
                println!("-- last {} instructions (newest first) --", tail.len());
                for e in tail {
                    println!("{}", emu.format_executed(e));
                }
            }
        }
    }

    // Execution-level probe: drive a known exported static native so the real logic runs (where
    // syscall/JNI gaps surface that a bare load does not). libttEncrypt's ttEncrypt(byte[], int)
    // is the classic byte[] -> byte[] case that needs no Context.
    if name == "libttEncrypt.so" {
        use runtime::Value;
        let input = b"the quick brown fox jumps over the lazy dog";
        let data = emu.vm.new_bytes(input);
        emu.vm.pin(data);
        let class = "com/bytedance/frameworks/core/encrypt/TTEncryptUtils";
        match emu.call_static(class, "ttEncrypt", "([BI)[B", &[Value::Object(data), Value::Int(input.len() as i32)]) {
            Ok(v) => {
                let out = v.object().and_then(|id| emu.vm.bytes(id).map(|b| b.to_vec()));
                match out {
                    Some(b) => println!("ttEncrypt -> {} bytes: {}", b.len(), b.iter().take(24).map(|x| format!("{x:02x}")).collect::<String>()),
                    None => println!("ttEncrypt returned a non-array value: {v:?}"),
                }
            }
            Err(e) => println!("ttEncrypt stopped: {e}\n{}", emu.summary()),
        }
    }

    // libpdd_secure (Pinduoduo) registers DeviceNative.info(Context, long):String. It needs a
    // Context and calls back into the Android framework; drive it under the record-and-continue
    // policy so every framework callback it makes is listed (the surface a real run must answer).
    if name == "libpdd_secure.so" {
        use javavm::UnhandledPolicy;
        use runtime::Value;
        emu.vm.policy = UnhandledPolicy::Zero;
        let ctx_class = emu.vm.class("android/app/Application");
        let context = emu.vm.new_object(ctx_class);
        emu.vm.pin(context);
        let class = "com/xunmeng/pinduoduo/secure/DeviceNative";
        for method in ["info", "info2"] {
            match emu.call_static(class, method, "(Landroid/content/Context;J)Ljava/lang/String;", &[Value::Object(context), Value::Long(0)]) {
                Ok(v) => {
                    let s = v.object().and_then(|id| emu.vm.string(id));
                    println!("DeviceNative.{method} -> {s:?}");
                }
                Err(e) => println!("DeviceNative.{method} stopped: {e}"),
            }
        }
    }

    if std::env::var("PROBE_COUNT").is_ok() {
        println!("PROBE_COUNT: {}", counter.load(std::sync::atomic::Ordering::Relaxed));
    }
    print!("{}", emu.summary());
}
