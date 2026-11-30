//! Device profile (PLAN.md F15): the guest reads its properties through bionic's own
//! `__system_property_get` and `/proc/cpuinfo` through `open`/`read`, both answering from one
//! coherent Nexus 5X profile; `Profile::check` finds no contradiction.

mod common;

use std::path::PathBuf;

use backend::Arch;
use device::profile;
use runtime::{Emulator, Options, Profile};

fn emulator(arch: Arch) -> Option<(Emulator, usize)> {
    let dir = if arch == Arch::Arm64 { "lib64" } else { "lib" };
    let sdk = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../bench/work/unidbg/unidbg-android/src/main/resources/android/sdk23")
        .join(dir);
    if !sdk.is_dir() {
        eprintln!("sdk23 libraries not present; skipped");
        return None;
    }
    let mut options = Options::new(arch);
    options.backend = common::backend();
    options.library_dirs = vec![sdk];
    options.kernel.echo_output = false;
    options.budget = 200_000_000;
    let mut emu = Emulator::new(options).unwrap();
    let libc = emu.load("libc.so").unwrap();
    Some((emu, libc))
}

/// `__system_property_get(name, value)`: returns the value string, via a 128-byte scratch buffer.
fn property(emu: &mut Emulator, libc: usize, name: &str) -> String {
    let malloc = emu.symbol(libc, "malloc").unwrap();
    let name_ptr = emu.call(malloc, &[256]).unwrap();
    let value_ptr = emu.call(malloc, &[128]).unwrap();
    let mut bytes = name.as_bytes().to_vec();
    bytes.push(0);
    emu.cpu.memory_mut().write(name_ptr, &bytes).unwrap();
    let get = emu.symbol(libc, "__system_property_get").unwrap();
    let len = emu.call(get, &[name_ptr, value_ptr]).unwrap();
    let got = emu.cpu.memory().read_cstr(value_ptr, 128).unwrap();
    assert_eq!(len as usize, got.len(), "returned length matches the string");
    String::from_utf8(got).unwrap()
}

/// `__system_property_find(name)` then `__system_property_read(pi, name, value)`: the lower-level
/// public path that skips `__system_property_get`. Returns the (name, value) `read` decodes from
/// the `prop_info`, or `None` when `find` reports the property unset. Also checks the `prop_info`'s
/// own fields, so a caller that walks the struct directly (bypassing `read`) sees the same value.
fn property_via_find(emu: &mut Emulator, libc: usize, name: &str) -> Option<(String, String)> {
    let malloc = emu.symbol(libc, "malloc").unwrap();
    let name_ptr = emu.call(malloc, &[256]).unwrap();
    let mut bytes = name.as_bytes().to_vec();
    bytes.push(0);
    emu.cpu.memory_mut().write(name_ptr, &bytes).unwrap();
    let find = emu.symbol(libc, "__system_property_find").unwrap();
    let pi = emu.call(find, &[name_ptr]).unwrap();
    if pi == 0 {
        return None;
    }
    // The struct exposes bionic's layout: value at offset 4, its length in the serial's high bits.
    let serial = emu.cpu.memory().read_u32(pi).unwrap();
    let direct = emu.cpu.memory().read_cstr(pi + 4, 128).unwrap();
    assert_eq!((serial >> 24) as usize, direct.len(), "serial length matches the value");
    let name_out = emu.call(malloc, &[256]).unwrap();
    let value_out = emu.call(malloc, &[128]).unwrap();
    let read = emu.symbol(libc, "__system_property_read").unwrap();
    let len = emu.call(read, &[pi, name_out, value_out]).unwrap();
    let got_name = String::from_utf8(emu.cpu.memory().read_cstr(name_out, 256).unwrap()).unwrap();
    let got_value = String::from_utf8(emu.cpu.memory().read_cstr(value_out, 128).unwrap()).unwrap();
    assert_eq!(len as usize, got_value.len(), "read returns the value length");
    assert_eq!(got_value.as_bytes(), &direct[..], "read and a direct field read agree");
    Some((got_name, got_value))
}

/// Reads a vfs file through open/read (the path the guest takes to /proc/cpuinfo).
fn read_file(emu: &mut Emulator, libc: usize, path: &str) -> String {
    let malloc = emu.symbol(libc, "malloc").unwrap();
    let path_ptr = emu.call(malloc, &[256]).unwrap();
    let buf = emu.call(malloc, &[8192]).unwrap();
    let mut bytes = path.as_bytes().to_vec();
    bytes.push(0);
    emu.cpu.memory_mut().write(path_ptr, &bytes).unwrap();
    let open = emu.symbol(libc, "open").unwrap();
    let fd = emu.call(open, &[path_ptr, 0]).unwrap();
    assert!(fd < 0x8000_0000, "open {path} returned {fd:#x}");
    let read = emu.symbol(libc, "read").unwrap();
    let n = emu.call(read, &[fd, buf, 8192]).unwrap();
    let data = emu.cpu.memory().read_vec(buf, n as usize).unwrap();
    String::from_utf8_lossy(&data).into_owned()
}

