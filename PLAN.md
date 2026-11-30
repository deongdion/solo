# Plan

Rust reimplementation of the Android side of unidbg (github.com/zhkl0228/unidbg), to be merged into redex later.

## Rules

- Scope: features unidbg already has, improved. No features unidbg does not have.
- iOS is out of scope.
- No project name in code, crate names, identifiers or docs. No hyphens in file or folder names.
- All code text in English. Library crates use `thiserror` only.
- An improvement counts only when measured against the baseline. Unmeasured claims are hypotheses.
- Builds on Windows, Linux and macOS.

## License and backend

| Item | Decision | Reason |
|---|---|---|
| License | Private, all rights reserved, same as redex | No conflict when merging |
| GPL code | Never in a distributed build | Static unicorn (GPL-2.0) would make the merged redex GPL |
| Default backend | dynarmic (0BSD), pinned fork behind a C shim | Already a unidbg backend; upstream suggests it for #310 and #198. Upstream dynarmic is archived, so the fork is ours to maintain |
| unicorn | Optional feature, local parity runs only | Reference for output equality |
| HVF, KVM | Later; kept out of the default CI gate | Existing unidbg backends, fragile |

The default backend is confirmed or revised by the M0.5 measurement.

Porting unidbg code (Apache-2.0) requires keeping its NOTICE and marking changed files. Do not copy AndroidNativeEmu (GPL-3.0) code.

## unidbg features

| unidbg feature | Plan | Improvement | Evidence |
|---|---|---|---|
| ARM64, ARM32/Thumb | Keep (M1-M2) | Word-size generic layers | about 1/3 of 2024-2026 issues are 32-bit |
| Backends | dynarmic default, unicorn parity, HVF/KVM later | Capabilities exposed by the backend trait | |
| ELF loader | Keep | Lenient mode (overlapping or out-of-range segments, missing DT_SYMTAB, RWX), 16KB pages | #753, #793, 45 packer issues |
| ElfUnpacker | Keep | Dump decrypted modules | #750 |
| Linux syscalls | Keep | List of unhandled syscalls, selectable policy | 47 issues |
| Allocator, mmap | Keep | calloc zeroing and partial munmap tests | #754, #599 |
| IOResolver (VFS, /proc, /dev) | Keep | Reject paths escaping the rootfs; /proc/self/maps matches the real map | #772, #795, #40 |
| System properties, device info | Keep | One device profile (properties, packages, certificates) | anti-emulation issues |
| Bundled system libs | Keep | Current API level bionic and libc++ | #735 |
| Signals | Keep | | 11 issues |
| Threads (futex, clone) | Keep | Instruction-budget preemption, virtual time, reproducible runs | 33 issues |
| DalvikVM JNI | Keep | Reentrant calls, Java exceptions into native, reflection (FromReflectedMethod) | #593, #432, #771, #775, #699 |
| AbstractJni | Keep | Same signature strings ("com/x/Y->m(I)V") so scripts port easily | |
| ProxyClassFactory, default Java methods, FallbackJni | Keep | Built-in java.lang/util/security models; Context, PackageManager, AssetManager, ActivityThread, Settings stubs | #211, #62, #332 |
| Signing certificates v1-v3 | Keep | | recent upstream commits |
| Virtual modules (libandroid, jnigraphics, mediandk) | Keep | Complete NDK AAsset API | #62 |
| Code and memory trace | Keep | Zero cost when off, ring buffer, per-module log filters | #310, #729, #504, #767 |
| Console debugger, gdb, IDA stubs | Keep | | #737, #744 |
| Unwinder | Keep | Backtrace in the crash report | |
| Exception output | Keep | Crash report: module+offset, last instructions, last syscalls | 91 crash issues |
| Hooks (xHook, Dobby, HookZz, Whale, inline) | Merge into one API | PLT and inline hook API; drop the four guest hook frameworks | low usage of HookZz/Whale (hypothesis) |
| WorkerPool | Keep | Worker recycling; memory, instruction and time limits; cancellation | #198 |
| Serialization | Keep | Save and restore the state after JNI_OnLoad to cut pool init cost | |
| MCP debugger | Keep, later | | |
| iOS | Drop | | |

## Field experience (pain points hit in real use)

