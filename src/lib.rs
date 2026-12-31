//! RSCommander core library.
//!
//! The crate is split into a UI-independent `core` module (directory listing,
//! selection, file operations, configuration and platform helpers) and the
//! egui-based desktop front end (`app`, `viewer`, `mdview`).  Keeping the file-system
//! logic free of UI types makes it directly unit-testable.

#[macro_use]
pub mod i18n;

pub mod app;
mod clipboard_keys;
pub mod context_menu;
pub mod core;
pub(crate) mod dialogs;
pub(crate) mod docview;
mod drag_out;
pub mod editor;
pub(crate) mod htmlview;
pub mod icons;
pub mod keymap;
pub(crate) mod lister;
pub mod mdview;
pub mod menu;
#[cfg(target_os = "linux")]
pub mod menu_dbus;
#[cfg(target_os = "macos")]
pub mod menu_macos;
#[cfg(target_os = "linux")]
pub mod menu_wayland;
#[cfg(target_os = "linux")]
pub mod menu_x11;
pub mod menubar;
pub mod panel;
pub(crate) mod settings_ui;
pub mod skin;
pub mod transfer_queue;
#[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
pub mod tray;
#[cfg(feature = "update-check")]
pub mod updates;
pub mod viewer;
