#![forbid(unsafe_code)]

use super::client::{sanitize_error_message, NmrsClient};
use super::dns::{
    apply_mock_dns_update, ActiveVpnDnsInfo, DnsBackend, DnsOverview, ProfileDnsConfig, ProfileDnsSummary,
    ProfileDnsUpdate,
};
use super::ethernet::{
    apply_mock_ethernet_connect, apply_mock_ethernet_disconnect, EthernetBackend, EthernetDevice, EthernetDeviceState,
    EthernetProfileSummary,
};
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use thiserror::Error;

// ─────────────────────────────────────────────────────────────────────────────
// 1. Interface / Trait Contract
// ─────────────────────────────────────────────────────────────────────────────

/// Low-level driver interface for Wi-Fi hardware and NetworkManager interaction.
pub trait WifiBackend: Send + Sync {
    // ── Radio Power & Hardware State ──
    fn is_wifi_enabled(&self) -> Result<bool, BackendError>;
    fn set_wifi_enabled(&self, enabled: bool) -> Result<(), BackendError>;
    fn is_wifi_hardware_enabled(&self) -> Result<bool, BackendError>;

    // ── Scanning & Discovery ──
    fn scan_wifi(&self) -> Result<(), BackendError>;
    fn scan_wifi_and_wait(&self, timeout: Duration) -> Result<(), BackendError>;
    fn get_last_scan_time(&self) -> Result<i64, BackendError>;
    fn get_wifi_access_points(&self) -> Result<Vec<WifiAccessPoint>, BackendError>;

    // ── Connection Management ──
    fn connect_wifi(&self, ssid: &str, password: Option<&str>) -> Result<(), BackendError>;
    fn disconnect_wifi(&self) -> Result<(), BackendError>;
    fn forget_wifi(&self, ssid: &str) -> Result<(), BackendError>;

    // ── Saved Profiles ──
    fn get_saved_wifi_networks(&self) -> Result<Vec<SavedWifiNetwork>, BackendError>;
    fn update_saved_wifi_autoconnect(&self, uuid: &str, autoconnect: bool) -> Result<(), BackendError>;
    fn delete_saved_network(&self, uuid: &str) -> Result<(), BackendError>;

    /// Lists all saved NetworkManager profiles across every connection type.
    fn get_saved_profiles(&self) -> Result<Vec<SavedProfile>, BackendError> {
        Ok(self
            .get_saved_wifi_networks()?
            .into_iter()
            .map(SavedProfile::from_wifi)
            .collect())
    }

    /// Updates autoconnect on any saved profile by UUID.
    fn update_saved_profile_autoconnect(&self, uuid: &str, autoconnect: bool) -> Result<(), BackendError> {
        self.update_saved_wifi_autoconnect(uuid, autoconnect)
    }

    /// Updates autoconnect priority (`-999..=999`) on any saved profile by UUID.
    fn update_saved_profile_priority(&self, _uuid: &str, _priority: i32) -> Result<(), BackendError> {
        Err(BackendError::General(
            "Autoconnect priority update is not supported by this backend".to_string(),
        ))
    }

    /// Activates any saved profile by UUID.
    fn connect_saved_profile(&self, _uuid: &str) -> Result<(), BackendError> {
        Err(BackendError::General(
            "Activating saved profiles is not supported by this backend".to_string(),
        ))
    }

    /// Disconnects any active saved profile by UUID.
    fn disconnect_saved_profile(&self, _uuid: &str) -> Result<(), BackendError> {
        Err(BackendError::General(
            "Disconnecting saved profiles is not supported by this backend".to_string(),
        ))
    }

    /// Subscribes to coalesced NetworkManager event notifications if supported.
    fn subscribe_network_events(&self) -> Option<tokio::sync::mpsc::UnboundedReceiver<()>> {
        None
    }
}

/// Backward-compatibility alias for the Wi-Fi driver trait.
pub use WifiBackend as NetworkBackend;

// ─────────────────────────────────────────────────────────────────────────────
// 2. Types & Domain Models
// ─────────────────────────────────────────────────────────────────────────────

#[derive(Error, Debug, Clone, PartialEq, Eq)]
pub enum BackendError {
    #[error("Wireless radio is disabled by hardware switch (rfkill)")]
    HardwareDisabled,
    #[error("Operation timed out")]
    Timeout,
    #[error("D-Bus communication error: {0}")]
    DbusError(String),
    #[error("Operation failed: {0}")]
    General(String),
}

impl From<nmrs::ConnectionError> for BackendError {
    fn from(err: nmrs::ConnectionError) -> Self {
        to_backend_error(err)
    }
}

