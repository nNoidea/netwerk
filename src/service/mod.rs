#![forbid(unsafe_code)]

pub mod dns;
pub mod ethernet;
pub mod validation;
pub mod wifi;

// Re-exports for consumers (e.g. UI layer)
pub use dns::{
    ActiveVpnDnsInfo, DnsOverTlsMode, DnsOverview, DnsPreset, DnsService, DnsServiceError, DnsServiceInterface,
    ProfileDnsConfig, ProfileDnsSummary, ProfileDnsUpdate,
};
pub use ethernet::{
    EthernetDevice, EthernetDeviceState, EthernetProfileSummary, EthernetService, EthernetServiceError,
    EthernetServiceInterface,
};
pub use wifi::{
    frequency_to_channel_and_band, group_access_points, parse_security, parse_ssid, CancellationToken,
    SavedConnectionKind, SavedNetworkItem, SavedProfile, SavedProfileItem, SavedWifiNetwork, ServiceError,
    WifiAccessPoint, WifiBand, WifiSecurity, WifiService, WifiServiceInterface, DEFAULT_WIFI_SCAN_TIMEOUT,
};

// Backward-compatibility alias for tests
pub mod wifi_service {
    pub use super::wifi::{ServiceError, WifiService};
}
pub mod wifi_service_interface {
    pub use super::wifi::WifiServiceInterface;
}

/// Shared bundle of all application domain services used by controllers and windows.
#[derive(Clone)]
pub struct NetworkServices {
    pub wifi: std::sync::Arc<WifiService>,
    pub ethernet: std::sync::Arc<EthernetService>,
    pub dns: std::sync::Arc<DnsService>,
}

impl NetworkServices {
    pub fn new(
        wifi: std::sync::Arc<WifiService>,
        ethernet: std::sync::Arc<EthernetService>,
        dns: std::sync::Arc<DnsService>,
    ) -> Self {
        Self { wifi, ethernet, dns }
    }

    /// Build services backed by one shared [`MockNetworkBackend`] instance (SSOT).
    pub fn from_mock(mock: &std::sync::Arc<crate::backend::MockNetworkBackend>) -> Self {
        Self {
            wifi: std::sync::Arc::new(WifiService::new(
                std::sync::Arc::clone(mock) as std::sync::Arc<dyn crate::backend::WifiBackend>
            )),
            ethernet: std::sync::Arc::new(EthernetService::new(
                std::sync::Arc::clone(mock) as std::sync::Arc<dyn crate::backend::EthernetBackend>
            )),
            dns: std::sync::Arc::new(DnsService::new(
                std::sync::Arc::clone(mock) as std::sync::Arc<dyn crate::backend::DnsBackend>
            )),
        }
    }

    /// Build a standalone hermetic mock service bundle sharing one in-memory backend.
    pub fn mock() -> Self {
        let mock = std::sync::Arc::new(crate::backend::MockNetworkBackend::new());
        Self::from_mock(&mock)
    }

    /// Build services backed by one shared NetworkManager client session (SSOT).
    pub fn from_nmrs_client(client: &std::sync::Arc<crate::backend::NmrsClient>) -> Self {
        let wifi_backend: std::sync::Arc<dyn crate::backend::WifiBackend> = std::sync::Arc::new(
            crate::backend::NmrsNetworkBackend::with_client(std::sync::Arc::clone(client)),
        );
        let eth_backend: std::sync::Arc<dyn crate::backend::EthernetBackend> = std::sync::Arc::new(
            crate::backend::NmrsEthernetBackend::with_client(std::sync::Arc::clone(client)),
        );
        let dns_backend: std::sync::Arc<dyn crate::backend::DnsBackend> = std::sync::Arc::new(
            crate::backend::NmrsDnsBackend::with_client(std::sync::Arc::clone(client)),
        );

        Self {
            wifi: std::sync::Arc::new(WifiService::new(wifi_backend)),
            ethernet: std::sync::Arc::new(EthernetService::new(eth_backend)),
            dns: std::sync::Arc::new(DnsService::new(dns_backend)),
        }
    }

    /// Wrap an existing Wi-Fi service alongside shared mock Ethernet and DNS services.
    pub fn from_wifi_only(wifi: std::sync::Arc<WifiService>) -> Self {
        let mock = std::sync::Arc::new(crate::backend::MockNetworkBackend::new());
        Self {
            wifi,
            ethernet: std::sync::Arc::new(EthernetService::new(
                std::sync::Arc::clone(&mock) as std::sync::Arc<dyn crate::backend::EthernetBackend>
            )),
            dns: std::sync::Arc::new(DnsService::new(mock as std::sync::Arc<dyn crate::backend::DnsBackend>)),
        }
    }
}
