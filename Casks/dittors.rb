cask "dittors" do
  arch arm: "arm64", intel: "x86_64"

  version "0.8.0"
  sha256 arm:   "f2c5ea2aca0fc3b0b1f3636f63de88c095c68f2536b80462e15f3e4f0dc5230b",
         intel: "8ef548a36794e744d28574ab24e9083dbc5aed3a747971b16c8c893bbeed2c6c"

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