pub fn to_backend_error(err: nmrs::ConnectionError) -> BackendError {
    let msg = sanitize_error_message(&err.to_string());
    let lower = msg.to_lowercase();
    if lower.contains("timeout") {
        BackendError::Timeout
    } else if lower.contains("rfkill") || lower.contains("hardware") {
        BackendError::HardwareDisabled
    } else if lower.contains("dbus") || lower.contains("zbus") {
        BackendError::DbusError(msg)
    } else {
        BackendError::General(msg)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WifiBand {
    Band24Ghz,
    Band5Ghz,
    Band6Ghz,
    Unknown,
}

impl std::fmt::Display for WifiBand {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Band24Ghz => write!(f, "2.4 GHz"),
            Self::Band5Ghz => write!(f, "5 GHz"),
            Self::Band6Ghz => write!(f, "6 GHz"),
            Self::Unknown => write!(f, "Unknown Band"),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WifiSecurity {
    Open,
    Wep,
    WpaPsk,
    Wpa2Psk,
    Wpa3Sae,
    Enterprise,
}

impl std::fmt::Display for WifiSecurity {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Open => write!(f, "Open"),
            Self::Wep => write!(f, "WEP"),
            Self::WpaPsk => write!(f, "WPA"),
            Self::Wpa2Psk => write!(f, "WPA2"),
            Self::Wpa3Sae => write!(f, "WPA3-SAE"),
            Self::Enterprise => write!(f, "Enterprise"),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct WifiAccessPoint {
    pub ssid: String,
    pub is_hidden: bool,
    pub bssid: String,
    pub strength: u8,
    pub frequency: u32,
    pub channel: u32,
    pub band: WifiBand,
    pub security: WifiSecurity,
    pub max_bitrate_kbps: u32,
    pub is_active: bool,
    pub is_saved: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct SavedWifiNetwork {
    pub uuid: String,
    pub name: String,
    pub ssid: String,
    pub security: WifiSecurity,
    pub autoconnect: bool,
    pub autoconnect_priority: i32,
    pub last_connected_unix: Option<u64>,
}

/// Typed classification of any saved NetworkManager connection profile.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SavedConnectionKind {
    Wifi {
        ssid: String,
        security: WifiSecurity,
    },
    Ethernet {
        mac_address: Option<String>,
    },
    Vpn {
        service_type: String,
    },
    WireGuard {
        peer_count: usize,
        endpoint: Option<String>,
    },
    Bluetooth {
        bt_type: String,
    },
    Mobile {
        apn_or_number: Option<String>,
    },
    Other {
        raw_type: String,
    },
}

impl SavedConnectionKind {
    /// Human-readable short badge label for the connection type.
    pub fn label(&self) -> &str {
        match self {
            Self::Wifi { .. } => "Wi-Fi",
            Self::Ethernet { .. } => "Ethernet",
            Self::Vpn { .. } => "VPN",
            Self::WireGuard { .. } => "WireGuard",
            Self::Bluetooth { .. } => "Bluetooth",
            Self::Mobile { .. } => "Mobile",
            Self::Other { raw_type } => {
                if raw_type.trim().is_empty() {
                    "Other"
                } else {
                    raw_type.as_str()
                }
            }
        }
    }

    /// Standard Adwaita symbolic icon name representing this connection type.
    pub fn icon_name(&self) -> &'static str {
        match self {
            Self::Wifi { .. } => "network-wireless-symbolic",
            Self::Ethernet { .. } => "network-wired-symbolic",
            Self::Vpn { .. } | Self::WireGuard { .. } => "network-vpn-symbolic",
            Self::Bluetooth { .. } => "bluetooth-symbolic",
            Self::Mobile { .. } => "network-cellular-symbolic",
            Self::Other { .. } => "network-workgroup-symbolic",
        }
    }

    /// Deterministic ordering rank across connection types.
    pub fn sort_rank(&self) -> u8 {
        match self {
            Self::Wifi { .. } => 0,
            Self::Ethernet { .. } => 1,
            Self::Vpn { .. } => 2,
            Self::WireGuard { .. } => 3,
            Self::Bluetooth { .. } => 4,
            Self::Mobile { .. } => 5,
            Self::Other { .. } => 6,
        }
    }

    /// NetworkManager `connection.type` identifier for this kind.
    pub fn connection_type_str(&self) -> &str {
        match self {
            Self::Wifi { .. } => "802-11-wireless",
            Self::Ethernet { .. } => "802-3-ethernet",
            Self::Vpn { .. } => "vpn",
            Self::WireGuard { .. } => "wireguard",
            Self::Bluetooth { .. } => "bluetooth",
            Self::Mobile { .. } => "gsm",
            Self::Other { raw_type } => raw_type.as_str(),
        }
    }
}

/// Unified representation of any saved NetworkManager connection profile.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SavedProfile {
    pub uuid: String,
    pub name: String,
    pub kind: SavedConnectionKind,
    pub interface_name: Option<String>,
    pub autoconnect: bool,
    pub autoconnect_priority: i32,
    pub last_connected_unix: Option<u64>,
    pub is_active: bool,
    pub active_interface: Option<String>,
    pub ip4_address: Option<String>,
    pub ip6_address: Option<String>,
}

/// Returns `false` for internal kernel/system NetworkManager connection types (such as `loopback`)
/// that must never be surfaced, toggled, or deleted as user-manageable network profiles.
pub fn is_manageable_connection_type(connection_type: &str) -> bool {
    !connection_type.eq_ignore_ascii_case("loopback")
}

impl SavedProfile {
    /// Whether this saved profile represents a user-manageable network connection rather than an
    /// internal OS/kernel device such as loopback (`lo`).
    pub fn is_manageable(&self) -> bool {
        is_manageable_connection_type(self.kind.connection_type_str())
    }

    /// Converts a legacy [`SavedWifiNetwork`] into a unified [`SavedProfile`].
    pub fn from_wifi(net: SavedWifiNetwork) -> Self {
        Self {
            uuid: net.uuid,
            name: net.name,
            kind: SavedConnectionKind::Wifi {
                ssid: net.ssid,
                security: net.security,
            },
            interface_name: None,
            autoconnect: net.autoconnect,
            autoconnect_priority: net.autoconnect_priority,
            last_connected_unix: net.last_connected_unix,
            is_active: false,
            active_interface: None,
            ip4_address: None,
            ip6_address: None,
        }
    }

    /// Extracts [`SavedWifiNetwork`] if this profile is a Wi-Fi connection.
    pub fn as_saved_wifi(&self) -> Option<SavedWifiNetwork> {
        match &self.kind {
            SavedConnectionKind::Wifi { ssid, security } => Some(SavedWifiNetwork {
                uuid: self.uuid.clone(),
                name: self.name.clone(),
                ssid: ssid.clone(),
                security: *security,
                autoconnect: self.autoconnect,
                autoconnect_priority: self.autoconnect_priority,
                last_connected_unix: self.last_connected_unix,
            }),
            _ => None,
        }
    }
}

pub fn parse_ssid(ssid_bytes: &[u8]) -> (String, bool) {
    let trimmed = match ssid_bytes.iter().rposition(|&b| b != 0) {
        Some(pos) => &ssid_bytes[..=pos],
        None => &[],
    };

    if trimmed.is_empty() {
        return ("[Hidden Network]".to_string(), true);
    }

    let decoded = match std::str::from_utf8(trimmed) {
        Ok(s) => s.to_string(),
        Err(_) => String::from_utf8_lossy(trimmed).to_string(),
    };

    if decoded.trim().is_empty() {
        ("[Hidden Network]".to_string(), true)
    } else {
        (decoded, false)
    }
}

pub fn frequency_to_channel_and_band(freq: u32) -> (u32, WifiBand) {
    match freq {
        2412..=2472 => ((freq - 2407) / 5, WifiBand::Band24Ghz),
        2484 => (14, WifiBand::Band24Ghz),
        5180..=5825 => ((freq - 5000) / 5, WifiBand::Band5Ghz),
        5955..=7115 => ((freq - 5940) / 5, WifiBand::Band6Ghz),
        _ => (0, WifiBand::Unknown),
    }
}

pub fn parse_security(flags: u32, wpa_flags: u32, rsn_flags: u32) -> WifiSecurity {
    if rsn_flags & 0x00000400 != 0 {
        WifiSecurity::Wpa3Sae
    } else if (rsn_flags & 0x00000200 != 0) || (wpa_flags & 0x00000200 != 0) {
        WifiSecurity::Enterprise
    } else if rsn_flags & 0x00000100 != 0 {
        WifiSecurity::Wpa2Psk
    } else if wpa_flags & 0x00000100 != 0 {
        WifiSecurity::WpaPsk
    } else if flags & 0x00000001 != 0 {
        WifiSecurity::Wep
    } else {
        WifiSecurity::Open
    }
}

pub fn group_access_points(mut aps: Vec<WifiAccessPoint>) -> Vec<WifiAccessPoint> {
    aps.sort_by(|a, b| {
        b.is_active
            .cmp(&a.is_active)
            .then_with(|| b.strength.cmp(&a.strength))
            .then_with(|| b.is_saved.cmp(&a.is_saved))
            .then_with(|| a.ssid.cmp(&b.ssid))
    });

    let mut seen_ssids = HashSet::new();
    let mut grouped = Vec::new();

    for ap in aps {
        if ap.is_hidden || seen_ssids.insert(ap.ssid.clone()) {
            grouped.push(ap);
        }
    }

    grouped
}

fn map_security_features(sec: &nmrs::models::SecurityFeatures) -> WifiSecurity {
    if sec.sae {
        WifiSecurity::Wpa3Sae
    } else if sec.eap || sec.eap_suite_b_192 {
        WifiSecurity::Enterprise
    } else if sec.psk {
        WifiSecurity::Wpa2Psk
    } else if sec.wep40 || sec.wep104 {
        WifiSecurity::Wep
    } else {
        WifiSecurity::Open
    }
}

// ─────────────────────────────────────────────────────────────────────────────
// 3. Real NetworkManager Driver Implementation (nmrs + zbus)
// ─────────────────────────────────────────────────────────────────────────────

pub struct NmrsNetworkBackend {
    client: Arc<NmrsClient>,
}

impl NmrsNetworkBackend {
    pub fn new() -> Result<Self, BackendError> {
        let client = NmrsClient::new()?;
        Ok(Self { client })
    }

    pub fn with_client(client: Arc<NmrsClient>) -> Self {
        Self { client }
    }

    pub fn with_network_manager(nm: nmrs::NetworkManager, rt: Arc<tokio::runtime::Runtime>) -> Self {
        Self {
            client: NmrsClient::from_parts(nm, rt),
        }
    }

    pub fn client(&self) -> Arc<NmrsClient> {
        Arc::clone(&self.client)
    }

    pub fn nm(&self) -> &nmrs::NetworkManager {
        self.client.nm()
    }

    fn block_on<F: std::future::Future>(&self, future: F) -> F::Output {
        self.client.block_on(future)
    }

    async fn get_last_scan_time_internal(&self) -> Result<i64, BackendError> {
        let conn = self.nm().dbus_connection();
        let devices = self.nm().list_wifi_devices().await.map_err(to_backend_error)?;

        if devices.is_empty() {
            return Ok(-1);
        }

        let mut latest = -1i64;
        for dev in devices {
            if let Ok(proxy_builder) =
                zbus::fdo::PropertiesProxy::builder(conn).destination("org.freedesktop.NetworkManager")
            {
                if let Ok(proxy) = proxy_builder.path(dev.path) {
                    if let Ok(built) = proxy.build().await {
                        if let Ok(iface) =
                            zbus::names::InterfaceName::try_from("org.freedesktop.NetworkManager.Device.Wireless")
                        {
                            if let Ok(val) = built.get(iface, "LastScan").await {
                                if let Ok(ls) = i64::try_from(val) {
                                    if ls > latest {
                                        latest = ls;
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }

        if latest <= 0 {
            if let Ok(aps) = self.nm().list_access_points(None).await {
                for ap in aps {
                    if let Some(seen) = ap.last_seen_secs {
                        if seen > latest {
                            latest = seen;
                        }
                    }
                }
            }
        }

        Ok(latest)
    }

    fn patch_saved_connection(&self, uuid: &str, patch: nmrs::models::SettingsPatch) -> Result<(), BackendError> {
        self.block_on(async {
            self.nm()
                .update_saved_connection(uuid, patch)
                .await
                .map_err(to_backend_error)
        })
    }
}

fn map_nmrs_security(sec: Option<&nmrs::models::WifiSecuritySummary>) -> WifiSecurity {
    match sec {
        Some(s) => match s.key_mgmt {
            nmrs::models::WifiKeyMgmt::Sae => WifiSecurity::Wpa3Sae,
            nmrs::models::WifiKeyMgmt::WpaEap => WifiSecurity::Enterprise,
            nmrs::models::WifiKeyMgmt::WpaPsk => WifiSecurity::Wpa2Psk,
            nmrs::models::WifiKeyMgmt::Wep => WifiSecurity::Wep,
            _ => WifiSecurity::Open,
        },
        None => WifiSecurity::Open,
    }
}

fn active_conn_details(
    ac: Option<&&nmrs::models::ActiveConnection>,
) -> (bool, Option<String>, Option<String>, Option<String>) {
    let Some(ac) = ac else {
        return (false, None, None, None);
    };
    let (state, iface, ip4, ip6) = match ac {
        nmrs::models::ActiveConnection::Wired(c) => (
            c.state,
            c.interface.clone(),
            c.ip4_address.clone(),
            c.ip6_address.clone(),
        ),
        nmrs::models::ActiveConnection::Wifi(c) => (
            c.state,
            c.interface.clone(),
            c.ip4_address.clone(),
            c.ip6_address.clone(),
        ),
        nmrs::models::ActiveConnection::Vpn(c) => (
            c.state,
            c.interface.clone(),
            c.ip4_address.clone(),
            c.ip6_address.clone(),
        ),
        nmrs::models::ActiveConnection::Other(c) => (
            c.state,
            c.interface.clone(),
            c.ip4_address.clone(),
            c.ip6_address.clone(),
        ),
        _ => return (false, None, None, None),
    };
    let is_active = matches!(state, nmrs::models::ActiveConnectionState::Activated);
    (is_active, iface, ip4, ip6)
}

fn active_conn_uuid(ac: &nmrs::models::ActiveConnection) -> Option<&str> {
    match ac {
        nmrs::models::ActiveConnection::Wired(c) => Some(c.uuid.as_str()),
        nmrs::models::ActiveConnection::Wifi(c) => Some(c.uuid.as_str()),
        nmrs::models::ActiveConnection::Vpn(c) => Some(c.uuid.as_str()),
        nmrs::models::ActiveConnection::Other(c) => Some(c.uuid.as_str()),
        _ => None,
    }
}

fn saved_profile_from_nmrs(
    c: nmrs::models::SavedConnection,
    active_by_uuid: &HashMap<&str, &nmrs::models::ActiveConnection>,
) -> SavedProfile {
    let kind = match c.summary {
        nmrs::models::SettingsSummary::Wifi { ssid, security, .. } => SavedConnectionKind::Wifi {
            ssid,
            security: map_nmrs_security(security.as_ref()),
        },
        nmrs::models::SettingsSummary::Ethernet { mac_address, .. } => SavedConnectionKind::Ethernet { mac_address },
        nmrs::models::SettingsSummary::Vpn { service_type, .. } => SavedConnectionKind::Vpn { service_type },
        nmrs::models::SettingsSummary::WireGuard {
            peer_count,
            first_peer_endpoint,
            ..
        } => SavedConnectionKind::WireGuard {
            peer_count,
            endpoint: first_peer_endpoint,
        },
        nmrs::models::SettingsSummary::Bluetooth { bt_type, .. } => SavedConnectionKind::Bluetooth { bt_type },
        nmrs::models::SettingsSummary::Gsm { apn, .. } => SavedConnectionKind::Mobile { apn_or_number: apn },
        nmrs::models::SettingsSummary::Cdma { number, .. } => SavedConnectionKind::Mobile { apn_or_number: number },
        nmrs::models::SettingsSummary::Other { .. } | _ => SavedConnectionKind::Other {
            raw_type: c.connection_type,
        },
    };
    let (is_active, active_interface, ip4_address, ip6_address) =
        active_conn_details(active_by_uuid.get(c.uuid.as_str()));

    SavedProfile {
        uuid: c.uuid,
        name: c.id,
        kind,
        interface_name: c.interface_name,
        autoconnect: c.autoconnect,
        autoconnect_priority: c.autoconnect_priority,
        last_connected_unix: if c.timestamp_unix > 0 {
            Some(c.timestamp_unix)
        } else {
            None
        },
        is_active,
        active_interface,
        ip4_address,
        ip6_address,
    }
}

impl WifiBackend for NmrsNetworkBackend {
    fn is_wifi_enabled(&self) -> Result<bool, BackendError> {
        self.block_on(async {
            let state = self.nm().wifi_state().await.map_err(to_backend_error)?;
            Ok(state.enabled)
        })
    }

    fn set_wifi_enabled(&self, enabled: bool) -> Result<(), BackendError> {
        self.block_on(async {
            if enabled {
                let state = self.nm().wifi_state().await.map_err(to_backend_error)?;
                if !state.hardware_enabled {
                    return Err(BackendError::HardwareDisabled);
                }
            }
            self.nm().set_wireless_enabled(enabled).await.map_err(to_backend_error)
        })
    }

    fn is_wifi_hardware_enabled(&self) -> Result<bool, BackendError> {
        self.block_on(async {
            let state = self.nm().wifi_state().await.map_err(to_backend_error)?;
            Ok(state.hardware_enabled)
        })
    }

    fn scan_wifi(&self) -> Result<(), BackendError> {
        self.block_on(async { self.nm().scan_networks(None).await.map_err(to_backend_error) })
    }

    fn scan_wifi_and_wait(&self, timeout: Duration) -> Result<(), BackendError> {
        self.block_on(async {
            let initial_last_scan = self.get_last_scan_time_internal().await.unwrap_or(-1);
            self.nm().scan_networks(None).await.map_err(to_backend_error)?;

            let start = Instant::now();
            let poll_interval = Duration::from_millis(150);

            while start.elapsed() < timeout {
                tokio::time::sleep(poll_interval).await;
                if let Ok(current) = self.get_last_scan_time_internal().await {
                    if current > initial_last_scan {
                        return Ok(());
                    }
                }
            }

            Err(BackendError::Timeout)
        })
    }

    fn get_last_scan_time(&self) -> Result<i64, BackendError> {
        self.block_on(self.get_last_scan_time_internal())
    }

    fn get_wifi_access_points(&self) -> Result<Vec<WifiAccessPoint>, BackendError> {
        self.block_on(async {
            let saved_ssids: HashSet<String> = self
                .nm()
                .list_saved_connections()
                .await
                .map(|conns| {
                    conns
                        .into_iter()
                        .filter_map(|c| match c.summary {
                            nmrs::models::SettingsSummary::Wifi { ssid, .. } => Some(ssid),
                            _ => None,
                        })
                        .collect()
                })
                .unwrap_or_default();

            let raw_aps = self.nm().list_access_points(None).await.map_err(to_backend_error)?;

            let domain_aps: Vec<WifiAccessPoint> = raw_aps
                .into_iter()
                .map(|ap| {
                    let (parsed_ssid, is_hidden_parsed) = parse_ssid(&ap.ssid_bytes);
                    let (channel, band) = frequency_to_channel_and_band(ap.frequency_mhz);
                    let security = map_security_features(&ap.security);
                    let is_saved = saved_ssids.contains(&ap.ssid)
                        || (!parsed_ssid.is_empty() && saved_ssids.contains(&parsed_ssid));

                    WifiAccessPoint {
                        ssid: if parsed_ssid.is_empty() { ap.ssid } else { parsed_ssid },
                        is_hidden: is_hidden_parsed,
                        bssid: ap.bssid,
                        strength: ap.strength,
                        frequency: ap.frequency_mhz,
                        channel,
                        band,
                        security,
                        max_bitrate_kbps: ap.max_bitrate_kbps,
                        is_active: ap.is_active,
                        is_saved,
                    }
                })
                .collect();

            Ok(group_access_points(domain_aps))
        })
    }

    fn connect_wifi(&self, ssid: &str, password: Option<&str>) -> Result<(), BackendError> {
        self.block_on(async {
            let creds = match password {
                Some(pwd) if !pwd.is_empty() => nmrs::WifiSecurity::WpaPsk { psk: pwd.to_string() },
                _ => {
                    let is_open = self
                        .nm()
                        .list_networks(None)
                        .await
                        .map_err(to_backend_error)?
                        .iter()
                        .any(|network| network.ssid == ssid && !network.secured);
                    if is_open {
                        nmrs::WifiSecurity::Open
                    } else {
                        // Never downgrade a secured or unknown AP to Open; let nmrs activate a
                        // saved profile if one exists or return MissingPassword otherwise.
                        nmrs::WifiSecurity::WpaPsk { psk: String::new() }
                    }
                }
            };
            self.nm().connect(ssid, None, creds).await.map_err(to_backend_error)
        })
    }

    fn disconnect_wifi(&self) -> Result<(), BackendError> {
        self.block_on(async { self.nm().disconnect(None).await.map_err(to_backend_error) })
    }

    fn forget_wifi(&self, ssid: &str) -> Result<(), BackendError> {
        self.block_on(async { self.nm().forget(ssid).await.map_err(to_backend_error) })
    }

    fn get_saved_wifi_networks(&self) -> Result<Vec<SavedWifiNetwork>, BackendError> {
        self.block_on(async {
            let conns = self.nm().list_saved_connections().await.map_err(to_backend_error)?;
            let mut saved = Vec::new();
            for c in conns {
                if let nmrs::models::SettingsSummary::Wifi { ssid, security, .. } = c.summary {
                    saved.push(SavedWifiNetwork {
                        uuid: c.uuid,
                        name: c.id,
                        ssid,
                        security: map_nmrs_security(security.as_ref()),
                        autoconnect: c.autoconnect,
                        autoconnect_priority: c.autoconnect_priority,
                        last_connected_unix: if c.timestamp_unix > 0 {
                            Some(c.timestamp_unix)
                        } else {
                            None
                        },
                    });
                }
            }
            Ok(saved)
        })
    }

    fn get_saved_profiles(&self) -> Result<Vec<SavedProfile>, BackendError> {
        self.block_on(async {
            let conns = self.nm().list_saved_connections().await.map_err(to_backend_error)?;
            let active = self.nm().list_active_connections().await.unwrap_or_default();
            let active_by_uuid: HashMap<&str, &nmrs::models::ActiveConnection> = active
                .iter()
                .filter_map(|ac| active_conn_uuid(ac).map(|u| (u, ac)))
                .collect();
            Ok(conns
                .into_iter()
                .filter(|c| is_manageable_connection_type(&c.connection_type))
                .map(|c| saved_profile_from_nmrs(c, &active_by_uuid))
                .collect())
        })
    }

    fn update_saved_wifi_autoconnect(&self, uuid: &str, autoconnect: bool) -> Result<(), BackendError> {
        self.update_saved_profile_autoconnect(uuid, autoconnect)
    }

    fn update_saved_profile_autoconnect(&self, uuid: &str, autoconnect: bool) -> Result<(), BackendError> {
        let mut patch = nmrs::models::SettingsPatch::default();
        patch.autoconnect = Some(autoconnect);
        self.patch_saved_connection(uuid, patch)
    }

    fn update_saved_profile_priority(&self, uuid: &str, priority: i32) -> Result<(), BackendError> {
        let mut patch = nmrs::models::SettingsPatch::default();
        patch.autoconnect_priority = Some(priority);
        self.patch_saved_connection(uuid, patch)
    }

    fn connect_saved_profile(&self, uuid: &str) -> Result<(), BackendError> {
        self.block_on(async {
            self.nm()
                .connect_by_uuid(uuid, nmrs::models::ConnectByUuidConfig::default())
                .await
                .map_err(to_backend_error)
        })
    }

    fn disconnect_saved_profile(&self, uuid: &str) -> Result<(), BackendError> {
        self.block_on(async { self.nm().disconnect_by_uuid(uuid).await.map_err(to_backend_error) })
    }

    fn delete_saved_network(&self, uuid: &str) -> Result<(), BackendError> {
        self.block_on(async { self.nm().delete_saved_connection(uuid).await.map_err(to_backend_error) })
    }

    fn subscribe_network_events(&self) -> Option<tokio::sync::mpsc::UnboundedReceiver<()>> {
        Some(self.client.subscribe_network_events())
    }
}

// ─────────────────────────────────────────────────────────────────────────────
// 4. In-Memory Mock Driver Implementation (for testing)
// ─────────────────────────────────────────────────────────────────────────────

#[derive(Debug, Clone)]
pub struct MockNetworkBackend {
    wifi_enabled: Arc<AtomicBool>,
    wifi_hardware_enabled: Arc<AtomicBool>,
    access_points: Arc<Mutex<Vec<WifiAccessPoint>>>,
    scan_count: Arc<Mutex<usize>>,
    last_scan_time: Arc<Mutex<i64>>,
    simulated_scan_delay: Arc<Mutex<Duration>>,
    saved_profiles: Arc<Mutex<Vec<SavedProfile>>>,
    ethernet_devices: Arc<Mutex<Vec<EthernetDevice>>>,
    profile_dns: Arc<Mutex<Vec<ProfileDnsConfig>>>,
    active_vpn_dns: Arc<Mutex<Vec<ActiveVpnDnsInfo>>>,
}

impl Default for MockNetworkBackend {
    fn default() -> Self {
        Self::new()
    }
}

impl MockNetworkBackend {
    pub fn new() -> Self {
        let sample_aps = vec![
            WifiAccessPoint {
                ssid: "Example-WiFi-5G".to_string(),
                is_hidden: false,
                bssid: "02:00:00:00:01:01".to_string(),
                strength: 85,
                frequency: 5240,
                channel: 48,
                band: WifiBand::Band5Ghz,
                security: WifiSecurity::Wpa2Psk,
                max_bitrate_kbps: 1170000,
                is_active: true,
                is_saved: true,
            },
            WifiAccessPoint {
                ssid: "Home-WiFi-2.4G".to_string(),
                is_hidden: false,
                bssid: "02:00:00:00:01:02".to_string(),
                strength: 70,
                frequency: 2412,
                channel: 1,
                band: WifiBand::Band24Ghz,
                security: WifiSecurity::Wpa3Sae,
                max_bitrate_kbps: 300000,
                is_active: false,
                is_saved: true,
            },
            WifiAccessPoint {
                ssid: "[Hidden Network]".to_string(),
                is_hidden: true,
                bssid: "02:00:00:00:01:03".to_string(),
                strength: 55,
                frequency: 5745,
                channel: 149,
                band: WifiBand::Band5Ghz,
                security: WifiSecurity::Wpa2Psk,
                max_bitrate_kbps: 866700,
                is_active: false,
                is_saved: false,
            },
            WifiAccessPoint {
                ssid: "CoffeeShop-Open".to_string(),
                is_hidden: false,
                bssid: "02:00:00:00:01:04".to_string(),
                strength: 30,
                frequency: 2437,
                channel: 6,
                band: WifiBand::Band24Ghz,
                security: WifiSecurity::Open,
                max_bitrate_kbps: 54000,
                is_active: false,
                is_saved: false,
            },
        ];

        let sample_profiles = vec![
            SavedProfile {
                uuid: "mock-uuid-example-5g".to_string(),
                name: "Example-WiFi-5G".to_string(),
                kind: SavedConnectionKind::Wifi {
                    ssid: "Example-WiFi-5G".to_string(),
                    security: WifiSecurity::Wpa2Psk,
                },
                interface_name: None,
                autoconnect: true,
                autoconnect_priority: 0,
                last_connected_unix: Some(1_726_400_000),
                is_active: true,
                active_interface: Some("wlan0".to_string()),
                ip4_address: Some("192.0.2.42/24".to_string()),
                ip6_address: None,
            },
            SavedProfile {
                uuid: "mock-uuid-home-24g".to_string(),
                name: "Home-WiFi-2.4G".to_string(),
                kind: SavedConnectionKind::Wifi {
                    ssid: "Home-WiFi-2.4G".to_string(),
                    security: WifiSecurity::Wpa3Sae,
                },
                interface_name: None,
                autoconnect: false,
                autoconnect_priority: 0,
                last_connected_unix: Some(1_726_300_000),
                is_active: false,
                active_interface: None,
                ip4_address: None,
                ip6_address: None,
            },
            SavedProfile {
                uuid: "mock-uuid-office".to_string(),
                name: "Office-Corporate".to_string(),
                kind: SavedConnectionKind::Wifi {
                    ssid: "Office-Corporate".to_string(),
                    security: WifiSecurity::Enterprise,
                },
                interface_name: None,
                autoconnect: true,
                autoconnect_priority: 10,
                last_connected_unix: Some(1_726_000_000),
                is_active: false,
                active_interface: None,
                ip4_address: None,
                ip6_address: None,
            },
            SavedProfile {
                uuid: "mock-uuid-wired-1".to_string(),
                name: "Wired connection 1".to_string(),
                kind: SavedConnectionKind::Ethernet {
                    mac_address: Some("02:00:00:00:02:01".to_string()),
                },
                interface_name: Some("eth0".to_string()),
                autoconnect: true,
                autoconnect_priority: 0,
                last_connected_unix: Some(1_726_410_000),
                is_active: true,
                active_interface: Some("eth0".to_string()),
                ip4_address: Some("192.0.2.15/24".to_string()),
                ip6_address: Some("2001:db8::15/64".to_string()),
            },
            SavedProfile {
                uuid: "mock-uuid-vpn-work".to_string(),
                name: "Work VPN".to_string(),
                kind: SavedConnectionKind::Vpn {
                    service_type: "org.freedesktop.NetworkManager.openvpn".to_string(),
                },
                interface_name: None,
                autoconnect: false,
                autoconnect_priority: 0,
                last_connected_unix: Some(1_726_100_000),
                is_active: false,
                active_interface: None,
                ip4_address: None,
                ip6_address: None,
            },
            SavedProfile {
                uuid: "mock-uuid-wg-home".to_string(),
                name: "Home WireGuard".to_string(),
                kind: SavedConnectionKind::WireGuard {
                    peer_count: 1,
                    endpoint: Some("vpn.example.test:51820".to_string()),
                },
                interface_name: Some("wg0".to_string()),
                autoconnect: false,
                autoconnect_priority: 0,
                last_connected_unix: Some(1_726_050_000),
                is_active: false,
                active_interface: None,
                ip4_address: None,
                ip6_address: None,
            },
        ];

        let sample_ethernet = vec![
            EthernetDevice {
                interface: "eth0".to_string(),
                hw_address: "02:00:00:00:02:01".to_string(),
                permanent_hw_address: Some("02:00:00:00:02:00".to_string()),
                speed_mbps: Some(1000),
                active_connection_id: Some("Wired connection 1".to_string()),
                active_connection_uuid: Some("mock-uuid-wired-1".to_string()),
                state: EthernetDeviceState::Connected,
                ip4_address: Some("192.0.2.15/24".to_string()),
                ip6_address: Some("2001:db8::15/64".to_string()),
                saved_profiles: vec![EthernetProfileSummary {
                    uuid: "mock-uuid-wired-1".to_string(),
                    name: "Wired connection 1".to_string(),
                    interface_name: Some("eth0".to_string()),
                    autoconnect: true,
                }],
            },
            EthernetDevice {
                interface: "eth1".to_string(),
                hw_address: "02:00:00:00:02:02".to_string(),
                permanent_hw_address: None,
                speed_mbps: Some(0),
                active_connection_id: None,
                active_connection_uuid: None,
                state: EthernetDeviceState::CableUnplugged,
                ip4_address: None,
                ip6_address: None,
                saved_profiles: Vec::new(),
            },
        ];

        let sample_dns = vec![
            ProfileDnsConfig::new_empty("mock-uuid-example-5g", "Example-WiFi-5G", "802-11-wireless", true),
            ProfileDnsConfig::new_empty("mock-uuid-home-24g", "Home-WiFi-2.4G", "802-11-wireless", false),
            ProfileDnsConfig::new_empty("mock-uuid-office", "Office-Corporate", "802-11-wireless", false),
            ProfileDnsConfig::new_empty("mock-uuid-wired-1", "Wired connection 1", "802-3-ethernet", true),
            ProfileDnsConfig::new_empty("mock-uuid-vpn-work", "Work VPN", "vpn", false),
            ProfileDnsConfig::new_empty("mock-uuid-wg-home", "Home WireGuard", "wireguard", false),
        ];

        Self {
            wifi_enabled: Arc::new(AtomicBool::new(true)),
            wifi_hardware_enabled: Arc::new(AtomicBool::new(true)),
            access_points: Arc::new(Mutex::new(sample_aps)),
            scan_count: Arc::new(Mutex::new(0)),
            last_scan_time: Arc::new(Mutex::new(1000)),
            simulated_scan_delay: Arc::new(Mutex::new(Duration::from_millis(50))),
            saved_profiles: Arc::new(Mutex::new(sample_profiles)),
            ethernet_devices: Arc::new(Mutex::new(sample_ethernet)),
            profile_dns: Arc::new(Mutex::new(sample_dns)),
            active_vpn_dns: Arc::new(Mutex::new(Vec::new())),
        }
    }

    pub fn set_ethernet_devices(&self, devices: Vec<EthernetDevice>) {
        {
            let mut profiles = crate::lock_mutex(&self.saved_profiles);
            let mut dns = crate::lock_mutex(&self.profile_dns);
            profiles.retain(|p| !matches!(p.kind, SavedConnectionKind::Ethernet { .. }));
            dns.retain(|d| d.connection_type != "802-3-ethernet");

            for dev in &devices {
                for ep in &dev.saved_profiles {
                    let is_active = dev.state == EthernetDeviceState::Connected
                        && dev.active_connection_uuid.as_deref() == Some(&ep.uuid);
                    profiles.push(SavedProfile {
                        uuid: ep.uuid.clone(),
                        name: ep.name.clone(),
                        kind: SavedConnectionKind::Ethernet {
                            mac_address: Some(dev.hw_address.clone()),
                        },
                        interface_name: ep.interface_name.clone(),
                        autoconnect: ep.autoconnect,
                        autoconnect_priority: 0,
                        last_connected_unix: None,
                        is_active,
                        active_interface: if is_active { Some(dev.interface.clone()) } else { None },
                        ip4_address: if is_active { dev.ip4_address.clone() } else { None },
                        ip6_address: if is_active { dev.ip6_address.clone() } else { None },
                    });
                    dns.push(ProfileDnsConfig::new_empty(
                        &ep.uuid,
                        &ep.name,
                        "802-3-ethernet",
                        is_active,
                    ));
                }
            }
        }
        *crate::lock_mutex(&self.ethernet_devices) = devices;
    }

    pub fn set_extra_saved_profiles(&self, extras: Vec<SavedProfile>) {
        let mut profiles = crate::lock_mutex(&self.saved_profiles);
        let mut dns = crate::lock_mutex(&self.profile_dns);
        for extra in extras {
            if let Some(existing_dns) = dns.iter_mut().find(|d| d.uuid == extra.uuid) {
                existing_dns.profile_name.clone_from(&extra.name);
                existing_dns.is_active = extra.is_active;
            } else {
                dns.push(ProfileDnsConfig::new_empty(
                    &extra.uuid,
                    &extra.name,
                    extra.kind.connection_type_str(),
                    extra.is_active,
                ));
            }
            if let Some(existing) = profiles.iter_mut().find(|p| p.uuid == extra.uuid) {
                *existing = extra;
            } else {
                profiles.push(extra);
            }
        }
    }

    pub fn set_active_vpn_dns(&self, vpn_dns: Vec<ActiveVpnDnsInfo>) {
        *crate::lock_mutex(&self.active_vpn_dns) = vpn_dns;
    }

    pub fn set_hardware_switch(&self, enabled: bool) {
        self.wifi_hardware_enabled.store(enabled, Ordering::SeqCst);
    }

    pub fn set_simulated_scan_delay(&self, delay: Duration) {
        *crate::lock_mutex(&self.simulated_scan_delay) = delay;
    }

    pub fn get_scan_count(&self) -> usize {
        *crate::lock_mutex(&self.scan_count)
    }

    fn sync_dns_active_by_uuid(&self, uuid: &str, is_active: bool) {
        let mut dns = crate::lock_mutex(&self.profile_dns);
        if let Some(entry) = dns.iter_mut().find(|d| d.uuid == uuid) {
            entry.is_active = is_active;
        }
    }

    fn sync_wifi_state_after_connect_or_disconnect(&self, active_ssid: Option<&str>) {
        let mut wifi_uuids_and_active = Vec::new();
        {
            let mut profiles = crate::lock_mutex(&self.saved_profiles);
            for p in profiles.iter_mut() {
                if let SavedConnectionKind::Wifi { ref ssid, .. } = p.kind {
                    let now_active = active_ssid.is_some_and(|s| s == ssid);
                    p.is_active = now_active;
                    p.active_interface = if now_active { Some("wlan0".to_string()) } else { None };
                    p.ip4_address = if now_active {
                        Some("192.0.2.42/24".to_string())
                    } else {
                        None
                    };
                    wifi_uuids_and_active.push((p.uuid.clone(), now_active));
                }
            }
            if let Some(ssid) = active_ssid {
                if !wifi_uuids_and_active.iter().any(|(_, is_act)| *is_act) {
                    let aps = crate::lock_mutex(&self.access_points);
                    let sec = aps
                        .iter()
                        .find(|a| a.ssid == ssid)
                        .map(|a| a.security)
                        .unwrap_or(WifiSecurity::Open);
                    let slug: String = ssid
                        .chars()
                        .map(|c| {
                            if c.is_ascii_alphanumeric() {
                                c.to_ascii_lowercase()
                            } else {
                                '-'
                            }
                        })
                        .collect();
                    let uuid = format!("mock-uuid-{slug}");
                    profiles.push(SavedProfile {
                        uuid: uuid.clone(),
                        name: ssid.to_string(),
                        kind: SavedConnectionKind::Wifi {
                            ssid: ssid.to_string(),
                            security: sec,
                        },
                        interface_name: None,
                        autoconnect: true,
                        autoconnect_priority: 0,
                        last_connected_unix: Some(1_726_500_000),
                        is_active: true,
                        active_interface: Some("wlan0".to_string()),
                        ip4_address: Some("192.0.2.42/24".to_string()),
                        ip6_address: None,
                    });
                    drop(profiles);
                    let mut dns = crate::lock_mutex(&self.profile_dns);
                    dns.push(ProfileDnsConfig::new_empty(&uuid, ssid, "802-11-wireless", true));
                }
            }
        }

        let mut dns = crate::lock_mutex(&self.profile_dns);
        for (uuid, active) in wifi_uuids_and_active {
            if let Some(entry) = dns.iter_mut().find(|d| d.uuid == uuid) {
                entry.is_active = active;
            }
        }
    }

    fn sync_ethernet_dns_and_saved(&self) {
        let devices = crate::lock_mutex(&self.ethernet_devices).clone();
        let mut profiles = crate::lock_mutex(&self.saved_profiles);
        let mut dns = crate::lock_mutex(&self.profile_dns);
        for dev in &devices {
            for ep in &dev.saved_profiles {
                let is_active = dev.state == EthernetDeviceState::Connected
                    && dev.active_connection_uuid.as_deref() == Some(&ep.uuid);
                if let Some(p) = profiles.iter_mut().find(|p| p.uuid == ep.uuid) {
                    p.is_active = is_active;
                    p.active_interface = if is_active { Some(dev.interface.clone()) } else { None };
                    p.ip4_address = if is_active { dev.ip4_address.clone() } else { None };
                    p.ip6_address = if is_active { dev.ip6_address.clone() } else { None };
                    p.autoconnect = ep.autoconnect;
                }
                if let Some(d) = dns.iter_mut().find(|d| d.uuid == ep.uuid) {
                    d.is_active = is_active;
                }
            }
        }
    }

    fn remove_profile_ssot(&self, uuid: &str) -> Result<(), BackendError> {
        let removed = {
            let mut profiles = crate::lock_mutex(&self.saved_profiles);
            let Some(pos) = profiles.iter().position(|p| p.uuid == uuid) else {
                return Err(BackendError::General(format!(
                    "Saved network with UUID '{uuid}' not found"
                )));
            };
            profiles.remove(pos)
        };

        {
            let mut dns = crate::lock_mutex(&self.profile_dns);
            dns.retain(|d| d.uuid != removed.uuid);
        }

        match removed.kind {
            SavedConnectionKind::Wifi { ssid, .. } => {
                let still_has_ssid = crate::lock_mutex(&self.saved_profiles)
                    .iter()
                    .any(|p| matches!(&p.kind, SavedConnectionKind::Wifi { ssid: s, .. } if *s == ssid));
                if !still_has_ssid {
                    let mut aps = crate::lock_mutex(&self.access_points);
                    for ap in aps.iter_mut() {
                        if ap.ssid == ssid {
                            ap.is_saved = false;
                            ap.is_active = false;
                        }
                    }
                }
            }
            SavedConnectionKind::Ethernet { .. } => {
                let mut devices = crate::lock_mutex(&self.ethernet_devices);
                if devices
                    .iter()
                    .any(|d| d.active_connection_uuid.as_deref() == Some(&removed.uuid))
                {
                    let _ = apply_mock_ethernet_disconnect(&mut devices, &removed.uuid);
                }
                for dev in devices.iter_mut() {
                    dev.saved_profiles.retain(|p| p.uuid != removed.uuid);
                }
            }
            SavedConnectionKind::Vpn { .. } | SavedConnectionKind::WireGuard { .. } => {
                let mut vpn_dns = crate::lock_mutex(&self.active_vpn_dns);
                vpn_dns.retain(|v| v.name != removed.name);
            }
            _ => {}
        }

        Ok(())
    }
}

impl WifiBackend for MockNetworkBackend {
    fn is_wifi_enabled(&self) -> Result<bool, BackendError> {
        Ok(self.wifi_enabled.load(Ordering::SeqCst))
    }

    fn set_wifi_enabled(&self, enabled: bool) -> Result<(), BackendError> {
        if enabled && !self.is_wifi_hardware_enabled()? {
            return Err(BackendError::HardwareDisabled);
        }
        self.wifi_enabled.store(enabled, Ordering::SeqCst);
        Ok(())
    }

    fn is_wifi_hardware_enabled(&self) -> Result<bool, BackendError> {
        Ok(self.wifi_hardware_enabled.load(Ordering::SeqCst))
    }

    fn scan_wifi(&self) -> Result<(), BackendError> {
        if !self.is_wifi_enabled()? {
            return Err(BackendError::General("Wi-Fi is disabled".to_string()));
        }
        let delay = *crate::lock_mutex(&self.simulated_scan_delay);
        if delay > Duration::ZERO {
            std::thread::sleep(delay);
        }
        *crate::lock_mutex(&self.scan_count) += 1;
        *crate::lock_mutex(&self.last_scan_time) += 500;
        Ok(())
    }

    fn scan_wifi_and_wait(&self, timeout: Duration) -> Result<(), BackendError> {
        let delay = *crate::lock_mutex(&self.simulated_scan_delay);
        if delay > timeout {
            return Err(BackendError::Timeout);
        }
        self.scan_wifi()
    }

    fn get_last_scan_time(&self) -> Result<i64, BackendError> {
        Ok(*crate::lock_mutex(&self.last_scan_time))
    }

    fn get_wifi_access_points(&self) -> Result<Vec<WifiAccessPoint>, BackendError> {
        if !self.is_wifi_enabled()? {
            return Ok(Vec::new());
        }
        Ok(crate::lock_mutex(&self.access_points).clone())
    }

    fn connect_wifi(&self, ssid: &str, password: Option<&str>) -> Result<(), BackendError> {
        if !self.is_wifi_enabled()? {
            return Err(BackendError::General("Wi-Fi is disabled".to_string()));
        }

        {
            let mut aps = crate::lock_mutex(&self.access_points);
            let Some(target) = aps.iter().find(|ap| ap.ssid == ssid) else {
                return Err(BackendError::General(format!("Network '{ssid}' not found")));
            };

            let needs_password = target.security != WifiSecurity::Open && !target.is_saved;
            let has_password = password.is_some_and(|pwd| !pwd.is_empty());
            if needs_password && !has_password {
                return Err(BackendError::General(format!(
                    "Password required for secured network '{ssid}'"
                )));
            }

            for ap in aps.iter_mut() {
                if ap.ssid == ssid {
                    ap.is_active = true;
                    ap.is_saved = true;
                } else {
                    ap.is_active = false;
                }
            }
        }

        self.sync_wifi_state_after_connect_or_disconnect(Some(ssid));
        Ok(())
    }

    fn disconnect_wifi(&self) -> Result<(), BackendError> {
        if !self.is_wifi_enabled()? {
            return Err(BackendError::General("Wi-Fi is disabled".to_string()));
        }

        {
            let mut aps = crate::lock_mutex(&self.access_points);
            let was_connected = aps.iter().any(|ap| ap.is_active);
            if !was_connected {
                return Err(BackendError::General("Not connected to any network".to_string()));
            }

            for ap in aps.iter_mut() {
                ap.is_active = false;
            }
        }

        self.sync_wifi_state_after_connect_or_disconnect(None);
        Ok(())
    }

    fn forget_wifi(&self, ssid: &str) -> Result<(), BackendError> {
        let mut found = false;
        {
            let mut aps = crate::lock_mutex(&self.access_points);
            for ap in aps.iter_mut() {
                if ap.ssid == ssid {
                    ap.is_saved = false;
                    ap.is_active = false;
                    found = true;
                }
            }
        }

        let matching_uuids: Vec<String> = crate::lock_mutex(&self.saved_profiles)
            .iter()
            .filter_map(|p| match &p.kind {
                SavedConnectionKind::Wifi { ssid: s, .. } if *s == ssid => Some(p.uuid.clone()),
                _ => None,
            })
            .collect();

        for uuid in &matching_uuids {
            let _ = self.remove_profile_ssot(uuid);
            found = true;
        }

        if found {
            Ok(())
        } else {
            Err(BackendError::General(format!("Network '{ssid}' not found")))
        }
    }

    fn get_saved_wifi_networks(&self) -> Result<Vec<SavedWifiNetwork>, BackendError> {
        Ok(crate::lock_mutex(&self.saved_profiles)
            .iter()
            .filter_map(SavedProfile::as_saved_wifi)
            .collect())
    }

    fn get_saved_profiles(&self) -> Result<Vec<SavedProfile>, BackendError> {
        let aps = crate::lock_mutex(&self.access_points).clone();
        let devices = crate::lock_mutex(&self.ethernet_devices).clone();
        let profiles = crate::lock_mutex(&self.saved_profiles).clone();

        let enriched = profiles
            .into_iter()
            .filter(SavedProfile::is_manageable)
            .map(|mut p| {
                match &p.kind {
                    SavedConnectionKind::Wifi { ssid, .. } => {
                        let active = aps.iter().any(|ap| ap.ssid == *ssid && ap.is_active);
                        p.is_active = active;
                        p.active_interface = if active { Some("wlan0".to_string()) } else { None };
                        p.ip4_address = if active {
                            Some("192.0.2.42/24".to_string())
                        } else {
                            None
                        };
                    }
                    SavedConnectionKind::Ethernet { .. } => {
                        if let Some(dev) = devices.iter().find(|d| {
                            d.state == EthernetDeviceState::Connected
                                && d.active_connection_uuid.as_deref() == Some(&p.uuid)
                        }) {
                            p.is_active = true;
                            p.active_interface = Some(dev.interface.clone());
                            p.ip4_address.clone_from(&dev.ip4_address);
                            p.ip6_address.clone_from(&dev.ip6_address);
                        } else {
                            p.is_active = false;
                            p.active_interface = None;
                            p.ip4_address = None;
                            p.ip6_address = None;
                        }
                    }
                    _ => {}
                }
                p
            })
            .collect();

        Ok(enriched)
    }

    fn update_saved_wifi_autoconnect(&self, uuid: &str, autoconnect: bool) -> Result<(), BackendError> {
        self.update_saved_profile_autoconnect(uuid, autoconnect)
    }

    fn update_saved_profile_autoconnect(&self, uuid: &str, autoconnect: bool) -> Result<(), BackendError> {
        {
            let mut profiles = crate::lock_mutex(&self.saved_profiles);
            let Some(profile) = profiles.iter_mut().find(|p| p.uuid == uuid) else {
                return Err(BackendError::General(format!(
                    "Saved network with UUID '{uuid}' not found"
                )));
            };
            profile.autoconnect = autoconnect;
        }
        let mut devices = crate::lock_mutex(&self.ethernet_devices);
        for dev in devices.iter_mut() {
            for ep in &mut dev.saved_profiles {
                if ep.uuid == uuid {
                    ep.autoconnect = autoconnect;
                }
            }
        }
        Ok(())
    }

    fn update_saved_profile_priority(&self, uuid: &str, priority: i32) -> Result<(), BackendError> {
        let mut profiles = crate::lock_mutex(&self.saved_profiles);
        let Some(profile) = profiles.iter_mut().find(|p| p.uuid == uuid) else {
            return Err(BackendError::General(format!(
                "Saved network with UUID '{uuid}' not found"
            )));
        };
        profile.autoconnect_priority = priority;
        Ok(())
    }

    fn connect_saved_profile(&self, uuid: &str) -> Result<(), BackendError> {
        let target = crate::lock_mutex(&self.saved_profiles)
            .iter()
            .find(|p| p.uuid == uuid)
            .cloned()
            .ok_or_else(|| BackendError::General(format!("Saved network with UUID '{uuid}' not found")))?;

        match &target.kind {
            SavedConnectionKind::Wifi { ssid, .. } => self.connect_wifi(ssid, None),
            SavedConnectionKind::Ethernet { .. } => {
                let target_iface = {
                    let devices = crate::lock_mutex(&self.ethernet_devices);
                    devices
                        .iter()
                        .find(|d| d.saved_profiles.iter().any(|p| p.uuid == uuid))
                        .or_else(|| {
                            target
                                .interface_name
                                .as_deref()
                                .and_then(|name| devices.iter().find(|d| d.interface == name))
                        })
                        .or_else(|| devices.first())
                        .map(|d| d.interface.clone())
                        .ok_or_else(|| BackendError::General("No Ethernet interface available".to_string()))?
                };
                self.connect_ethernet(&target_iface, Some(uuid))
            }
            SavedConnectionKind::Vpn { .. } | SavedConnectionKind::WireGuard { .. } => {
                let is_wg = matches!(target.kind, SavedConnectionKind::WireGuard { .. });
                let iface = if is_wg { "wg0" } else { "tun0" };
                {
                    let mut profiles = crate::lock_mutex(&self.saved_profiles);
                    if let Some(p) = profiles.iter_mut().find(|p| p.uuid == uuid) {
                        p.is_active = true;
                        p.active_interface = Some(iface.to_string());
                        p.ip4_address = Some("10.8.0.2/24".to_string());
                    }
                }
                self.sync_dns_active_by_uuid(uuid, true);
                let mut vpn_dns = crate::lock_mutex(&self.active_vpn_dns);
                if !vpn_dns.iter().any(|v| v.name == target.name) {
                    vpn_dns.push(ActiveVpnDnsInfo {
                        name: target.name,
                        interface: Some(iface.to_string()),
                        dns_servers: vec!["10.8.0.1".to_string()],
                    });
                }
                Ok(())
            }
            _ => {
                let mut profiles = crate::lock_mutex(&self.saved_profiles);
                if let Some(p) = profiles.iter_mut().find(|p| p.uuid == uuid) {
                    p.is_active = true;
                }
                drop(profiles);
                self.sync_dns_active_by_uuid(uuid, true);
                Ok(())
            }
        }
    }

    fn disconnect_saved_profile(&self, uuid: &str) -> Result<(), BackendError> {
        let target = crate::lock_mutex(&self.saved_profiles)
            .iter()
            .find(|p| p.uuid == uuid)
            .cloned()
            .ok_or_else(|| BackendError::General(format!("Saved network with UUID '{uuid}' not found")))?;

        match &target.kind {
            SavedConnectionKind::Wifi { ssid, .. } => {
                let is_this_active = crate::lock_mutex(&self.access_points)
                    .iter()
                    .any(|ap| ap.ssid == *ssid && ap.is_active);
                if !is_this_active {
                    return Err(BackendError::General(format!("Profile '{uuid}' is not active")));
                }
                self.disconnect_wifi()
            }
            SavedConnectionKind::Ethernet { .. } => self.disconnect_ethernet(uuid),
            SavedConnectionKind::Vpn { .. } | SavedConnectionKind::WireGuard { .. } => {
                let mut profiles = crate::lock_mutex(&self.saved_profiles);
                let Some(p) = profiles.iter_mut().find(|p| p.uuid == uuid) else {
                    return Err(BackendError::General(format!(
                        "Saved network with UUID '{uuid}' not found"
                    )));
                };
                if !p.is_active {
                    return Err(BackendError::General(format!("Profile '{uuid}' is not active")));
                }
                p.is_active = false;
                p.active_interface = None;
                p.ip4_address = None;
                p.ip6_address = None;
                drop(profiles);
                self.sync_dns_active_by_uuid(uuid, false);
                crate::lock_mutex(&self.active_vpn_dns).retain(|v| v.name != target.name);
                Ok(())
            }
            _ => {
                let mut profiles = crate::lock_mutex(&self.saved_profiles);
                let Some(p) = profiles.iter_mut().find(|p| p.uuid == uuid) else {
                    return Err(BackendError::General(format!(
                        "Saved network with UUID '{uuid}' not found"
                    )));
                };
                if !p.is_active {
                    return Err(BackendError::General(format!("Profile '{uuid}' is not active")));
                }
                p.is_active = false;
                p.active_interface = None;
                p.ip4_address = None;
                p.ip6_address = None;
                drop(profiles);
                self.sync_dns_active_by_uuid(uuid, false);
                Ok(())
            }
        }
    }

    fn delete_saved_network(&self, uuid: &str) -> Result<(), BackendError> {
        self.remove_profile_ssot(uuid)
    }
}

impl EthernetBackend for MockNetworkBackend {
    fn list_ethernet_devices(&self) -> Result<Vec<EthernetDevice>, BackendError> {
        Ok(crate::lock_mutex(&self.ethernet_devices).clone())
    }

    fn connect_ethernet(&self, interface: &str, profile_uuid: Option<&str>) -> Result<(), BackendError> {
        {
            let mut devices = crate::lock_mutex(&self.ethernet_devices);
            apply_mock_ethernet_connect(&mut devices, interface, profile_uuid)?;
        }
        self.sync_ethernet_dns_and_saved();
        Ok(())
    }

    fn disconnect_ethernet(&self, connection_uuid: &str) -> Result<(), BackendError> {
        {
            let mut devices = crate::lock_mutex(&self.ethernet_devices);
            apply_mock_ethernet_disconnect(&mut devices, connection_uuid)?;
        }
        self.sync_ethernet_dns_and_saved();
        Ok(())
    }
}

impl DnsBackend for MockNetworkBackend {
    fn get_dns_overview(&self, selected_uuid: Option<&str>) -> Result<DnsOverview, BackendError> {
        let profiles_guard = crate::lock_mutex(&self.profile_dns);
        let summaries: Vec<ProfileDnsSummary> = profiles_guard
            .iter()
            .map(|p| ProfileDnsSummary {
                uuid: p.uuid.clone(),
                name: p.profile_name.clone(),
                connection_type: p.connection_type.clone(),
                is_active: p.is_active,
            })
            .collect();

        let selected = selected_uuid
            .and_then(|u| profiles_guard.iter().find(|p| p.uuid == u))
            .or_else(|| profiles_guard.first())
            .cloned();
        let active_vpn_dns = crate::lock_mutex(&self.active_vpn_dns).clone();

        Ok(DnsOverview {
            system_dns_inspection_supported: false,
            active_vpn_dns,
            profiles: summaries,
            selected_profile: selected,
        })
    }

    fn update_profile_dns(&self, uuid: &str, update: &ProfileDnsUpdate) -> Result<(), BackendError> {
        let mut profiles = crate::lock_mutex(&self.profile_dns);
        apply_mock_dns_update(&mut profiles, uuid, update)
    }
}
