//! The few things that differ between Linux and Windows. Everything else
//! goes through usbmuxd (Linux) or Apple Mobile Device Service (Windows),
//! which speak the same protocol.

#[cfg(unix)]
pub(crate) use linux::{apple_usb_present, service_installed, service_installed_async};
#[cfg(windows)]
pub(crate) use windows::{apple_usb_present, service_installed, service_installed_async};

/// This computer's name, shown in the phone's list of trusted computers.
pub(crate) fn host_name() -> String {
    #[cfg(unix)]
    use linux as os;
    #[cfg(windows)]
    use windows as os;
    os::host_name()
        .map(|n| n.trim().to_owned())
        .filter(|n| !n.is_empty())
        .unwrap_or_else(|| os::DEFAULT_HOST_NAME.to_owned())
}

#[cfg(unix)]
mod linux {
    pub(super) const DEFAULT_HOST_NAME: &str = "Linux";

    pub(super) fn host_name() -> Option<String> {
        std::fs::read_to_string("/proc/sys/kernel/hostname").ok()
    }

    /// Whether the usbmuxd program is installed (its socket only exists
    /// while an Apple device is plugged in).
    pub(crate) fn service_installed() -> bool {
        ["/usr/sbin/usbmuxd", "/usr/bin/usbmuxd", "/sbin/usbmuxd"]
            .iter()
            .any(|p| std::path::Path::new(p).exists())
    }

    /// [`service_installed`] for async code (a quick file check here).
    pub(crate) async fn service_installed_async() -> bool {
        service_installed()
    }

    /// Whether the kernel currently has an Apple (vendor 05ac) USB device,
    /// from sysfs.
    pub(crate) fn apple_usb_present() -> bool {
        let Ok(entries) = std::fs::read_dir("/sys/bus/usb/devices") else {
            return false;
        };
        entries.flatten().any(|e| {
            std::fs::read_to_string(e.path().join("idVendor")).is_ok_and(|v| v.trim() == "05ac")
        })
    }
}

#[cfg(windows)]
mod windows {
    use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4};
    use std::time::Duration;

    pub(super) const DEFAULT_HOST_NAME: &str = "Windows";

    /// Apple Mobile Device Service's address while it runs.
    const SERVICE_ADDR: SocketAddr = SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::LOCALHOST, 27015));
    /// How long a check waits for that port. Refused connections fail at
    /// once; this only bounds a port that doesn't answer at all.
    const SERVICE_TIMEOUT: Duration = Duration::from_millis(300);

    pub(super) fn host_name() -> Option<String> {
        std::env::var("COMPUTERNAME").ok()
    }

    /// Whether Apple Mobile Device Service (from the Apple Devices app or
    /// iTunes) answers on 127.0.0.1:27015, so installed but not running
    /// looks the same as not installed; the guide covers both.
    pub(crate) fn service_installed() -> bool {
        std::net::TcpStream::connect_timeout(&SERVICE_ADDR, SERVICE_TIMEOUT).is_ok()
    }

    /// [`service_installed`] for async code: waits for the port without
    /// holding up the runtime's thread.
    pub(crate) async fn service_installed_async() -> bool {
        matches!(
            tokio::time::timeout(
                SERVICE_TIMEOUT,
                tokio::net::TcpStream::connect(SERVICE_ADDR)
            )
            .await,
            Ok(Ok(_))
        )
    }

    /// No sysfs to ask; `false` only skips a hint.
    pub(crate) fn apple_usb_present() -> bool {
        false
    }
}