| # | Pain point in unidbg | Improvement | Crate | Milestone |
|---|---|---|---|---|
| F1 | An unimplemented JNI callback throws inside native code and is swallowed; the visible symptom is unrelated (`Illegal JNI version: 0xffffffff`) | Always warn `unhandled JNI callback: <class>-><sig>`; selectable policy: raise, or return null/zero and continue | javavm | M2 |
| F2 | `CallStaticXxxMethod` (varargs), `...V` (va_list) and `...A` (jvalue array) each need their own override; missing one fails silently | All variants decode into one call `on_call(signature, args)`; one handler covers every variant | javavm | M2 |
| F3 | The debugger reads stdin on failure and dies with `No line found` when there is no terminal (CI, gradle) | Never prompt without a terminal; dump registers and backtrace and return the error; explicit setting to turn the debugger off | inspect | M1 |
| F4 | `debugger break at svc #0x16e` looks like an unhandled syscall, but it is a JNI callback error passing through the trampoline | Stop reasons are distinct kinds: trampoline/callback error (with the callback signature), unhandled syscall (with name and args), memory fault | machine, inspect | M1 |
| F5 | Seeing which files native code opens needs a rootfs and reading failure logs | File I/O trace toggle: one line per open/read/write/stat/access with path, flags and result | kernel, inspect | M1 |
| F6 | Extracting a runtime-decrypted dex/zip/ELF means walking the mappings by hand | One call: scan mapped memory for magic (`dex\n`, `PK\x03\x04`, `\x7fELF`) and dump each hit with its region; extends the existing module dump | machine, inspect | M1 |
| F7 | Unresolved symbols and unhandled syscalls/JNI calls are scattered through the log | Summary at the end of a run: unresolved symbols, unhandled syscalls, unhandled JNI signatures, with counts and first caller | inspect | M1 (syscalls, symbols), M2 (JNI) |
| F8 | Multi-stage loaders (one module loading another via dlopen) are hard to follow | Module timeline: load, init_array, JNI_OnLoad, RegisterNatives, dlsym, with the requesting module and caller address | linker, javavm, inspect | M2 |
| F9 | On Windows, java.exe broke CJK paths (JVM argument encoding, not unidbg) | Host paths stay `OsStr`/`Path` end to end; CI test from a Korean path on Windows | all | M1 |
| F11 | Native code reads input `HashMap`s through `keySet()`, `iterator()`, `next()`, `get()`, `size()`, `containsKey()`, `toArray()`; users re-implement the Map/Set/Iterator/Map.Entry protocol by hand. Measured (`bench/jni/MapRun.java`, JDK 21): with `AbstractJni` the first call fails (`Map->size()I` unsupported); with `ProxyClassFactory` the reflective call on `HashMap$KeySet.iterator()` throws `InaccessibleObjectException` unless the JVM runs with `--add-opens java.base/java.util=ALL-UNNAMED`; either way the native silently gets null | Built-in marshaling for `Map`, `HashMap`, `Set`, `List`, `Iterator`, `Map$Entry`, boxed primitives: resolve methods by the interface named in `GetMethodID`, not by the runtime class | java, javavm | M2 |
| F13 | An armv7 library without data relocations has no DT_RELENT (lld omits it); unidbg then reads `.rel.plt` with a 12-byte stride and leaves the PLT unbound (reproduced: `bench/parity/libparityplt.so`, `mem_read address=0x14cc`) | Entry size from DT_PLTREL (REL 8/16, RELA 12/24), never a guessed default | linker | M1 (done) |
| F14 | unidbg's JNI table: 92 slots (arm64) / 95 (armv7) throw `UnsupportedOperationException`; of the implemented ones, `GetStringRegion` writes big-endian, `Throw` does not set the pending exception, `GetObjectRefType` reports locals and weak refs as global, `CallXxxMethodA` reads `jfloat` as double, armv7 varargs misalign promoted floats, arm64 `GetVersion` says 1.8 (all reproduced: `bench/jni/README.md`) | Every slot of Android's table, per the JNI specification; byte-checked by `runtime/tests/jni.rs` on both architectures and both backends | javavm | M2 (done) |
| F12 | `fstatat(fd, NULL, buf, AT_EMPTY_PATH)` (stat the fd itself) crashes unidbg: both handlers call `pathname.getString(0)` before any check (NPE on null), and a dirfd other than `AT_FDCWD` with an empty or relative path throws `BackendException` (checked in `ARM64SyscallHandler.fstatat64` and `ARM32SyscallHandler.fstatat64` at upstream 30911d7) | All `*at` syscalls share one path resolver: null or empty path with `AT_EMPTY_PATH` resolves to the fd itself; relative paths resolve against the dirfd; errors become errno, never a host exception. Covered by fixtures | kernel | M1 |
| F10 | Signing orchestration (which cmd/args reach `doCommandNative`) lives in a plugin dex that is only decrypted in memory at run time; unidbg cannot run it, so the commands must be guessed or the dex read by hand | Load a dex from memory (like `InMemoryDexClassLoader`) and run its bytecode in the VM, calling into native through the same JNI layer. **Exception to the scope rule: unidbg has no dex loading or bytecode execution (checked in its source).** Needs a Dalvik interpreter on top of the redex `engine` dex parser | javavm, java, redex engine | M6 (after merge) |
| F15 | Security SDKs read a wide device fingerprint (`/proc/self/maps`, `/proc/self/status` TracerPid, `/proc/cpuinfo`, `/sys/...`, `Build.*`, system properties, sensors, file layout, raw `svc` syscalls, `ptrace`); one inconsistent value yields a signature the server rejects, with no error on the emulator side | One device profile that every source answers from (properties, `Build` fields, `/proc` and `/sys` files, packages, certificates, sensors), checked for contradictions when it is built; no emulator-specific names in maps, paths, thread names or memory layout; `ptrace(TRACEME)` and TracerPid as on an undebugged process | device, kernel, java | M4 |
| F16 | A new library fails on missing Android stubs (ContentResolver, PackageManager, `Settings.Secure` android_id, TelephonyManager, file paths); the symptom is an NPE or a silent 0 much later | The end-of-run summary (F7) also lists every system property read that had no value, every file open/stat that failed, and every JNI class, method or field lookup that failed, each with count and first caller | kernel, javavm, inspect | M4 |
| F17 | When the emulator and a real device disagree on the same input, finding the first branch or memory read that differs is manual | Import a call/return or instruction trace recorded on a device (Frida Stalker or a plain text format) and report the first divergence: call path, registers, memory read. Moved from "not planned" at the user's request, as an extension of the instruction trace | inspect, runtime | M4 |
| F18 | Guest threads and futexes make runs hard to reproduce | Deterministic scheduling (fixed instruction slices, no host-time dependence) by default, verified by identical traces across runs and backends | kernel, runtime | M4 |
| F19 | Signatures that mix in time and random values make tests nondeterministic | Injectable clock (fixed or offset, for `clock_gettime`, `gettimeofday`, `time`, `System.currentTimeMillis`) beside the existing random seed | kernel, java | M4 |

