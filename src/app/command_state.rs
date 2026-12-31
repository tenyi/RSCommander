//! 選單指令目前能否執行。
//!
//! 只供選單決定項目是否變灰；快速鍵與按鈕仍直接執行指令，由指令本身顯示原因。
//! 條件必須與各指令開頭的檢查一致，不可停用其實能執行的指令。

use super::App;
use crate::core::archive::is_archive_file;
use crate::core::checksum::is_checksum_file;
use crate::core::compare::pick_compare_pair;
use crate::core::entry::FileEntry;
use crate::core::split::is_combinable_file;
use crate::keymap::Command;
use crate::panel::Tab;

/// 判斷指令能否執行所需的面板狀態；每次繪製只建立一次，避免逐項複製選取清單。
pub(super) struct CommandState<'a> {
    app: &'a App,
    tab: &'a Tab,
    other: &'a Tab,
    /// 作用對象：勾選的項目，沒有勾選時為游標所在項目（不含 `..`）。
    targets: Vec<FileEntry>,
}

type Check = Result<(), String>;

fn require(ok: bool, reason: &'static str) -> Check {
    if ok { Ok(()) } else { Err(reason.to_string()) }
}

fn local(tab: &Tab) -> Check {
    require(
        !tab.is_archive() && !tab.is_remote(),
        tr!("Only available for local files."),
    )
}

fn not_archive(tab: &Tab) -> Check {
    require(
        !tab.is_archive(),
        tr!("Not available inside an archive. Extract first."),
    )
}

fn not_remote(tab: &Tab) -> Check {
    require(
        !tab.is_remote(),
        tr!("Not available for remote connections."),
    )
}

fn not_search_feed(tab: &Tab) -> Check {
    require(
        !tab.in_search_feed(),
        tr!("This action is not available in search results. Press F2 or Backspace to exit."),
    )
}

impl<'a> CommandState<'a> {
    pub(super) fn new(app: &'a App) -> Self {
        let tab = app.panels[app.active].active_tab();
        Self {
            app,
            tab,
            other: app.panels[1 - app.active].active_tab(),
            targets: tab.targets(),
        }
    }

    /// 指令目前不能執行的原因；可以執行時回傳 `None`。
    pub(super) fn disabled_reason(&self, cmd: Command) -> Option<String> {
        self.check(cmd).err()
    }

    fn has_targets(&self) -> Check {
        require(!self.targets.is_empty(), tr!("No file or folder selected."))
    }

    /// 剛好一個符合條件的作用對象。
    fn single(&self, matches: impl Fn(&FileEntry) -> bool, reason: &'static str) -> Check {
        require(
            matches!(self.targets.as_slice(), [entry] if matches(entry)),
            reason,
        )
    }

    fn cursor_item(&self) -> Check {
        require(
            self.tab
                .cursor_entry()
                .is_some_and(FileEntry::is_selectable),
            tr!("No file or folder selected."),
        )
    }

    fn view_target(&self) -> Check {
        require(
            self.tab.view_target().is_some_and(|e| !e.is_dir_like()),
            tr!("Select a file first."),
        )
    }

