# RSCommander

[繁體中文](README.md) | [English](README.en.md) | **简体中文**

以 **Rust** 制作双面板文件管理器（clean-room 实现，支持 Windows、macOS 与 Linux）。

## 当前状态：0.17.4（Windows、macOS、Linux 都会自动编译并运行测试）

> 0.16.0 与 0.17.x 的多数新功能只在 macOS 实际操作过；Windows 与 Linux 只跑过自动测试。

### 核心浏览与查看模式
- **双面板**：左 / 右面板、可拖动分隔线、可在设置中调整分割比例（20%–80%）、活动面板高亮、`Tab` 切换。
- **目录浏览与目录热列表**：磁盘下拉菜单（可在设置中改为整排按钮）、路径输入（`Enter` 前往、`Esc` 还原）、上级 / 上一页 / 下一页历史、`..` 项目、刷新（`F2` / `Ctrl+R`）、**目录热列表（`Ctrl+D` / macOS `Cmd+B`、工具栏书签按钮或路径栏 `*`）** 支持实时过滤、键盘跳转、单／双面板一键添加、编辑、排序与持久化。
- **三种面板查看模式（各面板独立切换与记忆）**：
  - **Full（完整详细，`Ctrl+F2`）**：支持自定义列显示、顺序调整与宽度（Ext / Size / Date / Attr），支持表头拖动调整宽度与点击标题排序。
  - **Brief（精简，`Ctrl+F1`）**：仅显示图标与文件名，最大化列表宽度。
  - **Thumbnails（缩略图网格，`Ctrl+Shift+F1`）**：虚拟化卡片网格，图片在后台异步解码缩略图（96×96 LRU 缓存，主线程零阻塞），非图片显示 3D 大图标，支持单击、多选、双击打开与右键菜单。
- **目录记忆**：离开文件夹或切换标签页时记住光标项目、选择集合与精确滚动位置，返回时自动还原。
- **保存／还原选择（`Alt+Shift+M` / `Alt+Shift+R`）**：记住选择的文件名，可在同一个或另一个文件夹还原；退出程序后不保留。
- **选择与就地重命名**：`Insert` / `Space`、`Ctrl/Cmd` 点击非连续多选、`Ctrl+A`、`+` / `-` 按掩码、`Alt+Plus` / `Alt+Minus` 同扩展名、右键菜单与 Total Commander 右键选择模式；支持**慢速双击文件名就地编辑重命名**（文件预选主文件名，可在设置中开关）。
- **快速搜索 / 快速筛选 / 标签页**：直接输入前缀跳转、`Ctrl+S` 掩码筛选；`Ctrl+T` / `Ctrl+Shift+T` / `Ctrl+W` / `Ctrl+Tab` / `Ctrl+Up` 多标签页管理与标签页右键菜单；支持中键关闭标签页，标签页上的关闭按钮默认隐藏，可在设置中开启。

### 后台文件操作
- **后台线程 + 进度窗口 + 取消 + 退出确认**：复制、移动、删除（含回收站／废纸篓逐项进度与取消）、压缩包解压／压缩、校验文件创建／验证、分割／合并均在后台执行；窗口关闭时若仍有作业进行，会先显示确认提示。
- **F5 复制 / 解压**与 **Shift+F5 同目录复制重命名**：复制单个文件时可直接在目标路径修改文件名；冲突列表支持逐项勾选 / Overwrite all / Skip all / Cancel。
- **复制后验证（设置 > 操作，默认关闭）**：写入后重新读取目标并比较 CRC-32，不同时报告错误并保留原有文件。
- **F6 移动 / 重命名**、**Shift+F6 同目录重命名**、**F7 / Shift+F7 新建文件夹**、**Shift+F4 新建文本文件**、**F8 / Delete 移至废纸篓／回收站**、**Shift+F8 永久删除**。
- **批量重命名工具（`Ctrl+M`）**：`[N]` / `[E]` / `[C]` 与修改时间 `[YYYY]` `[MM]` `[DD]` `[hh]` `[nn]` `[ss]` 规则、搜索替换（可用正则表达式与 `$1` 分组）、前后缀、大小写转换、实时预览、两阶段交换重命名，规则可保存为预设。
- **文件剪贴板（`Ctrl+C` / `Ctrl+X` / `Ctrl+V`）**：Windows `CF_HDROP`、macOS JXA / `NSPasteboard`，与系统文件管理器互通。

