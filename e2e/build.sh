#!/bin/sh
# Builds the binary <name> of the cargo package in the folder it is run in, and prints where
# cargo put it: ./build.sh otp-site
#
# The place is read from cargo's own report of what it built. A path put together here
# (target/debug/<name>) is wrong as soon as a cargo settings file names a build target or
# another target folder, and what lies at that path is then the binary of an earlier build.
set -eu
name="$1"
report=$(mktemp)
trap 'rm -f "$report"' EXIT
# The report goes to the file, and what the compiler has to say to the terminal.
cargo build --locked --bin "$name" --message-format=json-render-diagnostics > "$report"
python3 - "$name" "$report" <<'PY'
import json
import os
import sys

name, report = sys.argv[1], sys.argv[2]
built = None
with open(report, encoding="utf-8") as lines:
    for line in lines:
        try:
            message = json.loads(line)
        except ValueError:
            continue
        target = message.get("target") or {}
        if message.get("reason") == "compiler-artifact" and target.get("name") == name and "bin" in target.get("kind", []):
            built = message.get("executable") or built
if not built or not os.access(built, os.X_OK):
    sys.exit(f"cargo didn't say where it built {name}.")
print(built)
PY
