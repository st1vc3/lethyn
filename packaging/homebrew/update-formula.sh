#!/bin/sh
# Point lethyn.rb at a published release: its version and the sha256 of each prebuilt binary.
# Reads the .sha256 files the release workflow attaches, so run it once the release is out:
#   packaging/homebrew/update-formula.sh 0.2.1
set -eu

version=${1:?usage: update-formula.sh VERSION (like 0.2.1)}
formula=$(dirname "$0")/lethyn.rb
base="https://github.com/st1vc3/lethyn/releases/download/v$version"
tmp=$(mktemp)
trap 'rm -f "$tmp" "$tmp.next"' EXIT

sed -e "s|^  version \".*\"|  version \"$version\"|" \
    -e "s|/download/v[^/]*/lethyn-[^-]*-|/download/v$version/lethyn-$version-|" \
    "$formula" > "$tmp"

for target in aarch64-apple-darwin x86_64-apple-darwin aarch64-unknown-linux-gnu x86_64-unknown-linux-gnu; do
  sum=$(curl -fsSL "$base/lethyn-$version-$target.tar.gz.sha256" | cut -d' ' -f1)
  if ! printf '%s' "$sum" | grep -Eq '^[0-9a-f]{64}$'; then
    echo "no sha256 for $target: '$sum'" >&2
    exit 1
  fi
  # The sha256 line right after this target's url.
  awk -v t="$target.tar.gz\"" -v s="$sum" '
    index($0, t) { print; hit = 1; next }
    hit && /sha256 "/ { sub(/sha256 "[^"]*"/, "sha256 \"" s "\""); hit = 0 }
    { print }' "$tmp" > "$tmp.next"
  mv "$tmp.next" "$tmp"
  echo "$target $sum"
done

cp "$tmp" "$formula"
echo "updated $formula: copy it to Formula/lethyn.rb in st1vc3/homebrew-tap"
