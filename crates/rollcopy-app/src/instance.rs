//! One Rollcopy per user session (audit REL-03).
//!
//! Closing the window during a copy keeps Rollcopy in the tray, so starting
//! it again from the menu is the normal way back. A second process would
//! share the staging, viewer and database cache files with the first one,
//! so the second launch asks the first to show its window and exits.
//!
//! The lock is an OS file lock on `<state dir>/rollcopy.lock`, released by the OS
//! when the process ends, even after a crash. To be shown, the first
//! instance owns the D-Bus name [`crate::APP_ID`] and answers
//! `org.freedesktop.Application.Activate` on Linux; on Windows it listens on
//! a 127.0.0.1 port written to `<state dir>/rollcopy.port`.

use std::fs::{File, TryLockError};
use std::path::Path;

#[cfg(unix)]
pub use dbus::{activate_running, serve};

/// A second launch asks the first to show itself this many times, this far
/// apart (5 s in all), as the first may still be starting up.
const ACTIVATE_TRIES: usize = 20;
const ACTIVATE_GAP: std::time::Duration = std::time::Duration::from_millis(250);
#[cfg(windows)]
pub use local_port::{activate_running, serve};

/// A named mutex held while Rollcopy runs, which the installer and the
/// uninstaller look for (`AppMutex` in packaging/windows/rollcopy.iss): they
/// ask the user to quit Rollcopy first, as a running exe can't be replaced
/// or deleted, and it may be sitting in the tray. Same name in both places.
#[cfg(windows)]
pub const APP_MUTEX: &str = "ankurk91.Rollcopy";

/// Takes [`APP_MUTEX`]; keep the result until exit.
#[cfg(windows)]
pub fn hold_app_mutex() -> Option<single_instance::SingleInstance> {
    match single_instance::SingleInstance::new(APP_MUTEX) {
        Ok(m) => Some(m),
        Err(e) => {
            crate::applog!("installer mutex unavailable: {e}");
            None
        }
    }
}

pub enum Lock {
    /// This is the only instance; keep the file open until exit.
    Acquired(File),
    /// Another Rollcopy holds the lock.
    Held,
    /// No lock could be taken (unwritable state dir); run anyway.
    Unavailable,
}

/// Takes the instance lock in `dir`.
pub fn lock(dir: &Path) -> Lock {
    if crate::config::create_private_dir(dir).is_err() {
        return Lock::Unavailable;
    }
    let file = match File::options()
        .create(true)
        .truncate(false)
        .write(true)
        .open(dir.join("rollcopy.lock"))
    {
        Ok(f) => f,
        Err(_) => return Lock::Unavailable,
    };
    match file.try_lock() {
        Ok(()) => Lock::Acquired(file),
        Err(TryLockError::WouldBlock) => Lock::Held,
        Err(TryLockError::Error(_)) => Lock::Unavailable,
    }
}

#[cfg(unix)]
mod dbus {
    use std::collections::HashMap;
    use std::path::{Path, PathBuf};

    use zbus::zvariant::{OwnedValue as OwnedVariant, Value as Variant};

    use crate::APP_ID;
    use crate::tray::TrayAction;
    use crate::worker::Event;

    // The app ID as a D-Bus object path (dashes become underscores).
    const OBJECT_PATH: &str = "/io/github/ankurk91/rollcopy_desktop_app";
    const IFACE: &str = "org.freedesktop.Application";

    /// Asks the running instance to show its window. It may still be starting
    /// up, so this tries for a few seconds.
    pub fn activate_running(_state_dir: &Path) -> Result<(), String> {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|e| e.to_string())?;
        rt.block_on(async {
            let conn = zbus::Connection::session()
                .await
                .map_err(|e| e.to_string())?;
            let mut last = String::new();
            for _ in 0..super::ACTIVATE_TRIES {
                let platform_data: HashMap<&str, Variant<'_>> = HashMap::new();
                match conn
                    .call_method(
                        Some(APP_ID),
                        OBJECT_PATH,
                        Some(IFACE),
                        "Activate",
                        &(platform_data,),
                    )
                    .await
                {
                    Ok(_) => return Ok(()),
                    Err(e) => last = e.to_string(),
                }
                tokio::time::sleep(super::ACTIVATE_GAP).await;
            }
            Err(last)
        })
    }

    struct Application {
        events: async_channel::Sender<Event>,
    }

    #[zbus::interface(name = "org.freedesktop.Application")]
    impl Application {
        async fn activate(&self, _platform_data: HashMap<String, OwnedVariant>) {
            let _ = self.events.send(Event::Tray(TrayAction::Show)).await;
        }
    }

    /// Owns the app's D-Bus name and serves `Activate` until the app exits.
    /// Runs on the worker's tokio runtime.
    pub async fn serve(_state_dir: PathBuf, events: async_channel::Sender<Event>) {
        let result = async {
            let conn = zbus::connection::Builder::session()?
                .serve_at(OBJECT_PATH, Application { events })?
                .build()
                .await?;
            let reply = conn
                .request_name_with_flags(APP_ID, zbus::fdo::RequestNameFlags::DoNotQueue.into())
                .await?;
            // Someone else has the name (another Rollcopy, when the lock file
            // couldn't be used): a second launch would show that one instead
            // (review S9).
            if !matches!(reply, zbus::fdo::RequestNameReply::PrimaryOwner) {
                crate::applog!("single-instance D-Bus name already taken ({reply:?})");
            }
            Ok::<_, zbus::Error>(conn)
        }
        .await;
        match result {
            // Keep the connection, and with it the name, for the app's lifetime.
            Ok(conn) => {
                std::future::pending::<()>().await;
                drop(conn);
            }
            Err(e) => crate::applog!("single-instance D-Bus name unavailable: {e}"),
        }
    }
}

