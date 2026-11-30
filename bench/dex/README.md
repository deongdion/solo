# DEX fixture (PLAN.md F10)

A signing-plugin orchestrator whose logic lives in dex bytecode, not in the `.so`. The Dalvik
interpreter (`javavm::dalvik`) runs it, and the commands it issues reach a native through the same
JNI layer the rest of the runtime uses — nothing about the orchestration is hand-written in Rust.

`plugin.dex` is built from `src/plugin/Orchestrator.java`; `arm64/libplugin.so` and
`arm32/libplugin.so` are `plugin.c`, which exports `Java_plugin_Orchestrator_doCommand(cmd, arg)` =
`cmd * 1000 + arg` (no libc, so no `JNI_OnLoad`). `javavm/tests/dex_parse.rs` parses the dex;
`runtime/tests/plugin.rs` runs each method end to end, on arm64 and armv7, with dynarmic and with
unicorn; `javavm/src/dalvik.rs` runs the pure-bytecode ones against a bare `Vm`.

`Orchestrator` is a growing set of methods, each shaped like a part of a real plugin and chosen to
exercise one slice of the interpreter:

| method | shape | F10 feature | result |
|---|---|---|---|
| `add(a, b)` | pure arithmetic | int binops, no native | `add(20, 22) = 42` |
| `sign(seed)` | a loop folding native results | if/goto, invoke-static, `acc * 31 + r` | `sign(5) = 31964946` |
| `transform(byte[])` | byte[] in, byte[] out | new-array, aget/aput-byte, object args/return | `[1,2,3] → [1000,2001,3002] & 0xff` |
| `digest(byte[])` | 64-bit rolling hash | wide registers, long arithmetic, int-to-long | the hand-computed `long` |
| `collect(byte[])` | a dex-defined `Accumulator` | new-instance, dex `<init>`, invoke-virtual, iget/iput | `collect([1,2,3]) = 6003` |
| `label(int)` | `"cmd-" + doCommand(n,0)` | `StringBuilder`/`String` models from bytecode | `label(7) = "cmd-7000"` |
| `reverse(String)` | String in, String out | `String.length`/`charAt`, argument coercion | `reverse("abc123") = "321cba"` |
| `withBase(int)` | a config constant and a counter | sget/sput, automatic `<clinit>` | `withBase(7) = 8001` |
| `guarded(int)` | a guarded native call | try/catch, throw, move-exception, `instance_of` | `guarded(5) = 5000`, `guarded(-1) = -1` |

The real scenario is in `runtime/tests/plugin.rs::from_memory`: the dex is not read from disk by the
host but written into guest memory with the guest's own `malloc` (as a plugin that decrypted it
would leave it) and parsed from there with `Emulator::load_dex`, then run with `run_dex_static`.

## Regenerate

Run from `bench/dex` with a JDK and Android build-tools `d8`, plus LLVM clang for the native:

```sh
JAVAC=/path/to/javac D8=/path/to/d8.bat LLVM='/c/Program Files/LLVM/bin' sh build.sh
```

`build.sh` compiles the Java at `-source 8 -target 8`, runs `d8 --min-api 23` to `plugin.dex`, and
builds `libplugin.so` for `aarch64-linux-android23` and `armv7a-linux-androideabi23 -mthumb`.
Checking the opcodes a new method compiles to: `dexdump -d plugin.dex`.
