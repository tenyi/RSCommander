//! macOS 的 Cmd+Q、Dock 選單「結束」與登出都直接呼叫 `terminate:`，不會產生關閉視窗的
//! 要求，未存檔的內容會遺失。這裡替 winit 的 App delegate 補上
//! `applicationShouldTerminate:`，有未存檔的變更時改走關閉視窗的流程。

use std::ffi::c_void;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, Ordering};

use eframe::egui;
use objc2::runtime::{AnyObject, Imp, Sel};
use objc2::{class, ffi, msg_send, sel};

static MODIFIED: AtomicBool = AtomicBool::new(false);
static CONTEXT: OnceLock<egui::Context> = OnceLock::new();

pub(super) fn set_modified(modified: bool) {
    MODIFIED.store(modified, Ordering::Relaxed);
}

/// `NSApplicationTerminateReply`：0 為取消，1 為立即結束。
extern "C-unwind" fn should_terminate(_: *mut AnyObject, _: Sel, _: *mut c_void) -> usize {
    match CONTEXT.get() {
        Some(ctx) if MODIFIED.load(Ordering::Relaxed) => {
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            0
        }
        _ => 1,
    }
}

/// 只能在主執行緒、視窗建立後呼叫。
pub(super) fn ask_before_quit(ctx: &egui::Context) {
    let _ = CONTEXT.set(ctx.clone());
    // SAFETY: 在主執行緒執行；函式簽章與型別編碼 `Q@:@` 相符，且 delegate 由 winit 持有。
    unsafe {
        let app: *mut AnyObject = msg_send![class!(NSApplication), sharedApplication];
        let delegate: *mut AnyObject = msg_send![app, delegate];
        let Some(object) = delegate.as_ref() else {
            return;
        };
        let imp: Imp = std::mem::transmute(
            should_terminate as extern "C-unwind" fn(*mut AnyObject, Sel, *mut c_void) -> usize,
        );
        let class = std::ptr::from_ref(object.class()).cast_mut();
        ffi::class_addMethod(
            class,
            sel!(applicationShouldTerminate:),
            imp,
            c"Q@:@".as_ptr(),
        );
        // 重新指定 delegate，讓 AppKit 重新檢查它支援哪些方法。
        let _: () = msg_send![app, setDelegate: delegate];
    }
}
