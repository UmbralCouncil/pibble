//! GTK application lifecycle: one main window hosting one terminal widget.
//! Multiplexing (tabs/panes) is a later milestone.

pub mod command_blocks;
pub mod keys;
pub mod terminal_widget;

use crate::config::Config;
use gtk4::glib;
use gtk4::prelude::*;
use std::process::ExitCode;
use terminal_widget::TerminalWidget;

const APP_ID: &str = "org.pibble.Pibble";

pub fn run() -> ExitCode {
    let config = Config::load();
    let app = gtk4::Application::new(Some(APP_ID), gtk4::gio::ApplicationFlags::empty());
    let exit_config = config.clone();

    app.connect_activate(move |app| {
        build_window(app, &exit_config);
    });
    app.connect_shutdown(|_| {
        // Session termination is handled at window close; child processes
        // are killed there. Nothing global to tear down in Phase 1.
    });

    app.run_with_args::<&str>(&[]).into()
}

fn build_window(app: &gtk4::Application, config: &Config) {
    if let Some(win) = app.active_window() {
        win.present();
        return;
    }

    let window = gtk4::ApplicationWindow::new(app);
    window.set_title(Some("Pibble"));

    let header = gtk4::HeaderBar::new();
    header.set_title_widget(Some(&gtk4::Label::new(Some("Pibble"))));
    window.set_titlebar(Some(&header));

    let terminal: TerminalWidget = glib::Object::new();
    terminal.configure(config.clone());
    terminal.set_layout_manager(Some(gtk4::BinLayout::new()));
    window.set_child(Some(&terminal));
    window.set_default_size(760, 480);

    // Clean shutdown: kill the shell child when the window closes so no
    // orphaned process is left behind.
    let term_for_close = terminal.clone();
    window.connect_close_request(move |_| {
        if terminal_widget::debug_enabled() {
            eprintln!("[pibble] close-request received");
        }
        term_for_close.terminate();
        glib::Propagation::Proceed
    });

    window.present();
    terminal.start();
    terminal.grab_focus();
}
