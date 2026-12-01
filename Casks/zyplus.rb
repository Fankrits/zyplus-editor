cask "zyplus" do
  version "5.0.0"
  sha256 "4caaaa8e9759ae72259b49844fef98c1372189f7409c8123bbb29a91681d1c91"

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
