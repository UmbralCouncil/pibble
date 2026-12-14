//! Pibble Phase 1 library.
//!
//! Module boundaries (see `docs/phase-1.md`):
//! - [`terminal`] — logical terminal state + text projections. No GTK, no PTY.
//! - [`pty`] — PTY process lifecycle and threaded I/O. No GTK, no parsing.
//! - [`frontend`] — the winit/wgpu window, input, and AccessKit frontend.
//! - [`accessibility`] — text and offset helpers shared by accessibility.
//! - [`config`] — minimal configuration loading.

pub mod accessibility;
pub mod config;
pub mod pty;
pub mod terminal;
pub mod ui;

pub mod command_blocks;
