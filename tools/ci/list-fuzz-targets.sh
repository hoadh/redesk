#!/usr/bin/env sh
# Prints "<crate-dir>:<fuzz-target>" for every cargo-fuzz target under core/crates/*/fuzz.
set -eu
root="$(cd "$(dirname "$0")/../.." && pwd)"
for fuzz_dir in "$root"/core/crates/*/fuzz; do
  [ -d "$fuzz_dir/fuzz_targets" ] || continue
  crate_dir="${fuzz_dir%/fuzz}"
  for f in "$fuzz_dir"/fuzz_targets/*.rs; do
    [ -e "$f" ] || continue
    echo "$crate_dir:$(basename "$f" .rs)"
  done
done
