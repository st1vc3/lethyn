class Lethyn < Formula
  desc "Markdown vault editor for the terminal with a live, animated link graph"
  homepage "https://github.com/st1vc3/lethyn"
  url "https://github.com/st1vc3/lethyn/releases/download/v0.1.0/lethyn-0.1.0.tar.gz"
  sha256 "150e538670cec02498d8e1dbc103f088f2ac26ad141c56471bc2e64181aa3397"

  depends_on "python@3.13"

  def install
    # skia-python (the graph renderer) is only published as prebuilt wheels, so dependencies are
    # installed as wheels, pinned to exact versions and hashes by requirements.lock.
    python = Formula["python@3.13"].opt_bin/"python3.13"
    system python, "-m", "venv", libexec
    pip = libexec/"bin/pip"
    system pip, "install", "--no-cache-dir", "--only-binary=:all:", "--require-hashes", "-r", "requirements.lock"
    system pip, "install", "--no-cache-dir", "--no-deps", buildpath
    bin.install_symlink libexec/"bin/lethyn"
  end

  def caveats
    <<~EOS
      lethyn draws its graph with the Kitty graphics protocol. Run it in kitty, Ghostty
      or WezTerm (not inside tmux/screen):
        lethyn ~/path/to/vault
      Without a vault it opens a generated demo vault. Press F1 inside for all keys.
    EOS
  end

  test do
    assert_match version.to_s, shell_output("#{bin}/lethyn --version")
    (testpath/"vault/Home.md").write "# Home\n\nSee [[Other]].\n"
    system bin/"lethyn", testpath/"vault", "--snapshot", testpath/"graph.png", "--size", "320x240", "--ticks", "30"
    assert_path_exists testpath/"graph.png"
  end
end
