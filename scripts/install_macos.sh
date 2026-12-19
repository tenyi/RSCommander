#!/usr/bin/env bash
# 編譯 release 版本、打包 RSCommander.app，並安裝到 /Applications。
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "$0")/.." && pwd)"
APP_NAME="RSCommander.app"
SRC_APP="$ROOT_DIR/target/macos/$APP_NAME"
DEST_APP="/Applications/$APP_NAME"

if [[ "$(uname -s)" != "Darwin" ]]; then
    echo "錯誤：此腳本只能在 macOS 上執行" >&2
    exit 1
fi

echo "==> 編譯並打包"
"$ROOT_DIR/scripts/package_macos.sh"

# /Applications 若不可寫入（非管理者），改用 sudo。
SUDO=""
if [[ ! -w /Applications ]]; then
    SUDO="sudo"
fi

echo "==> 安裝到 $DEST_APP"
$SUDO rm -rf "$DEST_APP"
# ditto 會保留簽章與擴充屬性，比 cp -R 可靠。
$SUDO ditto "$SRC_APP" "$DEST_APP"

echo "==> 驗證安裝結果"
test -x "$DEST_APP/Contents/MacOS/rscommander"
VERSION="$(defaults read "$DEST_APP/Contents/Info" CFBundleShortVersionString)"
echo "==> 完成：RSCommander ${VERSION} 已安裝至 $DEST_APP"
