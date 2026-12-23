//! How the programs reach the AGORPA service.
//!
//! Linux: the user's D-Bus session bus. Windows has no session bus, so the service listens
//! on a Unix-domain socket in the user's own folder and speaks the same D-Bus messages
//! straight to each program (peer to peer). Windows hands the service the caller's
//! process and account, and the service only accepts its own account.

use zbus::Connection;

/// The service's well-known name and object path (the same on both systems).
pub const NAME: &str = "org.cax.Agorpa1";
pub const PATH: &str = "/org/cax/Agorpa1";

/// Where the service listens on Windows: `%LOCALAPPDATA%\agorpa\agorpa.sock`, or the file
/// named by `AGORPA_SOCKET` (tests).
#[cfg(windows)]
pub fn socket_path() -> Option<std::path::PathBuf> {
    if let Some(path) = std::env::var_os("AGORPA_SOCKET") {
        return Some(path.into());
    }
    let base = std::path::PathBuf::from(std::env::var_os("LOCALAPPDATA")?);
    base.is_absolute()
        .then(|| base.join("agorpa").join("agorpa.sock"))
}

#[cfg(unix)]
pub async fn connect() -> zbus::Result<Connection> {
    Connection::session().await
}

#[cfg(windows)]
pub async fn connect() -> zbus::Result<Connection> {
    let path =
        socket_path().ok_or_else(|| zbus::Error::Failure("no local app data folder".into()))?;
    let stream = uds_windows::UnixStream::connect(path)?;
    zbus::connection::Builder::unix_stream(stream)
        .p2p()
        .build()
        .await
}
