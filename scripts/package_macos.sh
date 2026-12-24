#!/usr/bin/env bash
# 打包 macOS RSCommander.app（含自動產生的 .icns 圖示與 Info.plist）。
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT_DIR"

# 從 Cargo.toml 讀取版本號。
VERSION="$(awk -F '"' '/^version = / { print $2; exit }' Cargo.toml)"
OUT_ROOT="$ROOT_DIR/target/macos"
ICONSET_DIR="$OUT_ROOT/RSCommander.iconset"
ICNS_PATH="$OUT_ROOT/RSCommander.icns"
APP_DIR="$OUT_ROOT/RSCommander.app"

echo "==> 建置 release 執行檔（RSCommander ${VERSION}）"
cargo build --release --offline --bin rscommander

echo "==> 產生多尺寸 iconset PNG"
rm -rf "$ICONSET_DIR" "$ICNS_PATH" "$APP_DIR"
cargo run --release --offline --example make_iconset -- "$ICONSET_DIR"

echo "==> 轉換為 RSCommander.icns"
iconutil -c icns "$ICONSET_DIR" -o "$ICNS_PATH"

echo "==> 組裝 $APP_DIR"
mkdir -p "$APP_DIR/Contents/MacOS" "$APP_DIR/Contents/Resources"
cp "$ROOT_DIR/target/release/rscommander" "$APP_DIR/Contents/MacOS/rscommander"
chmod +x "$APP_DIR/Contents/MacOS/rscommander"
cp "$ICNS_PATH" "$APP_DIR/Contents/Resources/RSCommander.icns"
# unrar-rs 的授權要求隨二進位散布此檔。
cp -R "$ROOT_DIR/licenses" "$APP_DIR/Contents/Resources/licenses"

cat > "$APP_DIR/Contents/Info.plist" <<EOF
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>CFBundleDevelopmentRegion</key>
    <string>en</string>
    <key>CFBundleDisplayName</key>
    <string>RSCommander</string>
    <key>CFBundleExecutable</key>
    <string>rscommander</string>
    <key>CFBundleIconFile</key>
    <string>RSCommander</string>
    <key>CFBundleIdentifier</key>
    <string>com.rscommander.app</string>
    <key>CFBundleInfoDictionaryVersion</key>
    <string>6.0</string>
    <key>CFBundleName</key>
    <string>RSCommander</string>
    <key>CFBundlePackageType</key>
    <string>APPL</string>
    <key>CFBundleShortVersionString</key>
    <string>${VERSION}</string>
    <key>CFBundleVersion</key>
    <string>${VERSION}</string>
    <key>LSMinimumSystemVersion</key>
    <string>12.0</string>
    <key>NSHighResolutionCapable</key>
    <true/>
    <key>NSSupportsAutomaticGraphicsSwitching</key>
    <true/>
</dict>
</plist>
EOF

# 進行本機 ad-hoc 簽章，減少 macOS 啟動提示。
if command -v codesign >/dev/null 2>&1; then
    echo "==> 套用 ad-hoc 簽章"
    codesign --force --deep --sign - "$APP_DIR" || echo "警告：codesign 失敗，已略過"
fi

echo "==> 完成：$APP_DIR"
