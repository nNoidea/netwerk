#![forbid(unsafe_code)]

use super::client::NmrsClient;
use super::wifi::{to_backend_error, BackendError};
use nmrs::models::{ActiveConnection, SettingsPatch, SettingsSummary};
use nmrs::ConnectByUuidConfig;
use std::collections::HashMap;
use std::fmt;
use std::net::{Ipv4Addr, Ipv6Addr};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use zvariant::{OwnedValue, Str, Value};

// ─────────────────────────────────────────────────────────────────────────────
// 1. Interface / Trait Contract
// ─────────────────────────────────────────────────────────────────────────────

/// Driver interface for active VPN DNS readout and per-connection profile DNS configuration.
pub trait DnsBackend: Send + Sync {
    /// Retrieve DNS overview (honest capability flags, active VPN DNS, and per-profile settings).
    fn get_dns_overview(&self, selected_uuid: Option<&str>) -> Result<DnsOverview, BackendError>;

    /// Update per-connection DNS settings for a saved NetworkManager profile by UUID.
    fn update_profile_dns(&self, uuid: &str, update: &ProfileDnsUpdate) -> Result<(), BackendError>;
}

// ─────────────────────────────────────────────────────────────────────────────
// 2. Types & Domain Models
// ─────────────────────────────────────────────────────────────────────────────

/// NetworkManager `connection.dns-over-tls` per-connection setting (`-1`, `0`, `1`, `2`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum DnsOverTlsMode {
    #[default]
    Default,
    Off,
    Opportunistic,
    Strict,
}

impl DnsOverTlsMode {
    pub fn from_nm_i32(value: i32) -> Self {
        match value {
            0 => Self::Off,
            1 => Self::Opportunistic,
            2 => Self::Strict,
            _ => Self::Default,
        }
    }

    pub fn to_nm_i32(self) -> i32 {
        match self {
            Self::Default => -1,
            Self::Off => 0,
            Self::Opportunistic => 1,
            Self::Strict => 2,
        }
    }
}

impl fmt::Display for DnsOverTlsMode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Default => write!(f, "System Default"),
            Self::Off => write!(f, "Disabled"),
            Self::Opportunistic => write!(f, "Opportunistic"),
            Self::Strict => write!(f, "Strict (Required)"),
        }
    }
}

/// Curated DNS resolver presets for quick per-profile configuration.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DnsPreset {
    Automatic,
    Cloudflare,
    Quad9,
    Google,
}

impl DnsPreset {
    pub fn all() -> [Self; 4] {
        [Self::Automatic, Self::Cloudflare, Self::Quad9, Self::Google]
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Automatic => "Automatic (DHCP)",
            Self::Cloudflare => "Cloudflare (1.1.1.1)",
            Self::Quad9 => "Quad9 (9.9.9.9)",
            Self::Google => "Google (8.8.8.8)",
        }
    }

    pub fn ipv4_servers(self) -> &'static [&'static str] {
        match self {
            Self::Automatic => &[],
            Self::Cloudflare => &["1.1.1.1", "1.0.0.1"],
            Self::Quad9 => &["9.9.9.9", "149.112.112.112"],
            Self::Google => &["8.8.8.8", "8.8.4.4"],
        }
    }

    pub fn ipv6_servers(self) -> &'static [&'static str] {
        match self {
            Self::Automatic => &[],
            Self::Cloudflare => &["2606:4700:4700::1111", "2606:4700:4700::1001"],
            Self::Quad9 => &["2620:fe::fe", "2620:fe::9"],
            Self::Google => &["2001:4860:4860::8888", "2001:4860:4860::8844"],
        }
    }

    pub fn matches_config(self, cfg: &ProfileDnsConfig) -> bool {
        let v4: Vec<&str> = cfg.ipv4_dns.iter().map(String::as_str).collect();
        let v6: Vec<&str> = cfg.ipv6_dns.iter().map(String::as_str).collect();
        match self {
            Self::Automatic => v4.is_empty() && v6.is_empty() && !cfg.ignore_auto_dns,
            _ => cfg.ignore_auto_dns && v4.as_slice() == self.ipv4_servers() && v6.as_slice() == self.ipv6_servers(),
        }
    }
}

