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
      sha256 "SHA_AARCH64_APPLE_DARWIN"
    end
    on_intel do
      url "https://github.com/st1vc3/lethyn/releases/download/v0.2.1/lethyn-0.2.1-x86_64-apple-darwin.tar.gz"
      sha256 "SHA_X86_64_APPLE_DARWIN"
    end
  end

  on_linux do
    on_arm do
      url "https://github.com/st1vc3/lethyn/releases/download/v0.2.1/lethyn-0.2.1-aarch64-unknown-linux-gnu.tar.gz"
      sha256 "SHA_AARCH64_UNKNOWN_LINUX_GNU"
    end
    on_intel do
      url "https://github.com/st1vc3/lethyn/releases/download/v0.2.1/lethyn-0.2.1-x86_64-unknown-linux-gnu.tar.gz"
      sha256 "SHA_X86_64_UNKNOWN_LINUX_GNU"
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
      Colours and transparency: `lethyn --init-config` writes ~/.config/lethyn/lethyn.yml.
    EOS
  end

  test do
    assert_match version.to_s, shell_output("#{bin}/lethyn --version")
    (testpath/"vault/Home.md").write "# Home\n\nSee [[Other]].\n"
    system bin/"lethyn", testpath/"vault", "--snapshot", testpath/"graph.png", "--size", "320x240", "--ticks", "30"
    assert_path_exists testpath/"graph.png"
  end
end