// Linux test builds compile it too, so its test runs here.
#[cfg(any(windows, test))]
mod local_port {
    use std::io::{Read, Write};
    use std::net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream};
    use std::path::{Path, PathBuf};
    use std::time::Duration;

    use crate::tray::TrayAction;
    use crate::worker::Event;

    const PORT_FILE: &str = "rollcopy.port";
    /// What a second launch sends; anything else is ignored.
    const ACTIVATE: &[u8] = b"rollcopy-activate";

    /// Asks the running instance to show its window. It may still be
    /// starting up (no port file yet), so this tries for a few seconds.
    pub fn activate_running(state_dir: &Path) -> Result<(), String> {
        let mut last = String::from("no port file");
        for _ in 0..super::ACTIVATE_TRIES {
            match std::fs::read_to_string(state_dir.join(PORT_FILE)) {
                Ok(text) => match text.trim().parse::<u16>() {
                    Ok(port) => {
                        let addr = SocketAddr::from((Ipv4Addr::LOCALHOST, port));
                        match TcpStream::connect_timeout(&addr, Duration::from_millis(300))
                            .and_then(|mut s| s.write_all(ACTIVATE))
                        {
                            Ok(()) => return Ok(()),
                            Err(e) => last = e.to_string(),
                        }
                    }
                    Err(e) => last = e.to_string(),
                },
                Err(e) => last = e.to_string(),
            }
            std::thread::sleep(super::ACTIVATE_GAP);
        }
        Err(last)
    }

    /// Listens on a 127.0.0.1 port for [`activate_running`] until the app
    /// exits, on a thread of its own.
    pub async fn serve(state_dir: PathBuf, events: async_channel::Sender<Event>) {
        let listener = match TcpListener::bind((Ipv4Addr::LOCALHOST, 0)) {
            Ok(l) => l,
            Err(e) => {
                crate::applog!("single-instance port unavailable: {e}");
                return;
            }
        };
        let written = listener
            .local_addr()
            .and_then(|a| std::fs::write(state_dir.join(PORT_FILE), a.port().to_string()));
        if let Err(e) = written {
            crate::applog!("single-instance port file not written: {e}");
            return;
        }
        let spawned = std::thread::Builder::new()
            .name("single-instance".into())
            .spawn(move || {
                for stream in listener.incoming() {
                    let Ok(mut stream) = stream else { continue };
                    let _ = stream.set_read_timeout(Some(Duration::from_secs(1)));
                    let mut buf = [0u8; 32];
                    let n = stream.read(&mut buf).unwrap_or(0);
                    if buf.get(..n) == Some(ACTIVATE) {
                        let _ = events.send_blocking(Event::Tray(TrayAction::Show));
                    }
                }
            });
        if let Err(e) = spawned {
            crate::applog!("single-instance thread not started: {e}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Lock, lock};
    use crate::tray::TrayAction;
    use crate::worker::Event;

    /// Windows' way to show the running instance, run on any platform.
    #[test]
    fn second_launch_shows_the_first_over_the_local_port() {
        let dir = tempfile::tempdir().unwrap();
        let (tx, rx) = async_channel::unbounded();
        let rt = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap();
        rt.block_on(super::local_port::serve(dir.path().to_path_buf(), tx));
        super::local_port::activate_running(dir.path()).unwrap();
        let mut got = None;
        for _ in 0..40 {
            if let Ok(ev) = rx.try_recv() {
                got = Some(ev);
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        assert!(matches!(got, Some(Event::Tray(TrayAction::Show))));
    }

    #[test]
    fn second_lock_is_refused_until_the_first_is_dropped() {
        let dir = tempfile::tempdir().unwrap();
        let first = lock(dir.path());
        assert!(matches!(first, Lock::Acquired(_)));
        assert!(matches!(lock(dir.path()), Lock::Held));
        drop(first);
        assert!(matches!(lock(dir.path()), Lock::Acquired(_)));
    }
}
