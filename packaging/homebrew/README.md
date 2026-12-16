# Homebrew packaging

`lethyn.rb` is the formula for a personal tap (`st1vc3/homebrew-tap`). It builds the Rust binary
from the source tarball with `cargo install --locked`, so the dependency versions are exactly the
ones in `Cargo.lock`. Nothing is needed at runtime.

## Cutting a release

```sh
git tag v0.2.0
git archive --format=tar.gz --prefix=lethyn-0.2.0/ -o dist/lethyn-0.2.0.tar.gz v0.2.0
shasum -a 256 dist/lethyn-0.2.0.tar.gz     # -> sha256 in lethyn.rb
```

Then attach the tarball to the GitHub release `v0.2.0` of `st1vc3/lethyn`, update `url`/`sha256`
in `lethyn.rb`, and copy it to `Formula/lethyn.rb` in `st1vc3/homebrew-tap`. The tarball is
attached rather than taken from GitHub's automatic source archives so its checksum never changes.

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