/// Runtime DNS servers reported by an active VPN tunnel via `nmrs::NetworkManager::get_vpn_info`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActiveVpnDnsInfo {
    pub name: String,
    pub interface: Option<String>,
    pub dns_servers: Vec<String>,
}

/// Summary of a saved connection profile selectable for per-profile DNS settings.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProfileDnsSummary {
    pub uuid: String,
    pub name: String,
    pub connection_type: String,
    pub is_active: bool,
}

/// Per-connection DNS settings decoded from a NetworkManager connection profile.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProfileDnsConfig {
    pub uuid: String,
    pub profile_name: String,
    pub connection_type: String,
    pub is_active: bool,
    pub ipv4_method: String,
    pub ipv6_method: String,
    pub ipv4_dns: Vec<String>,
    pub ipv6_dns: Vec<String>,
    pub ignore_auto_dns: bool,
    pub search_domains: Vec<String>,
    pub dns_priority: i32,
    pub dns_over_tls: DnsOverTlsMode,
}

impl ProfileDnsConfig {
    pub fn new_empty(
        uuid: impl Into<String>,
        profile_name: impl Into<String>,
        connection_type: impl Into<String>,
        is_active: bool,
    ) -> Self {
        Self {
            uuid: uuid.into(),
            profile_name: profile_name.into(),
            connection_type: connection_type.into(),
            is_active,
            ipv4_method: "auto".to_string(),
            ipv6_method: "auto".to_string(),
            ipv4_dns: Vec::new(),
            ipv6_dns: Vec::new(),
            ignore_auto_dns: false,
            search_domains: Vec::new(),
            dns_priority: 0,
            dns_over_tls: DnsOverTlsMode::Default,
        }
    }
}

/// Desired DNS update payload for a saved connection profile.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ProfileDnsUpdate {
    pub ipv4_dns: Vec<String>,
    pub ipv6_dns: Vec<String>,
    pub ignore_auto_dns: bool,
    pub search_domains: Vec<String>,
    pub dns_over_tls: DnsOverTlsMode,
    pub apply_now: bool,
}

/// Complete DNS state exposed to the service & UI layers.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DnsOverview {
    /// `false` when using `nmrs 3.5.2`, because global/DHCP runtime nameserver inspection is not implemented in `nmrs`.
    pub system_dns_inspection_supported: bool,
    pub active_vpn_dns: Vec<ActiveVpnDnsInfo>,
    pub profiles: Vec<ProfileDnsSummary>,
    pub selected_profile: Option<ProfileDnsConfig>,
}

// ─────────────────────────────────────────────────────────────────────────────
// 3. Raw NetworkManager Settings Serialization Helpers (Pure & Hermetic)
// ─────────────────────────────────────────────────────────────────────────────

fn take_raw_str(section: Option<&HashMap<String, OwnedValue>>, key: &str) -> Option<String> {
    let val = section?.get(key)?;
    Str::try_from(val.clone())
        .ok()
        .map(|s| s.to_string())
        .or_else(|| String::try_from(val.clone()).ok())
}

fn take_raw_bool(section: Option<&HashMap<String, OwnedValue>>, key: &str) -> Option<bool> {
    bool::try_from(section?.get(key)?.clone()).ok()
}

fn take_raw_i32(section: Option<&HashMap<String, OwnedValue>>, key: &str) -> Option<i32> {
    i32::try_from(section?.get(key)?.clone()).ok()
}

fn take_raw_str_vec(section: Option<&HashMap<String, OwnedValue>>, key: &str) -> Vec<String> {
    let Some(val) = section.and_then(|s| s.get(key)) else {
        return Vec::new();
    };
    Vec::<String>::try_from(val.clone()).unwrap_or_default()
}

fn decode_ipv4_section_dns(section: Option<&HashMap<String, OwnedValue>>) -> Vec<String> {
    let from_dns_data = take_raw_str_vec(section, "dns-data");
    if !from_dns_data.is_empty() {
        return from_dns_data;
    }

    let Some(val) = section.and_then(|s| s.get("dns")) else {
        return Vec::new();
    };
    let Ok(raw_addrs) = Vec::<u32>::try_from(val.clone()) else {
        return Vec::new();
    };
    raw_addrs
        .into_iter()
        .map(|raw| Ipv4Addr::from(raw.to_ne_bytes()).to_string())
        .collect()
}

