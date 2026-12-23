//! The focus preview: what the window lists, what is ticked, and the words about it.

use crate::model::focus_preview;
use crate::{AppWindow, FocusItem};
use slint::{Model, ModelRc, SharedString, VecModel};

/// The user chose the app they work in: list what the dashboard shows as idle (never that
/// app itself), all ticked, and move to the preview.
pub fn pick(ui: &AppWindow, key: SharedString, name: SharedString) {
    let items: Vec<FocusItem> = ui
        .get_candidates()
        .iter()
        .filter(|c| c.kind != "app" || c.key != key)
        .map(|c| FocusItem {
            kind: c.kind,
            key: c.key,
            name: c.name,
            mb: c.mb,
            mb_value: c.mb_value,
            on: true,
            icon: c.icon,
            has_icon: c.has_icon,
        })
        .collect();
    ui.set_focus_items(ModelRc::new(VecModel::from(items)));
    ui.set_focus_task_key(key);
    ui.set_focus_pick_name(name);
    ui.set_focus_minutes(0);
    refresh(ui);
    ui.set_focus_step(2);
}

pub fn toggle(ui: &AppWindow, i: usize) {
    let items = ui.get_focus_items();
    if let Some(mut row) = items.row_data(i) {
        row.on = !row.on;
        items.set_row_data(i, row);
    }
    refresh(ui);
}

/// What the Start button sends: the ticked (kind, key) pairs.
pub fn ticked(ui: &AppWindow) -> Vec<(String, String)> {
    ui.get_focus_items()
        .iter()
        .filter(|i| i.on)
        .map(|i| (i.kind.to_string(), i.key.to_string()))
        .collect()
}

fn refresh(ui: &AppWindow) {
    let mb: Vec<u32> = ui
        .get_focus_items()
        .iter()
        .filter(|i| i.on)
        .map(|i| i.mb_value.max(0) as u32)
        .collect();
    ui.set_focus_preview(focus_preview(&mb).into());
}
