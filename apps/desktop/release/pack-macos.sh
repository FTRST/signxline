#!/usr/bin/env bash
# Packs the finished macOS app into the file that the updater installs.
#
#   release/pack-macos.sh <signxline.app> <out.app.tar.gz>
#
# Works with the tar of macOS and with GNU tar.
set -euo pipefail

usage() {
  echo "usage: release/pack-macos.sh <signxline.app> <out.app.tar.gz>" >&2
  exit 1
}

[[ $# -eq 2 ]] || usage
app=${1%/}
out=$2
[[ -d $app && ! -L $app && ${app##*/} == signxline.app && $out == *.app.tar.gz ]] || usage

# With a `/` before everything else, tar takes no name for an option, or for a
# file on another computer (`name:file`).
[[ $app == /* ]] || app=./$app
[[ $out == /* ]] || out=./$out

# Nothing unchecked is left behind.
trap 'rm -f "$out"' ERR

# The updater drops the first part of every path, so `signxline.app` must be the
# only entry at the top. COPYFILE_DISABLE keeps macOS from adding `._` files.
# `ustar` can't hold extended attributes or sparse files, which macOS's tar would
# store otherwise, and the updater doesn't put sparse files back together.
COPYFILE_DISABLE=1 tar -c -z --format=ustar -f "$out" -C "${app%/*}/" signxline.app

# With the app, because macOS's tar may only warn when it leaves something out.
node "$(dirname "${BASH_SOURCE[0]}")/check-archive.mjs" "$out" "$app"
