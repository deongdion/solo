#!/bin/sh
# Builds bench/dex/plugin.dex from src/plugin/*.java. Needs a JDK and Android build-tools d8.
# Run from bench/dex. JAVAC and D8 may be overridden in the environment.
set -e
here=$(cd "$(dirname "$0")" && pwd)
cd "$here"
JAVAC=${JAVAC:-javac}
D8=${D8:-d8}
rm -rf out
mkdir -p out
"$JAVAC" -source 8 -target 8 -d out $(find src -name '*.java')
# d8 wants class files; produce a single classes.dex, renamed to plugin.dex.
"$D8" --min-api 23 --output out $(find out -name '*.class')
mv out/classes.dex plugin.dex
echo "built $here/plugin.dex"

# The companion native libplugin.so (Java_plugin_Orchestrator_doCommand) for both arches, built
# like bench/jni (LLVM, no libc; doCommand needs none).
LLVM="${LLVM:-/c/Program Files/LLVM/bin}"
JDK_INCLUDE="${JDK_INCLUDE:-/c/Program Files/Eclipse Adoptium/jdk-21.0.12.101-hotspot/include}"
# $1 out dir, $2 target, $3 extra flags, $4 source .c, $5 soname/output basename.
build_native() {
    out=$1
    target=$2
    extra=$3
    src=${4:-plugin.c}
    name=${5:-libplugin.so}
    mkdir -p "$out"
    "$LLVM/clang" --target="$target" $extra -O2 -fPIC -shared -nostdlib -fuse-ld=lld -fno-stack-protector \
        -I"$here/../jni/include" -I"$JDK_INCLUDE" "$src" -Wl,-soname,"$name" -Wl,--no-undefined \
        -o "$out/$name"
    echo "built $here/$out/$name"
}
build_native arm64 aarch64-linux-android23 "" plugin.c libplugin.so
build_native arm32 armv7a-linux-androideabi23 "-mthumb" plugin.c libplugin.so
# libpluginreg.so binds the same doCommand through RegisterNatives in JNI_OnLoad instead of a Java_
# export, so the F10 test covers the RegisterNatives dispatch path too.
build_native arm64 aarch64-linux-android23 "" pluginreg.c libpluginreg.so
build_native arm32 armv7a-linux-androideabi23 "-mthumb" pluginreg.c libpluginreg.so
