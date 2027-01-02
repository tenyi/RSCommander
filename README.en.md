# RSCommander

[繁體中文](README.md) | **English** | [简体中文](README.zh-CN.md)

A **Rust** dual-pane file manager (clean-room implementation; supports Windows, macOS and Linux).

## Status: 0.17.4 (built and tested automatically on Windows, macOS and Linux)

> Most new features in 0.16.0 and 0.17.x have been tried by hand on macOS only; Windows and Linux have automated test coverage only.

### Core browsing and view modes
- **Dual panes**: left / right panes, draggable divider, adjustable split ratio in Settings (20%–80%), highlighted active pane, `Tab` to switch.
- **Directory browsing and Directory Hotlist**: drive drop-down (or a button per drive, in Settings), path input (`Enter` to go, `Esc` to revert), up / back / forward history, `..` entry, refresh (`F2` / `Ctrl+R`), and the **Directory Hotlist (`Ctrl+D` / macOS `Cmd+B`, toolbar bookmark button or `*` in the path bar)** with live filtering, keyboard jumping, one-click add for the current pane or both panes, editing, sorting and persistence.
- **Three panel view modes (switched and remembered per pane)**:
  - **Full (`Ctrl+F2`)**: customizable columns (visibility, order and width of Ext / Size / Date / Attr), drag header edges to resize, click a header to sort.
  - **Brief (`Ctrl+F1`)**: icon and file name only, maximizing list width.
  - **Thumbnails (`Ctrl+Shift+F1`)**: virtualized card grid; images are decoded asynchronously in the background (96×96 LRU cache, zero blocking of the main thread); non-images show a large 3D icon. Supports click, multi-select, double-click to open and context menus.
- **Directory memory**: leaving a folder or switching tabs remembers the cursor item, the selection set and the exact scroll position, and restores them on return.
- **Save / restore selection (`Alt+Shift+M` / `Alt+Shift+R`)**: remembers the selected names so they can be selected again in the same or another folder; not kept after the program exits.
- **Selection and in-place rename**: `Insert` / `Space`, `Ctrl/Cmd` + click for non-contiguous selection, `Ctrl+A`, `+` / `-` by mask, `Alt+Plus` / `Alt+Minus` by same extension, context menu and the Total Commander right-click selection mode. **Slow double-click on a file name to rename in place** (files preselect the base name; can be toggled in Settings).
- **Quick search / quick filter / tabs**: type a prefix to jump, `Ctrl+S` for a mask filter; `Ctrl+T` / `Ctrl+Shift+T` / `Ctrl+W` / `Ctrl+Tab` / `Ctrl+Up` for multi-tab management, plus a tab context menu. Middle-click closes a tab; the close button on tabs is hidden by default and can be enabled in Settings.

### Background file operations
- **Background threads + progress window + cancel + quit confirmation**: copy, move, delete (including per-item progress and cancel for Recycle Bin / Trash), archive extract / pack, checksum create / verify, and split / merge all run in the background. If operations are still running when the window is closed, a confirmation prompt appears first.
- **F5 copy / extract** and **Shift+F5 copy-and-rename in the same directory**: when copying a single file, edit the name in the target path to rename the copy; the conflict list supports per-item checkboxes, Overwrite all, Skip all and Cancel.
- **Verify after copying (Settings > Operation, off by default)**: reads the target back and compares CRC-32; on a mismatch an error is reported and any existing file is kept.
- **F6 move / rename**, **Shift+F6 rename in the same directory**, **F7 / Shift+F7 new folder**, **Shift+F4 new text file**, **F8 / Delete move to Trash / Recycle Bin**, **Shift+F8 delete permanently**.
- **Multi-Rename Tool (`Ctrl+M`)**: `[N]` / `[E]` / `[C]` and modification time `[YYYY]` `[MM]` `[DD]` `[hh]` `[nn]` `[ss]` rules, search and replace (with optional regular expressions and `$1` groups), prefix / suffix, case conversion, live preview, two-phase swap rename, and rules that can be saved as presets.
- **File clipboard (`Ctrl+C` / `Ctrl+X` / `Ctrl+V`)**: Windows `CF_HDROP`, macOS JXA / `NSPasteboard`, interoperable with the system file manager.

