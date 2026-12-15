# Homebrew packaging

`lethyn.rb` is the formula for a personal tap (`st1vc3/homebrew-tap`). It can't go to homebrew-core:
`skia-python`, the graph renderer, is only published as prebuilt wheels, and core requires
building from source. The formula makes a venv on Homebrew's `python@3.13` and installs the
dependencies from `requirements.lock` as wheels, pinned by version and sha256. The app itself goes
in from the release tarball.

## Cutting a release

```sh
uv export --no-dev --no-emit-project --format requirements-txt -o requirements.lock
uv build                                   # dist/lethyn-X.Y.Z.tar.gz
shasum -a 256 dist/lethyn-X.Y.Z.tar.gz     # -> sha256 in lethyn.rb
```

Then attach the tarball to the GitHub release `vX.Y.Z` of `st1vc3/lethyn`, update `url`/`sha256`
in `lethyn.rb`, and copy it to `Formula/lethyn.rb` in `st1vc3/homebrew-tap`.

## Testing locally (no GitHub needed)

```sh
brew tap-new st1vc3/local --no-git
T=/opt/homebrew/Library/Taps/st1vc3/homebrew-local     # not `brew --repository` on nix-homebrew
mkdir -p $T/Formula
sed "s|url \".*\"|url \"file://$PWD/dist/lethyn-0.2.0.tar.gz\"|" packaging/homebrew/lethyn.rb > $T/Formula/lethyn.rb
brew trust st1vc3/local
brew install st1vc3/local/lethyn
```

On a Nix-managed Homebrew, `brew test` / `brew style` fail because they write gems into the
read-only Nix store. Run the formula's `test do` steps by hand instead.
