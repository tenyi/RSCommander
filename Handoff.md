# Handoff：大量檔案效能，實體機測試

分支：`perf/panel-large-dirs`（尚未合併回 `main`）

## 目前狀態

已完成（只在 Windows VM 上驗證）：

- `src/panel.rs`：快取選取大小（`selected_bytes()`），選取、清單或資料夾大小改變時才重算。
- `src/panel.rs`：切換排序只重排現有清單，不再重新讀取資料夾；磁碟上的新變動由背景監看更新。
- `src/app.rs`：清空選取改用 `deselect_all()`，讓快取一併清除。
- `examples/perf.rs`：效能量測工具。

`cargo fmt --check`、`cargo clippy --all-targets`、`cargo test`（436 項）皆通過。

尚未驗證：

- 有實體 GPU 的電腦。
- `examples/perf.rs` 在 Linux、macOS 的編譯（`cpu_time()` 的 unix 版本沒有編譯過）。

## 在實體機測試

```powershell
git fetch
git switch perf/panel-large-dirs
cargo run --release --example perf -- target/perf-physical.txt
```

- 首次編譯需要數分鐘；量測本身約 1.5 分鐘。
- 期間會自動開啟多個視窗，請勿操作或最小化，並先關閉其他吃 CPU 的程式。
- 建議跑兩次，數字接近才採信。
- 不讀寫使用者的設定。測試檔案（約 430 MB）在系統暫存目錄的 `rscommander_perf`，測完可整個刪除。
- 只測 10 萬檔：在結果檔後面加上 `100000`。

請另外手動確認：

- [ ] 10 萬檔資料夾全選後捲動順暢，狀態列的選取大小正確。
- [ ] 勾選、取消、反選後，選取大小立即更新。
- [ ] 切換各欄排序，游標停在同一個檔案、選取不變。
- [ ] 壓縮檔、遠端與搜尋結果清單的排序正確。
- [ ] 在外部新增檔案後，清單會自動更新。

## VM 基準

i7-9700（8 執行緒）、Windows 11、沒有實體 GPU（Microsoft Basic Render Driver，由 CPU 繪圖）、
Defender 即時保護關閉。

10 萬檔，修正前後：

| 項目 | 修正前 | 修正後（兩次） |
|---|---|---|
| 全選後捲動，每幀 UI 時間（中位數） | 39 ms | 2.2 / 2.0 ms |
| 依日期排序，最慢一幀 | 231 ms | 30 / 29 ms |
| 依大小排序，最慢一幀 | 257 ms | 59 / 64 ms |
| 依名稱排序，最慢一幀 | 309 ms | 157 / 173 ms |
| 重新整理，最慢一幀（未修改） | 297 ms | 291 / 300 ms |
| 按下全選，最慢一幀（未修改） | 103 ms | 98 / 98 ms |

其他（中位數，這次沒有修改）：

| 項目 | 100 檔 | 1 萬檔 | 10 萬檔 |
|---|---|---|---|
| 啟動到第一幀 | 709 ms | 712 ms | 989 ms |
| 其中：視窗與 GPU 就緒 | 380 ms | 366 ms | 362 ms |
| 滾輪捲動，每幀 UI 時間 | 1.2 ms | 1.6 ms | 2.1 ms |
| 滾輪捲動，更新間隔（不等垂直同步） | 16 ms | 17 ms | 16 ms |

## 怎麼看結果

- `adapter`：確認用到的是實體顯示卡，不是 `Basic Render Driver`。
- `ui`：App 自己的 CPU 時間，主要取決於 CPU。
- `whole frame` 減 `ui`：產生圖形與送出繪圖的時間。
- `interval`（`novsync`）：實際能達到的更新速度；VM 約 16 ms，有 GPU 時預期會明顯縮短。
- `interval`（`vsync`）：應接近螢幕更新率；VM 上不穩定（31 到 109 ms），不能當基準。
- `idle` 的 CPU 含最後幾幀的繪圖，會比正式程式高。VM 上正式程式閒置 8 秒為 31 ms（100 檔）、
  391 ms（10 萬檔，主要是背景掃描資料夾）。

## 後續可做（依實體機結果決定）

1. 重新整理與開啟大目錄移到背景執行緒：10 萬檔仍會卡約 0.3 秒，改動較大。
2. 依名稱排序：預先算好小寫鍵值，減少重複轉換。
3. 按下全選：10 萬檔約 0.1 秒。
4. 啟動時間：視窗與 GPU 初始化約占一半，先看實體機是否相同。
5. 記憶體：`wgpu::MemoryHints::MemoryUsage` 在 VM 上讓 Commit 由 301 MB 降到約 131 MB，
   私有工作集沒有明顯變化；尚未採用，實體機未測。
