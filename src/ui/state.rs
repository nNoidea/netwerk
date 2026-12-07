#![forbid(unsafe_code)]

use crate::service::{
    DnsOverTlsMode, DnsOverview, DnsPreset, EthernetDevice, EthernetDeviceState, ProfileDnsUpdate, SavedProfileItem,
    WifiAccessPoint,
};
use std::collections::HashSet;

/// Describes the current active connection lifecycle of the wireless interface.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ConnectionStatus {
    /// No network is currently connecting or connected.
    Disconnected,
    /// An association or authentication is actively underway for the given SSID.
    Connecting { ssid: String },
    /// Device is successfully authenticated and connected to the given SSID.
    Connected { ssid: String },
    /// Disconnection is actively underway for the given SSID.
    Disconnecting { ssid: String },
}

/// Immutable, unified snapshot of the entire Wi-Fi user interface state.
#[derive(Clone, Debug, PartialEq)]
pub struct WifiState {
    /// Whether initial Wi-Fi state hydration has completed.
    pub is_loaded: bool,
    /// Whether the software wireless radio switch is toggled on.
    pub is_wifi_enabled: bool,
    /// Whether the physical hardware switch (rfkill) permits wireless operation.
    pub is_hardware_enabled: bool,
    /// The high-level connection lifecycle status.
    pub connection_status: ConnectionStatus,
    /// List of available and grouped Wi-Fi access points.
    pub access_points: Vec<WifiAccessPoint>,
    /// Whether an active physical hardware radio scan is currently in flight.
    pub is_scanning: bool,
}

impl Default for WifiState {
    fn default() -> Self {
        Self {
            is_loaded: false,
            is_wifi_enabled: false,
            is_hardware_enabled: true,
            connection_status: ConnectionStatus::Disconnected,
            access_points: Vec::new(),
            is_scanning: false,
        }
    }
}

impl WifiState {
    /// Helper to find the active access point from the access points list, if any.
    pub fn active_access_point(&self) -> Option<&WifiAccessPoint> {
        self.access_points.iter().find(|ap| ap.is_active)
    }

    /// Helper to find an access point by its SSID.
    pub fn find_by_ssid(&self, ssid: &str) -> Option<&WifiAccessPoint> {
        self.access_points.iter().find(|ap| ap.ssid == ssid)
    }
}

/// User and system intents that transition the Wi-Fi state.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WifiAction {
    /// Request turning the wireless radio on or off.
    TogglePower(bool),
    /// Request connecting to an access point with an optional security passphrase.
    Connect { ssid: String, password: Option<String> },
    /// Request disconnecting the currently active wireless connection.
    Disconnect,
    /// Request deleting (forgetting) a saved network profile.
    Forget(String),
    /// Request a fast, non-blocking state synchronization using cached NetworkManager data.
    SyncQuickState,
    /// Request a full physical radio frequency hardware scan across all channels.
    RequestHardwareScan,
}

/// Notifications pushed from the controller to the UI toast overlay.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum UiNotification {
    Info(String),
    Error(String),
}

/// Immutable snapshot of wired Ethernet UI state.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct EthernetState {
    pub is_loaded: bool,
    pub devices: Vec<EthernetDevice>,
    pub pending_interfaces: HashSet<String>,
    pub last_error: Option<String>,
}

/// Immutable snapshot of unified saved connection profiles across all NetworkManager types.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SavedState {
    pub is_loaded: bool,
    pub profiles: Vec<SavedProfileItem>,
    pub pending_uuids: HashSet<String>,
    pub last_error: Option<String>,
}

/// Immutable snapshot of DNS settings UI state.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DnsState {
    pub is_loaded: bool,
    pub selected_uuid: Option<String>,
    pub overview: DnsOverview,
    pub is_saving: bool,
    pub last_error: Option<String>,
}

/// Unified application state across all four tabs.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct AppState {
    pub wifi: WifiState,
    pub ethernet: EthernetState,
    pub saved: SavedState,
    pub dns: DnsState,
}

