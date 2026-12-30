//! The few things that differ between Linux and Windows. Everything else
//! goes through usbmuxd (Linux) or Apple Mobile Device Service (Windows),
//! which speak the same protocol.

/// This computer's name, shown in the phone's list of trusted computers.
pub(crate) fn host_name() -> String {
    #[cfg(unix)]
    let name = std::fs::read_to_string("/proc/sys/kernel/hostname").ok();
    #[cfg(windows)]
    let name = std::env::var("COMPUTERNAME").ok();
    #[cfg(not(any(unix, windows)))]
    let name: Option<String> = None;
    name.map(|n| n.trim().to_owned())
        .filter(|n| !n.is_empty())
        .unwrap_or_else(|| default_host_name().to_owned())
}

fn default_host_name() -> &'static str {
    if cfg!(windows) { "Windows" } else { "Linux" }
}

/// Apple Mobile Device Service's port while it runs (Windows).
#[cfg(not(unix))]
const SERVICE_PORT: u16 = 27015;
/// How long a check waits for that port. Refused connections fail at once;
/// this only bounds a port that doesn't answer at all.
#[cfg(not(unix))]
const SERVICE_TIMEOUT: std::time::Duration = std::time::Duration::from_millis(300);

/// Whether the phone service is installed. Linux: the usbmuxd program (its
/// socket only exists while an Apple device is plugged in). Windows: whether
/// Apple Mobile Device Service (from the Apple Devices app or iTunes)
/// answers on 127.0.0.1:27015, so installed but not running looks the same
/// as not installed; the guide covers both.
pub(crate) fn phone_service_installed() -> bool {
    #[cfg(unix)]
    return ["/usr/sbin/usbmuxd", "/usr/bin/usbmuxd", "/sbin/usbmuxd"]
        .iter()
        .any(|p| std::path::Path::new(p).exists());
    #[cfg(not(unix))]
    {
        let addr = std::net::SocketAddr::from(([127, 0, 0, 1], SERVICE_PORT));
        std::net::TcpStream::connect_timeout(&addr, SERVICE_TIMEOUT).is_ok()
    }
}

/// [`phone_service_installed`] for async code: on Windows it waits for the
/// port without holding up the runtime's thread.
pub(crate) async fn phone_service_installed_async() -> bool {
    #[cfg(unix)]
    return phone_service_installed();
    #[cfg(not(unix))]
    {
        let addr = std::net::SocketAddr::from(([127, 0, 0, 1], SERVICE_PORT));
        matches!(
            tokio::time::timeout(SERVICE_TIMEOUT, tokio::net::TcpStream::connect(addr)).await,
            Ok(Ok(_))
        )
    }
}

/// Whether the kernel currently has an Apple (vendor 05ac) USB device.
/// Linux only (sysfs); elsewhere `false`, which only skips a hint.
pub(crate) fn apple_usb_present() -> bool {
    #[cfg(target_os = "linux")]
    {
        let Ok(entries) = std::fs::read_dir("/sys/bus/usb/devices") else {
            return false;
        };
        entries.flatten().any(|e| {
            std::fs::read_to_string(e.path().join("idVendor")).is_ok_and(|v| v.trim() == "05ac")
        })
    }
    #[cfg(not(target_os = "linux"))]
    false
}