    fn check(&self, cmd: Command) -> Check {
        let (tab, other) = (self.tab, self.other);
        match cmd {
            Command::OpenCursor | Command::OpenInNewTab => require(
                tab.cursor_entry().is_some(),
                tr!("No file or folder selected."),
            ),
            Command::OpenWithDefaultApp | Command::RevealInFileManager | Command::CreateLink => {
                local(tab)?;
                self.cursor_item()
            }
            Command::CopyFileName | Command::CopyFullPath => self.cursor_item(),
            Command::CopyParentPath | Command::PasteFiles | Command::CalculateAllDirSizes => {
                local(tab)
            }
            Command::CopySelectedPaths | Command::Properties => self.has_targets(),
            Command::View => self.view_target(),
            Command::Edit => {
                local(tab)?;
                self.view_target()
            }
            Command::Compare => {
                not_remote(tab)?;
                not_remote(other)?;
                pick_compare_pair(&tab.compare_side(), &other.compare_side(), true)
                    .map(|_| ())
                    .map_err(|err| err.to_string())
            }
            Command::NewFile => {
                local(tab)?;
                not_search_feed(tab)
            }
            Command::NewFolder => {
                not_archive(tab)?;
                not_search_feed(tab)
            }
            Command::NewFolderInOtherPanel => {
                not_archive(other)?;
                not_search_feed(other)
            }
            Command::Copy => {
                if tab.is_remote() {
                    local(other)?;
                } else if other.is_remote() {
                    not_archive(tab)?;
                }
                self.has_targets()
            }
            Command::Move => {
                local(tab)?;
                not_remote(other)?;
                self.has_targets()
            }
            Command::RenameInPlace => {
                not_archive(tab)?;
                self.has_targets()?;
                self.single(|_| true, tr!("Select only one item to rename."))
            }
            Command::Delete | Command::DeletePermanently => {
                not_archive(tab)?;
                self.has_targets()
            }
            Command::CopyInPlace
            | Command::Pack
            | Command::ChangeAttributes
            | Command::CopyFiles
            | Command::CutFiles
            | Command::MultiRename
            | Command::CreateChecksum => {
                local(tab)?;
                self.has_targets()
            }
            Command::ExtractToOtherPanel | Command::ExtractHere => {
                local(tab)?;
                self.single(
                    |e| is_archive_file(&e.path),
                    tr!("Select one archive to extract."),
                )
            }
            // 已在封存檔內時測試該封存檔，與選取無關。
            Command::TestArchive if tab.is_archive() => Ok(()),
            Command::TestArchive => {
                local(tab)?;
                self.single(
                    |e| is_archive_file(&e.path),
                    tr!("Select one archive to test."),
                )
            }
            Command::VerifyChecksum => {
                local(tab)?;
                self.single(
                    |e| !e.is_dir_like() && is_checksum_file(&e.path),
                    tr!("Select a .sha256 or .md5 checksum file to verify."),
                )
            }
            Command::SplitFile => {
                local(tab)?;
                self.single(|e| !e.is_dir_like(), tr!("Select only one file to split."))
            }
            Command::CombineFiles => {
                local(tab)?;
                self.single(
                    |e| !e.is_dir_like() && is_combinable_file(&e.path),
                    tr!("Select a .001 split part or .crc file to combine."),
                )
            }
            Command::CalculateSpace => {
                not_remote(tab)?;
                self.has_targets()
            }
            Command::BranchView if tab.in_branch_view() => Ok(()),
            Command::BranchView => local(tab),
            Command::FindFiles | Command::OpenTerminal => not_remote(tab),
            Command::CompareLists
            | Command::CompareListsRecursive
            | Command::ListDifferences
            | Command::HideSame
            | Command::SyncDirs => {
                local(tab)?;
                local(other)
            }
            Command::RemoteDisconnect => require(
                tab.is_remote(),
                tr!("Active panel is not connected to a remote server."),
            ),
            Command::Undo => require(!self.app.undo_stack.is_empty(), tr!("Nothing to undo.")),
            Command::RestoreSelection => require(
                !self.app.saved_selection.is_empty(),
                tr!("There is no saved selection."),
            ),
            Command::SelectSameExt | Command::DeselectSameExt => require(
                tab.cursor_entry().is_some_and(|e| !e.extension.is_empty()),
                tr!("The item under the cursor has no extension."),
            ),
            Command::Back => require(tab.can_go_back(), tr!("No previous folder.")),
            Command::Forward => require(tab.can_go_forward(), tr!("No next folder.")),
            Command::ReopenClosedTab => require(
                self.app.panels[self.app.active].can_reopen_closed_tab(),
                tr!("No closed tab to reopen."),
            ),
            Command::CloseTab => {
                require(
                    !tab.locked,
                    tr!("Cannot close a locked tab. Unlock it first."),
                )?;
                require(
                    self.app.panels[self.app.active].tabs.len() > 1,
                    tr!("At least one tab must remain open."),
                )
            }
            _ => Ok(()),
        }
    }
}