### Background Transfer Manager (`Ctrl+Shift+B` / macOS `Cmd+Shift+B`)
- **Non-blocking queueing**: the Copy, Move, Extract and Pack dialogs have a `Queue` button (`F2`) that adds the job to a FIFO background queue; a running foreground job can be sent to the background with one click (`Background`).
- **Sequential execution**: only one heavy I/O job runs at a time, so jobs do not compete for disk bandwidth.
- **Pause / resume**: the foreground progress window and the queue both offer `Pause` / `Resume`, taking effect at every file and every 64 KiB block boundary.
- **Queue management**: reorder or remove pending items, cancel the current job, retry failed or cancelled jobs, and keep the last 50 history entries. The status bar shows a live badge, and closing the window asks for confirmation while jobs are still running.

### Remote connections (FTP / FTPS / SFTP / SMB, `Ctrl+F` / macOS `Cmd+K`)
- **Connection manager**: stores multiple connection profiles (host, port, user, protocol); open it from the toolbar `Remote` button or the menu. `Ctrl+Shift+F` (macOS `Cmd+Shift+K`) disconnects.
- **Protocols**: FTP and Explicit FTPS (`suppaftp` + `rustls`); SFTP (`russh` + `russh-sftp`, with password and private-key authentication); SMB (`smb://`, enter directly in the path bar or open via Connection Manager — prefers native OS mounts and falls back automatically to pure-Rust `smb2`). For FTPS you can explicitly opt in to accepting self-signed certificates in the connection settings. An interrupted download resumes when you download the same file again, and an existing local file is untouched until the download completes.
- **Remote tabs**: browse remote directories in a virtual tab, with create folder, rename and in-place rename, recursive delete, and `F3` preview of the start of a remote file.
- **Upload and download**: integrated with the background queue, streamed, and can be paused or cancelled. An upload goes to a temporary remote file (`rscmd-part-*`) and replaces the original only when complete; upload the same file again after an interruption to resume.
- **Security**: passwords and private-key passphrases are kept in memory only, are never written to `rscommander.ini`, and never appear in `Debug` logs. Every remote file name is checked before building a path: it must not contain `/`, `\`, `\0`, `..` or line-break characters, which prevents path traversal and FTP command injection.

### Multi-format archives (ZIP / 7z / tar / gz / bz2 / xz / zst / RAR)
- **Open formats built in with pure Rust**:
  - **ZIP (`.zip`)**: `zip` crate (Stored / Deflate). Cross-platform file name encoding detection (UTF-8 / `chardetng` Big5 / GBK / Shift-JIS / CP437), Unicode NFC normalization and `__MACOSX` filtering. Encrypted ZIP files (AES / ZipCrypto) can be browsed, viewed and extracted; passwords are kept in memory only. AES-256 encrypted ZIP files can be created (contents only; file names stay visible).
  - **7z (`.7z`)**: pure-Rust `sevenz-rust2` for browsing, single-file reading, extraction and packing (LZMA2 / COPY, with optional AES-256 password encryption). Encrypted 7z files, including those with an encrypted file list, can be opened and extracted (the password is kept in memory only).
  - **tar family (`.tar`, `.tar.gz` / `.tgz`, `.tar.bz2`, `.tar.xz`, `.tar.zst`) and single compressed files (`.gz` / `.bz2` / `.xz` / `.zst`)**: browsing, single-file reading and extraction. tar, tar.gz, tar.xz, tar.zst and zst can be created; bz2 is read-only. The file list of a large compressed tar is read in the background.
- **RAR (`.rar`)**:
  - **Packing and encryption**: run through the external `rar` program (supports `-hp` header and data encryption; set the path in "Settings > Archives" or let it auto-detect).
  - **Browsing and extraction**: uses the built-in `unrar-rs` by default (RAR4 / RAR5, encrypted, solid and split archives); "Settings > Archives" can switch to the external `unrar` / `rar` instead (which cannot open encrypted RAR archives here).
- **Test archive (`Alt+Shift+F9`)**: decodes all contents and checks the checksums without writing to disk, then lists the damaged entries.
- **Safety**: every archive extraction enforces zip-slip path normalization, refuses to traverse existing symlinked parent directories, and checks declared size limits. Archives are written to a temporary file first and then atomically replaced, so cancelling or failing never damages existing files.

### Standalone Lister window and Quick View (F3 / Ctrl+Y)
- **Standalone Lister window (F3)**: opens a non-blocking viewer in a native window (up to 16; the same file refocuses and reloads). Switch live between **Preview** (images including SVG, TIFF and ICO / Markdown + Mermaid diagrams / readable HTML, synced with light / dark theme), **Text** (virtualized word wrap, live search with `Find` / `Aa` / `Prev` / `Next`, manual encoding choice) and **Hex** (first 64 KiB). Includes Reload and "Follow cursor".
- **Inline Quick View (`Ctrl+Y`)**: instantly previews text, images, Markdown + Mermaid, HTML, folders and archive summaries in the other pane. The `Pop out` button at the top turns it into a standalone follow-cursor window. An option in Settings > Tools & Viewer opens it in a separate window by default.
- **Document preview (Quick View and Lister)**: PDF (page rendering, zoom), Excel / ODS (`xlsx`/`xlsm`/`xlsb`/`xls`/`ods`, sheet tabs and grid), Word (`docx`) and PowerPoint (`pptx`, text, tables and pictures only). Loads in the background and needs no Office or other program; the Lister Text mode searches the extracted text.

### Built-in editor (F4)
- **Runs as a separate process**: press F4 on a file to open it in a new window, or run `rscommander --edit <file>`. Closing the window releases the editor's memory and never affects the main program.
- **Editing**: syntax highlighting, undo / redo, indentation, find and replace (match case, regular expressions), and input method support.
- **Encodings and line endings**: detected automatically and switchable (UTF-8, UTF-16, Big5, GB18030, Shift_JIS and others). Saving is refused when the target encoding cannot represent a character, so text is never silently replaced.
- **Safe saving**: writes a temporary file before replacing the original and keeps permissions; asks first when another program changed the file; prompts for unsaved changes when closing or quitting.
- **Using an external editor instead**: clear "Edit files with the built-in editor (F4)" in Settings > Tools & Viewer. If you had already set an external editor, that setting is kept.

### Search, compare, synchronize and tools
- **Find Files (`Alt+F7`)**: name masks, content search (both accept regular expressions), advanced conditions (date range / not older than / file size limits / attribute filters), background cancel, **Feed to listbox** to send results to a panel list, and viewing results directly in a standalone Lister window.
- **Duplicate files**: tick "Find duplicate files" in Find Files to group files by size and SHA-256 content; send the groups to a panel list and handle them yourself. Empty files and hard links are left out, and nothing is deleted automatically.
- **Custom toolbar buttons**: add external commands in "Settings > Tools & Viewer" with `%1` (file under the cursor), `%s` (selected items), `%d` (current folder) and `%t` (folder of the other pane). Programs are started directly, without a shell.
- **Compare by content (`Alt+C`)**: full support for four selection pairing rules; files inside archives can be compared read-only. Opens in its own window, also available as `rscommander --compare <left> <right>`:
  - **Differences**: changed text within a line is shown in red, `F8` / `F7` jump to the next / previous difference, and the current row is repeated at the bottom with both sides stacked. Side-by-side or one-above-the-other layout, with adjustable font and size.
  - **Options**: match case, ignore repeated spaces (a run of spaces counts as one; leading and trailing spaces do not count), ignore frequently occurring lines (blank lines, lone brackets and the like are not used to line up the files; different content is still a difference). Options are kept in `rscommander-compare.ini`.
  - **Editing**: edit mode, copy a difference to either side, undo, find, and choose the encoding of each side. Saving follows the same rules as the built-in editor and keeps the encoding and line endings.
  - **Binary**: byte-by-byte hex comparison with no size limit; used automatically for files that are not text.
  - **Using an external tool instead**: clear "Compare files with the built-in compare tool" in Settings > Tools & Viewer, then pick an installed tool such as WinMerge, Beyond Compare, DiffMerge, KDiff3 or Meld, or enter a command (`%1` = left file, `%2` = right file).
- **Synchronize directories (`Alt+S`)**: background scan and execution (subfolders and content comparison supported), action cycling and mtime preservation. One-sided empty folders can be created or deleted, and deletions go to the Recycle Bin / Trash by default.
- **Compare file lists (`Shift+F2`)**, **with subfolders (`Alt+Shift+F2`, scans in the background and marks folders that differ)** and **Mark newer, hide same (`Ctrl+Shift+F2`)**.
- **SHA-256 / MD5 checksum files (`Ctrl+Shift+H` / `Alt+Shift+H`)**: create a single file or one per file (recursive folders); verify GNU / BSD checksum files with an error-filtered report.
- **Split and merge files (`Ctrl+Shift+S` / `Alt+Shift+S`)**: Total Commander `.001` / `.002`… + `.crc` format, CRC-32 computed with `flate2::Crc`; common presets, custom size, or equal split by part count.

### Menu bar and system tray (cross-platform native menus)

- **Unified menu tree (`src/menu.rs`)**: six top-level menus (File / Edit / View / Select / Tools / Options) covering all 94 commands, sharing the same `Command` set and i18n strings with the toolbar and shortcuts.
- **In-window menu bar (Linux / Windows)**: drawn with the egui `MenuBar`, shows shortcut hints, runs commands on the item under the cursor when nothing is selected, greys out commands that cannot run right now with the reason on hover, and checks the current view mode.
- **macOS native menu bar**: `muda` builds an `NSMenu` attached to `NSApp`, so the system menu bar appears at the top of the screen (with the Apple application menu, ⌘, for Settings and ⌘Q to quit). All other shortcuts are still handled by egui, which prevents AppKit from swallowing keys and breaking copy / paste in text fields.
- **Linux global menu (D-Bus, experimental)**: exports `com.canonical.dbusmenu` (`/MenuBar`), `org.gtk.Menus` (`/org/rscommander/MenuBar`) and `org.gtk.Actions` (`/org/rscommander`) on the session bus as `org.rscommander.RSCommander`; menu clicks return to the main loop to run the existing commands.
  - **X11 (including XWayland)**: registers with the desktop environment automatically at startup by writing window properties (`_KDE_NET_WM_APPMENU_*` for KDE, `_GTK_*` read by the GNOME global menu extension) and calling `com.canonical.AppMenu.Registrar.RegisterWindow`. The desktop needs a component that supports global menus (such as KDE's "Global Menu" widget or a GNOME AppMenu extension).
  - **Pure Wayland**: only KDE Plasma is supported, through its `org_kde_kwin_appmenu` protocol (add the "Global Menu" widget to a panel). Other compositors have no registration method; use the in-window menu bar instead.
  - Not yet verified on real GNOME / KDE machines. Desktops without a global menu (such as Hyprland) are unaffected and keep using the in-window menu bar and the tray icon.
- **System tray icon**: a menu bar icon (`NSStatusItem`) on macOS and a StatusNotifierItem (KSNI, no GTK required) on Linux. The menu has Show window / Hotlist / Search / Settings / Quit. "Show menu bar" and "Show tray icon" can be toggled in "Settings → General → Layout".

### Skeuomorphic look, Traditional Chinese i18n and seven settings tabs (Alt+O / Cmd+,)
- **3D skeuomorphic style (iOS 5 style)**: light / dark / follow-system appearance, four toolbar icon styles and sixteen App Icon styles (high-resolution transparent embedded PNGs with a CPU SDF rasterizer as fallback; the default is the tabbed-folder TabsRust), metallic gradient toolbar / header / dialog title bars and glossy buttons.
- **Seven-tab macOS-style settings window**:
  1. **General**: restore on startup, default paths, command history limit, UI element toggles and **top toolbar and bottom bar button customization**.
  2. **Display**: UI language (English / Traditional Chinese), font family / size / **bold / italic**, sort rules, size / date formats, row density, **custom columns (visibility / order / width)**, **per-pane view mode and split ratio**.
  3. **Appearance**: light / dark mode, separate color schemes for each, zebra stripes, icon style, App Icon and **file name colors by mask**.
  4. **Operation**: default delete and conflict policies, confirmation toggles, single-click open, slow double-click in-place rename, right-click selection mode, verify after copying.
  5. **Tools & Viewer**: built-in or custom external editor, **custom toolbar buttons**, **default terminal (pick an installed one or enter a command line; used by the toolbar Terminal button and `Alt+T`)**, viewer and Quick View preferences.
  6. **Archives**: archive opening behavior, default pack format, default compression, create a subfolder on extraction, external `rar` / `unrar` paths and live detection status.
  7. **Shortcuts**: Total Commander / macOS dual shortcut schemes and a searchable custom editor.
- **Packaging and installation**: on macOS, `scripts/package_macos.sh` and `scripts/install_macos.sh` (`.app`); on Linux, `scripts/install_linux.sh`.

## Build and run

macOS:

```bash
cargo test --offline
cargo run --release -- ~/Desktop ~/Downloads
# Package or install to /Applications/RSCommander.app:
./scripts/package_macos.sh
./scripts/install_macos.sh
```

Linux:

```bash
cargo run --release -- ~/Downloads ~/Documents
# Install the binary, desktop entry and icons (--user installs to ~/.local):
./scripts/install_linux.sh --user
```

Windows (requires Rust 1.98+, edition 2024, MSVC Build Tools):

```powershell
cargo test --offline
cargo build --release --offline
.\target\release\rscommander.exe
# Specify start paths or arguments:
.\target\release\rscommander.exe /L=D:\Work /R=D:\Data
```

> The graphics backend is `wgpu`. Main third-party crates: `eframe` / `egui_extras`, `egui_commonmark`, `html5ever`, `fermaid` / `resvg`, `zip`, `flate2`, `sevenz-rust2`, `zstd`, `tar`, `bzip2`, `lzma-rust2`, `regex`, `syntect`, `suppaftp`, `russh` / `russh-sftp`, `webpki-roots`, `image`, `encoding_rs`, `chardetng`, `unicode-normalization`, `sha2`, `md-5`; tests use `egui_kittest`.

## Common shortcuts (Total Commander scheme; macOS also gets `Cmd` keys by default, switchable in Settings)

| Key | Action |
| --- | --- |
| `Tab` | Switch active pane |
| `Enter` | Open folder / browse archive / open file with the system default program |
| `Backspace` | Go to parent folder / leave archive or search list |
| `Alt+Left` / `Alt+Right` | Directory history back / forward (macOS: `Cmd+[` / `Cmd+]`) |
| `Alt+F1` / `Alt+F2` | Drive selection for left / right pane (macOS: `Cmd+1` / `Cmd+2`) |
| `Ctrl+D` (macOS: `Cmd+B`) | Open the Directory Hotlist |
| `Ctrl+F1` / `Ctrl+F2` / `Ctrl+Shift+F1` | Switch panel view mode: Brief / Full / Thumbnails |
| `Ctrl+F3` / `F4` / `F5` / `F6` | Sort by Name / Ext / Date / Size |
| `Insert` / `Space` / `Ctrl(Cmd)+Click` | Select item / non-contiguous multi-select |
| `+` / `-` / `Alt+Plus` / `Alt+Minus` | Select / deselect by mask or same extension |
| `Ctrl+A` / `Ctrl+Minus` | Select all / deselect all |
| `Ctrl+S` | Quick filter |
| `F2` / `Ctrl+R` | Refresh |
| `F3` / `Ctrl+Y` | Open standalone Lister window / toggle Quick View |
| `Ctrl+Shift+Y` | Open Quick View in a separate window (`Ctrl+Y` closes it) |
| `F4` / `Shift+F4` | Edit file (built-in or external editor) / new text file |
| `F5` / `Shift+F5` / `Alt+F5` | Copy or extract / copy-and-rename in same directory / pack into archive |
| `F6` / `Shift+F6` | Move or rename / rename in same directory (slow double-click also renames in place) |
| `F7` / `Shift+F7` | New folder (current pane / other pane) |
| `F8` / `Delete` / `Shift+F8` | Move to Trash / Recycle Bin / delete permanently |
| `Ctrl+M` | Multi-Rename Tool |
| `Ctrl+F` (macOS: `Cmd+K`) / `Ctrl+Shift+F` (macOS: `Cmd+Shift+K`) | Remote connections (FTP / FTPS / SFTP / SMB) / disconnect remote session |
| `Ctrl+Shift+B` (macOS: `Cmd+Shift+B`) | Background Transfer Manager |
| `Ctrl+C` / `Ctrl+X` / `Ctrl+V` | Copy / cut / paste files |
| `Alt+F7` | Find Files advanced search (with Feed to listbox) |
| `Alt+C` / `Alt+S` | Compare by content / Synchronize directories |
| `Shift+F2` / `Ctrl+Shift+F2` | Compare file lists / Mark newer, hide same |
| `Alt+Shift+F2` | Compare file lists with subfolders |
| `Ctrl+Shift+H` / `Alt+Shift+H` | Create / verify SHA-256 or MD5 checksum files |
| `Ctrl+Shift+S` / `Alt+Shift+S` | Split file / merge parts (`.001` / `.crc`) |
| `Alt+Shift+F9` | Test archive |
| `Alt+Shift+M` / `Alt+Shift+R` | Save / restore selection |
| `Alt+O` (macOS: `Cmd+,`) | Open Settings |
| `Alt+Enter` / `Ctrl+L` / `Alt+F8` / `F1` | Properties / calculate size / command history / help |

## Testing

```bash
cargo fmt --check
cargo test --offline
cargo clippy --all-targets --offline -- -D warnings
```

**All tests pass** on Linux, Windows and macOS. They cover the core algorithms (listing, sorting, file operations, background queue, remote connections, multi-rename, ZIP / 7z / tar family / RAR archives, checksums, split / merge, search, compare, sync, font parsing, config round-trip, Traditional Chinese i18n completeness, shortcut schemes, icons and skeuomorphic widgets) and headless `egui_kittest` end-to-end UI flows.

## Project structure

```
src/
  lib.rs            library entry point
  main.rs           eframe entry point and command-line arguments
  app.rs            egui dual-pane UI, view modes and thumbnail cache, dialogs, background jobs, directory hotlist, in-place rename
  panel.rs          tab and panel state (archive browsing, history, scroll / cursor memory, compare and search result lists)
  lister.rs         standalone Lister / Quick View windows (text search, Hex, image thumbnails and Markdown preview)
  editor/           built-in editor (`--edit`) and compare window (`--compare`): text buffer, file I/O, syntax highlighting, find and replace
  docview/          PDF, spreadsheet, Word / PowerPoint document preview (background loading)
  transfer_queue.rs background job queue (FIFO, pause / resume, reorder, cancel, retry, history)
  viewer.rs         safe file reading, line index, Unicode-safe search and Hex loading
  htmlview.rs       Converts HTML to Markdown for reading
  mdview.rs         Markdown rendering and Mermaid diagram rasterization
  settings_ui.rs    macOS-style seven-tab settings UI and AppPrefs
  context_menu.rs   context menus for file rows, path bar, tab bar and empty areas
  keymap.rs         Command enum, Total Commander / macOS shortcut schemes and overrides
  menu.rs           unified menu tree (six top-level menus covering all 94 commands) and compact tray menu
  menubar.rs        in-window menu bar (egui MenuBar; Linux / Windows)
  menu_macos.rs     macOS native menu bar (muda NSMenu, with ⌘Q quit and ⌘, Settings)
  menu_dbus.rs      Linux global menu export (dbusmenu + org.gtk.Menus / org.gtk.Actions) and AppMenu registration
  menu_x11.rs       X11 window ID and global menu window properties (KDE / GTK)
  tray.rs           system tray icon (macOS NSStatusItem / Linux KSNI)
  icons.rs          high-resolution embedded PNG icon themes, App Icon and CPU SDF rasterizer
  skin.rs           iOS 5 skeuomorphic look (gradient toolbar, glossy buttons, dialog title bars, light / dark palettes)
  i18n/             tr! macro and Traditional Chinese translation table (with completeness test)
  core/
    entry.rs        file entry model and attribute constants
    listing.rs      directory listing, natural sort and filtering
    wildcard.rs     wildcard mask matching
    format.rs       size / date / attribute formatting
    remote.rs       FTP / FTPS / SFTP / SMB remote connections (browse, create, rename, recursive delete, streamed upload / download, in-memory credentials)
    smb_native.rs   `smb://` URL parsing and native OS SMB mount integration (falls back to pure-Rust `smb2`)
    ops.rs          background copy, move, delete, Recycle Bin, create folder / file (with progress / cancel)
    rename.rs       multi-rename rules and two-phase execution
    archive.rs      unified archive entry point and ZIP implementation (encoding detection, NFC normalization, zip-slip protection)
    archive_ext.rs  7z (sevenz-rust2), tar family, single compressed files and external RAR backends
    rar_builtin.rs  built-in RAR reading backend (unrar-rs)
    checksum.rs     SHA-256 / MD5 creation and verification
    split.rs        file split and merge (.001/.crc + CRC-32)
    search.rs       recursive name / content / advanced-condition search
    duplicates.rs   finds files with the same content
    compare.rs      Compare by content and Compare file lists
    sync.rs         directory synchronization scan and execution
    wincmd.rs       `wincmd.ini` directory hotlist import
    platform.rs     Windows Win32 FFI and Unix / macOS platform layer
    config.rs       rscommander.ini parsing and serialization
    fonts.rs        system font scanning and sfnt name table parsing (Regular / Bold / Italic / Bold Italic)
