cask "zyplus" do
  version "0.1.4"
  sha256 "0bc653e678448491b4c7c212ec8c796d981b440b01f8a637caab53d5b8ba6eb2"

  url "https://github.com/Fankrits/zyplus-editor/releases/download/v#{version}/Zyplus_#{version}_aarch64.dmg"
  name "Zyplus"
  desc "Markdown editor that gets out of the way"
  homepage "https://github.com/Fankrits/zyplus-editor"

  livecheck do
    url :url
    strategy :github_latest
  end

  auto_updates true
  depends_on arch: :arm64
  depends_on macos: :big_sur

  app "Zyplus.app"
  binary "#{appdir}/Zyplus.app/Contents/MacOS/zyplus-gpui", target: "zyplus"

  # Zyplus/ in Application Support holds the user's notes and is left alone.
  zap trash: [
    "~/Library/Application Support/Zyplus-session",
    "~/Library/Caches/com.fankrits.zyplus-editor",
    "~/Library/Preferences/com.fankrits.zyplus-editor.plist",
    "~/Library/Saved Application State/com.fankrits.zyplus-editor.savedState",
  ]
end
