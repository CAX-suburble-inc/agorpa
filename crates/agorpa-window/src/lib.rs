//! AGORPA's window: a separate program that exits when closed. It shows what `agorpad`
//! says and sends the user's choices back; it decides nothing.

pub mod bus;
pub mod firstrun;
pub mod focus;
pub mod icons;
pub mod model;
pub mod show;

slint::include_modules!();