impl AppState {
    /// Returns the initial tab name (`"ethernet"` or `"wifi"`) once Ethernet state has
    /// finished hydrating, or `None` while initial Ethernet loading is still in flight.
    ///
    /// Focuses `"ethernet"` whenever any Ethernet device is connected (including when
    /// Wi-Fi is also connected), defaulting to `"wifi"` otherwise.
    pub fn preferred_launch_tab(&self) -> Option<&'static str> {
        if !self.ethernet.is_loaded {
            return None;
        }

        let ethernet_connected = self
            .ethernet
            .devices
            .iter()
            .any(|dev| dev.state == EthernetDeviceState::Connected);

        if ethernet_connected {
            Some("ethernet")
        } else {
            Some("wifi")
        }
    }
}

/// Unified user and system intents across Wi-Fi, Ethernet, Saved Profiles, and DNS.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AppAction {
    Wifi(WifiAction),
    RefreshEthernet,
    ConnectEthernet {
        interface: String,
        profile_uuid: Option<String>,
    },
    DisconnectEthernet {
        interface: String,
    },
    RefreshSaved,
    ConnectSavedProfile {
        uuid: String,
    },
    DisconnectSavedProfile {
        uuid: String,
    },
    SetSavedAutoconnect {
        uuid: String,
        autoconnect: bool,
    },
    SetSavedPriority {
        uuid: String,
        priority: i32,
    },
    DeleteSavedProfile {
        uuid: String,
    },
    RefreshDns {
        selected_uuid: Option<String>,
    },
    SelectDnsProfile {
        uuid: String,
    },
    UpdateProfileDns {
        uuid: String,
        update: ProfileDnsUpdate,
    },
    ApplyDnsPreset {
        uuid: String,
        preset: DnsPreset,
        search_domains: Vec<String>,
        dns_over_tls: DnsOverTlsMode,
        apply_now: bool,
    },
    RefreshAll,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mock_ethernet_device(state: EthernetDeviceState) -> EthernetDevice {
        EthernetDevice {
            interface: "eth0".to_string(),
            hw_address: "02:00:00:00:00:01".to_string(),
            permanent_hw_address: None,
            speed_mbps: Some(1000),
            active_connection_id: None,
            active_connection_uuid: None,
            state,
            ip4_address: None,
            ip6_address: None,
            saved_profiles: Vec::new(),
        }
    }

    #[test]
    fn test_preferred_launch_tab_prefers_ethernet_when_connected() {
        let mut state = AppState::default();
        state.wifi.is_loaded = true;
        assert_eq!(state.preferred_launch_tab(), None);

        state.ethernet.is_loaded = true;
        state.ethernet.devices = vec![mock_ethernet_device(EthernetDeviceState::Connected)];
        state.wifi.is_wifi_enabled = true;
        state.wifi.connection_status = ConnectionStatus::Connected {
            ssid: "Example-WiFi-5G".to_string(),
        };
        assert_eq!(state.preferred_launch_tab(), Some("ethernet"));

        state.wifi.is_loaded = false;
        state.wifi.is_wifi_enabled = false;
        state.wifi.connection_status = ConnectionStatus::Disconnected;
        assert_eq!(state.preferred_launch_tab(), Some("ethernet"));

        state.wifi.is_loaded = true;
        state.wifi.is_wifi_enabled = true;
        state.wifi.connection_status = ConnectionStatus::Connected {
            ssid: "Example-WiFi-5G".to_string(),
        };
        state.ethernet.devices = vec![mock_ethernet_device(EthernetDeviceState::Disconnected)];
        assert_eq!(state.preferred_launch_tab(), Some("wifi"));

        state.ethernet.devices.clear();
        state.wifi.connection_status = ConnectionStatus::Disconnected;
        assert_eq!(state.preferred_launch_tab(), Some("wifi"));
    }
}
