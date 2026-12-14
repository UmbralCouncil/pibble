//! Pibble Phase 1 library.
//!
//! Module boundaries (see `docs/phase-1.md`):
//! - [`terminal`] — logical terminal state + text projections. No GTK, no PTY.
//! - [`pty`] — PTY process lifecycle and threaded I/O. No GTK, no parsing.
//! - [`render`] — pure cell-run grouping plus the GTK snapshot painter.
//! - [`accessibility`] — pure text/offset helpers shared by the widget's
//!   `GtkAccessibleText` implementation.
//! - [`config`] — minimal configuration loading.
//! - [`app`] — GTK application/window/widget wiring the layers together.

pub mod accessibility;
#[cfg(feature = "gtk-ui")]
pub mod app;
pub mod config;
pub mod pty;
#[cfg(feature = "gtk-ui")]
pub mod render;
pub mod terminal;
pub mod ui;