Not planned (not in unidbg): HTTP or gRPC server, Python bindings, standalone CLI, auto-generated JNI stubs from dex, crypto constant detection, coverage export, icicle backend. Run commands go into the redex `cli` after the merge. Per-product harnesses (for example one SDK's `doCommandNative` command sequence) stay out of the engine (rule: engine functions per standard family only); the engine supplies the generic parts (F11 marshaling, F16 report, F19 clock), and a product recipe belongs in an example.

## Crates

Dependencies point downward: machine <- backend <- linker <- kernel <- javavm <- java, device <- runtime.

| Crate | Role | At merge |
|---|---|---|
| machine | Guest memory, registers, errors | as is |
| backend | dynarmic, unicorn (crates.io `unicorn-engine`, optional), HVF, KVM | as is |
| tools/backendbench | Same guest kernels on every backend and through unidbg | as is |
| dynarmicsys | FFI to the pinned dynarmic fork (submodule) through a C shim | as is |
| linker | ELF loader, unpacker | as is |
| kernel | Syscalls, VFS, signals, threads | as is |
| javavm | JNI, reference tables, exceptions | as is |
| java | Java and Android stubs | as is |
| device | Device profile, rootfs, APK metadata | APK and dex parsing replaced by redex `engine` |
| inspect | Trace, hooks, debugger, MCP | as is |
| runtime | Entry point, worker pool | used by redex `cli` |

No `cli` or `dex` crate: both already exist in redex.

## Milestones

| Step | Content | Done when (measured) |
|---|---|---|
| M0 | unidbg baseline | p50/p99 call latency over 10k warm calls, RSS per instance, time to end of JNI_OnLoad, throughput at K instances; fixed hardware |
| M0.5 | dynarmic vs unicorn | Done: dynarmic confirmed (tools/backendbench/README.md) |
| M1 | ELF, libc, syscalls, VFS, arm64 and armv7, crash report, memory magic scan and dump (F6) | Output byte-equal to unidbg |
| M2 | JNI, java stubs, reflection, exceptions | RegisterNatives and static-registered modules pass |
| M3 | Threads, signals, save/restore, worker pool | Beats M0; 24h RSS soak |
| M4 | Trace, hooks, debugger, unpacker, device profile | Feature fixtures pass |
| M5 | Merge into redex | |
| M6 | Dex bytecode execution (F10) | Plugin dex loaded from memory drives the native calls with no hand-written orchestration |


### M1 progress

Done (tests in `runtime/tests/libc.rs`, both architectures, dynarmic):
- Linker: ELF32/64 parse, placement from `MMAP_BASE`, REL/RELA/RELR, GNU and SysV hash lookup, DT_SYMBOLIC, BFS local group, init order (dependencies first, init_array read after relocation), missing libraries and unresolved symbols recorded instead of failing.
- Kernel: syscall tables for arm64 and ARM EABI, rootfs VFS that cannot escape the root, overlay writes, `/proc/self/{maps,cmdline,status}`, file trace (F5), `*at` path resolver with AT_EMPTY_PATH (F12), unhandled syscall counts.
- Runtime: unidbg memory layout, TLS slots and KernelArgumentBlock for `__libc_preinit`, host stubs (`svc #0x100+n`) for libdl, reporting stubs for unresolved symbols, crash report with module+offset (F4), end-of-run summary (F7) with the dlopen timeline (F8).
- Host memory limit per address space (default 4 GiB): a guest that maps too much gets an error instead of exhausting the host.
- Sdk23 bionic libc init runs; malloc, strlen, sprintf, puts, fflush and getpid return the expected values.

Fixed while bringing libc up: arm64 TLS is TPIDR_EL0 (was TPIDRRO_EL0); dynarmic needs an exclusive monitor (LDXR/STXR) and a CP15 coprocessor (TPIDRURO on A32); allocations are keyed by host address, because a partly unmapped range can be remapped at the start of its old allocation.

libtmessages.29.so (M0 library): loads with its dependencies and runs its init functions on both architectures (JNI_OnLoad waits for M2). Measured on this machine: arm64 load+init 243 ms, arm32 209 ms; 8 modules; 5 missing libraries (jnigraphics, EGL, GLESv2, android, OpenSLES) and 48 unresolved symbols, all reported in the summary. Not comparable with the M0 init numbers, which include JNI_OnLoad and the JVM.

Hardening from that run:
- Android packed relocations (APS2, `DT_ANDROID_REL[A]`) are applied; armv7 libc++ uses them. Without them the guest jumped to unrelocated addresses.
- dynarmic code fetch honours the execute bit and unmapped pages: a jump into data or unmapped memory is a fetch fault. Before, the fetch callback returned 0 after a fault and dynarmic kept translating the next word, growing one block until the host ran out of memory (3.4 GB in 2 s, measured). `protect` invalidates translations.
- The instruction budget covers a whole call; before, each resume after a syscall got a fresh budget, so a syscall loop never stopped.
- A32 hint instructions (PLD, PLDW, PLI, SEV, SEVL) no longer stop execution.
- Unresolved data symbols bind to zeroed storage instead of a code stub; library names with `+` also resolve with `p` (unidbg's file names).
- Benchmark after the code fetch check (3 runs, p50): arm64 checksum 362-384 us (before 359-379), copy 778-841 us (before 796-803); no measurable change.

F6 memory magic scan and dump (`inspect::scan`): dex, zip and ELF images found in readable mappings, each validated and sized from its own header and bounded by its mapping; dumps go to `<kind>_<address>.<ext>` under any host path (tested with a Korean directory name, F9). After loading libtmessages it finds all 8 modules at their bases. Release build, 3 runs each: naive window search 96-185 ms for 11.5-14.1 MiB, memchr::memmem 4.8-6.9 ms.

F3 failure dump: a crash returns `Error::Crash` with registers, module+offset+symbol for pc and lr, the fault region, and a frame-pointer backtrace (x29 on arm64, r7 on Thumb, bounded to writable mappings and 32 frames). Nothing ever waits for input.

Precise fault PCs: dynarmic stops at a faulting data access only with `check_halt_on_memory_access`; otherwise the PC is the translated block's (seen: `vdprintf+0x2420` instead of `strlen+0x10`). Cost, p50 median of 5 alternating runs in one build:

| kernel | precise | block PC | cost |
|---|---|---|---|
| arm64 checksum | 437 us | 392 us | +11% |
| arm64 copy | 963 us | 835 us | +15% |
| arm32 checksum | 383 us | 301 us | +27% |
| arm32 copy | 776 us | 727 us | +7% |

So it is an option (`Options::precise_faults`, backendbench `dynarmic_precise`), off by default; the crash report says when the PC is only the block start. Fetch faults are always exact.

Parity with unidbg (`bench/parity`, `runtime/tests/parity.rs`): the fixture's output is byte-equal to unidbg's on arm64 and armv7, for all three dynamic-section variants. unidbg itself agrees across unicorn2 and dynarmic and both architectures. Found on the way: unidbg cannot bind the armv7 PLT of a library without DT_RELENT (12-byte default stride for 32-bit REL entries); recorded in bench/parity/README.md as an improvement to the existing loader.

### M2 progress

JNI (`javavm`, `runtime/src/jni.rs`): every JNIEnv and JavaVM slot as host stubs; varargs, `va_list` and `jvalue` arguments decoded per AAPCS64 and the 32-bit softfp convention, FP registers on both backends; local/global/weak reference tables with stale-reference detection; modified UTF-8; Get/Release buffers in a guest arena that is reused and unmapped; a mark-and-sweep Java heap collected between top-level calls; RegisterNatives and `Java_` symbols (short and overload names); a registered native called back through `CallXxxMethod` runs in the guest. One `Jni::call` handles every call variant (F2); an unanswered call stops with its signature and the native caller, or returns zero or throws, by policy (F1); the summary lists unhandled JNI signatures and the JNI_OnLoad/RegisterNatives timeline (F7, F8).

Measured against unidbg with `bench/jni` (`runtime/tests/jni.rs`): equal output except six lines where unidbg breaks the JNI specification (F14); the Rust runtime gives the specified output on arm64 and armv7, dynarmic and unicorn.

libtmessages.29.so JNI_OnLoad runs on both architectures with no unhandled JNI call (10 RegisterNatives). The M0 benchmark on this runtime (`tools/tmbench`, `bench/baseline/runrust.ps1`, results in `bench/baseline/results_rust.txt`) produces the same output hashes as unidbg (aesCbc16 `d5e581b4243ddfb6`, pbkdf2 `f6ea85e025a5a03b`). Same machine, same method (one process per case, peak working set sampled from outside), dynarmic on both sides, 3 runs:

| case | unidbg 30911d7 | this runtime |
|---|---|---|
| arm64 init (load + JNI_OnLoad) | 1387-1530 ms | 167-197 ms |
| arm64 aesCbc16 p50 / p99 | 191-198 / 859-1234 us | 5.4-5.6 / 12.9-16.6 us |
| arm64 pbkdf2_1000 p50 | 5869-6370 us | 2887-3066 us |
| arm64 peak working set (latency) | 604-637 MB | 44 MB |
| arm64 throughput k=1 / 4 / 8 | 4231 / 8275 / 17605 calls/s | 131698 / 388598 / 541562 calls/s |
| arm32 init | 1257-1283 ms | 129-267 ms |
| arm32 aesCbc16 p50 | 716-733 us | 5.4-10.3 us |
| arm32 pbkdf2_1000 p50 | 15103-15382 us | 13307-17304 us (no gain) |
| arm32 peak working set (latency) | 731-740 MB | 27 MB |
| arm32 throughput k=1 / 4 / 8 | 1150 / 1970 / 1819 calls/s | 86102 / 280076 / 517478 calls/s |

aesCbc16 is dominated by per-call cost (16 bytes of work), pbkdf2 by guest computation. arm32 pbkdf2 shows no gain: both run the same dynarmic A32 JIT; why A32 guest code is 4-5x slower than A64 here is not investigated yet (hypothesis: A32 JIT options, not measured).

Built-in models (`java` crate, installed by default after the embedder's handler): String (constructors from bytes/chars with charsets, getBytes, substring, indexOf, compareTo, ...), StringBuilder, boxed primitives, Object/Class/Throwable basics, System time, Charset/StandardCharsets, and HashMap/LinkedHashMap/TreeMap/HashSet/ArrayList with views, iterators and Map.Entry. Methods match on the receiver's model, so the interface named in GetMethodID does not matter (F11). HashMap iteration order, String/Long/Double/Float hash codes and `Double.toString` were checked against OpenJDK 21 output (`java/tests/models.rs`). `Native.walk` over a HashMap gives unidbg's output (with reflection opened) on both architectures with no handler code.

### M3 progress

- `Emulator: Send` (checked at compile time). Both backends are `Send`; the java model data is `Any + Send`.
- Interrupts: `Emulator::interrupt()` returns a handle that stops a running call from another thread with `Error::Interrupted`. dynarmic checks its halt flag between linked blocks only when cycle counting is off, so the backend runs in slices of 2^22 instructions and checks the flag after each; unicorn is stopped with `uc_emu_stop`. Measured: an endless guest loop stops within the test's 5 s bound on both backends (`runtime/tests/pool.rs`). Slicing cost on tmbench arm64 latency, same session, HEAD vs sliced build: aesCbc16 p50 10.4 vs 10.3-10.6 µs, pbkdf2 p50 5715-5775 vs 5579-5667 µs (no measurable change).
- Worker pool (`runtime::Pool`): one emulator per worker thread built by a factory, per-job deadline through one watchdog thread (fires at most 20 ms late), rebuild after a crash, deadline, budget, fatal JNI error or panic, optional rebuild after N jobs or above a committed-memory size, bounded queue (`PoolError::Full` instead of blocking), panics caught and reported.
- tmbench `pool` mode, arm64 aesCbc16, two client threads per worker (same session, two runs each): direct instances k=1 74,289-98,994 calls/s, through the pool 49,053-54,343; k=8 direct 535,787-584,513, pool 189,884-294,704. unidbg M0 at k=8: 17,605. The pool costs about 8 µs per job at k=1, mostly cross-thread wake-up. Arming the watchdog used to wake its thread on every job; removing that wake-up raised pool k=1 from 40,098 to 49,053-58,883 calls/s.

- Save/restore: `Emulator::fork` copies guest memory and registers, modules, kernel state and the Java side (host data is `Clone`; handlers implement `Jni::fork`) into a new instance; `Emulator::restore` does the same into an existing instance, keeping its CPU engine. `Pool::forking(config, template)` starts workers as forks and resets recycled workers with `restore`. tmbench `fork` mode, same session, two runs each: arm64 fresh init 265-325 ms, fork p50 37-39 ms, restore p50 8.3-9.9 ms; arm32 init 223-261 ms, fork 24-29 ms, restore 6.9-7.0 ms. Forked instances give the same output hashes. Creating a dynarmic JIT costs 22-30 ms whatever the code cache size (8-128 MiB measured), which is most of a fork and why restore keeps the engine. First call after fork or restore: 7-15 ms (translation again).

Note: absolute latencies in this session are about 1.8x the M0 table's (the pre-model commit measures aesCbc16 p50 9.8-9.9 µs here vs 5.4-5.6 µs then), so only same-session numbers are compared.

- Threads: `clone` with `CLONE_THREAD`, `futex` wait/wake/requeue with bitsets, thread `exit` with `CLONE_CHILD_CLEARTID`, `gettid`, `set_tid_address`, `sched_yield`; one CPU, round-robin in tid order, a running thread is preempted after 200,000 instructions when another can run; time passes only when every thread waits (the earliest timed waiter times out), so runs are reproducible. Contexts include NZCV/CPSR, FPCR/FPSR/FPSCR and full 128-bit vectors; the exclusive monitor is cleared on a switch. A thread that reaches the return trampoline of an outer host call while a nested one runs waits there until its level is innermost. armv7 gets Linux's kernel user helpers (memory barrier, cmpxchg, get_tls) in the vector page, which bionic's pthread code calls. `bench/jni` Native.threads: unidbg completes only the mutex part, the condition-variable and preemption parts never return within 120 s; the runtime returns all three on both architectures and backends (bench/jni/README.md). Single-thread latency with thread support, same session, six runs each: aesCbc16 p50 median 6.3 vs 6.35 µs, pbkdf2 median 3363 vs 3492 µs, overlapping ranges (no measurable change).

- Signals: `rt_sigaction` (and ARM's `sigaction`, `sigprocmask`, `sigpending` with 32-bit masks), per-thread masks and pending sets, `sigaltstack`, `kill`/`tgkill`/`tkill`. A signal to the running thread is delivered through Linux's own frame: `rt_sigframe` (siginfo, ucontext with the registers, the arm64 fpsimd record or the arm32 VFP frame), or on arm32 the older frame for handlers without `SA_SIGINFO`; the handler returns through `sa_restorer` or the runtime's stub to `rt_sigreturn`/`sigreturn`, which loads the (possibly changed) registers and mask back. A blocked signal stays pending and is delivered when unblocked; a signal to another thread is delivered when that thread next runs. A memory fault goes to an installed SIGSEGV handler (SIGTRAP for BRK/BKPT, SIGILL for other exceptions) instead of ending the call; with no handler it is the crash report as before. A signal whose default action terminates gives `Error::Killed(signo)` (unidbg exits the call silently).
- A SIGSEGV handler resumes from the registers of the faulting instruction, which dynarmic only reports with precise faults; otherwise the registers are those after the translated block, and a probe that `siglongjmp`s out of the handler found its stack frame overwritten (measured: arm32 loops forever). Installing a SIGSEGV or SIGBUS handler therefore switches the dynarmic JIT to precise faults (a new JIT on the same memory). Cost of precise faults, tmbench latency, same session, four runs each: arm32 pbkdf2 p50 9.0-11.8 ms imprecise vs 21.3-23.4 ms precise, arm64 3.1-4.0 vs 3.5-4.8 ms; so it is not the default.
- dynarmic fix (applied by `dynarmicsys/build.rs` to the pinned checkout): dead code elimination removed loads whose value is unused (`ldrb wzr, [x0]`, the usual probe), so they never faulted. Loads are now kept. Latency, same session, before/after, six runs arm64 and three arm32: arm64 aesCbc16 p50 5.6-10.9 vs 5.7-11.6 µs, pbkdf2 3573-5970 vs 3833-5737 µs; arm32 pbkdf2 10788-13690 vs 10917-14832 µs (no measurable change).
- unicorn fix: the loader set page permissions with one `mprotect` per page; unicorn splits a region on each call and aborts at about a thousand regions on arm32 (`map->sections_nb < TARGET_PAGE_SIZE`), which `tmessages_arm32` hit on unicorn. Runs of pages with the same permissions now take one call.
- `bench/jni` Native.signals: unidbg arm64 returns `usr1 0 signo 0; probe 1 1 1; blocked 0 pending 0 delivered 0` (handlers never run, the probe reports unmapped memory as readable), unidbg armv7 does not return within 120 s (the fault repeats); the runtime returns `usr1 2 signo 10; probe 1 0 0; blocked 0 pending 1 delivered 1` on both architectures and backends.

- Crash reports and JNI error locations name static functions from the file's `.symtab` (when not stripped) as well as dynamic symbols (`runtime/tests/signals.rs` names_static_functions); they report the PC as exact when the CPU currently has precise faults, including after a handler switched them on.
- `runtime/tests/tmessages.rs` now asserts that JNI_OnLoad of libtmessages returns 0x10006 with nothing unhandled on the built-in models alone, on both backends (was a manual probe).
- Soak: `tmbench <arch> dynarmic soak <workers> <seconds>` (two never-recycled pool workers, one instance restored from the template every 1000 calls, every result checked, one line a minute). The 24 h arm64 run (started 2026-11-27 19:53 +09:00, ended 2026-11-28) completed clean: **10,540,521,325 jobs** over 86,400 s (~122k jobs/s average, ~129k steady after warm-up), **0 failed, 0 timeouts, 0 panics, 0 mismatches** across all 1,440 one-minute samples; every restored instance's AES and PBKDF2 output matched the template's (`aes=d5e581b4…`, `pbkdf2_100=90c16981…`) on every check. **2,001,913 template restores** (fork/restore exercised ~2 M times) with only 2 cold builds. Memory bounded over the full day with no upward drift: working set 256–326 MB (steady ~324 MB, oscillating with GC), worker guest memory flat at 15.2 MB, live Java objects cycling 100–4,075 between collections. Confirms the pool, save/restore and GC hold under sustained load.

### M4 progress

- Hooks (`runtime::hooks`), one API in place of unidbg's xHook, HookZz, Dobby and Whale: `Emulator::hook(address, Hook)`, `hook_symbol`, `hook_import(module, symbol, Hook)` (the module's GOT entries and absolute pointers for the symbol; other callers and `dlsym` untouched), `unhook`. A `Hook` has an enter callback returning `Flow::Continue` or `Flow::Return(value)` and a leave callback that sees and may change the return value; callbacks get `&mut Emulator` and may call guest code. Hooks are copied by `fork` and `restore`. The hooked instruction becomes `svc #0xfe`; to run the original, its first instruction runs from a trampoline when it does not depend on its address (A64: anything but branches and literal loads; adr/adrp rewritten as a load of their value; arm32: push/stmdb sp!, sub sp, mov ip, sp, in ARM and Thumb), otherwise it is put back and single-stepped (`Cpu::step`: dynarmic `Jit::Step`, unicorn count 1). Leave callbacks return through a stub, per thread, dropping calls skipped by longjmp. Tests: `runtime/tests/hooks.rs`, both architectures, both backends (observe, replace, leave, import, unhook, fork and restore, a callback calling guest code, an adrp first instruction, a branch first instruction).
- Hook cost, `bench/jni` Native.hooked, 20,000 warm calls, same session. Runtime (`hook_cost`, release, dynarmic), arm64 / arm32: no hook 2.64 / 2.75 µs; inline observe through the trampoline 2.90 / 2.98; replace 3.01 / 2.82; leave 2.81 / 3.28; adrp first instruction 3.10 (arm64); import observe 3.03 / 3.07; first instruction a branch (single step) 20.10 / 22.70 vs 2.77 / 2.16 unhooked. unidbg (`bench/jni/HookRun.java`, dynarmic), arm64 / arm32: no hook 20.45 / 19.56 µs; HookZz replace calling the original: no result within 300 s on arm64 (both with and without postCall), 23.47 µs arm32 (24.23 with postCall); xHook on strlen 24.50 / 25.08 µs.

- Instruction trace (`inspect::trace`, `Emulator::start_trace(TraceConfig)` / `stop_trace` / `format_executed`): address-range filter (e.g. `module_range`), ring of the last N instructions, optional per-instruction callback, optional changed registers per line, disassembly by yaxpeax-arm (A64, ARM, Thumb). Off: no cost (the run loop resumes normally). On: the run loop single-steps (`Cpu::step`). Works on both backends; unidbg's dynarmic backend throws `UnsupportedOperationException` for code, read and write hooks (`DynarmicBackend.hook_add_new`). Measured on Native.hooked, everything recorded, same session: dynarmic 4.1-4.5 M instructions/s traced (14-15 µs/call vs 2.1-3.1 untraced), unicorn 1.6-2.0 M/s. Lines per call in libjnifix.so: 36 arm64, 37 armv7 (`runtime/tests/trace.rs`), equal to unidbg's traceCode (unicorn2) set before the first call; set after the code was translated, unidbg's traceCode records 0 lines per call, silently (`bench/jni/TraceRun.java`, both architectures).

- Memory watch (`Emulator::watch_memory(start, end)` / `take_accesses` / `unwatch_memory`): records the guest's reads and writes of any number of ranges (mapped now or later) as address, size, read/write, value, and the instruction's PC while an instruction trace runs. dynarmic: the watched pages leave the page table, so only accesses to those pages take the JIT's slow path (`DynHooks::on_access`) and the rest of memory runs unchanged; accesses outside the ranges on the same pages are not recorded. unicorn: a MEM_WRITE | MEM_READ_AFTER hook, with the translation cache flushed when the watch starts. Measured on Native.hooked (µs/call, none / fix_global_value watched / 4 KiB of stack watched): dynarmic arm64 2.90 / 3.19 / 3.26 (6 accesses per call), armv7 2.96 / 3.24 / 4.05 (16 accesses); unicorn arm64 5.43 / 5.74 / 5.89, armv7 4.43 / 5.68 / 7.14. Reads of the whole module per call: 52 bytes on arm64 and 36 on armv7, on both backends, whether the code ran before the watch or not (`runtime/tests/watch.rs`). unidbg's traceRead (unicorn2) gives 44 and 32 bytes when set before the first call (the second half of strlen's ldp/ldrd, the bytes of "hello", is missing) and none when set after warm-up (`bench/jni/TraceRun.java read|readcold`); before the flush, the unicorn backend here missed the same accesses (0 of 1 per call for the global).

- Debugger (`runtime::debug`): software breakpoints (`svc #0xfd`, as unidbg's dynarmic backend), `Debugger` callback on every stop (breakpoint, single step, fatal signal) with `Resume::{Continue, Step, Abort}`, `break_next` (stop before the next instruction), `read_memory`/`write_memory` that hide and keep the patches. Continuing runs the breakpoint's instruction displaced (a stub with the instruction and an svc back, no register used; A64 adr/adrp computed), else steps it in place. Breakpoint hit and continued on Native.hooked (µs/call, none / hit): dynarmic arm64 2.92 / 3.29, armv7 2.75 / 3.14 (restore-step-repatch before the stubs: 26.74 and 41.12); unicorn 4.64 / 5.38 and 4.58 / 5.80. unidbg (`bench/jni/BreakRun.java`): unicorn2 19.89 and 18.55 µs/call set before the first call (21000 hits of 21000), 0 hits set after warm-up; dynarmic ignores the callback, removes the breakpoint and opens its console on the first hit, and armv7 crashes on continue (PC=null). Tests: `runtime/tests/debug.rs` (stub, adrp and PLT-step forms; register change; abort).
- GDB remote stub (`runtime::GdbStub`): target.xml (aarch64 / arm core), g/G/p/P, m/M, Z0/z0, c/s/vCont, D, k, no-ack mode, qHostInfo. Verified with lldb 23.1.6 (`gdb-remote`, `runtime/examples/gdbserve.rs`) on both architectures: stop at entry, breakpoint, register read and write, stepi, detach, result 1312345 after x0/r0 = 10. lldb without symbols asks for ARM breakpoints in Thumb code; the stub takes the mode from the module's function symbols (`Module::is_thumb`). `runtime/tests/gdb.rs` drives the same session over TCP.

- Unpacker (`Emulator::track_unpack(name)` before the load, `Emulator::unpack(module, UnpackConfig)` at any time after): a tracked module's file-backed segment bytes are copied after relocation and before its init functions; a dump writes every byte changed since into the original file at its file offset. No hook runs while the guest executes, so it works on both backends and sees stores of any width, kernel copies and host writes; relocations are in the copy and never reach the dump; the ELF header and program header table are kept as in the file; writable segments only on request (`UnpackConfig::writable`). Fixture `bench/jni/packed.c` + `pack.py`: init_array decrypts pk_code (arm64 with 32-byte `stp q` stores) and clears the ELF magic in memory; the exported `unlock()` decrypts pk_data after the load. Runtime, both architectures and both backends: the dump after `unlock()` equals the unencrypted build byte for byte (`runtime/tests/unpack.rs`). unidbg's ElfUnpacker (`bench/jni/UnpackRun.java`, registered from a module listener as documented): unicorn2 dumps differ from the unencrypted build in 70 bytes on both architectures (the 4 cleared magic bytes, so the dump no longer parses as ELF, and the 66 bytes `unlock()` decrypted, since it writes only after an init function); dynarmic fails the load with `UnsupportedOperationException`. Cost on sdk23 libc.so (`unpack_cost`, release, dynarmic): one dump 1.9-2.3 ms (1.0 MB, arm64) and 1.2 ms (0.66 MB, armv7); the load with tracking is within the run-to-run order effect of the load without it (48-65 ms either way, ±10 ms depending on which runs first).

- Clock (F19, `device::Clock`, `kernel::Config::clock` / `uptime_ns`): one clock for `clock_gettime`, `gettimeofday`, `time`, file times and the Java models' `System.currentTimeMillis` / `nanoTime`, shared by the kernel and the VM and copied (not shared) by `fork` and `restore`. Modes: host time, host time with an offset, and fixed (a start time, then every read of any clock moves time on by a step, so a run with the same inputs reads the same times and wait loops still end). Monotonic clocks report uptime (configurable, default 3 days 1.2 h), not wall time or time since the emulator started; every Linux clock id is answered and an unknown one fails with EINVAL. Tests (`runtime/tests/clock.rs`, bionic's own functions, both architectures and both backends): two emulators with the same fixed clock read identical times; native and Java reads continue one sequence; a fork continues it independently. unidbg (read from its source, 30911d7, not run): monotonic time is the time since the emulator was created (uptime near zero); armv7 throws `UnsupportedOperationException` for `CLOCK_PROCESS_CPUTIME_ID` and `CLOCK_REALTIME_COARSE`; arm64 masks the id with 7 (`CLOCK_BOOTTIME_ALARM` reads as `CLOCK_MONOTONIC`); time can be fixed only by overriding `currentTimeMillis()` in a syscall handler subclass, which armv7's `clock_gettime` does not call, and the monotonic base is a private final field.

- Device profile (F15, `device::Profile`): one set of system properties, `/proc/cpuinfo` and build fields for a coherent device, with `Profile::nexus5x(arch)` modelled on the Nexus 5X (bullhead, Android 6.0 MDA89E) that unidbg's bundled `sdk23` property set describes. `Emulator::install_device_profile(libc, profile)` writes `/proc/cpuinfo` and intercepts bionic's own `__system_property_get` so the guest reads properties from the profile; carried by `fork` and `restore`. `Profile::check(arch)` reports contradictions a security SDK keys on: an ABI that does not match the architecture, a fingerprint that does not equal its own fields, `test-keys`/`eng`/`ro.debuggable=1`, a `generic`/`emulator`/`goldfish`/`ranchu`/`sdk` model, device or hardware; the preset passes with none. Tests (`runtime/tests/device.rs`, both architectures and both backends, through bionic's `__system_property_get`, `open` and `read`): model, sdk, fingerprint and ABI match; an unset key returns "" length 0; `/proc/cpuinfo` has 6 cores and the right Hardware line with no emulator tells; `/proc/self/status` TracerPid is 0; the profile survives a fork. unidbg (read from its source, 30911d7): `SystemPropertyHook` hooks the same libc function but ships no coherent preset or consistency check; the `sdk23` property blob it bundles has no `/proc/cpuinfo` and does not validate.

- Failed-lookup report (F16, part): the run summary (`Emulator::summary`, `report::Summary`) already lists unresolved symbols, unhandled syscalls, unhandled JNI signatures, missing libraries and the dlopen timeline; it now also lists every file `open`/`stat` that returned ENOENT (`missing_files`) and every property the device profile had no value for (`missing_properties`), each with a count, most-tried first, so a library probing for a device file or an unset property no longer fails silently into an NPE or a wrong 0 much later. Recorded in the kernel and the property hook, carried by `fork`. `runtime/tests/device.rs` asserts both appear. Still open for F16: JNI class/method/field lookups that return not-found.

- dynarmic A32 coprocessor robustness: an arm32 `MCR`/`MRC`/`CDP`/`LDC`/`STC` to a coprocessor slot with no handler made dynarmic's x64 backend emit its coprocessor-exception path, an `ASSERT_FALSE` that aborts the host process (uncatchable by any Rust `Result`); a single packed library doing this (reproduced with the bundled `libhoudini.so`) killed the whole run. Now every CP15 operation the model does not implement, and every other coprocessor slot except the VFP pair p10/p11 (which the translator turns into UDF), serves a read of 0 / ignored write, so the guest runs on or stops with a catchable `Error` like unicorn instead of aborting. libhoudini now returns a clean guest `CPU exception` error on both backends rather than aborting on dynarmic. Found by an exploratory agent run over real packed samples.

- dynarmic self-modifying code: a guest that rewrites code and then re-executes it (a packer decrypting a function, a runtime-built trampoline) ran dynarmic's stale translation, because the translation cache was invalidated only by `protect`/`unmap`; unicorn re-translated on its own. Now the arm32 `cacheflush` syscall invalidates its range, and on arm64 the `InstructionCacheOperationRaised` callback invalidates on `IC IVAU` (per line) and `IC IALLU*` (the whole cache) — the instructions bionic's `__clear_cache` runs, for which there is no syscall. `runtime/tests/smc.rs` (`bench/jni/libsmc.so`, both architectures, both backends) writes a function returning 111, flushes, rewrites it to 222, flushes, and reruns; the result is 111 then 222 (before the fix dynarmic gave 111 twice). Found by an exploratory agent run.
- DX, from the agent runs: `Emulator::symbol` now falls back to a `.symtab` local when a name is not a dynamic export (packed libraries export almost nothing); `local_symbol`, `module_address(module, offset)` (call a function found at a file offset), `registered_natives()` (the structured RegisterNatives list) and `load_and_init` (load, run init, call `JNI_OnLoad`) were added. `Module::closest_symbol` now skips a sized dynamic symbol once the address is past its end, so a caller deep in a packed library is no longer misattributed to a distant export (which made every crash backtrace and summary caller wrong); the summary's "called N times" no longer reads as a hex prefix.

- Anti-emulation, ptrace (F15): `ptrace(PTRACE_TRACEME)` returned ENOSYS, so an anti-debug check that reads failure as "a debugger already has me" flagged the emulator at once. It now returns 0 (the syscall, 117/26, as unidbg does), so TRACEME succeeds like an undebugged process and stays consistent with `/proc/self/status` TracerPid 0. `runtime/tests/device.rs` checks it returns 0 and is not left unhandled. Still open for F15 depth: `/proc/self/maps` realism (absolute library paths, `[stack]`/`[heap]`/`[vdso]` labels, non-zero inode/dev), flagged by the agent run.

- Anti-emulation, `/proc/self/maps` (F15): the maps read like an emulator — a bare soname (`libc.so`), a zero inode/dev and no absolute path. Now a library maps under an absolute device path (bionic and framework libraries under `/system/lib64` or `/system/lib`, everything else the app loaded under `/data/app/<package>-1/lib/<abi>`, `package` from `kernel::Config`), with a stable nonzero inode, a device of `fe:00`, and each later segment's file offset; emulator-internal regions (`[host]`, host data, hook stubs) and anonymous memory show no name instead of leaking an internal label. `runtime/tests/device.rs` checks libc sits at a system path with a nonzero inode, an app library sits under `/data/app`, and no `[host...]` label leaks. Default `process_name` is now `com.example.app`, not `app`.

- Anti-emulation, `/proc/self/maps` kernel pages (F15): a real process always has a `[vdso]` line, and on arm32 a `[vectors]` line; this emulator had neither, and the return-trampoline page leaked as `[trampoline]` (a name no device shows). Now a one-page `[vdso]` is mapped (`layout::VDSO_BASE`, r-xp, beginning with an ELF header as a real vdso is an ELF object; no `AT_SYSINFO_EHDR` is published, so bionic keeps the plain syscall path it already used and binds no vdso functions), and the trampoline page — which on arm32 sits at the real high-vector address `0xffff0000` carrying the `__kuser_*` helpers — renders as `[vectors]` on arm32 and as anonymous on arm64 (it is emulator-internal there, with no vector page to model). `runtime/tests/device.rs` checks maps carries `[vdso]` (backed by a readable ELF-magic page) on both architectures, `[vectors]` on arm32, and never `[trampoline]`. Still open for full maps parity: per-thread stacks (`[anon:thread stack]`), kernel-version dependent and not a tell for the Android 6.0 profile.

- Failed-lookup report, JNI members (F16): `GetMethodID`/`GetFieldID` that find nothing already raise `NoSuchMethodError`/`NoSuchFieldError`, but a native that swallows the exception leaves no trace; the summary now also lists each missing lookup as `class->name sig` with a count (`Summary::missing_members`, from `Vm::missing_members`, carried by `fork`). With this, F16 covers unresolved symbols, unhandled syscalls, unhandled JNI calls, missing libraries, missing files, unset properties and missing JNI members.

- Determinism (F18): a workload mixing pthreads, a futex, the clock and randomness runs identically across two fresh emulators — same output, same thread interleaving (`threads.switches`) and the same instruction count (`cpu.executed()`) — with a fixed clock and random seed, on both backends (`runtime/tests/threads.rs::determinism`). An exploratory agent had already observed this held; the test locks it in. The scheduler is deterministic by construction (fixed instruction slices, no host-time input); the clock and RNG are the only other nondeterminism and both are injectable (F19).

- Device trace diff (F17, `inspect::tracediff`, `Emulator::executed_trace` / `diff_trace`): import a trace recorded on a real device and report the first step where the emulator departs from it. A trace is a list of `Step { module, offset }`; `executed_trace` builds one from the instruction-trace ring, mapping each PC to its module and offset and dropping PCs outside every loaded module, so a device trace taken at different load addresses still lines up (the comparison is module-relative). `diff_trace(reference)` returns the first `Divergence { index, reference, actual }` or `None` when the emulator follows the device for as far as the shorter run (a shorter actual trace diverges at its end). `parse`/`to_text` read and write a tolerant `module+0xoffset`-per-line text log (blank and `#` lines ignored, a leading timestamp/index field skipped, hex or decimal offsets), so a Frida Stalker or custom device dump needs only reducing to that form. Pure logic (thiserror, no backend), unit-tested in `inspect` (diff pinpoints the first difference, shorter run, text round trip) and end-to-end in `runtime/tests/tracediff.rs`: a traced `Native.hooked` call recorded as the "device" trace is matched step for step by a second emulator at its own load addresses (`diff_trace == None`), and a single altered step is reported at exactly its index, both architectures and both backends.

- DX, 64-bit returns on arm32 (`Emulator::call64`): `call` returns one register and so drops the high half of a 64-bit result on arm32, where the value is the r0:r1 pair — a silent wrong value for a native returning a `jlong` or a 64-bit pointer. `call64` returns the full value (x0 on arm64, r0:r1 on arm32), and `call`'s truncation is now documented with a pointer to it and to `call_slots` (floats/doubles, full register set). `runtime/tests/libc.rs::wide_return` calls bionic `strtoll("0x1122334455667788", 0, 0)` and checks `call64` yields the whole value while `call` keeps only the low 32 bits on arm32, both backends.

- Harness template (wishlist item 4, `runtime/examples/harness.rs`): the signature/attestation-SDK call pattern end to end — load the library, install the device profile (F15) and a fixed clock and seed (F18/F19), run `JNI_OnLoad`, dump `registered_natives()` to find the dispatcher, set up the Java-side state the native reads, implement the Java callbacks it makes (one `Jni` handler arm each, including a constructor and a thrown exception), call it by class/name/descriptor with `call_static`, read the token and print the summary of missing stubs (F16). A template, not engine code: the header says the four things to change for your own `doCommandNative`/`sign`/`getToken`, and nothing per-site is added to the engine (the existing `call_static`/`call_method` already resolve a RegisterNatives binding, inject `JNIEnv`/`jclass`, marshal objects and 64-bit returns, and manage ref frames and exceptions). Runs to a clean token on both architectures against `bench/jni/libjnifix.so`.

Next: wishlist (F15-F19) complete, plus the harness template; M3's 24 h soak is done and clean (see M3 progress). Remaining lower-priority polish: per-thread stacks in `/proc/self/maps` (kernel-version dependent, not a tell for the 6.0 profile).

### M6 progress (F10, dex bytecode execution)

The one feature built from nothing, since unidbg has neither a dex loader nor a bytecode interpreter (checked in its source). Done ahead of the redex merge, self-contained in solo for now (the merge will reconcile this with redex's `engine` dex parser).

- Dex reader (`javavm::dex`): parses a dex — one decrypted into memory at run time, or read from disk — into owned pools (strings via the existing MUTF-8 decoder, types, protos, fields, methods) and per-class direct/virtual methods with their code items (registers, ins/outs, instruction units). Checked little-endian cursor with uleb128; debug info, annotations and encoded values skipped. `javavm/tests/dex_parse.rs` parses a real d8-built dex and checks the class, a native method with no code, and bytecode methods with the right argument counts.
- Dalvik interpreter (`javavm::dalvik`): runs a code item on registers that hold a 32-bit int or an object reference (`Slot`), with the opcodes a signing orchestrator uses — const (4/16/32/high16), move(/from16)/move-result(-object), the int arithmetic families (binop 23x, /2addr, /lit8, /lit16 incl. rsub), int-to-byte/char/short, if-test/if-testz/goto, invoke-static/direct, array-length, new-array and aget-byte/aput-byte for `byte[]`, const-string, return(-object/-void). A dex-defined method runs recursively; everything with a side effect — native calls and all heap access (arrays, strings) — routes out through a `Runtime` trait, so the interpreter never holds the VM and the emulator can back it with the live heap and JNI layer. Wide 64-bit values (`long`/`double` bits) are held in a register pair with `const-wide` (16/32/64/high16), `move-wide`(/from16)/`move-result-wide`/`return-wide`, the long arithmetic families (binop 23x and /2addr, with shifts taking an int amount) and `int-to-long`/`long-to-int`/`cmp-long`. Objects are created and mutated with `new-instance`, `invoke-virtual`/`-interface`/`-direct` and `iget`/`iput` (int fields); a method the dex defines runs in the interpreter (so a dex `<init>` and its instance methods are interpreted); an instance method it does not define routes out through the runtime — a guest native through the JNI layer, or a built-in model (`String`, `StringBuilder`, boxed primitives, …) through the VM handler, with `<init>` dispatched as a constructor so a model sets up its backing data (and each argument coerced to its declared parameter type, as the JNI path does). So a plugin building a token with `"x" + n` (which javac desugars to `StringBuilder`) runs from bytecode. Static fields are read and written with `sget`/`sput` (all type variants), and a class's `<clinit>` runs automatically the first time the class is used, so a config constant is in place before the first read; the interpreter holds dex-class statics itself, since the VM has no storage for them. An instruction budget guards runaway loops; an unsupported opcode stops with a named error (object/wide instance fields, object arrays and the float/double opcodes are not yet handled).
- End to end (`Emulator::run_dex_static(dex, class, name, &[Value]) -> Option<Value>`, `runtime/src/plugin.rs`): the interpreter's native out-calls resolve in the loaded library (a `RegisterNatives` binding or a `Java_` export) and run through `call_static`, the same JNI path the host uses; arrays and strings the bytecode makes live in the VM heap. Object arguments and any objects the bytecode creates are pinned for the run, so a native call that collects the heap cannot free an array the interpreter still holds in a register (its registers are roots the VM does not otherwise know about). Fixtures `bench/dex`: `Orchestrator.java` → `plugin.dex` and `plugin.c` → `libplugin.so` (`Java_plugin_Orchestrator_doCommand` = cmd*1000+arg, both arches). `runtime/tests/plugin.rs`, both architectures and both backends: `sign(5)` = 31964946 (a bytecode loop driving real ARM native code with no hand-written orchestration), pure-bytecode `add(20,22)=42`, `transform([1,2,3])` — a `byte[]`→`byte[]` method that allocates the result array, passes each byte through the native and returns it — gives `[1000,2001,3002] & 0xff`, `digest([1,2,3])` — a 64-bit rolling hash folding the native results — returns the expected `long`, and `collect([1,2,3])` — which allocates a dex-defined `Accumulator`, runs its `<init>`, `add` and `get` and reads its `int` field — returns 6003, and `label(7)` builds the String `"cmd-7000"` through the VM's StringBuilder/String models driven from bytecode, and `reverse("abc123")` reads a String argument through `String.length`/`charAt` and rebuilds it with `StringBuilder` to `"321cba"` (the handler path coerces each argument to its declared parameter type, so `append(C)` appends the character, not its code point). **F10's milestone criterion (a plugin dex loaded from memory drives the native calls) is met, including passing and returning `byte[]`.** Still open: wide 64-bit values, object arrays and field/new-instance opcodes; exercising a dex whose native is bound by `RegisterNatives` in `JNI_OnLoad` (the fixture uses a `Java_` export).

- Loading from guest memory (`Emulator::load_dex(addr, len)`): the authentic F10 case is a dex a plugin decrypts into a buffer at run time (an `InMemoryDexClassLoader`), not a file the host reads. `load_dex` reads the bytes out of the guest address space at `addr`/`len` and parses them into a `Dex` independent of the buffer (the guest may free it after). `runtime/tests/plugin.rs::from_memory` writes the dex into guest memory with the guest's own `malloc`, parses it from there and runs `sign(5)` to the same 31964946, both architectures and both backends.

Next: M5 (redex merge) to fold this onto redex's dex parser; wide/object-array/field opcodes as real plugins need them.

## Build

The dynarmic backend needs Boost headers: set `DYNARMIC_BOOST_INCLUDE` to a Boost source tree (the directory that contains `boost/`). The dynarmic fork is a git submodule (`git submodule update --init --recursive`).

## Corpus

1. NDK fixtures, one per feature, arm64 and armv7.
2. Redistributable open-source modules (Telegram, libsignal, SQLCipher), hashes pinned.
3. unidbg's own test cases.
4. Commercial app modules: local only under `corpus/local`, never committed.

## Production requirements

- Per-call instruction budget and deadline, cancellation from the host.
- Guest memory and fd limits.
- `catch_unwind` at every FFI callback boundary.
- Untrusted modules run in a sandboxed worker process.
- Fuzzing of the ELF loader and syscall argument decoding.
- CI: windows-msvc, linux x64 and arm64, macos arm64; `cargo deny`.

## Prior art

rnidbg (github.com/fuqiuluo/rnidbg): an earlier Rust port of unidbg that stalled in 2024 with an incomplete JNI layer and few syscalls. Read it before M1.
