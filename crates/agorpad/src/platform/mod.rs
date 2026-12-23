#[cfg(unix)]
mod linux;
#[cfg(unix)]
mod names;
#[cfg(unix)]
mod signals;
#[cfg(unix)]
pub use linux::*;
#[cfg(unix)]
pub use names::*;
#[cfg(unix)]
pub use signals::*;

#[cfg(windows)]
mod windows;
#[cfg(windows)]
pub use windows::*;
