use idevice::IdeviceService;
use idevice::afc::AfcClient;
use idevice::lockdown::LockdownClient;
use idevice::provider::{IdeviceProvider, UsbmuxdProvider};
use idevice::usbmuxd::{Connection, UsbmuxdConnection};
use plist::{Dictionary, Value};

use crate::error::{DeviceError, Result};
use crate::media::MediaFs;
use crate::models;

const LABEL: &str = "rollcopy";

/// A phone as listed by usbmuxd, before any lockdown handshake.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeviceRef {
    pub udid: String,
    /// usbmuxd's id for this attachment. Changes on every re-plug.
    pub mux_id: u32,
    pub usb: bool,
}

/// Device facts shown on the device card (PLAN §3). Optional fields are
/// queries the phone may refuse; their absence is not an error.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct DeviceInfo {
    pub udid: String,
    pub name: String,
    /// Raw identifier, e.g. `iPhone15,4`.
    pub product_type: String,
    /// Marketing name, e.g. `iPhone 15`, or the raw identifier if unknown.
    pub model: String,
    pub ios_version: String,
    pub build_version: String,
    pub serial_number: Option<String>,
    /// Marketing capacity in bytes (128 000 000 000 for "128 GB").
    pub storage_total: Option<u64>,
    pub storage_free: Option<u64>,
    pub battery_percent: Option<u8>,
    pub battery_charging: Option<bool>,
    pub icloud_backup: Option<bool>,
}

fn usbmuxd_unavailable(e: idevice::IdeviceError) -> DeviceError {
    DeviceError::UsbmuxdUnavailable(e.to_string())
}

/// Lists phones usbmuxd currently sees. A missing socket is reported as
/// [`DeviceError::UsbmuxdUnavailable`], which in practice usually means "no
/// Apple device plugged in" (the daemon is started on demand by udev).
pub async fn list_devices() -> Result<Vec<DeviceRef>> {
    let mut mux = crate::mux::connect().await.map_err(usbmuxd_unavailable)?;
    let devices = mux.get_devices().await.map_err(usbmuxd_unavailable)?;
    Ok(devices
        .into_iter()
        // The UDID names cache folders (`thumbs/<udid>/…`), and the phone
        // reports it, so only the usual shape is accepted (review S3).
        .filter(|d| valid_udid(&d.udid))
        .map(|d| DeviceRef {
            usb: d.connection_type == Connection::Usb,
            udid: d.udid,
            mux_id: d.device_id,
        })
        .collect())
}

/// Whether `udid` looks like an Apple UDID (`00008030-001A…` or 40 hex
/// digits): letters, digits and dashes, 8 to 64 of them. Anything else
/// could steer a cache path elsewhere (`../`), so such devices are ignored.
pub fn valid_udid(udid: &str) -> bool {
    (8..=64).contains(&udid.len()) && udid.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
}

/// The USB attachment of `udid`. With Wi-Fi sync on, usbmuxd may also
/// list the phone over the network, sometimes first; Rollcopy only uses the
/// cable (review C9).
async fn usb_device(
    mux: &mut UsbmuxdConnection,
    udid: &str,
) -> Result<idevice::usbmuxd::UsbmuxdDevice> {
    let devices = mux.get_devices().await.map_err(usbmuxd_unavailable)?;
    devices
        .into_iter()
        .find(|d| d.udid == udid && d.connection_type == Connection::Usb)
        .ok_or(DeviceError::NotConnected)
}

/// A trusted, unlocked connection to one phone.
///
/// Opening a session proves the pairing works: it fails with
/// [`DeviceError::NotPaired`] / [`DeviceError::Locked`] / ... so the caller
/// can show the right connection-guide screen.
///
/// Read-only by construction (PLAN §2a): the lockdown client is private and
/// only `GetValue` is ever sent on it; file access goes through [`MediaFs`].
pub struct Session {
    provider: UsbmuxdProvider,
    lockdown: LockdownClient,
    udid: String,
}

impl std::fmt::Debug for Session {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Session").field("udid", &self.udid).finish()
    }
}

/// Only "usbmuxd has no (usable) record" means not paired. Anything else,
/// such as a socket hiccup, must not lead to a new pairing, which would
/// replace the record and ask for Trust again (audit REL-08).
fn pair_record_error(e: idevice::IdeviceError) -> DeviceError {
    match e {
        // No `PairRecordData` in usbmuxd's answer, or a record that doesn't parse.
        idevice::IdeviceError::UnexpectedResponse(_) | idevice::IdeviceError::Plist(_) => {
            DeviceError::NotPaired
        }
        other => other.into(),
    }
}

