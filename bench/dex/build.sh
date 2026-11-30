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