### 后台作业队列（Background Transfer Manager，`Ctrl+Shift+B` / macOS `Cmd+Shift+B`）
- **非阻塞入队**：复制、移动、压缩包解压与压缩包打包对话框可按 `Queue`（`F2`）直接加入 FIFO 后台队列；正在运行的前台作业也可一键转为 `Background`。
- **顺序执行**：同一时间只运行一个大量 I/O 作业，避免互相抢占磁盘带宽。
- **暂停／恢复**：前台进度窗口与队列都提供 `Pause` / `Resume`，在每个文件与每个 64 KiB 块边界即时生效。
- **队列管理**：待执行项目可调整顺序、移除；可取消当前作业；失败或取消的作业可重试；保留最近 50 条历史记录。状态栏显示动态徽章，关闭窗口时若仍有作业会先确认。

### 远程连接（FTP / FTPS / SFTP / SMB，`Ctrl+F` / macOS `Cmd+K`）
- **连接管理器**：保存多组连接配置（主机、端口、用户、协议），通过工具栏 `Remote` 按钮或菜单打开；`Ctrl+Shift+F`（macOS `Cmd+Shift+K`）断开连接。
- **协议**：FTP 与 Explicit FTPS（`suppaftp` + `rustls`）；SFTP（`russh` + `russh-sftp`，支持密码与私钥认证）；SMB（`smb://`，可在路径栏直接输入或通过连接管理器打开，优先使用系统原生挂载，不可用时自动回退至纯 Rust `smb2`）。FTPS 可在连接设置中明确勾选接受自签名证书。下载中断后再次下载同一个文件即可续传，完成前不会改动本地已有文件。
- **远程标签页**：以虚拟标签页浏览远程目录，支持新建文件夹、重命名与就地重命名、递归删除，以及 `F3` 预览远程文件开头部分。
- **上传与下载**：集成后台作业队列，流式传输并可暂停、取消。上传先写入远程临时文件（`rscmd-part-*`），完成后才替换原文件；中断后再次上传同一个文件即可续传。
- **安全**：密码与私钥口令仅保存在内存中，绝不写入 `rscommander.ini`，也不会出现在 `Debug` 日志里；所有远程文件名在组成路径前都会验证不含 `/`、`\`、`\0`、`..` 与换行字符，防止路径穿越与 FTP 命令注入。

### 多格式压缩包（ZIP / 7z / tar / gz / bz2 / xz / zst / RAR）
- **纯 Rust 内置开放格式**：
  - **ZIP（`.zip`）**：`zip` crate（Stored / Deflate），支持跨平台文件名编码检测（UTF-8 / `chardetng` Big5 / GBK / Shift-JIS / CP437）、Unicode NFC 规范化与 `__MACOSX` 过滤；可浏览、查看与解压加密 ZIP（AES / ZipCrypto，密码只存于内存），也可创建 AES-256 加密 ZIP（只加密内容，文件名仍可见）。
  - **7z（`.7z`）**：`sevenz-rust2` 纯 Rust 支持浏览、单文件读取、解压与压缩（LZMA2 / COPY，支持可选 AES-256 密码加密）；可打开与解压加密 7z，包括文件名列表也加密的文件（密码只存于内存）。
  - **tar 系列（`.tar`、`.tar.gz` / `.tgz`、`.tar.bz2`、`.tar.xz`、`.tar.zst`）与单文件压缩（`.gz` / `.bz2` / `.xz` / `.zst`）**：浏览、单文件读取与解压；可创建 tar、tar.gz、tar.xz、tar.zst 与 zst，bz2 只能读取。大型压缩 tar 在后台读取列表。
- **RAR（`.rar`）**：
  - **压缩与加密**：通过外部 `rar` 程序执行（支持 `-hp` 文件头与数据加密，可在「设置 > 压缩与归档」指定路径或自动检测）。
  - **浏览与解压**：默认使用内置的 `unrar-rs`（支持 RAR4 / RAR5、加密、固实与分卷），也可在「设置 > 压缩与归档」改用外部 `unrar` / `rar`（不支持加密的 RAR）。
- **测试压缩包（`Alt+Shift+F9`）**：解开全部内容并核对校验码，不写入磁盘，并列出损坏的项目。
- **安全防护**：所有压缩包解压均强制执行 zip-slip 路径规范化检查、禁止穿越已有 symlink 父目录并检查声明大小上限；写入压缩包时先写临时文件再原子替换，取消或失败不会破坏已有文件。

### 独立 Lister 窗口与 Quick View（F3 / Ctrl+Y）
- **独立 Lister 窗口（F3）**：以原生多窗口打开非阻塞查看器（最多 16 个，同一文件聚焦并重新加载），支持 **Preview**（图片（含 SVG、TIFF、ICO）／Markdown＋Mermaid 图表／HTML 阅读内容，深浅色同步）／**Text**（虚拟化换行、实时搜索 `Find` / `Aa` / `Prev` / `Next`、手动选择编码）／**Hex**（前 64 KiB）实时切换、Reload 与「跟随光标（Follow cursor）」。
- **内嵌 Quick View（`Ctrl+Y`）**：在另一面板实时预览文本、图片、Markdown＋Mermaid、HTML、文件夹与压缩包摘要，顶部提供 `Pop out` 一键弹出为独立跟随窗口。也可在设置的 Tools & Viewer 分页改为默认在独立窗口打开。
- **文档预览（Quick View 与 Lister 共用）**：PDF（逐页绘制、缩放）、Excel／ODS（`xlsx`/`xlsm`/`xlsb`/`xls`/`ods`，工作表标签与网格）、Word（`docx`）与 PowerPoint（`pptx`，仅列出文本、表格与图片）。后台加载，无需安装 Office 或其他程序；Lister 的 Text 模式可搜索提取出的文本。

### 内置编辑器（F4）
- **以独立进程运行**：在光标文件上按 F4 打开新窗口，也可执行 `rscommander --edit <文件>`；关闭窗口即释放编辑器使用的内存，不影响主程序。
- **编辑**：语法高亮、撤销／重做、缩进、搜索与替换（可区分大小写、可用正则表达式），支持输入法。
- **编码与换行**：自动检测并可切换编码（UTF-8、UTF-16、Big5、GB18030、Shift_JIS 等）与换行格式；目标编码无法表示的字符会拒绝保存，不会悄悄换成其他字符。
- **安全保存**：先写入临时文件再替换原文件并保留权限；文件被其他程序修改时会先询问；关闭窗口或退出程序时提示未保存的更改。
- **改用外部编辑器**：在「设置 > Tools & Viewer」取消勾选「Edit files with the built-in editor (F4)」。此前已设置外部编辑器的用户会保持原设置。

### 搜索、比较、同步与工具
- **Find Files（`Alt+F7`）**：名称掩码、内容搜索（两者均可用正则表达式）、高级条件（日期区间 / 不早于 / 文件大小上下限 / 属性筛选）、后台取消、**Feed to listbox** 送至面板列表，并支持在搜索结果中直接用独立 Lister 窗口查看。
- **查找重复文件**：在 Find Files 勾选查找重复文件，按大小与 SHA-256 内容比较并分组列出，可送至面板列表后自行处理；空文件与硬链接不列入，不会自动删除。
- **自定义工具栏按钮**：在设置的 Tools & Viewer 添加外部命令，可用 `%1`（光标文件）、`%s`（选择项目）、`%d`（当前文件夹）、`%t`（另一面板文件夹）；直接运行程序，不经过 shell。
- **Compare by content（`Alt+C`）**：完整支持四条选择配对规则，也可比较压缩包内的文件（只读）。在独立窗口并排显示，也可执行 `rscommander --compare <左> <右>`：
  - **差异**：行内差异标红、`F8`／`F7` 跳到下一个／上一个差异、下方并列当前行的左右内容；可左右或上下排列，字体与大小可调。
  - **选项**：Match case、Ignore repeated spaces（连续空白视为一个，不计行首行尾空白）、Ignore frequently occurring lines（空行、单独的括号等不作为对齐依据，内容不同仍算差异）。选项存于 `rscommander-compare.ini`。
  - **编辑**：编辑模式、把差异复制到左边或右边、撤销、搜索、切换两侧编码；保存规则与内置编辑器相同，保留编码与换行格式。
  - **二进制**：以十六进制逐字节比较，不限文件大小；非文本文件会自动切换。
  - **改用外部工具**：在「设置 > Tools & Viewer」取消勾选「Compare files with the built-in compare tool」，再选择 WinMerge、Beyond Compare、DiffMerge、KDiff3、Meld 等已安装的工具，或自行输入命令行（`%1` 为左侧文件、`%2` 为右侧文件）。
- **Synchronize directories（`Alt+S`）**：后台扫描与执行（支持子文件夹与内容比较），动作循环切换并保留 mtime；可创建／删除单侧空文件夹，删除默认移至回收站／废纸篓。
- **Compare file lists（`Shift+F2`）**、**含子文件夹（`Alt+Shift+F2`，后台扫描并标记有差异的文件夹）** 与 **Mark newer, hide same（`Ctrl+Shift+F2`）**。
- **SHA-256 / MD5 校验文件（`Ctrl+Shift+H` / `Alt+Shift+H`）**：单个或每个文件独立创建（递归文件夹）、兼容 GNU / BSD 校验文件验证与错误筛选报告。
- **文件分割与合并（`Ctrl+Shift+S` / `Alt+Shift+S`）**：Total Commander `.001` / `.002`… + `.crc` 格式，复用 `flate2::Crc` 计算 CRC-32，支持常用预设／自定义大小／按份数平均分割。

### 菜单栏与系统托盘（跨平台原生菜单）

- **统一菜单树（`src/menu.rs`）**：文件 / 编辑 / 查看 / 选择 / 工具 / 选项 六个顶层菜单，涵盖全部 94 个命令，与工具栏、快捷键共用同一套 `Command` 与 i18n 文案。
- **窗口内菜单栏（Linux / Windows）**：以 egui `MenuBar` 绘制，显示快捷键提示，未选择文件时命令作用于光标所在项目，当前无法执行的命令会变灰并提示原因，并为当前查看模式打勾。
- **macOS 原生菜单栏**：`muda` 创建 `NSMenu` 挂到 `NSApp`，屏幕最上方即出现系统菜单栏（含 Apple 应用程序菜单、⌘, 设置、⌘Q 退出）；其余快捷键仍由 egui 处理，避免 AppKit 吃掉按键后文本框无法复制粘贴。
- **Linux 全局菜单（D-Bus，实验性）**：在 session bus 上以 `org.rscommander.RSCommander` 导出 `com.canonical.dbusmenu`（`/MenuBar`）、`org.gtk.Menus`（`/org/rscommander/MenuBar`）与 `org.gtk.Actions`（`/org/rscommander`）；菜单点击会回到主循环执行已有命令。
  - **X11（含 XWayland）**：启动后自动向桌面环境注册——写入窗口属性（KDE 的 `_KDE_NET_WM_APPMENU_*`、GNOME 全局菜单扩展读取的 `_GTK_*`），并调用 `com.canonical.AppMenu.Registrar.RegisterWindow`。桌面端需要有支持全局菜单的组件（如 KDE 的「全局菜单」小部件，或 GNOME 的 AppMenu 扩展）。
  - **纯 Wayland**：仅支持 KDE Plasma（通过其 `org_kde_kwin_appmenu` 协议，需在面板中添加“全局菜单”小部件）。其他 compositor 没有注册方式，请使用窗口内菜单栏。
  - 尚未在 GNOME / KDE 实机验证；没有全局菜单的桌面（如 Hyprland）不受影响，仍使用窗口内菜单栏与系统托盘图标。
- **系统托盘图标**：macOS 为菜单栏图标（`NSStatusItem`），Linux 为 StatusNotifierItem（KSNI，不需要 GTK），菜单含显示窗口 / 热列表 / 搜索 / 设置 / 退出。可在「设置 → 常规 → 界面布局」切换「显示菜单栏」与「显示系统托盘图标」。

### 拟物化外观、繁体中文 i18n 与七大标签页设置（Alt+O / Cmd+,）
- **3D 拟物化风格（iOS 5 风格）**：支持浅色／深色／跟随系统外观、四种工具栏图标风格与十六种 App Icon 样式（高分辨率去背内嵌 PNG 搭配 CPU SDF 光栅器后备；默认为活页文件夹 TabsRust）、金属渐变工具栏／表头／对话框标题条与光泽按钮。
- **七大标签页 macOS 风格设置界面**：
  1. **General**：启动还原、默认路径、命令历史上限、界面组件开关，以及**上方工具栏与底部按钮自定义**。
  2. **Display**：界面语言（English / 繁体中文）、字体族／大小／**粗体／斜体**、排序规则、大小／日期格式、行高密度、**自定义列（显示／顺序／宽度）**、**各面板查看模式与分割比例**。
  3. **Appearance**：深浅色模式、各自独立配色、斑马纹、图标风格、App Icon 与**按文件名掩码设置的文件名颜色**。
  4. **Operation**：删除与冲突默认策略、确认开关、单击打开、慢速双击就地重命名、右键选择模式、复制后验证。
  5. **Tools & Viewer**：内置或自定义外部编辑器、**自定义工具栏按钮**、**默认终端（列出已安装的终端，或自定义命令行；工具栏「终端」按钮与 `Alt+T` 使用）**、查看器与 Quick View 偏好。
  6. **Archives**：打开压缩包行为、默认打包格式、默认压缩、解压创建子文件夹、外部 `rar` / `unrar` 路径与实时检测状态。
  7. **Shortcuts**：Total Commander / macOS 双快捷键方案与可搜索的自定义编辑器。
- **打包与安装**：macOS 提供 `scripts/package_macos.sh` 与 `scripts/install_macos.sh`（`.app`）；Linux 提供 `scripts/install_linux.sh`。

## 构建与运行

macOS：

```bash
cargo test --offline
cargo run --release -- ~/Desktop ~/Downloads
# 打包或安装至 /Applications/RSCommander.app：
./scripts/package_macos.sh
./scripts/install_macos.sh
```

Linux：

```bash
cargo run --release -- ~/Downloads ~/Documents
# 安装可执行文件、桌面启动项与图标（--user 安装到 ~/.local）：
./scripts/install_linux.sh --user
```

Windows（需 Rust 1.98+、edition 2024、MSVC Build Tools）：

```powershell
cargo test --offline
cargo build --release --offline
.\target\release\rscommander.exe
# 指定起始路径或参数：
.\target\release\rscommander.exe /L=D:\Work /R=D:\Data
```

> 图形后端使用 `wgpu`。主要第三方库：`eframe` / `egui_extras`、`egui_commonmark`、`html5ever`、`fermaid` / `resvg`、`zip`、`flate2`、`sevenz-rust2`、`zstd`、`tar`、`bzip2`、`lzma-rust2`、`regex`、`syntect`、`suppaftp`、`russh` / `russh-sftp`、`webpki-roots`、`image`、`encoding_rs`、`chardetng`、`unicode-normalization`、`sha2`、`md-5`；测试使用 `egui_kittest`。

## 常用快捷键（Total Commander 方案；macOS 默认另附 `Cmd` 键，可在设置中切换）

| 按键 | 功能 |
| --- | --- |
| `Tab` | 切换活动面板 |
| `Enter` | 打开文件夹 / 浏览压缩包 / 用系统默认程序打开文件 |
| `Backspace` | 返回上级文件夹 / 离开压缩包或搜索列表 |
| `Alt+Left` / `Alt+Right` | 目录历史上一页 / 下一页（macOS：`Cmd+[` / `Cmd+]`） |
| `Alt+F1` / `Alt+F2` | 左 / 右面板磁盘选择（macOS：`Cmd+1` / `Cmd+2`） |
| `Ctrl+D`（macOS：`Cmd+B`） | 打开目录热列表（Directory Hotlist） |
| `Ctrl+F1` / `Ctrl+F2` / `Ctrl+Shift+F1` | 切换面板查看模式：Brief / Full / Thumbnails |
| `Ctrl+F3` / `F4` / `F5` / `F6` | 按 Name / Ext / Date / Size 排序 |
| `Insert` / `Space` / `Ctrl(Cmd)+Click` | 选择项目 / 非连续多选 |
| `+` / `-` / `Alt+Plus` / `Alt+Minus` | 按掩码或同扩展名选择 / 取消选择 |
| `Ctrl+A` / `Ctrl+Minus` | 全选 / 全不选 |
| `Ctrl+S` | 快速筛选 |
| `F2` / `Ctrl+R` | 刷新 |
| `F3` / `Ctrl+Y` | 打开独立 Lister 查看窗口 / 切换 Quick View |
| `Ctrl+Shift+Y` | 在独立窗口打开 Quick View（打开时按 `Ctrl+Y` 关闭） |
| `F4` / `Shift+F4` | 编辑文件（内置或外部编辑器）/ 新建文本文件 |
| `F5` / `Shift+F5` / `Alt+F5` | 复制或解压 / 同目录复制重命名 / 多格式打包压缩包 |
| `F6` / `Shift+F6` | 移动或重命名 / 同目录重命名（另支持慢速双击就地重命名） |
| `F7` / `Shift+F7` | 新建文件夹（当前面板 / 另一面板） |
| `F8` / `Delete` / `Shift+F8` | 移至废纸篓／回收站 / 永久删除 |
| `Ctrl+M` | 批量重命名工具 |
| `Ctrl+F`（macOS：`Cmd+K`） / `Ctrl+Shift+F`（macOS：`Cmd+Shift+K`） | 远程连接（FTP / FTPS / SFTP / SMB） / 断开远程连接 |
| `Ctrl+Shift+B`（macOS：`Cmd+Shift+B`） | 后台作业队列（Background Transfer Manager） |
| `Ctrl+C` / `Ctrl+X` / `Ctrl+V` | 复制 / 剪切 / 粘贴文件 |
| `Alt+F7` | Find Files 高级搜索（含 Feed to listbox） |
| `Alt+C` / `Alt+S` | Compare by content / Synchronize directories |
| `Shift+F2` / `Ctrl+Shift+F2` | Compare file lists / Mark newer, hide same |
| `Alt+Shift+F2` | Compare file lists（含子文件夹） |
| `Ctrl+Shift+H` / `Alt+Shift+H` | 创建 / 验证 SHA-256 或 MD5 校验文件 |
| `Ctrl+Shift+S` / `Alt+Shift+S` | 分割文件 / 合并分片（`.001` / `.crc`） |
| `Alt+Shift+F9` | 测试压缩包 |
| `Alt+Shift+M` / `Alt+Shift+R` | 保存 / 还原选择 |
| `Alt+O`（macOS：`Cmd+,`） | 打开设置界面 |
| `Alt+Enter` / `Ctrl+L` / `Alt+F8` / `F1` | 属性 / 计算大小 / 命令历史 / 帮助 |

## 测试

```bash
cargo fmt --check
cargo test --offline
cargo clippy --all-targets --offline -- -D warnings
```

测试在 Linux、Windows 与 macOS 上**全部通过**，涵盖核心算法（枚举、排序、文件操作、后台作业队列、远程连接、批量重命名、ZIP / 7z / tar 系列 / RAR 压缩包、哈希校验、分割合并、搜索、比较、同步、字体解析、配置文件 round-trip、繁中 i18n 完整度、快捷键方案、图标与拟物化组件）与无头 `egui_kittest` UI 端到端流程测试。

## 项目结构

```
src/
  lib.rs            库入口
  main.rs           eframe 入口点与命令行参数
  app.rs            egui 双面板 UI、查看模式与缩略图缓存、对话框、后台任务、目录热列表、就地重命名
  panel.rs          标签页与面板状态（压缩包浏览、历史、滚动／光标记忆、比较与搜索结果列表）
  lister.rs         独立 Lister／Quick View 多窗口（文本搜索、Hex、图片缩略图与 Markdown 预览）
  editor/           内置编辑器（`--edit`）：文本缓冲区、文件读写、语法高亮、搜索替换
  docview/          PDF、电子表格、Word／PowerPoint 文档预览（后台加载）
  transfer_queue.rs 后台作业队列（FIFO、暂停／恢复、调序、取消、重试、历史记录）
  viewer.rs         文件安全读取、行索引、Unicode 安全搜索与 Hex 加载
  htmlview.rs       将 HTML 转成 Markdown 供阅读查看
  mdview.rs         Markdown 渲染与 Mermaid 图表栅格化
  settings_ui.rs    macOS 风格七大标签页设置界面与 AppPrefs
  context_menu.rs   文件行、路径栏、标签栏与空白区域右键菜单
  keymap.rs         Command 枚举、Total Commander / macOS 快捷键配置方案与覆盖
  menu.rs           统一菜单树（六个顶层菜单、涵盖全部 94 个命令）与系统托盘精简菜单
  menubar.rs        窗口内菜单栏（egui MenuBar；Linux / Windows）
  menu_macos.rs     macOS 原生菜单栏（muda NSMenu，含 ⌘Q 退出与 ⌘, 设置）
  menu_dbus.rs      Linux 全局菜单导出（dbusmenu + org.gtk.Menus / org.gtk.Actions）与 AppMenu 注册
  menu_x11.rs       X11 窗口 ID 与全局菜单窗口属性（KDE / GTK）
  tray.rs           系统托盘图标（macOS NSStatusItem / Linux KSNI）
  icons.rs          高分辨率内嵌 PNG 图标主题、App Icon 与 CPU SDF 光栅器
  skin.rs           iOS 5 拟物化外观（渐变工具栏、光泽按钮、对话框标题条、深浅色配色）
  i18n/             tr! 宏与繁体中文译表（含完整度测试）
  core/
    entry.rs        文件项目模型与属性常量
    listing.rs      目录枚举、自然排序与筛选
    wildcard.rs     通配符掩码匹配
    format.rs       大小 / 日期 / 属性格式化
    remote.rs       FTP / FTPS / SFTP / SMB 远程连接（浏览、新建、重命名、递归删除、流式上传／下载、内存凭据）
    smb_native.rs   `smb://` URL 解析与系统原生 SMB 挂载整合（无原生支持时回退至纯 Rust `smb2`）
    ops.rs          后台复制、移动、删除、回收站、新建目录／文件（可控进度／取消）
    rename.rs       批量重命名规则与两阶段执行
    archive.rs      统一压缩包入口与 ZIP 实现（编码检测、NFC 规范化、zip-slip 防护）
    archive_ext.rs  7z（sevenz-rust2）、tar 系列与单文件压缩、外部 RAR 后端
    rar_builtin.rs  内置 RAR 读取后端（unrar-rs）
    checksum.rs     SHA-256 / MD5 创建与验证
    split.rs        文件分割与合并（.001/.crc + CRC-32）
    search.rs       递归文件名／内容／高级条件搜索
    duplicates.rs   查找内容相同的文件
    compare.rs      Compare by content 与 Compare file lists
    sync.rs         目录同步扫描与执行
    wincmd.rs       导入 `wincmd.ini` 目录热列表
    platform.rs     Windows Win32 FFI 与 Unix / macOS 平台层
    config.rs       rscommander.ini 解析与序列化
    fonts.rs        系统字体扫描与 sfnt name 表解析（Regular / Bold / Italic / Bold Italic）