fn decode_ipv6_section_dns(section: Option<&HashMap<String, OwnedValue>>) -> Vec<String> {
    let from_dns_data = take_raw_str_vec(section, "dns-data");
    if !from_dns_data.is_empty() {
        return from_dns_data;
    }

    let Some(val) = section.and_then(|s| s.get("dns")) else {
        return Vec::new();
    };
    let Ok(raw_addrs) = Vec::<Vec<u8>>::try_from(val.clone()) else {
        return Vec::new();
    };
    raw_addrs
        .into_iter()
        .filter_map(|bytes| <[u8; 16]>::try_from(bytes.as_slice()).ok())
        .map(|octets| Ipv6Addr::from(octets).to_string())
        .collect()
}

/// Decodes NetworkManager raw `GetSettings` dictionary into `ProfileDnsConfig`.
pub fn decode_profile_dns_from_raw(
    uuid: &str,
    profile_name: &str,
    connection_type: &str,
    is_active: bool,
    raw: &HashMap<String, HashMap<String, OwnedValue>>,
) -> ProfileDnsConfig {
    let conn_sec = raw.get("connection");
    let ipv4_sec = raw.get("ipv4");
    let ipv6_sec = raw.get("ipv6");

    let ipv4_method = take_raw_str(ipv4_sec, "method").unwrap_or_else(|| "auto".to_string());
    let ipv6_method = take_raw_str(ipv6_sec, "method").unwrap_or_else(|| "auto".to_string());

    let ipv4_dns = decode_ipv4_section_dns(ipv4_sec);
    let ipv6_dns = decode_ipv6_section_dns(ipv6_sec);

    let v4_ignore = take_raw_bool(ipv4_sec, "ignore-auto-dns").unwrap_or(false);
    let v6_ignore = take_raw_bool(ipv6_sec, "ignore-auto-dns").unwrap_or(false);
    let ignore_auto_dns = v4_ignore || v6_ignore;

    let mut search_domains = take_raw_str_vec(ipv4_sec, "dns-search");
    for dom in take_raw_str_vec(ipv6_sec, "dns-search") {
        if !search_domains.contains(&dom) {
            search_domains.push(dom);
        }
    }

    let dns_priority = take_raw_i32(ipv4_sec, "dns-priority").unwrap_or(0);
    let dns_over_tls = take_raw_i32(conn_sec, "dns-over-tls")
        .map(DnsOverTlsMode::from_nm_i32)
        .unwrap_or_default();

    ProfileDnsConfig {
        uuid: uuid.to_string(),
        profile_name: profile_name.to_string(),
        connection_type: connection_type.to_string(),
        is_active,
        ipv4_method,
        ipv6_method,
        ipv4_dns,
        ipv6_dns,
        ignore_auto_dns,
        search_domains,
        dns_priority,
        dns_over_tls,
    }
}

fn ip_method_disallows_dns(method: &str) -> bool {
    matches!(method, "disabled" | "ignore" | "link-local" | "shared")
}

