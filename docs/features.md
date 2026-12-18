# Total Commander 功能面 vs RSCommander MVP 覆蓋狀態

資料來源：`D:\Desktop\TotalCMD\TOTALCMD.INC`、`KEYBOARD.TXT`、`DEFAULT.BAR`、`TOTALCMD.CHM` 主題清單（見 [`reverse-engineering.md`](reverse-engineering.md)）。以下「原版指令數」是 `TOTALCMD.INC` 的 `cm_*` 計數；「MVP」是本專案 0.1 的實際狀態，不代表與原版逐項等價。

## 1. 指令分類總覽（594 個 `cm_*`）

| 分類 | 原版指令數 | MVP 狀態 | 備註 |
| --- | ---: | --- | --- |
| Source | 22 | 部分 | 對應目前 active tab：short/long（單一 full 模式）、comments 未做、tree 未做、quick view 未做、排序 / 篩選 / 重新整理 / 上層 / 歷史已做 |
| Left | 24 | 部分 | 左面板有相同能力；沒有獨立 left-only 快捷鍵 |
| Right | 24 | 部分 | 同上 |
| File Operations | 37 | 大部分核心 | 複製 / 同目錄複製改名（Shift+F5）/ 移動 / 改名 / 刪除 / 新目錄 / 檢視 / 編輯 / ZIP 瀏覽 / 解壓 / 打包 / Compare by content 已做（背景進度、可取消、逐項衝突、zip-slip 防護）；7z / RAR 等其他格式、分割 / 合併、屬性編輯未做 |
| Configuration | 36 | 部分 | 設定畫面（Alt+O）已提供 Display（字型名稱 / 大小 / 粗體）與 Colors（面板背景 / 文字 / 選取色）兩分頁（即時套用、寫入 rscommander.ini），以及 Shortcuts 分頁（自訂快速鍵，只存與預設不同者：`shortcut.<指令>=<按鍵…>`）；hidden / folders-first 開關與可攜式設定；其餘選項分頁（滑鼠、螢幕模式、按鈕列等）未做 |
| Network | 6 | 未做 | 網路磁碟連線 / 分享 |
| Misc | 33 | 部分 | 內容屬性 / 空間計算 / 版本說明已做；DOS prompt、列印等未做（同步目錄列於 Tools） |
| Parallel Port | 3 | 未做 | 並列埠直接連線（歷史功能） |
| Print | 3 | 未做 | 列印目錄 / 檔案 |
| Mark | 46 | 部分 | 全選 / 全不選 / 反選 / 遮罩選取 / 同副檔名、Compare directories 標記（Shift+F2）、Mark newer 並隱藏相同檔（Ctrl+Shift+F2）已做；spread selection 未做 |
| Security | 3 | 未做 | 權限 / 稽核 / 擁有者編輯 |
| Clipboard | 15 | 部分 | 檔案複製 / 剪下 / 貼上（CF_HDROP + Preferred DropEffect + 內部剪貼簿）已做；複製檔名 / 完整路徑文字未做 |
| FTP | 9 | 未做 | FTP 連線與傳輸 |
| Navigation | 37 | 部分 | 上一頁 / 下一頁 / 上層 / 磁碟選擇 / 路徑輸入 / hotlist 未做 |
| Help | 6 | 部分 | 內建 F1 快捷鍵說明；CHM、註冊、官網未做 |
| Window | 4 | 部分 | 關閉由視窗框架處理；最小化 / 最大化 / 還原快捷鍵未註冊 |
| Command Line | 7 | 部分 | 命令列可執行、`cd` / `md` / `rd` 內建、歷史儲存與 Alt+F8 歷史清單；插入檔名快捷鍵未做 |
| Tools | 15 | 部分 | 空間計算、多重改名工具（Ctrl+M）、Find Files（Alt+F7，名稱 / 內容 / 大小 / 日期 / 屬性搜尋、Feed to listbox、Go to folder / View）、Synchronize directories（Alt+S，背景掃描、逐項動作、內容比較）、Compare file lists（Shift+F2，標記較新 / 單邊檔案）已做；系統資訊未做 |
| View | 51 | 部分 | 固定 full 欄位檢視、Quick View（Ctrl+Q，文字 / hex / 圖片 / 資料夾 / ZIP 摘要）已做；按鈕列 / 樹 / 縮圖 / 自訂檢視切換未做 |
| User | 10 | 未做 | 使用者自訂選單（`usermenu.ini` / `cm_UserMenuN`） |
| Tabs | 69 | 核心部分 | 新分頁 / 背景分頁 / 關閉 / 切換 / 複製分頁路徑已做；鎖定分頁、改名、記住位置、關閉其他分頁未做 |
| Sorting | 44 | 部分 | 以欄位標題與 Ctrl+F3..F6 排序，dirs-first；次要排序、自然排序、自訂欄位排序未做 |
| Custom Column Views | 49 | 未做 | 自訂欄位集合（外掛欄位） |
| View Modes | 41 | 未做 | 自動檢視模式切換 |
| Commands with Parameters | 0 | — | 空分類 |