```

## 已知限制

- 后台作业队列按顺序执行，不会同时并行多个作业。
- 远程连接：SFTP 以 `~/.ssh/known_hosts` 核对主机密钥，首次连接须确认指纹，密钥变更时拒绝连接（不支持主机证书与通配符条目）；纯 FTP 不加密传输。
- 移到回收站／废纸篓以顶层项目为单位取消；macOS 跨磁盘卷移至废纸篓会报告错误，文件剪贴板通过 `osascript` 运作。
- 压缩包内浏览为只读（不支持直接删除／重命名／添加，须先解压）；RAR 压缩与加密依赖外部 `rar` 程序。
- Quick View / Lister 图片支持 PNG / JPEG / GIF（首帧）/ BMP / WebP / TIFF（首页）/ ICO / SVG（不加载链接的外部文件），不支持视频／音频。文档预览可输入密码打开加密文件（密码仅保存在内存中），不支持旧版 `doc`/`ppt`，单文件上限 128 MiB（远程 32 MiB）；Word 不还原分页、页眉页脚，电子表格不显示数字格式、合并单元格与图表。
- Find Files 不搜索压缩包内部、不跟随 symlink；内容的正则表达式逐行匹配，无法跨行。
- 大型压缩 tar 没有索引，查看（F3）其中的文件时须从头解码；解码在后台进行，完成前显示加载提示。
- 复制后验证时操作系统可能从缓存读回数据，无法保证检测到所有磁盘写入错误。
- Compare by content 的文本比较每个文件上限 100 MB（更大的文件改用二进制比较），压缩包内项目上限 64 MiB；二进制模式不能搜索或编辑；Compare file lists 只看文件大小与修改时间并跳过 symlink，含子文件夹时标记整个文件夹，复制时请留意冲突列表；Synchronize directories 跳过 symlink 并显示跳过数量，取消「移至回收站／废纸篓」选项时为永久删除且无 undo。
- HTML 查看只供阅读内容：不还原网页外观，不执行脚本，也不加载图片等外部资源；Markdown 与 HTML 查看的网页与邮件链接会用系统默认程序打开，相对路径、页内锚点与 `file:` 等链接不支持。需要完整画面时，在 F3 查看器点击「Open in browser」。
- 内置编辑器没有另存为与自动换行，搜索无法跨行，文件上限 100 MB；超过 2 KB 的长行不高亮。目前只在 macOS 实际操作过。
- 尚未实现：`wincmd.ini` 其他设置导入（目前仅支持目录热列表，位于「管理」）。不支持 WLX / WCX / WFX / WDX 插件与原生 Shell 图标。

## 许可与贡献

- 许可：[MIT License](LICENSE)。内置 RAR 功能使用的 `unrar-rs` 另附 unRAR 许可限制，见 [licenses/unrar-rs.txt](licenses/unrar-rs.txt)。
- 贡献：项目尚在早期阶段，暂不接受外部 Pull Request（仅协作者可创建）；待项目成熟后再开放。欢迎通过 Issues 反馈问题。
