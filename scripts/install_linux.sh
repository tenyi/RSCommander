#!/usr/bin/env bash
# 編譯 release 版本並安裝 RSCommander 執行檔、桌面啟動項目與圖示至 Linux 系統（預設 /usr/local）。
# 用法：
#   ./scripts/install_linux.sh          # 安裝至 /usr/local（需要時自動使用 sudo）
#   ./scripts/install_linux.sh --user   # 安裝至 ~/.local
#   PREFIX=/opt/rscommander ./scripts/install_linux.sh
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT_DIR"

if [[ "$(uname -s)" != "Linux" ]]; then
    echo "錯誤：此腳本只能在 Linux 上執行" >&2
    exit 1
fi

PREFIX="${PREFIX:-/usr/local}"
if [[ "${1:-}" == "--user" ]]; then
    PREFIX="$HOME/.local"
    shift
elif [[ "${1:-}" == "-h" || "${1:-}" == "--help" ]]; then
    sed -n '2,6p' "$0" | sed 's/^# \?//'
    exit 0
fi

if [[ "$#" -gt 0 ]]; then
    echo "錯誤：未知參數：$*" >&2
    exit 1
fi

if ! command -v cargo >/dev/null 2>&1; then
    echo "錯誤：找不到 cargo，請先安裝 Rust 工具鏈" >&2
    exit 1
fi

BIN_DIR="$PREFIX/bin"
BIN_PATH="$BIN_DIR/rscommander"
APP_DIR="$PREFIX/share/applications"
DESKTOP_FILE="$APP_DIR/rscommander.desktop"
ICON_ROOT="$PREFIX/share/icons/hicolor"

# 從 Cargo.toml 讀取版本號。
VERSION="$(awk -F '"' '/^version = / { print $2; exit }' Cargo.toml)"

TMP_DIR="$(mktemp -d)"
trap 'rm -rf "$TMP_DIR"' EXIT
ICONSET_DIR="$TMP_DIR/RSCommander.iconset"

echo "==> 建置 release 執行檔（RSCommander ${VERSION}）"
cargo build --release --locked --bin rscommander

echo "==> 產生多尺寸應用程式圖示"
cargo run --release --locked --example make_iconset -- "$ICONSET_DIR"

# 目標目錄若不可寫入（非 root），改用 sudo。
SUDO=""
if [[ "${EUID:-$(id -u)}" -ne 0 ]]; then
    CHECK_DIR="$PREFIX"
    while [[ ! -e "$CHECK_DIR" && "$CHECK_DIR" != "/" ]]; do
        CHECK_DIR="$(dirname "$CHECK_DIR")"
    done
    if [[ ! -w "$CHECK_DIR" ]] || { [[ -d "$BIN_DIR" ]] && [[ ! -w "$BIN_DIR" ]]; }; then
        if command -v sudo >/dev/null 2>&1; then
            SUDO="sudo"
        else
            echo "錯誤：無法寫入 $PREFIX 且找不到 sudo，請改用 root 執行或加上 --user" >&2
            exit 1
        fi
    fi
fi

echo "==> 安裝執行檔至 $BIN_PATH"
$SUDO install -Dm755 "$ROOT_DIR/target/release/rscommander" "$BIN_PATH"
# unrar-rs 的授權要求隨二進位散布此檔。
$SUDO install -Dm644 "$ROOT_DIR/licenses/unrar-rs.txt" "$PREFIX/share/licenses/rscommander/unrar-rs.txt"

echo "==> 安裝圖示至 $ICON_ROOT"
ICON_MAPPINGS=(
    "icon_16x16.png:16x16"
    "icon_32x32.png:32x32"
    "icon_32x32@2x.png:64x64"
    "icon_128x128.png:128x128"
    "icon_256x256.png:256x256"
    "icon_512x512.png:512x512"
)
for mapping in "${ICON_MAPPINGS[@]}"; do
    src_name="${mapping%%:*}"
    size_dir="${mapping##*:}"
    $SUDO install -Dm644 \
        "$ICONSET_DIR/$src_name" \
        "$ICON_ROOT/${size_dir}/apps/rscommander.png"
done

APP_DIR_EXISTED=0
[[ -d "$APP_DIR" ]] && APP_DIR_EXISTED=1

echo "==> 安裝桌面啟動項目至 $DESKTOP_FILE"
cat > "$TMP_DIR/rscommander.desktop" <<EOF
[Desktop Entry]
Type=Application
Name=RSCommander
GenericName=Dual-Pane File Manager
Comment=A clean-room Rust reimplementation of a dual-pane orthodox file manager in the spirit of Total Commander
Exec=${BIN_PATH} %F
Icon=rscommander
Terminal=false
Categories=System;FileTools;FileManager;
StartupNotify=true
StartupWMClass=RSCommander
EOF
$SUDO install -Dm644 "$TMP_DIR/rscommander.desktop" "$DESKTOP_FILE"

# 若 hicolor 尚無 index.theme，補上系統預設檔以便更新圖示快取。
if [[ -f /usr/share/icons/hicolor/index.theme && ! -f "$ICON_ROOT/index.theme" ]]; then
    $SUDO install -Dm644 /usr/share/icons/hicolor/index.theme "$ICON_ROOT/index.theme"
fi
if command -v gtk-update-icon-cache >/dev/null 2>&1 && [[ -f "$ICON_ROOT/index.theme" ]]; then
    $SUDO gtk-update-icon-cache -f -t "$ICON_ROOT" >/dev/null 2>&1 || true
fi
if command -v update-desktop-database >/dev/null 2>&1; then
    $SUDO update-desktop-database "$APP_DIR" >/dev/null 2>&1 || true
fi

echo "==> 驗證安裝結果"
test -x "$BIN_PATH"
test -f "$DESKTOP_FILE"
test -f "$ICON_ROOT/256x256/apps/rscommander.png"

if [[ ":$PATH:" != *":$BIN_DIR:"* ]]; then
    echo "提示：$BIN_DIR 不在目前的 PATH 中，建議將其加入 shell 設定檔"
fi

if [[ "$APP_DIR_EXISTED" -eq 0 ]]; then
    if command -v omarchy-restart-shell >/dev/null 2>&1; then
        echo "提示：$APP_DIR 為新建目錄，若系統選單未立即出現，請執行 omarchy restart shell"
    else
        echo "提示：$APP_DIR 為新建目錄，若系統選單未立即出現，請重新啟動桌面選單或重新登入"
    fi
fi

echo "==> 完成：RSCommander ${VERSION} 已安裝至 $BIN_PATH"
