#![forbid(unsafe_code)]

pub mod client;
pub mod dns;
pub mod ethernet;
pub mod wifi;

// Subsystem exports
pub use client::{sanitize_error_message, NmrsClient};
pub use dns::{
    decode_profile_dns_from_raw, encode_profile_dns_overlay, ActiveVpnDnsInfo, DnsBackend, DnsOverTlsMode, DnsOverview,
    DnsPreset, MockDnsBackend, NmrsDnsBackend, ProfileDnsConfig, ProfileDnsSummary, ProfileDnsUpdate,
};
pub use ethernet::{
    EthernetBackend, EthernetDevice, EthernetDeviceState, EthernetProfileSummary, MockEthernetBackend,
    NmrsEthernetBackend,
};
pub use wifi::{
    frequency_to_channel_and_band, group_access_points, parse_security, parse_ssid, to_backend_error, BackendError,
    MockNetworkBackend, NetworkBackend, NmrsNetworkBackend, SavedConnectionKind, SavedProfile, SavedWifiNetwork,
    WifiAccessPoint, WifiBackend, WifiBand, WifiSecurity,
};

/// Backward-compatibility types module for external integration tests.
pub mod types {
    pub use super::wifi::{
        frequency_to_channel_and_band, group_access_points, parse_security, parse_ssid, to_backend_error, BackendError,
        SavedConnectionKind, SavedProfile, SavedWifiNetwork, WifiAccessPoint, WifiBand, WifiSecurity,
    };
}
