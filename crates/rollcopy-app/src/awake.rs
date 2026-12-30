//! Keeps the computer from going to sleep while copies run: a large library
//! takes longer than the usual idle timeout, and sleep drops the USB
//! connection, pausing the queue until someone wakes the computer. The
//! screen may still turn off. Released when the queue pauses or finishes.
//!
//! Linux: a logind "sleep" inhibitor (an fd, released when closed); inside
//! Flatpak, where logind can't be reached, the Inhibit portal (Suspend).
//! Windows: `SetThreadExecutionState` through `keepawake`, on a thread of its
//! own, as that state belongs to the thread that set it.

use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, Ordering};

/// Shown by the system where it lists what keeps it awake.
const REASON: &str = "Copying photos and videos from an iPhone";

static TX: OnceLock<async_channel::Sender<bool>> = OnceLock::new();
static WANTED: AtomicBool = AtomicBool::new(false);

/// Keeps the computer awake while `on`. Cheap to call after every event:
/// only changes are passed on.
pub fn set(on: bool) {
    if WANTED.swap(on, Ordering::Relaxed) == on {
        return;
    }
    if let Some(tx) = TX.get() {
        let _ = tx.try_send(on);
    }
}

/// Starts what holds the lock. Linux: call inside the worker's tokio
/// runtime.
pub fn start() {
    let (tx, rx) = async_channel::unbounded();
    if TX.set(tx.clone()).is_err() {
        return;
    }
    if WANTED.load(Ordering::Relaxed) {
        let _ = tx.try_send(true);
    }
    #[cfg(unix)]
    tokio::spawn(linux::run(rx));
    #[cfg(windows)]
    windows::start(rx);
}

#[cfg(unix)]
mod linux {
    use std::collections::HashMap;
    use zbus::zvariant::{OwnedFd, OwnedObjectPath, Value as Variant};

    /// org.freedesktop.portal.Inhibit flag: suspending.
    const SUSPEND: u32 = 4;

    enum Held {
        /// Closing the fd ends the inhibitor.
        Logind(
            #[expect(dead_code, reason = "held, never read: dropping it releases the lock")]
            OwnedFd,
        ),
        /// The request to close; the connection is kept open until then.
        Portal(zbus::Connection, OwnedObjectPath),
    }

    pub async fn run(rx: async_channel::Receiver<bool>) {
        let mut held: Option<Held> = None;
        while let Ok(on) = rx.recv().await {
            if on && held.is_none() {
                match inhibit().await {
                    Ok(h) => held = Some(h),
                    Err(e) => crate::applog!("couldn't keep the computer awake: {e}"),
                }
            } else if !on && let Some(h) = held.take() {
                release(h).await;
            }
        }
    }

    async fn inhibit() -> zbus::Result<Held> {
        if crate::flatpak::active() {
            let conn = zbus::Connection::session().await?;
            let options: HashMap<&str, Variant<'_>> =
                HashMap::from([("reason", Variant::from(super::REASON))]);
            let request = conn
                .call_method(
                    Some("org.freedesktop.portal.Desktop"),
                    "/org/freedesktop/portal/desktop",
                    Some("org.freedesktop.portal.Inhibit"),
                    "Inhibit",
                    &("", SUSPEND, options),
                )
                .await?
                .body()
                .deserialize::<OwnedObjectPath>()?;
            Ok(Held::Portal(conn, request))
        } else {
            let conn = zbus::Connection::system().await?;
            let fd = conn
                .call_method(
                    Some("org.freedesktop.login1"),
                    "/org/freedesktop/login1",
                    Some("org.freedesktop.login1.Manager"),
                    "Inhibit",
                    &("sleep", "Rollcopy", super::REASON, "block"),
                )
                .await?
                .body()
                .deserialize::<OwnedFd>()?;
            Ok(Held::Logind(fd))
        }
    }

    async fn release(held: Held) {
        if let Held::Portal(conn, request) = held {
            // Closing our connection would end it too; this says so outright.
            let closed = conn
                .call_method(
                    Some("org.freedesktop.portal.Desktop"),
                    &request,
                    Some("org.freedesktop.portal.Request"),
                    "Close",
                    &(),
                )
                .await;
            if let Err(e) = closed {
                crate::applog!("couldn't end the keep-awake request: {e}");
            }
        }
    }
}

#[cfg(windows)]
mod windows {
    pub fn start(rx: async_channel::Receiver<bool>) {
        let spawned = std::thread::Builder::new()
            .name("keep-awake".into())
            .spawn(move || {
                let mut held = None;
                while let Ok(on) = rx.recv_blocking() {
                    if on && held.is_none() {
                        // Idle sleep only: the screen may still turn off.
                        let awake = keepawake::Builder::default()
                            .idle(true)
                            .reason(super::REASON)
                            .app_name("Rollcopy")
                            .app_reverse_domain(crate::APP_ID)
                            .create();
                        match awake {
                            Ok(a) => held = Some(a),
                            Err(e) => crate::applog!("couldn't keep the computer awake: {e}"),
                        }
                    } else if !on {
                        held = None;
                    }
                }
            });
        if let Err(e) = spawned {
            crate::applog!("keep-awake unavailable: {e}");
        }
    }
}