/// Longest wait for connecting to a phone: usbmuxd, lockdown and the TLS
/// session start. A phone that stops answering mid-handshake counts as
/// disconnected instead of hanging the caller (audit NEW-02).
pub(crate) const OPEN_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(15);

impl Session {
    /// Connects to the phone with this UDID and starts a lockdown session.
    /// Gives up after [`OPEN_TIMEOUT`].
    pub async fn open(udid: &str) -> Result<Self> {
        match tokio::time::timeout(OPEN_TIMEOUT, Self::open_inner(udid)).await {
            Ok(r) => r,
            Err(_) => Err(DeviceError::Disconnected(format!(
                "the phone didn't answer within {} s",
                OPEN_TIMEOUT.as_secs()
            ))),
        }
    }

    /// Connects and opens the read-only media filesystem, all within
    /// [`OPEN_TIMEOUT`].
    pub async fn open_media(udid: &str) -> Result<crate::MediaFs> {
        let fut = async { Self::open_inner(udid).await?.media().await };
        match tokio::time::timeout(OPEN_TIMEOUT, fut).await {
            Ok(r) => r,
            Err(_) => Err(DeviceError::Disconnected(format!(
                "the phone didn't answer within {} s",
                OPEN_TIMEOUT.as_secs()
            ))),
        }
    }

    async fn open_inner(udid: &str) -> Result<Self> {
        let mut mux = crate::mux::connect().await.map_err(usbmuxd_unavailable)?;
        let device = usb_device(&mut mux, udid).await?;
        let pairing = mux.get_pair_record(udid).await.map_err(pair_record_error)?;

        let provider = device.to_provider(crate::mux::addr(), LABEL);
        let mut lockdown = LockdownClient::connect(&provider).await?;
        lockdown.start_session(&pairing).await?;

        Ok(Self {
            provider,
            lockdown,
            udid: udid.to_owned(),
        })
    }

    pub fn udid(&self) -> &str {
        &self.udid
    }

    async fn get(&mut self, key: Option<&str>, domain: Option<&str>) -> Result<Value> {
        Ok(self.lockdown.get_value(key, domain).await?)
    }

    async fn domain(&mut self, domain: &str) -> Option<Dictionary> {
        self.get(None, Some(domain))
            .await
            .ok()
            .and_then(Value::into_dictionary)
    }

    /// Reads the device card facts. Required keys failing is an error;
    /// optional domains (storage, battery, backup) are best-effort.
    pub async fn info(&mut self) -> Result<DeviceInfo> {
        let root = self
            .get(None, None)
            .await?
            .into_dictionary()
            .ok_or_else(|| DeviceError::Other("lockdown root is not a dictionary".into()))?;
        let s = |k: &str| root.get(k).and_then(Value::as_string).map(str::to_owned);

        let product_type = s("ProductType").unwrap_or_default();
        let mut info = DeviceInfo {
            // usbmuxd's UDID, checked when listed; the same phone reports
            // the same one over lockdown (review S3).
            udid: self.udid.clone(),
            name: s("DeviceName").unwrap_or_default(),
            model: models::display_model(&product_type),
            product_type,
            ios_version: s("ProductVersion").unwrap_or_default(),
            build_version: s("BuildVersion").unwrap_or_default(),
            serial_number: s("SerialNumber"),
            ..Default::default()
        };

        if let Some(d) = self.domain("com.apple.disk_usage").await {
            info.storage_total = uint(&d, "TotalDiskCapacity");
            info.storage_free = uint(&d, "TotalDataAvailable");
        }
        if let Some(d) = self.domain("com.apple.mobile.battery").await {
            info.battery_percent = uint(&d, "BatteryCurrentCapacity").map(|v| v.min(100) as u8);
            info.battery_charging = d.get("BatteryIsCharging").and_then(Value::as_boolean);
        }
        if let Some(d) = self.domain("com.apple.mobile.backup").await {
            info.icloud_backup = d.get("CloudBackupEnabled").and_then(Value::as_boolean);
        }
        Ok(info)
    }