/// open() a path, returning the fd (which may be a negative errno); does not read.
fn read_or_fail(emu: &mut Emulator, libc: usize, path: &str) -> u64 {
    let malloc = emu.symbol(libc, "malloc").unwrap();
    let path_ptr = emu.call(malloc, &[256]).unwrap();
    let mut bytes = path.as_bytes().to_vec();
    bytes.push(0);
    emu.cpu.memory_mut().write(path_ptr, &bytes).unwrap();
    let open = emu.symbol(libc, "open").unwrap();
    emu.call(open, &[path_ptr, 0]).unwrap()
}

fn run(arch: Arch) {
    let Some((mut emu, libc)) = emulator(arch) else { return };
    let parch = if arch == Arch::Arm64 { profile::Arch::Arm64 } else { profile::Arch::Arm32 };
    let p = Profile::nexus5x(parch);
    assert_eq!(p.check(parch), vec![], "preset is consistent");
    emu.install_device_profile(libc, p).unwrap();

    assert_eq!(property(&mut emu, libc, "ro.product.model"), "Nexus 5X");
    assert_eq!(property(&mut emu, libc, "ro.build.version.sdk"), "23");
    assert_eq!(
        property(&mut emu, libc, "ro.build.fingerprint"),
        "google/bullhead/bullhead:6.0/MDA89E/2296692:user/release-keys"
    );
    let abi = property(&mut emu, libc, "ro.product.cpu.abi");
    assert_eq!(abi, if arch == Arch::Arm64 { "arm64-v8a" } else { "armeabi-v7a" });
    // An unset property returns the empty string and length 0 (bionic's contract), and the read
    // is recorded for the F16 report so a missing stub does not fail silently.
    assert_eq!(property(&mut emu, libc, "ro.nonexistent.key"), "");
    let summary = emu.summary();
    assert!(
        summary.missing_properties.iter().any(|(k, _)| k == "ro.nonexistent.key"),
        "missing property not reported: {:?}",
        summary.missing_properties
    );

    // The same values through the lower-level find/read path (and a direct read of the prop_info's
    // fields), which a plugin uses to skip a hook that only covers __system_property_get.
    assert_eq!(property_via_find(&mut emu, libc, "ro.product.model"), Some(("ro.product.model".to_string(), "Nexus 5X".to_string())));
    assert_eq!(property_via_find(&mut emu, libc, "ro.build.version.sdk"), Some(("ro.build.version.sdk".to_string(), "23".to_string())));
    // An unset property: find reports it absent (and records it as missing).
    assert_eq!(property_via_find(&mut emu, libc, "ro.also.nonexistent"), None);
    assert!(emu.summary().missing_properties.iter().any(|(k, _)| k == "ro.also.nonexistent"));

    // Opening a file that does not exist is also recorded.
    let _ = read_or_fail(&mut emu, libc, "/data/data/com.example/does_not_exist");
    let summary = emu.summary();
    assert!(
        summary.missing_files.iter().any(|(p, _)| p.contains("does_not_exist")),
        "missing file not reported: {:?}",
        summary.missing_files
    );

    let cpuinfo = read_file(&mut emu, libc, "/proc/cpuinfo");
    assert!(cpuinfo.contains("Hardware\t: Qualcomm Technologies, Inc MSM8992"), "{cpuinfo}");
    assert_eq!(cpuinfo.matches("processor\t:").count(), 6);
    // No emulator tells in the CPU info (goldfish/ranchu name the Android emulator).
    for tell in ["goldfish", "ranchu", "Goldfish"] {
        assert!(!cpuinfo.contains(tell), "cpuinfo names {tell}");
    }
    // The JVM os.arch system property matches the emulated CPU (JNA keys its native layout on it).
    assert_eq!(emu.vm.system_properties.get("os.arch").map(String::as_str), Some(if arch == Arch::Arm64 { "aarch64" } else { "arm" }));

    // TracerPid is 0: the process is not being traced.
    let status = read_file(&mut emu, libc, "/proc/self/status");
    assert!(status.contains("TracerPid:\t0"), "{status}");

    // /proc/stat exists (libc and jemalloc read it) and is consistent with the CPU info: the
    // aggregate line, one cpuN line per core, and a boot time.
    let stat = read_file(&mut emu, libc, "/proc/stat");
    assert!(stat.starts_with("cpu  "), "{stat}");
    assert_eq!(stat.lines().filter(|l| l.starts_with("cpu") && !l.starts_with("cpu ")).count(), 6, "{stat}");
    assert!(stat.contains("\nbtime "), "{stat}");

    // /proc/self/maps reads like a device, not an emulator: libc under an absolute system path,
    // a nonzero inode, no bare soname and no emulator-internal "[host...]" label leaked.
    let maps = read_file(&mut emu, libc, "/proc/self/maps");
    let sys = if arch == Arch::Arm64 { "/system/lib64/libc.so" } else { "/system/lib/libc.so" };
    assert!(maps.contains(sys), "libc not at a system path:\n{maps}");
    assert!(!maps.contains("[host"), "emulator-internal region leaked:\n{maps}");
    let libc_line = maps.lines().find(|l| l.ends_with("/libc.so")).expect("libc line");
    // Fields: addr perms offset dev inode path. The inode (field 5) must be nonzero.
    let inode = libc_line.split_whitespace().nth(4).unwrap();
    assert_ne!(inode, "0", "zero inode is a tell: {libc_line}");

    // Every real process has a [vdso] page; arm32 also has the [vectors] page. Their absence is a
    // tell. The [vdso] line is backed by a readable page that begins with an ELF header.
    assert!(maps.lines().any(|l| l.ends_with("[vdso]")), "no [vdso] in maps:\n{maps}");
    let vdso_line = maps.lines().find(|l| l.ends_with("[vdso]")).unwrap();
    let vdso_start = u64::from_str_radix(vdso_line.split('-').next().unwrap(), 16).unwrap();
    let magic = emu.cpu.memory().read_vec(vdso_start, 4).unwrap();
    assert_eq!(&magic, b"\x7fELF", "vdso does not start with an ELF header");
    if arch == Arch::Arm32 {
        assert!(maps.lines().any(|l| l.ends_with("[vectors]")), "no [vectors] in arm32 maps:\n{maps}");
    }
    // The return-trampoline page must never leak its internal name.
    assert!(!maps.contains("[trampoline]"), "emulator-internal [trampoline] leaked:\n{maps}");

    // A library the app loaded (not a system lib) sits under /data/app/<package>, not /system.
    let dir = if arch == Arch::Arm64 { "arm64" } else { "arm32" };
    let app_lib = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../bench/jni").join(dir).join("libpacked.so");
    emu.load(app_lib.to_str().unwrap()).unwrap();
    let maps = read_file(&mut emu, libc, "/proc/self/maps");
    assert!(maps.contains("/data/app/com.example.app-1/lib/"), "app lib not under /data/app:\n{maps}");
    assert!(!maps.lines().any(|l| l.ends_with("/system/lib64/libpacked.so") || l.ends_with("/system/lib/libpacked.so")));

    // The device path a loaded library maps from is openable and reads its real bytes, as on a
    // device: a self-checksumming anti-tamper library opens its own path (found measuring
    // libqarantat). The intermediate directories resolve too.
    let abi = if arch == Arch::Arm64 { "arm64-v8a" } else { "armeabi-v7a" };
    let lib_path = format!("/data/app/com.example.app-1/lib/{abi}/libpacked.so");
    let served = read_file(&mut emu, libc, &lib_path);
    assert!(served.as_bytes().starts_with(b"\x7fELF"), "served library is not its ELF bytes");
    let sys_lib = if arch == Arch::Arm64 { "/system/lib64/libc.so" } else { "/system/lib/libc.so" };
    assert!(read_file(&mut emu, libc, sys_lib).as_bytes().starts_with(b"\x7fELF"), "system libc not served");

    // ptrace(PTRACE_TRACEME) succeeds (returns 0), as on a real undebugged process: an anti-debug
    // check that reads a failure as "already traced" must not fire, and it is not left unhandled.
    let nr_ptrace = if arch == Arch::Arm64 { 117 } else { 26 };
    let syscall = emu.symbol(libc, "syscall").unwrap();
    assert_eq!(emu.call(syscall, &[nr_ptrace, 0, 0, 0, 0]).unwrap(), 0);
    assert!(
        !emu.summary().unhandled_syscalls.iter().any(|(n, ..)| n.contains("ptrace") || n.contains("117") || n.contains("26")),
        "ptrace left unhandled"
    );

    // The profile survives a fork.
    let mut fork = emu.fork().unwrap();
    assert_eq!(property(&mut fork, libc, "ro.product.model"), "Nexus 5X");
}

