mod app;
mod cassette;
mod cassette_widget;
mod mpris;
mod shelf;
mod tape_bar;

use app::App;

use std::path::PathBuf;

use std::error::Error;
use std::sync::Arc;

use ontape_core::{
    clock::SystemClock,
    session::DeckSession,
    store::{self, Store},
};
use relm4::adw::prelude::*;
use relm4::gtk::glib::{self, ExitCode};
use relm4::{RelmApp, adw};

pub const APP_ID: &str = "tech.hejduk.OnTape";

fn main() -> ExitCode {
    let session = match open_session() {
        Ok(session) => session,
        Err(e) => {
            eprintln!("ontape-gtk: {e}");
            show_failure(e.to_string());
            return ExitCode::FAILURE;
        }
    };
    let app = RelmApp::new(APP_ID).with_args(Vec::new());
    relm4::set_global_css(include_str!("style.css"));
    app.run::<App>(session);
    ExitCode::SUCCESS
}

fn open_session() -> Result<DeckSession, Box<dyn Error>> {
    let db = match std::env::var_os("ONTAPE_DB").filter(|p| !p.is_empty()) {
        Some(path) => PathBuf::from(path),
        None => store::default_db_path()?,
    };
    let store = Store::open_creating_dir(&db)?;
    Ok(DeckSession::open(store, 0, Arc::new(SystemClock))?)
}

/// Tells the user, in a window, why the app cannot start.
fn show_failure(reason: String) {
    let app = adw::Application::builder().application_id(APP_ID).build();
    app.connect_activate(move |app| {
        let page = adw::StatusPage::builder()
            .icon_name("dialog-error-symbolic")
            .title("OnTape Can't Open Its Library")
            .description(glib::markup_escape_text(&reason).as_str())
            .build();
        let view = adw::ToolbarView::new();
        view.add_top_bar(&adw::HeaderBar::new());
        view.set_content(Some(&page));
        adw::ApplicationWindow::builder()
            .application(app)
            .title("OnTape")
            .default_width(480)
            .default_height(360)
            .content(&view)
            .build()
            .present();
    });
    app.run_with_args::<&str>(&[]);
}
