# Homebrew packaging

`lethyn.rb` is the formula for the tap `st1vc3/homebrew-tap`. It installs the prebuilt binary
from the GitHub release for the machine (macOS or Linux, arm64 or x86_64), so `brew install` takes
seconds and needs no Rust. Nothing is needed at runtime.

## Cutting a release

Set the version in `Cargo.toml`, then push a tag for it:

```sh
git tag v0.2.1 && git push origin v0.2.1
```

`.github/workflows/release.yml` checks that the tag matches `Cargo.toml`, tests, and publishes
the GitHub release with `lethyn-0.2.1.tar.gz` (made by `git archive`), prebuilt binaries, and a
`.sha256` file for each. Then it publishes the formula for the release to the tap
(`update-formula.sh` points the urls at the version and fills in the four binaries' sums,
`publish-tap.sh` pushes it with the tap's deploy key, the `TAP_DEPLOY_KEY` secret). `brew upgrade`
picks it up from there.

`lethyn.rb` here keeps the sums of the release it was last updated for; the tap's copy is the
one users install. To bring this one up to date as well, or to publish by hand without the key:

```sh
packaging/homebrew/update-formula.sh 0.2.1      # the urls and the four binaries' sums
cp packaging/homebrew/lethyn.rb ../homebrew-tap/Formula/lethyn.rb   # then commit and push the tap
```

The deploy key can push to `st1vc3/homebrew-tap` and nothing else. To replace it, make a new one
(`ssh-keygen -t ed25519 -N "" -f key`), add `key.pub` to the tap as a deploy key with write
access, and `gh secret set TAP_DEPLOY_KEY -R st1vc3/lethyn < key`.

The source tarball is attached rather than taken from GitHub's automatic source archives so its
checksum never changes; it is there for building from source and for other packagers.

Homebrew downloads the tarball without credentials, so the repository (or at least its
releases) must be public for `brew install` to work.

## Testing the formula before publishing it

```sh
brew tap-new st1vc3/local --no-git
T=/opt/homebrew/Library/Taps/st1vc3/homebrew-local     # not `brew --repository` on nix-homebrew
mkdir -p $T/Formula && cp packaging/homebrew/lethyn.rb $T/Formula/
brew trust st1vc3/local
brew install st1vc3/local/lethyn
brew uninstall lethyn && brew untap st1vc3/local && brew developer off
```

On a Nix-managed Homebrew, `brew test` / `brew style` fail because they write gems into the
read-only Nix store. Run the formula's `test do` steps by hand instead.
