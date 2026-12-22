class Lethyn < Formula
  desc "Markdown vault editor for the terminal with a live, animated link graph"
  homepage "https://github.com/st1vc3/lethyn"
  url "https://github.com/st1vc3/lethyn/releases/download/v0.2.0/lethyn-0.2.0.tar.gz"
  # Filled in when the release is cut: `shasum -a 256 dist/lethyn-0.2.0.tar.gz` (see README.md).
  sha256 "0000000000000000000000000000000000000000000000000000000000000000"
  license "MIT"

  depends_on "rust" => :build

  conflicts_with "lethyn-python", because: "both install a `lethyn` binary (lethyn-python is the Python version)"

  def install
    system "cargo", "install", "--locked", *std_cargo_args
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
