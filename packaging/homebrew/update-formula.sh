#!/bin/sh
# Point lethyn.rb at a release: its version and the sha256 of each prebuilt binary, read from the
# .sha256 files the release workflow makes. From the published release:
#   packaging/homebrew/update-formula.sh 0.2.1
# or from a folder holding those files (the release workflow passes its dist/):
#   packaging/homebrew/update-formula.sh 0.2.1 dist
set -eu

version=${1:?usage: update-formula.sh VERSION [DIR] (like 0.2.1)}
dir=${2:-}
formula=$(dirname "$0")/lethyn.rb
base="https://github.com/st1vc3/lethyn/releases/download/v$version"
tmp=$(mktemp)
trap 'rm -f "$tmp" "$tmp.next"' EXIT

sed -e "s|^  version \".*\"|  version \"$version\"|" \
    -e "s|/download/v[^/]*/lethyn-[^-]*-|/download/v$version/lethyn-$version-|" \
    "$formula" > "$tmp"

for target in aarch64-apple-darwin x86_64-apple-darwin aarch64-unknown-linux-gnu x86_64-unknown-linux-gnu; do
  file="lethyn-$version-$target.tar.gz.sha256"
  if [ -n "$dir" ]; then
    sum=$(cut -d' ' -f1 "$dir/$file")
  else
    sum=$(curl -fsSL "$base/$file" | cut -d' ' -f1)
  fi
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
echo "updated $formula"
