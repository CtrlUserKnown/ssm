class Ssm < Formula
  desc "SSH session manager with a terminal user interface"
  homepage "https://github.com/CtrlUserKnown/ssm"
  url "https://static.crates.io/crates/ssm/ssm-1.5.0.crate"
  sha256 "eb1c543b2aa59789bae3edc2e21cc9c2026241a99072f94156cd7544b1352f84"
  license "BSD-3-Clause"

  depends_on "rust" => :build

  def fetch
    system "cargo", "fetch", *std_cargo_fetch_args
  end

  def install
    system "cargo", "install", *std_cargo_args
  end

  test do
    assert_match "ssm 1.5.0", shell_output("#{bin}/ssm --version")
  end
end
