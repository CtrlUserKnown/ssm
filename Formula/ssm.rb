class Ssm < Formula
  desc "SSH session manager with a terminal user interface"
  homepage "https://github.com/CtrlUserKnown/ssm"
  url "https://static.crates.io/crates/ssm-cli/ssm-cli-1.5.0.crate"
  sha256 "0b7d22affd20f5572eb89f6feaa9c23e5c323ea9ab764f86184fd95ae2720067"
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
