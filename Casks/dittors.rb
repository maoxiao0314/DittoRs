cask "dittors" do
  arch arm: "arm64", intel: "x86_64"

  version "0.11.0"
  sha256 arm:   "9fbf66e186c915647f556ad6f8b0e9bbdfaec959b5713253c9851d4ff26b741f",
         intel: "1bd4192e99b3085f76f9046ddd37bbc9566a6dd9f3e5999f80b2adb0a3f675ff"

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
