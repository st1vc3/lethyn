class Lethyn < Formula
  desc "Markdown vault editor for the terminal with a live, animated link graph"
  homepage "https://github.com/st1vc3/lethyn"
  url "https://github.com/st1vc3/lethyn/releases/download/v0.2.0/lethyn-0.2.0.tar.gz"
  sha256 "a623bb5a3fa79a5333a855eaf6272f1914e3f13cf981f58e5655043901d814b3"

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