#[test]
fn device_arm64() {
    run(Arch::Arm64);
}

#[test]
fn device_arm32() {
    run(Arch::Arm32);
}

/// A 64-bit process's /proc/self/exe is the 64-bit zygote app_process64, not the 32-bit name;
/// a library that reads its exe to confirm its ABI (Agora's libaosl) must see a matching name.
#[test]
fn arm64_executable_is_the_64_bit_zygote() {
    let Some((emu, _)) = emulator(Arch::Arm64) else { return };
    assert_eq!(emu.kernel.config.executable, "/system/bin/app_process64");
}

#[test]
fn arm32_executable_is_the_32_bit_zygote() {
    let Some((emu, _)) = emulator(Arch::Arm32) else { return };
    assert_eq!(emu.kernel.config.executable, "/system/bin/app_process");
}

/// /proc/self/auxv is present and well-formed (a CPU-feature probe opens it when getauxval is
/// unavailable): its first entry is AT_PAGESZ (type 6) with the page size, in the word size of the
/// architecture. refresh_proc adds it on any /proc open, so no device profile is needed.
fn auxv_present(arch: Arch) {
    let Some((mut emu, libc)) = emulator(arch) else { return };
    let is64 = arch == Arch::Arm64;
    let word = if is64 { 8 } else { 4 };
    let malloc = emu.symbol(libc, "malloc").unwrap();
    let path = emu.call(malloc, &[64]).unwrap();
    let buf = emu.call(malloc, &[256]).unwrap();
    let mut bytes = b"/proc/self/auxv".to_vec();
    bytes.push(0);
    emu.cpu.memory_mut().write(path, &bytes).unwrap();
    let fd = emu.call(emu.symbol(libc, "open").unwrap(), &[path, 0]).unwrap();
    assert!(fd < 0x8000_0000, "auxv open failed: {fd:#x}");
    let n = emu.call(emu.symbol(libc, "read").unwrap(), &[fd, buf, 256]).unwrap();
    assert!(n >= (word * 4) as u64, "auxv too short: {n}");
    let raw = emu.cpu.memory().read_vec(buf, n as usize).unwrap();
    let read_word = |i: usize| if is64 {
        u64::from_le_bytes(raw[i * 8..i * 8 + 8].try_into().unwrap())
    } else {
        u32::from_le_bytes(raw[i * 4..i * 4 + 4].try_into().unwrap()) as u64
    };
    assert_eq!(read_word(0), 6, "first auxv entry is AT_PAGESZ"); // AT_PAGESZ
    assert_eq!(read_word(1), 4096, "page size");
}

