class Ssm < Formula
  desc "SSH session manager with a terminal user interface"
  homepage "https://github.com/CtrlUserKnown/ssm"
  url "https://static.crates.io/crates/ssm-cli/ssm-cli-1.5.0.crate"
  sha256 "e4aef34be596124040667a0534193e50fbd0c1760b1aaaf054101146e3d61a52"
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
