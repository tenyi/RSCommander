//! RSCommander core library.
//!
//! The crate is split into a UI-independent `core` module (directory listing,
//! selection, file operations, configuration and platform helpers) and the
//! egui-based desktop front end (`app`, `viewer`, `mdview`).  Keeping the file-system
//! logic free of UI types makes it directly unit-testable.

#[macro_use]
pub mod i18n;

pub mod app;
pub mod context_menu;
pub mod core;
pub mod icons;
pub mod keymap;
pub(crate) mod lister;
pub mod mdview;
pub mod panel;
pub(crate) mod settings_ui;
pub mod skin;
pub mod transfer_queue;
pub mod viewer;
