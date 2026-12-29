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

/// Whether the phone service is installed. Linux: the usbmuxd program (its
/// socket only exists while an Apple device is plugged in). Windows: Apple
/// Mobile Device Service (from the Apple Devices app or iTunes), which
/// always listens on 127.0.0.1:27015 while it's installed and running.
pub(crate) fn phone_service_installed() -> bool {
    #[cfg(unix)]
    return ["/usr/sbin/usbmuxd", "/usr/bin/usbmuxd", "/sbin/usbmuxd"]
        .iter()
        .any(|p| std::path::Path::new(p).exists());
    #[cfg(not(unix))]
    {
        let addr = std::net::SocketAddr::from(([127, 0, 0, 1], 27015));
        std::net::TcpStream::connect_timeout(&addr, std::time::Duration::from_millis(300)).is_ok()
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