/// Encodes `ProfileDnsUpdate` into a `SettingsPatch::raw_overlay` map preserving NM constraints.
pub fn encode_profile_dns_overlay(
    raw: &HashMap<String, HashMap<String, OwnedValue>>,
    update: &ProfileDnsUpdate,
) -> Result<HashMap<String, HashMap<String, OwnedValue>>, BackendError> {
    let ipv4_method = take_raw_str(raw.get("ipv4"), "method").unwrap_or_else(|| "auto".to_string());
    let ipv6_method = take_raw_str(raw.get("ipv6"), "method").unwrap_or_else(|| "auto".to_string());

    let ipv4_parsed: Vec<Ipv4Addr> = update
        .ipv4_dns
        .iter()
        .map(|s| {
            s.parse::<Ipv4Addr>()
                .map_err(|_| BackendError::General(format!("Invalid IPv4 DNS address: '{s}'")))
        })
        .collect::<Result<Vec<_>, _>>()?;

    let ipv6_parsed: Vec<Ipv6Addr> = update
        .ipv6_dns
        .iter()
        .map(|s| {
            s.parse::<Ipv6Addr>()
                .map_err(|_| BackendError::General(format!("Invalid IPv6 DNS address: '{s}'")))
        })
        .collect::<Result<Vec<_>, _>>()?;

    if ip_method_disallows_dns(&ipv4_method) && !ipv4_parsed.is_empty() {
        return Err(BackendError::General(format!(
            "Cannot set custom IPv4 DNS servers when IPv4 method is '{ipv4_method}'"
        )));
    }
    if ip_method_disallows_dns(&ipv6_method) && !ipv6_parsed.is_empty() {
        return Err(BackendError::General(format!(
            "Cannot set custom IPv6 DNS servers when IPv6 method is '{ipv6_method}'"
        )));
    }

    let mut overlay: HashMap<String, HashMap<String, OwnedValue>> = HashMap::new();

    overlay.entry("connection".to_string()).or_default().insert(
        "dns-over-tls".to_string(),
        OwnedValue::from(update.dns_over_tls.to_nm_i32()),
    );

    if !ip_method_disallows_dns(&ipv4_method) {
        let ipv4_u32s: Vec<u32> = ipv4_parsed.iter().map(|ip| u32::from_ne_bytes(ip.octets())).collect();
        let dns_val = OwnedValue::try_from(Value::from(ipv4_u32s))
            .map_err(|e| BackendError::General(format!("Failed to encode IPv4 DNS array: {e}")))?;
        let search_val = OwnedValue::try_from(Value::from(update.search_domains.clone()))
            .map_err(|e| BackendError::General(format!("Failed to encode IPv4 search domains: {e}")))?;

        let ipv4_map = overlay.entry("ipv4".to_string()).or_default();
        ipv4_map.insert("dns".to_string(), dns_val);
        ipv4_map.insert("ignore-auto-dns".to_string(), OwnedValue::from(update.ignore_auto_dns));
        ipv4_map.insert("dns-search".to_string(), search_val);

        if raw.get("ipv4").is_some_and(|m| m.contains_key("dns-data")) {
            let empty_data = OwnedValue::try_from(Value::from(Vec::<String>::new()))
                .map_err(|e| BackendError::General(format!("Failed to encode empty IPv4 dns-data: {e}")))?;
            ipv4_map.insert("dns-data".to_string(), empty_data);
        }
    }

    if !ip_method_disallows_dns(&ipv6_method) {
        let ipv6_bytes: Vec<Vec<u8>> = ipv6_parsed.iter().map(|ip| ip.octets().to_vec()).collect();
        let dns_val = OwnedValue::try_from(Value::from(ipv6_bytes))
            .map_err(|e| BackendError::General(format!("Failed to encode IPv6 DNS array: {e}")))?;
        let search_val = OwnedValue::try_from(Value::from(update.search_domains.clone()))
            .map_err(|e| BackendError::General(format!("Failed to encode IPv6 search domains: {e}")))?;

        let ipv6_map = overlay.entry("ipv6".to_string()).or_default();
        ipv6_map.insert("dns".to_string(), dns_val);
        ipv6_map.insert("ignore-auto-dns".to_string(), OwnedValue::from(update.ignore_auto_dns));
        ipv6_map.insert("dns-search".to_string(), search_val);

        if raw.get("ipv6").is_some_and(|m| m.contains_key("dns-data")) {
            let empty_data = OwnedValue::try_from(Value::from(Vec::<String>::new()))
                .map_err(|e| BackendError::General(format!("Failed to encode empty IPv6 dns-data: {e}")))?;
            ipv6_map.insert("dns-data".to_string(), empty_data);
        }
    }

    Ok(overlay)
}

