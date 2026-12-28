cask "dittors" do
  arch arm: "arm64", intel: "x86_64"

  version "0.11.7"
  sha256 arm:   "6e69548485af3cb7bba0c51961bdb006bea1e9c53f5e312ab157040bff39d8a6",
         intel: "bbb23d998d029c9e35c99e9e6857d6592dd6884ceb1a7b3a0d2d4b97c06af432"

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