#[test]
fn proc_self_auxv_is_present_arm64() {
    auxv_present(Arch::Arm64);
}

#[test]
fn proc_self_auxv_is_present_arm32() {
    auxv_present(Arch::Arm32);
}

/// /dev/pmsg0 is present and accepts writes (liblog's crash/event sink); it discards them and
/// reports the full length written, as /dev/null does.
fn pmsg0_sink(arch: Arch) {
    let Some((mut emu, libc)) = emulator(arch) else { return };
    let malloc = emu.symbol(libc, "malloc").unwrap();
    let path = emu.call(malloc, &[64]).unwrap();
    let data = emu.call(malloc, &[64]).unwrap();
    let mut bytes = b"/dev/pmsg0".to_vec();
    bytes.push(0);
    emu.cpu.memory_mut().write(path, &bytes).unwrap();
    emu.cpu.memory_mut().write(data, b"log record").unwrap();
    // open(path, O_WRONLY) then write 10 bytes -> 10.
    let fd = emu.call(emu.symbol(libc, "open").unwrap(), &[path, 1]).unwrap();
    assert!(fd < 0x8000_0000, "pmsg0 open failed: {fd:#x}");
    let n = emu.call(emu.symbol(libc, "write").unwrap(), &[fd, data, 10]).unwrap();
    assert_eq!(n, 10, "pmsg0 write should report the full length");
}

#[test]
fn dev_pmsg0_is_a_sink_arm64() {
    pmsg0_sink(Arch::Arm64);
}

#[test]
fn dev_pmsg0_is_a_sink_arm32() {
    pmsg0_sink(Arch::Arm32);
}

/// /proc/stat is readable even before a device profile is installed: libc's own startup reads it,
/// which happens before any profile. refresh_proc seeds a minimal valid one if absent; a later
/// profile replaces it with the full per-core version.
fn proc_stat_seeded(arch: Arch) {
    let Some((mut emu, libc)) = emulator(arch) else { return };
    let stat = read_file(&mut emu, libc, "/proc/stat");
    assert!(stat.contains("cpu "), "no aggregate cpu line: {stat}");
    assert!(stat.contains("btime "), "no btime: {stat}");
}

#[test]
fn proc_stat_is_seeded_before_a_profile_arm64() {
    proc_stat_seeded(Arch::Arm64);
}

#[test]
fn proc_stat_is_seeded_before_a_profile_arm32() {
    proc_stat_seeded(Arch::Arm32);
}