/// Shared mock helper so `MockDnsBackend` and `MockNetworkBackend` apply DNS updates identically.
pub(crate) fn apply_mock_dns_update(
    profiles: &mut [ProfileDnsConfig],
    uuid: &str,
    update: &ProfileDnsUpdate,
) -> Result<(), BackendError> {
    let Some(profile) = profiles.iter_mut().find(|p| p.uuid == uuid) else {
        return Err(BackendError::General(format!(
            "Saved connection with UUID '{uuid}' not found"
        )));
    };

    if ip_method_disallows_dns(&profile.ipv4_method) && !update.ipv4_dns.is_empty() {
        return Err(BackendError::General(format!(
            "Cannot set custom IPv4 DNS servers when IPv4 method is '{}'",
            profile.ipv4_method
        )));
    }
    if ip_method_disallows_dns(&profile.ipv6_method) && !update.ipv6_dns.is_empty() {
        return Err(BackendError::General(format!(
            "Cannot set custom IPv6 DNS servers when IPv6 method is '{}'",
            profile.ipv6_method
        )));
    }

    profile.ipv4_dns.clone_from(&update.ipv4_dns);
    profile.ipv6_dns.clone_from(&update.ipv6_dns);
    profile.ignore_auto_dns = update.ignore_auto_dns;
    profile.search_domains.clone_from(&update.search_domains);
    profile.dns_over_tls = update.dns_over_tls;
    Ok(())
}

// ─────────────────────────────────────────────────────────────────────────────
// 4. Concrete Implementations
// ─────────────────────────────────────────────────────────────────────────────

fn active_connection_info(ac: &ActiveConnection) -> (&str, Option<&str>) {
    match ac {
        ActiveConnection::Wired(c) => (&c.uuid, c.interface.as_deref()),
        ActiveConnection::Wifi(c) => (&c.uuid, c.interface.as_deref()),
        ActiveConnection::Vpn(c) => (&c.uuid, c.interface.as_deref()),
        ActiveConnection::Other(c) => (&c.uuid, c.interface.as_deref()),
        _ => ("", None),
    }
}

fn supports_ip_dns(summary: &SettingsSummary) -> bool {
    matches!(
        summary,
        SettingsSummary::Wifi { .. }
            | SettingsSummary::Ethernet { .. }
            | SettingsSummary::Vpn { .. }
            | SettingsSummary::WireGuard { .. }
            | SettingsSummary::Gsm { .. }
            | SettingsSummary::Cdma { .. }
            | SettingsSummary::Bluetooth { .. }
    )
}

/// Production DNS backend powered by the shared `NmrsClient` session.
#[derive(Clone)]
pub struct NmrsDnsBackend {
    client: Arc<NmrsClient>,
}

impl NmrsDnsBackend {
    pub fn new() -> Result<Self, BackendError> {
        let client = NmrsClient::new()?;
        Ok(Self { client })
    }

    pub fn with_client(client: Arc<NmrsClient>) -> Self {
        Self { client }
    }
}

impl DnsBackend for NmrsDnsBackend {
    fn get_dns_overview(&self, selected_uuid: Option<&str>) -> Result<DnsOverview, BackendError> {
        self.client.block_on(async {
            let nm = self.client.nm();
            let (saved_res, active_res) = tokio::join!(nm.list_saved_connections(), nm.list_active_connections());

            let saved = saved_res.map_err(to_backend_error)?;
            let active = active_res.unwrap_or_default();

            let mut active_uuids = HashMap::new();
            let mut active_vpn_names = Vec::new();
            for ac in &active {
                let (uuid, _iface) = active_connection_info(ac);
                if !uuid.is_empty() {
                    active_uuids.insert(uuid.to_string(), true);
                }
                if let ActiveConnection::Vpn(vpn) = ac {
                    active_vpn_names.push(vpn.id.clone());
                }
            }

            let mut active_vpn_dns = Vec::new();
            for name in active_vpn_names {
                if let Ok(info) = nm.get_vpn_info(&name).await {
                    active_vpn_dns.push(ActiveVpnDnsInfo {
                        name: info.name,
                        interface: info.interface,
                        dns_servers: info.dns_servers,
                    });
                }
            }

            let mut profiles: Vec<ProfileDnsSummary> = saved
                .into_iter()
                .filter(|c| supports_ip_dns(&c.summary))
                .map(|c| {
                    let is_active = active_uuids.contains_key(&c.uuid);
                    ProfileDnsSummary {
                        uuid: c.uuid,
                        name: c.id,
                        connection_type: c.connection_type,
                        is_active,
                    }
                })
                .collect();

            profiles.sort_by(|a, b| b.is_active.cmp(&a.is_active).then_with(|| a.name.cmp(&b.name)));

            let target_summary = selected_uuid
                .and_then(|u| profiles.iter().find(|p| p.uuid == u))
                .or_else(|| profiles.first())
                .cloned();

            let selected_profile = if let Some(summary) = target_summary {
                let raw = nm
                    .get_saved_connection_raw(&summary.uuid)
                    .await
                    .map_err(to_backend_error)?;
                Some(decode_profile_dns_from_raw(
                    &summary.uuid,
                    &summary.name,
                    &summary.connection_type,
                    summary.is_active,
                    &raw,
                ))
            } else {
                None
            };

            Ok(DnsOverview {
                system_dns_inspection_supported: false,
                active_vpn_dns,
                profiles,
                selected_profile,
            })
        })
    }

