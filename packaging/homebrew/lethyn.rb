class Lethyn < Formula
  desc "Markdown vault editor for the terminal with a live, animated link graph"
  homepage "https://github.com/st1vc3/lethyn"
  version "0.2.1"
  license "MIT"

  # Prebuilt binaries from the GitHub release, so installing needs no Rust and no build.
  # packaging/homebrew/update-formula.sh rewrites the version and the four sums for a release.
  on_macos do
    on_arm do
      url "https://github.com/st1vc3/lethyn/releases/download/v0.2.1/lethyn-0.2.1-aarch64-apple-darwin.tar.gz"
      sha256 "a479e0a964ac1a9e09ff77aa3f4f27c923d884f51769ac08804805a5050e8b41"
    end
    on_intel do
      url "https://github.com/st1vc3/lethyn/releases/download/v0.2.1/lethyn-0.2.1-x86_64-apple-darwin.tar.gz"
      sha256 "9183e8beb380712773e3ebad79cdc2dbecb2dee1343052c9099b61f351758608"
    end
  end

  on_linux do
    on_arm do
      url "https://github.com/st1vc3/lethyn/releases/download/v0.2.1/lethyn-0.2.1-aarch64-unknown-linux-gnu.tar.gz"
      sha256 "d58a984b99afd1ae5bc39fcf851483e9fddcfca2e865ecfa011c73c2977fb0ef"
    end
    on_intel do
      url "https://github.com/st1vc3/lethyn/releases/download/v0.2.1/lethyn-0.2.1-x86_64-unknown-linux-gnu.tar.gz"
      sha256 "24c81acc57eaccebcee788de6ea96ba626b21366578778e9aa13fee755d4f4b7"
    end
  end

  def install
    bin.install "lethyn"
  end

  def caveats
    <<~EOS
      lethyn draws its graph with the Kitty graphics protocol. Run it in kitty, Ghostty
      or WezTerm (not inside tmux/screen):
        lethyn ~/path/to/vault
      Without a vault it opens a generated demo vault. Hold Esc inside for all keys.
      Settings: `lethyn --init-config` writes $XDG_CONFIG_HOME/lethyn/lethyn.yml
      (~/.config/lethyn/lethyn.yml when XDG_CONFIG_HOME isn't set).
    EOS
  end

  test do
    assert_match version.to_s, shell_output("#{bin}/lethyn --version")
    (testpath/"vault/Home.md").write "# Home\n\nSee [[Other]].\n"
    system bin/"lethyn", testpath/"vault", "--snapshot", testpath/"graph.png", "--size", "320x240", "--ticks", "30"
    assert_path_exists testpath/"graph.png"
  end
end
