#!/bin/sh
# Publish lethyn.rb to st1vc3/homebrew-tap as Formula/lethyn.rb, over SSH with the tap's deploy key
# (it can push to the tap and nothing else). Run update-formula.sh for the version first:
#   TAP_DEPLOY_KEY="$(cat key)" packaging/homebrew/publish-tap.sh 0.2.1   # DRY_RUN=true: push nothing
# GitHub's SSH host keys come from its API over HTTPS (gh), so nothing is trusted on first use.
set -eu

version=${1:?usage: publish-tap.sh VERSION (like 0.2.1)}
: "${TAP_DEPLOY_KEY:?set TAP_DEPLOY_KEY to the private deploy key of st1vc3/homebrew-tap}"
formula=$(cd "$(dirname "$0")" && pwd)/lethyn.rb
if ! grep -q "/download/v$version/lethyn-$version-" "$formula"; then
  echo "lethyn.rb is not at $version: run update-formula.sh $version first" >&2
  exit 1
fi

work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
(umask 077 && printf '%s\n' "$TAP_DEPLOY_KEY" > "$work/key")
gh api meta --jq '.ssh_keys[] | "github.com " + .' > "$work/known_hosts"
GIT_SSH_COMMAND="ssh -i $work/key -o IdentitiesOnly=yes -o UserKnownHostsFile=$work/known_hosts -o StrictHostKeyChecking=yes"
export GIT_SSH_COMMAND

tap="$work/tap"
git clone -q git@github.com:st1vc3/homebrew-tap.git "$tap"
mkdir -p "$tap/Formula"
cp "$formula" "$tap/Formula/lethyn.rb"
git -C "$tap" add Formula/lethyn.rb
if git -C "$tap" diff --cached --quiet; then
  echo "the tap already has lethyn $version"
  exit 0
fi
# In CI there is no git identity: commit as the Actions bot.
if ! git -C "$tap" config user.email >/dev/null; then
  git -C "$tap" config user.name "github-actions[bot]"
  git -C "$tap" config user.email "41898282+github-actions[bot]@users.noreply.github.com"
fi
git -C "$tap" commit -q -m "lethyn $version"
git -C "$tap" show --stat --format='%s' HEAD
# DRY_RUN=true (a release rehearsal): GitHub still checks that the key may push, nothing changes.
if [ "${DRY_RUN:-}" = true ]; then
  git -C "$tap" push --dry-run
  echo "dry run: lethyn $version would be published to st1vc3/homebrew-tap"
else
  git -C "$tap" push -q
  echo "published lethyn $version to st1vc3/homebrew-tap"
fi
