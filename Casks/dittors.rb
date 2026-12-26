cask "dittors" do
  arch arm: "arm64", intel: "x86_64"

  version "0.11.1"
  sha256 arm:   "177b87c35043bc1fe76cc8abf35b138b845e50849a3b95ea47d4d46cad1d19d5",
         intel: "b09dc1f1f4ed57660ff14e836f6a1729bae4d5652743334b471a88e2e7f71f6b"

  url "https://github.com/maoxiao0314/DittoRs/releases/download/v#{version}/DittoRs-#{version}-macos-#{arch}.dmg"
  name "DittoRs"
  desc "Clipboard manager with local search and offline OCR"
  homepage "https://github.com/maoxiao0314/DittoRs"

  depends_on macos: :ventura

  app "DittoRs.app"
  binary "#{appdir}/DittoRs.app/Contents/MacOS/dittors-cli"

  zap trash: [
    "~/Library/Application Support/DittoRs/config.toml",
    "~/Library/LaunchAgents/io.github.maoxiao0314.dittors.plist",
  ]

  caveats <<~EOS
    DittoRs is signed ad hoc and has not been notarized. If Gatekeeper blocks
    the first launch, verify the download before choosing Open Anyway in
    System Settings > Privacy & Security.
    Allow DittoRs under Privacy & Security > Accessibility for automatic paste.
    Without permission, paste manually with Command-V.
  EOS
end
