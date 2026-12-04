//! Headless UI helpers: click widgets by their text and, when
//! `KOON_HUB_SNAPSHOT_DIR` is set, save what a view looks like.

use iced::{Element, Settings, Size, Theme};
use iced_test::simulator::Simulator;

/// The messages produced by clicking the widget showing `label`.
pub fn click<M>(view: Element<'_, M>, size: Size, label: &str) -> Vec<M> {
    let mut ui = Simulator::with_size(Settings::default(), size, view);
    ui.click(label).unwrap_or_else(|e| panic!("no {label:?} to click: {e}"));
    ui.into_messages().collect()
}

/// Fails if the view has no widget showing exactly `label`.
pub fn assert_shows<M>(view: Element<'_, M>, size: Size, label: &str) {
    let mut ui = Simulator::with_size(Settings::default(), size, view);
    assert!(ui.find(label).is_ok(), "{label:?} is not shown");
}

pub fn snapshot<M>(view: Element<'_, M>, size: Size, theme: &Theme, name: &str) {
    let Some(dir) = std::env::var_os("KOON_HUB_SNAPSHOT_DIR") else { return };
    let mut ui = Simulator::with_size(Settings::default(), size, view);
    let image = ui.snapshot(theme).expect("render the view");
    image.matches_image(std::path::Path::new(&dir).join(name)).expect("save the snapshot");
}