    /// Opens the media filesystem (`/var/mobile/Media`: `DCIM/`, `PhotoData/`)
    /// over AFC, read-only. Each call opens an independent connection, so two
    /// can read in parallel.
    pub async fn media(&self) -> Result<MediaFs> {
        let connect = AfcClient::connect(&self.provider as &dyn IdeviceProvider);
        match tokio::time::timeout(OPEN_TIMEOUT, connect).await {
            Ok(afc) => Ok(MediaFs::new(afc?)),
            Err(_) => Err(DeviceError::Disconnected(format!(
                "the phone's file service didn't start within {} s",
                OPEN_TIMEOUT.as_secs()
            ))),
        }
    }
}

fn uint(d: &Dictionary, key: &str) -> Option<u64> {
    d.get(key).and_then(|v| {
        v.as_unsigned_integer()
            .or_else(|| v.as_signed_integer().and_then(|i| u64::try_from(i).ok()))
    })
}

/// Asks the phone to trust this computer and, once the user taps Trust and
/// enters the passcode, saves the new pair record with usbmuxd (in
/// `/var/lib/lockdown/`), the same as tapping Trust for Finder or iTunes.
///
/// Waits while the Trust dialog is showing, so callers should run it in a
/// task they can drop (e.g. when the phone is unplugged). Returns
/// [`DeviceError::PairingDenied`] for Don't Trust and [`DeviceError::Locked`]
/// when the phone must be unlocked before it can show the dialog.
pub async fn pair(udid: &str) -> Result<()> {
    let mut mux = crate::mux::connect().await.map_err(usbmuxd_unavailable)?;
    let device = usb_device(&mut mux, udid).await?;
    let buid = mux.get_buid().await?;
    let provider = device.to_provider(crate::mux::addr(), LABEL);
    let mut lockdown = LockdownClient::connect(&provider).await?;

    let host_id = uuid::Uuid::new_v4().to_string().to_uppercase();
    let host_name = std::fs::read_to_string("/proc/sys/kernel/hostname")
        .map(|h| h.trim().to_owned())
        .unwrap_or_else(|_| "Linux".to_owned());
    let record = lockdown
        .pair(host_id.clone(), buid, Some(&host_name))
        .await?;

    let bytes = record.serialize()?;
    let mut mux = crate::mux::connect().await.map_err(usbmuxd_unavailable)?;
    if mux.save_pair_record(udid, bytes.clone()).await.is_ok() || saved(udid, &host_id).await {
        return Ok(());
    }
    // usbmuxd refused, e.g. because a record already exists (its own pairing
    // may have saved one, or an old rejected one is still there). The phone
    // accepted our record, so replace whatever is on this computer. Only the
    // local record is touched.
    let mut mux = crate::mux::connect().await.map_err(usbmuxd_unavailable)?;
    let _ = mux.delete_pair_record(udid).await;
    let mut mux = crate::mux::connect().await.map_err(usbmuxd_unavailable)?;
    match mux.save_pair_record(udid, bytes).await {
        Err(_) if saved(udid, &host_id).await => Ok(()),
        other => other.map_err(Into::into),
    }
}

/// Whether usbmuxd now holds our new record. usbmuxd 1.1.1 (Ubuntu 24.04)
/// can write the file and still answer `SavePairRecord` with an error code
/// when a record was there before (seen 2026-12-28): reading it back is
/// the real answer.
async fn saved(udid: &str, host_id: &str) -> bool {
    let Ok(mut mux) = crate::mux::connect().await else {
        return false;
    };
    mux.get_pair_record(udid)
        .await
        .is_ok_and(|r| r.host_id == host_id)
}

#[cfg(test)]
mod pair_record_tests {
    use super::*;

    /// Review S3: a UDID with `/` or `..` would leave the cache folder.
    #[test]
    fn udids_that_could_leave_the_cache_are_refused() {
        assert!(valid_udid("00008030-001A2B3C4D5E6F70"));
        assert!(valid_udid("0123456789abcdef0123456789abcdef01234567"));
        let long = "x".repeat(65);
        for bad in ["../../x/aaaaaa", "abc", "a/b-c-d-e-f", "", long.as_str()] {
            assert!(!valid_udid(bad), "{bad}");
        }
    }

    #[test]
    fn only_a_missing_record_means_not_paired() {
        let missing = idevice::IdeviceError::UnexpectedResponse("missing PairRecordData".into());
        assert!(matches!(pair_record_error(missing), DeviceError::NotPaired));
        let hiccup = idevice::IdeviceError::Socket(std::io::Error::other("reset"));
        assert!(matches!(
            pair_record_error(hiccup),
            DeviceError::Disconnected(_)
        ));
    }
}