## 2. MVP 已對應的鍵盤 / 功能

| 原版 `KEYBOARD.TXT` 行為 | 本專案 |
| --- | --- |
| Tab 切換左右面板 | ✅ `Tab` |
| Enter 開啟目錄 / 執行程式 / 關聯程式 | ✅ `Enter`（ShellExecuteW「open」） |
| Ctrl+PgUp / Backspace 上層 | ✅ `Backspace` |
| Alt+Left/Right 目錄歷史 | ✅ |
| Alt+F1 / F2 左右磁碟選擇 | ✅ 對話框（含類型 / 剩餘空間） |
| Ctrl+U 交換目錄 | ✅；Ctrl+Shift+U 交換整個面板（原版語意為交換含分頁，方向一致） |
| Ctrl+T / Ctrl+W / Ctrl+Tab | ✅（另支援 Ctrl+Shift+T 背景分頁、Ctrl+Shift+Tab） |
| CTRL+UP 新分頁開啟游標目錄 | ✅ |
| INSERT / SPACE 選取並下移 | ✅ |
| CTRL+A 全選、NUM+ / NUM- 選取遮罩 | ✅ `Ctrl+A`；`+`/`-` 開遮罩對話框；`Ctrl+Plus` / `Ctrl+Minus` 全選 / 全不選 |
| ALT+NUM+ / NUM- 同副檔名選取 | ✅ `Alt+Plus` / `Alt+Minus` |
| CTRL+F3 / F4 / F5 / F6 依名稱 / 副檔名 / 日期 / 大小排序 | ✅ |
| Ctrl+R / F2 重新整理 | ✅ |
| F3 / F4 檢視 / 編輯 | ✅ 內建 viewer / notepad.exe |
| SHIFT+F4 新建文字檔並編輯 | ✅ 對話框 → 建立空檔 → notepad |
| F5 複製 | ✅ 到另一面板；背景進度可取消；衝突可逐項勾選覆寫或全部覆寫 / 略過 / 取消；封存面板則為背景解壓（Extract 對話框） |
| SHIFT+F5 同目錄複製改名 | ✅ 單選輸入新檔名（預設 `name - Copy`，保留副檔名）、背景進度 / 取消、衝突逐項勾選 / 覆寫 / 略過、同名與非法字元拒絕；多選沿用目標資料夾模式；封存內不支援；未做 `Rename each file separately` / 萬用字元目標 |
| Alt+F5 打包 | ✅ 將選取檔案 / 資料夾打包 ZIP（Deflate / Store、背景進度可取消、取消移除部分 ZIP） |
| Enter 於 ZIP | ✅ 在面板內瀏覽 ZIP（唯讀；可進目錄、F3 檢視、F5 解壓） |
| SHIFT+F6 同目錄改名 | ✅（含大小寫變更，走暫存名稱兩階段） |
| F6 移動 / 改名 | ✅ 單項可改完整目標；多選移動到目標資料夾；背景進度可取消 |
| F7 / SHIFT+F7 新目錄 | ✅ 目前面板 / 另一面板 |
| F8 / DEL 刪除 | ✅ 預設回收筒 / 垃圾桶（背景、逐項移動、可取消、有 items / bytes 進度）；`Shift+F8` 永久刪除（背景、可取消、有進度） |
| ALT+ENTER 內容 | ✅ 唯讀屬性對話框（路徑 / 大小 / 日期 / 屬性） |
| Ctrl+S 快速篩選 | ✅ 遮罩對話框 |
| Ctrl+Q Quick View | ✅ 在另一面板預覽游標項目（文字 / UTF-16 / hex / PNG / JPEG / GIF / BMP / WebP / 資料夾 / ZIP 摘要 / 封存 entry） |
| Ctrl+F 搜尋 / Alt+F7 Find Files | ⚠️ Alt+F7 已實作 Find Files（名稱遮罩 / 內容文字 / 大小 / 日期 / 屬性 / 大小寫 / 子資料夾 / 進度取消 / Feed to listbox / Go to folder / View）；Ctrl+F FTP 連線未做 |
| Ctrl+M 多重改名 | ✅ Pattern / Search / Replace / Prefix / Suffix / Case / Counter，即時預覽，兩階段執行 |
| Ctrl+D 目錄熱清單 | ❌ 規劃 Phase 4 |
| Ctrl+C/X/V 剪貼簿檔案操作 | ✅ CF_HDROP + Preferred DropEffect + 內部狀態；剪下貼上成功後清除 |
| NUM * 反選 / NUM / 恢復選取 / SHIFT+NUM +/- 變化 | ❌（工具列有 Invert；快捷鍵待補） |
| Ctrl+P 複製目前路徑到命令列 | ✅ |
| Ctrl+L 計算選取項目空間 | ✅（唯讀訊息；無即時取消） |
| Alt+C Compare by content | ✅ 並排文字 LCS diff、差異跳轉、二進位 offset / 大檔摘要；選取配對依原版四條規則（同側多選取前兩個、單選對目標第一個選取檔、單選 / 游標對同名檔） |
| Alt+S Synchronize directories | ✅ 背景掃描 / 可取消、Compare file contents、Left/Right only / Different、逐項 Action、背景複製 / 刪除（保留 mtime） |
| Shift+F2 Compare file lists | ✅ 非遞迴比較兩邊目前資料夾，標記只在單邊 / 較新 / 同時間大小不同的檔案（取代既有選取），狀態列摘要 |
| Ctrl+Shift+F2 Mark newer, hide same | ✅ 同上並隱藏兩邊相同檔，面板顯示 `Comparison:`；F2 / 切換目錄恢復（見 architecture 5J） |
| Alt+O 選項 / 設定 | ⚠️ 已實作設定對話框：Display（字型名稱下拉 + 手動輸入、字型大小 6–48 pt、粗體）與 Colors（面板背景 / 文字 / 選取色）分頁、即時預覽、寫入 rscommander.ini；Shortcuts 分頁可新增 / 移除 / 還原各指令快速鍵（搶用時從原指令移除並提示；無修飾鍵的一般鍵保留給導覽與快速搜尋）；原版其餘選項分頁未做 |
| Alt+F9 / Alt+F6 | ❌ 封存 / 搜尋相關未做 |
| Character quick search | ✅ 直接輸入前綴（1.4 秒 timeout） |
| Command line cd / md / rd | ✅ 內建；其他命令走 `cmd /C start` |
| 命令列 Up/Down 歷史 | ⚠️ 已用 Alt+F8 / History 按鈕提供清單；命令列內 Up/Down 尚未綁定 |

