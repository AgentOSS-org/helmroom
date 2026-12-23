class Helmroom < Formula
  desc "Local multi-agent command room for Captains and nested crewmates"
  homepage "https://helmroom.dev"
  url "https://github.com/AgentOSS-org/helmroom/archive/refs/tags/v1.0.6.tar.gz"
  license "Apache-2.0"

  depends_on "rust" => :build

  def install
    system "cargo", "install", *std_cargo_args(path: "crates/helmroom")
    system "cargo", "install", *std_cargo_args(path: "crates/helmroom-server")
  end

  test do
    assert_match "helmroom", shell_output("#{bin}/helmroom --help")
  end
end
