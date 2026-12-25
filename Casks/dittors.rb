cask "dittors" do
  arch arm: "arm64", intel: "x86_64"

  version "0.10.0"
  sha256 arm:   "f983b5efbcf8aab7fc6b194ff7ca75ac89ac22a53f31769090f5fa7b5df4e8f2",
         intel: "8a980fc3e3fef25ba3db442c348a5e3b05ace2828e84676d768f5a73afb187e0"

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
