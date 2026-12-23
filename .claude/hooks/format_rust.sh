#!/usr/bin/env bash
# PostToolUse hook for Edit and Write: format the Rust file that was just
# changed, at the edition of the crate that owns it. Never blocks: a file that
# does not parse yet is left as it is, and `make lint` still checks the tree.
set -u

file=$(python3 -c 'import json, sys; print(json.load(sys.stdin).get("tool_input", {}).get("file_path", ""))' 2>/dev/null) || exit 0
case "$file" in
  *.rs) ;;
  *) exit 0 ;;
esac
[ -f "$file" ] || exit 0
command -v rustfmt >/dev/null 2>&1 || exit 0

# The edition comes from the nearest Cargo.toml above the file.
edition=2021
dir=$(dirname "$file")
while [ "$dir" != "/" ] && [ "$dir" != "." ]; do
  if [ -f "$dir/Cargo.toml" ]; then
    found=$(sed -n 's/^edition *= *"\([0-9]*\)".*/\1/p' "$dir/Cargo.toml" | head -n 1)
    [ -n "$found" ] && edition=$found
    break
  fi
  dir=$(dirname "$dir")
done

rustfmt --edition "$edition" "$file" >/dev/null 2>&1 || true
exit 0
