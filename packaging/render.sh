#!/usr/bin/env bash
# Renders the Homebrew cask for a release.
# Usage: packaging/render.sh VERSION MACOS_SHA256 OUT_DIR
set -euo pipefail
version=$1 macos_sha=$2 out=$3
here=$(cd "$(dirname "$0")" && pwd)
mkdir -p "$out/homebrew"
render() {
  sed -e "s/@VERSION@/$version/g" -e "s/@MACOS_SHA256@/$macos_sha/g" "$1" > "$2"
}
render "$here/homebrew/querymoon.rb.in" "$out/homebrew/querymoon.rb"
if grep -rq '@[A-Z0-9_]*@' "$out"; then
  echo "unrendered placeholders left in $out" >&2
  exit 1
fi
echo "rendered packaging files for $version into $out"