    fn update_profile_dns(&self, uuid: &str, update: &ProfileDnsUpdate) -> Result<(), BackendError> {
        self.client.block_on(async {
            let nm = self.client.nm();
            let raw = nm.get_saved_connection_raw(uuid).await.map_err(to_backend_error)?;
            let overlay = encode_profile_dns_overlay(&raw, update)?;

            let mut patch = SettingsPatch::default();
            patch.raw_overlay = Some(overlay);
            nm.update_saved_connection(uuid, patch)
                .await
                .map_err(to_backend_error)?;

            if update.apply_now {
                if let Ok(active) = nm.list_active_connections().await {
                    let active_iface = active.iter().find_map(|ac| {
                        let (ac_uuid, iface) = active_connection_info(ac);
                        if ac_uuid == uuid {
                            Some(iface.map(ToOwned::to_owned))
                        } else {
                            None
                        }
                    });
                    if let Some(maybe_iface) = active_iface {
                        let mut cfg = ConnectByUuidConfig::default();
                        if let Some(ref iface) = maybe_iface {
                            cfg = cfg.with_interface(iface);
                        }
                        nm.connect_by_uuid(uuid, cfg).await.map_err(to_backend_error)?;
                    }
                }
            }

            Ok(())
        })
    }
}

/// Standalone mock DNS backend for focused unit/service tests.
#[derive(Debug, Clone)]
pub struct MockDnsBackend {
    profiles: Arc<Mutex<Vec<ProfileDnsConfig>>>,
    active_vpn_dns: Arc<Mutex<Vec<ActiveVpnDnsInfo>>>,
    fail_updates: Arc<AtomicBool>,
}

impl Default for MockDnsBackend {
    fn default() -> Self {
        Self::new()
    }
}

impl MockDnsBackend {
    pub fn new() -> Self {
        Self {
            profiles: Arc::new(Mutex::new(vec![ProfileDnsConfig::new_empty(
                "mock-uuid-default",
                "Example-WiFi-5G",
                "802-11-wireless",
                true,
            )])),
            active_vpn_dns: Arc::new(Mutex::new(Vec::new())),
            fail_updates: Arc::new(AtomicBool::new(false)),
        }
    }

    pub fn set_fail_updates(&self, fail: bool) {
        self.fail_updates.store(fail, Ordering::SeqCst);
    }
}

impl DnsBackend for MockDnsBackend {
    fn get_dns_overview(&self, selected_uuid: Option<&str>) -> Result<DnsOverview, BackendError> {
        let profiles_guard = crate::lock_mutex(&self.profiles);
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
        let vpn_dns = crate::lock_mutex(&self.active_vpn_dns).clone();

        Ok(DnsOverview {
            system_dns_inspection_supported: false,
            active_vpn_dns: vpn_dns,
            profiles: summaries,
            selected_profile: selected,
        })
    }

    fn update_profile_dns(&self, uuid: &str, update: &ProfileDnsUpdate) -> Result<(), BackendError> {
        if self.fail_updates.load(Ordering::SeqCst) {
            return Err(BackendError::General("Simulated DNS update failure".to_string()));
        }
        let mut profiles = crate::lock_mutex(&self.profiles);
        apply_mock_dns_update(&mut profiles, uuid, update)
    }
}
