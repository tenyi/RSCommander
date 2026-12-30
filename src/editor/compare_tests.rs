use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};

use super::*;

type Compare = Harness<'static, CompareApp>;

/// 開啟比對視窗；第二個回傳值是測試資料夾，內有 `left`、`right` 與選項檔。
fn open(name: &str, left: &[u8], right: &[u8]) -> (Compare, PathBuf) {
    let dir = std::env::temp_dir().join(format!("rsc_compare_{}_{name}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("left"), left).unwrap();
    fs::write(dir.join("right"), right).unwrap();
    (reopen(&dir), dir)
}

fn reopen(dir: &Path) -> Compare {
    let paths = [dir.join("left"), dir.join("right")];
    let prefs = vec![dir.join("prefs.ini")];
    let mut harness = Harness::builder()
        .with_size(Vec2::new(1400.0, 600.0))
        // 測試字型沒有中文；比照正式執行時以方框代替。
        .allow_missing_glyphs()
        .build_eframe(move |cc| CompareApp::new(&cc.egui_ctx, paths, Config::default(), prefs));
    harness.run_steps(3);
    harness
}

fn click(harness: &mut Compare, label: &str) {
    harness
        .get_by_role_and_label(egui::Role::Button, label)
        .click();
    harness.run_steps(3);
}

fn check(harness: &mut Compare, label: &str) {
    harness
        .get_by_role_and_label(egui::Role::CheckBox, label)
        .click();
    harness.run_steps(3);
}

fn text(harness: &Compare, side: usize) -> String {
    let Content::Text(pair) = &harness.state().content else {
        panic!("not a text comparison");
    };
    pair.docs[side].buffer.text("\n")
}

fn summary(harness: &Compare) -> String {
    harness.state().summary()
}

fn finish(harness: Compare, dir: &Path) {
    drop(harness);
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn next_and_previous_move_between_differences() {
    let (mut h, dir) = open("nav", b"a\nb\nc\nd\ne\n", b"a\nB\nc\nd\nE\nF\n");
    assert_eq!(summary(&h), "2 difference(s) found (1/2)");
    click(&mut h, "Next difference");
    assert_eq!(summary(&h), "2 difference(s) found (2/2)");
    assert_eq!(h.state().cursor_row, 4);
    click(&mut h, "Next difference");
    assert_eq!(summary(&h), "2 difference(s) found (1/2)");
    click(&mut h, "Previous difference");
    assert_eq!(summary(&h), "2 difference(s) found (2/2)");
    finish(h, &dir);
}

#[test]
fn copying_undoing_and_saving_keep_encoding_and_line_endings() {
    let left = "\u{feff}一\r\n二\r\n三\r\n".as_bytes();
    let (mut h, dir) = open("copy", left, "一\n貳\n三\n四\n".as_bytes());
    // 進入編輯模式前，兩個複製按鈕都不能按。
    for label in ["Copy to left <-", "Copy to right ->"] {
        let button = h.get_by_role_and_label(egui::Role::Button, label);
        assert!(button.accesskit_node().is_disabled(), "{label}");
    }
    click(&mut h, "Edit mode");
    click(&mut h, "Copy to left <-");
    assert_eq!(text(&h, 0), "一\n貳\n三\n");
    assert_eq!(summary(&h), "1 difference(s) found");
    click(&mut h, "Next difference");
    click(&mut h, "Copy to right ->");
    assert_eq!(text(&h, 1), "一\n貳\n三\n");
    assert_eq!(summary(&h), "No differences.");
    // 復原依編輯的先後順序，不論在哪一側。
    click(&mut h, "Undo");
    assert_eq!(text(&h, 1), "一\n貳\n三\n四\n");
    assert_eq!(text(&h, 0), "一\n貳\n三\n");
    click(&mut h, "Save");
    assert_eq!(
        fs::read(dir.join("left")).unwrap(),
        "\u{feff}一\r\n貳\r\n三\r\n".as_bytes()
    );
    assert_eq!(
        fs::read(dir.join("right")).unwrap(),
        "一\n貳\n三\n四\n".as_bytes()
    );
    assert!(!h.state().is_modified());
    click(&mut h, "Undo");
    assert_eq!(text(&h, 0), "一\n二\n三\n");
    assert!(h.state().is_modified());
    finish(h, &dir);
}

#[test]
fn typing_needs_edit_mode_and_updates_the_differences() {
    let (mut h, dir) = open("edit", b"same\nold\n", b"same\nnew\n");
    let input = |h: &mut Compare| {
        h.event(egui::Event::Text("x".to_string()));
        h.run_steps(2);
        h.key_press(Key::Enter);
        h.run_steps(2);
    };
    input(&mut h);
    assert_eq!(text(&h, 0), "same\nold\n");
    click(&mut h, "Edit mode");
    input(&mut h);
    assert_eq!(text(&h, 0), "same\nx\nold\n");
    let Content::Text(pair) = &h.state().content else {
        unreachable!()
    };
    assert_eq!(pair.diff.row_of[0].len(), 4);
    // 刪到只剩一行也不能讓對照表失效。
    h.key_press_modifiers(Modifiers::COMMAND, Key::A);
    h.run_steps(2);
    h.key_press(Key::Delete);
    h.run_steps(3);
    assert_eq!(text(&h, 0), "");
    h.key_press_modifiers(Modifiers::COMMAND, Key::Z);
    h.run_steps(3);
    assert_eq!(text(&h, 0), "same\nx\nold\n");
    finish(h, &dir);
}

#[test]
fn options_are_applied_and_remembered() {
    let (mut h, dir) = open("options", b"Alpha  one\n", b"alpha one\n");
    check(&mut h, "Ignore repeated spaces");
    assert_eq!(summary(&h), "1 difference(s) found (1/1)");
    check(&mut h, "Match case");
    assert_eq!(summary(&h), "No differences with the current options.");
    check(&mut h, "Ignore frequently occurring lines");
    click(&mut h, "One above the other");
    h.state_mut().prefs.font_size = 24;
    let prefs = h.state().prefs.clone();
    // 只有使用者在畫面上的變更才會寫檔；這裡再切換一次排列方式。
    click(&mut h, "Side by side");
    drop(h);
    let h = reopen(&dir);
    assert_eq!(
        h.state().prefs,
        Prefs {
            stacked: false,
            ..prefs
        }
    );
    assert_eq!(h.state().font().size, 24.0);
    finish(h, &dir);
}

#[test]
fn binary_files_switch_to_hex_comparison() {
    let (mut h, dir) = open(
        "binary",
        b"\0\x01same-------------A",
        b"\0\x01same-------------B!",
    );
    for _ in 0..500 {
        let Content::Binary(pair) = &h.state().content else {
            panic!("expected a binary comparison");
        };
        if pair.scan.lock().unwrap().done {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(h.state().binary);
    click(&mut h, "Next difference");
    assert_eq!(summary(&h), "1 difference(s) found (1/1)");
    let (line, spans) = hex_line(16, b"AB", b"AC!", Color32::WHITE);
    assert!(line.starts_with("0000000010  41 42 "), "{line}");
    assert!(line.ends_with(" AB"), "{line}");
    let red = selected_red();
    let marked: String = spans
        .iter()
        .filter(|s| s.rgb == [red.r(), red.g(), red.b()])
        .map(|s| &line[s.range.clone()])
        .collect();
    assert_eq!(marked, "42 B");
    // 不是文字檔，取消勾選後仍以二進位比對並說明原因。
    check(&mut h, "Binary");
    assert!(h.state().binary);
    assert!(h.state().status.0.contains("binary"));
    // 換成文字檔後回到文字比對。
    for (side, name) in ["a.txt", "b.txt"].into_iter().enumerate() {
        fs::write(dir.join(name), name).unwrap();
        h.state_mut().fields[side] = dir.join(name).display().to_string();
    }
    click(&mut h, "Compare");
    assert_eq!(text(&h, 1), "b.txt");
    finish(h, &dir);
}

#[test]
fn text_files_can_be_compared_as_binary_and_back() {
    let (mut h, dir) = open("toggle", b"a\r\n", b"a\n");
    assert!(summary(&h).contains("only in encoding or line endings"));
    check(&mut h, "Binary");
    assert!(matches!(h.state().content, Content::Binary(_)));
    check(&mut h, "Binary");
    assert!(matches!(h.state().content, Content::Text(_)));
    finish(h, &dir);
}

#[test]
fn unsaved_changes_are_asked_about_before_reloading() {
    let (mut h, dir) = open("prompt", b"one\n", b"two\n");
    click(&mut h, "Edit mode");
    click(&mut h, "Copy to right ->");
    click(&mut h, "Compare");
    assert!(h.state().prompt == Some(Prompt::Unsaved(After::Reload)));
    click(&mut h, "Cancel");
    assert_eq!(text(&h, 1), "one\n");
    // 其他程式改過檔案時不可直接覆寫。
    fs::write(dir.join("right"), b"changed elsewhere\n").unwrap();
    click(&mut h, "Compare");
    click_in_prompt(&mut h, "Save");
    assert!(h.state().prompt == Some(Prompt::Overwrite(1, After::Reload)));
    click(&mut h, "Cancel");
    assert_eq!(fs::read(dir.join("right")).unwrap(), b"changed elsewhere\n");
    click(&mut h, "Compare");
    click(&mut h, "Don't save");
    assert_eq!(text(&h, 1), "changed elsewhere\n");
    finish(h, &dir);
}

/// 工具列也有同名按鈕，取最後畫的提示視窗那一個。
fn click_in_prompt(harness: &mut Compare, label: &str) {
    harness
        .get_all_by_label(label)
        .filter(|node| node.accesskit_node().role() == egui::accesskit::Role::Button)
        .rfind(|node| !node.accesskit_node().is_disabled())
        .unwrap()
        .click();
    harness.run_steps(3);
}

#[test]
fn read_only_side_cannot_be_changed() {
    let (h, dir) = open("readonly", b"one\n", b"two\n");
    drop(h);
    let set = |readonly| {
        let mut permissions = fs::metadata(dir.join("left")).unwrap().permissions();
        permissions.set_readonly(readonly);
        fs::set_permissions(dir.join("left"), permissions).unwrap();
    };
    set(true);
    let mut h = reopen(&dir);
    click(&mut h, "Edit mode");
    assert!(!h.state().can_copy(0) && h.state().can_copy(1));
    h.event(egui::Event::Text("x".to_string()));
    h.run_steps(2);
    assert_eq!(text(&h, 0), "one\n");
    set(false);
    finish(h, &dir);
}

#[test]
fn both_sides_scroll_together_and_find_moves_the_active_side() {
    let mut left: Vec<String> = (0..500).map(|n| format!("line {n}")).collect();
    let right = left.join("\n");
    left.insert(0, "extra".to_string());
    let (mut h, dir) = open("scroll", left.join("\n").as_bytes(), right.as_bytes());
    h.key_press_modifiers(Modifiers::COMMAND, Key::F);
    h.run_steps(2);
    h.state_mut().find.query = "line 400".to_string();
    click(&mut h, "Find next");
    assert_eq!(h.state().cursor_row, 401);
    let views = &h.state().views;
    assert!(views[0].top > 300.0);
    assert_eq!(views[0].top, views[1].top);
    finish(h, &dir);
}

#[test]
fn missing_file_shows_an_error_and_can_be_replaced() {
    let (h, dir) = open("missing", b"a", b"a");
    drop(h);
    fs::rename(dir.join("left"), dir.join("moved")).unwrap();
    let mut h = reopen(&dir);
    assert!(matches!(h.state().content, Content::Failed(_)));
    h.state_mut().fields[0] = format!("\"{}\"", dir.join("moved").display());
    click(&mut h, "Compare");
    assert_eq!(summary(&h), "Files are identical.");
    finish(h, &dir);
}
