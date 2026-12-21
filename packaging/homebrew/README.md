# Homebrew packaging

`lethyn.rb` is the formula for a personal tap (`st1vc3/homebrew-tap`). It builds the Rust binary
from the source tarball with `cargo install --locked`, so the dependency versions are exactly the
ones in `Cargo.lock`. Nothing is needed at runtime.

## Cutting a release

Set the version in `Cargo.toml`, then push a tag for it:

```sh
git tag v0.2.0 && git push origin v0.2.0
```

`.github/workflows/release.yml` checks that the tag matches `Cargo.toml`, tests, and publishes
the GitHub release with `lethyn-0.2.0.tar.gz` (made by `git archive`), prebuilt binaries, and a
`.sha256` file for each. Put the tarball's sum into `sha256` in `lethyn.rb` and copy the formula
to `Formula/lethyn.rb` in `st1vc3/homebrew-tap`. The tarball is attached rather than taken from
GitHub's automatic source archives so its checksum never changes.

Homebrew downloads the tarball without credentials, so the repository (or at least its
releases) must be public for `brew install` to work.

## Testing locally (no GitHub needed)

```sh
mkdir -p dist
git archive --format=tar.gz --prefix=lethyn-0.2.0/ -o dist/lethyn-0.2.0.tar.gz HEAD
brew tap-new st1vc3/local --no-git
T=/opt/homebrew/Library/Taps/st1vc3/homebrew-local     # not `brew --repository` on nix-homebrew
mkdir -p $T/Formula
sed -e "s|url \".*\"|url \"file://$PWD/dist/lethyn-0.2.0.tar.gz\"|" \
    -e "s|sha256 \".*\"|sha256 \"$(shasum -a 256 dist/lethyn-0.2.0.tar.gz | cut -d' ' -f1)\"|" \
    packaging/homebrew/lethyn.rb > $T/Formula/lethyn.rb
brew trust st1vc3/local
brew install st1vc3/local/lethyn
```

On a Nix-managed Homebrew, `brew test` / `brew style` fail because they write gems into the
read-only Nix store. Run the formula's `test do` steps by hand instead.
