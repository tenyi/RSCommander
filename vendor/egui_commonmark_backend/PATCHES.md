# Local patches to egui_commonmark_backend 0.27.0

Vendored from crates.io for RSCommander's Markdown Quick View.

- `src/misc.rs` `Style::to_richtext`: sets `RichText::line_height` to
  1.5 × the font size, so wrapped lines are not drawn at the bare font height
  (egui_commonmark offers no hook for this).
