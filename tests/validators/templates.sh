#!/usr/bin/env bash
# Draws templates as PDFs and asks veraPDF whether each is PDF/A-2b: the example
# of docs/template-format, every block and the starter library on both sizes.
# Exit 0: all are. Else the first that isn't ends it.
set -euo pipefail
here="$(cd "$(dirname "$0")" && pwd)"
cd "$here/../.."
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT

cargo build --locked -p signxline-templates --example render
render="$(realpath "${CARGO_TARGET_DIR:-target}")/debug/examples/render"

check() { # <template> <size> <values>
  sed -E 's/"size": *"(letter|a4)"/"size": "'"$2"'"/' "$1" >"$work/template.sxl.json"
  grep -q "\"size\": \"$2\"" "$work/template.sxl.json"
  printf '%s' "$3" >"$work/values.json"
  "$render" "$work/template.sxl.json" "$work/values.json" "$work/out"
  local code=0 result
  result="$("$here/verapdf.sh" "$work/out/document.pdf")" || code=$?
  echo "$(basename "$1") $2: $result"
  return "$code"
}

for size in letter a4; do
  check docs/template-format/example.sxl.json "$size" '{"a": "Copper Kite", "b": "Fern Parcel"}'
  check "$here/templates/every-block.sxl.json" "$size" '{}'
  for template in templates/*.sxl.json; do
    name="$(basename "$template" .sxl.json)"
    values="crates/signxline-templates/tests/files/library/$name.json"
    check "$template" "$size" "$(<"$values")"
  done
done
