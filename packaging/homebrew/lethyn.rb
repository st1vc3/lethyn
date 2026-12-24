class Lethyn < Formula
  desc "Markdown vault editor for the terminal with a live, animated link graph"
  homepage "https://github.com/st1vc3/lethyn"
  license "MIT"

  # Prebuilt binaries from the GitHub release, so installing needs no Rust and no build.
  # packaging/homebrew/update-formula.sh rewrites the urls and the four sums for a release; Homebrew
  # reads the version from the urls.
  on_macos do
    on_arm do
      url "https://github.com/st1vc3/lethyn/releases/download/v0.2.3/lethyn-0.2.3-aarch64-apple-darwin.tar.gz"
      sha256 "80db61299d9db27d7ad16a8e97d19eeb0902325a2c6c8f1e5c029fd79fa64e74"
    end
    on_intel do
      url "https://github.com/st1vc3/lethyn/releases/download/v0.2.3/lethyn-0.2.3-x86_64-apple-darwin.tar.gz"
      sha256 "0197439b2ddb124845f8c0ace3f655cdbae1ddbe5d563c2078debaa2adbcdc27"
    end
  end

  on_linux do
    on_arm do
      url "https://github.com/st1vc3/lethyn/releases/download/v0.2.3/lethyn-0.2.3-aarch64-unknown-linux-gnu.tar.gz"
      sha256 "7ed5bd3b66c7abf5318fd10681f9dcf596a117238df1eca1d26025a4c2903d5f"
    end
    on_intel do
      url "https://github.com/st1vc3/lethyn/releases/download/v0.2.3/lethyn-0.2.3-x86_64-unknown-linux-gnu.tar.gz"
      sha256 "6bce661a6ee96fe7ad39bc9c9395e60c37f95fe5409f1649f0c7a89e18e21e7f"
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