```

## Known limitations

- The background queue runs jobs one after another; jobs never run in parallel.
- Remote connections: SFTP checks the server host key against `~/.ssh/known_hosts`: you confirm the fingerprint on first connection, and a changed key is rejected (host certificates and wildcard entries are not supported). Plain FTP is not encrypted.
- Moving to Recycle Bin / Trash can be cancelled only per top-level item. On macOS, moving to Trash across volumes reports an error, and the file clipboard works through `osascript`.
- Browsing inside archives is read-only (no direct delete / rename / add; extract first). RAR packing and encryption depend on the external `rar` program.
- Quick View / Lister image support covers PNG / JPEG / GIF (first frame) / BMP / WebP / TIFF (first page) / ICO / SVG (linked external files are not loaded). Video / audio are not supported. Document preview opens encrypted files after asking for the password (kept in memory only), does not support legacy `doc`/`ppt`, and is limited to 128 MiB per file (32 MiB remote). Word pagination, headers and footers, and spreadsheet number formats, merged cells and charts are not reproduced.
- Find Files does not search inside archives and does not follow symlinks. Content regular expressions match line by line, never across lines.
- A compressed tar has no index: viewing (F3) a file inside a large one decodes from the start. This runs in the background and the viewer shows a loading message until it finishes.
- When verifying after a copy, the operating system may return cached data, so not every disk write error can be detected.
- Compare by content: text comparison is limited to 100 MB per file (larger files are compared as binary) and archive entries to 64 MiB; binary mode has no find or editing. Compare file lists checks only size and modification time and skips symlinks; with subfolders it marks whole folders, so review the conflict list when copying. Synchronize directories skips symlinks, and deletion is permanent with no undo when the Recycle Bin / Trash option is off.
- The HTML view is for reading only: it does not reproduce the page design, run scripts or load images and other external resources, and only web and mail links open, in the default browser or mail program (the same applies to the Markdown view); relative paths, in-page anchors and `file:` links are not supported. For the full page, use "Open in browser" in the F3 viewer.
- The built-in editor has no Save As or word wrap, searches cannot span lines, and files are limited to 100 MB. Lines over 2 KB are not highlighted. It has been tried by hand on macOS only so far.
- Not yet implemented: importing other `wincmd.ini` settings (only the directory hotlist is supported, via Directory Hotlist > Manage). WLX / WCX / WFX / WDX plugins and native shell icons are not supported.

## License and contributing

- License: [MIT License](LICENSE). The `unrar-rs` library behind the built-in RAR support carries the additional unRAR license restriction, see [licenses/unrar-rs.txt](licenses/unrar-rs.txt).
- Contributing: the project is at an early stage and does not accept external Pull Requests for now (only collaborators can open them); this will change once the project matures. Reporting problems through Issues is welcome.