## 3. 對話框 / 資源對照

原版 PE 有 7 個 RT_DIALOG、86 個 RT_STRING、528 個資源；本專案不使用這些資源，而是以 egui 視窗重建必要對話框：

- Copy（目標 / 衝突）
- Move / Rename
- New Folder
- New Text File
- Delete confirmation
- Viewer
- Select by mask
- Quick Filter
- Drive picker
- Message / Help / Properties
- Settings（Display：字型名稱 / 字型大小 / 粗體；Colors：面板配色；Shortcuts：自訂快速鍵）

對話框的按鈕、核取方塊、文字框與狀態列自 MVP 0.11 起使用 `src/skin.rs` 的擬物化元件（見 architecture 5N）。

未來若需要完整一致的外觀，可考慮 Native Win32 控制項或讀取自訂主題；但 `core` 與 `panel` 邏輯無需變動。

## 4. 非視覺功能待辦（依原版分類）

- **Configuration**：`wincmd.ini` importer、設定對話框（字型 / 色彩 / 欄位寬度 / 操作確認選項）。目前部分設定寫在可攜式 `rscommander.ini`。
- **封存 / 解壓**：ZIP 讀寫優先（純 Rust 或呼叫系統工具），7z / RAR / zstd / LZMA 之後；注意原版以外部 DLL plugin 實作，重製不應直接連結原版 DLL（執照與 clean-room 考量）。
- **外掛**：WLX（Lister）、WCX（Packer）、WFX（File system）、WDX（Content）ABI；先從文件化的 WLX 介面與已安裝的 `mdview` 原始碼（`D:\Git\mdview-for-Total-Commander`）做介面驗證。
- **FTP / SFTP**：需非同步網路與進度 / 取消架構，排在背景工作架構（Phase 2）之後。
- **同步目錄 / 比較**：Compare by content（Alt+C，含多選取完整語意）、Synchronize directories（Alt+S）與 Compare file lists（Shift+F2）已完成基本版；Mark newer 並隱藏相同檔（Ctrl+Shift+F2）已完成；三方同步、規則篩選、undo 尚未做。
- **多語系**：MVP 介面字串為英文（技術術語）；文件繁中。之後可抽成字串表並提供 zh-TW / en。
- **資源回收筒**：MVP 0.12 起逐項呼叫 `SHFileOperationW` / 垃圾桶搬移，項目之間可取消並回報進度；可升級為 `IFileOperation` 以取得單一項目內的進度 / 取消與更完整的錯誤處理。


> Phase 2 完成項目與測試細節見 [`architecture.md`](architecture.md) 第 4、7、8 節。
> Phase 3 第一切片（ZIP 瀏覽 / 解壓 / 打包、Quick View、Find Files）設計見 [`architecture.md`](architecture.md) 5A、5B、5C 節；Compare by content / Synchronize directories / Compare file lists 見 5D、5E、5F 節；Shift+F5 同目錄複製改名見 5G 節；設定畫面見 5H 節；Compare by content 多選取完整語意見 5I 節。
