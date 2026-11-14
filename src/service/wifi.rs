#![forbid(unsafe_code)]

use crate::backend::wifi::WifiBackend;
use crate::service::validation::{validate_autoconnect_priority, validate_ssid, validate_uuid};
use std::sync::Arc;
use std::time::{Duration, Instant};
use thiserror::Error;
pub use tokio_util::sync::CancellationToken;

/// Default hardware Wi-Fi scan wait timeout.
/// Must exceed NetworkManager's ~10s minimum inter-scan cooldown so a coalesced
/// or throttled `RequestScan` still catches the next `LastScan` update.
pub const DEFAULT_WIFI_SCAN_TIMEOUT: Duration = Duration::from_secs(15);

// ─────────────────────────────────────────────────────────────────────────────
// 1. Interface / Trait Contract
// ─────────────────────────────────────────────────────────────────────────────

/// High-level interface for Wi-Fi service orchestration.
pub trait WifiServiceInterface: Send + Sync {
    /// Check if wireless radio is currently enabled.
    fn is_wifi_enabled(&self) -> Result<bool, ServiceError>;

    /// Check if physical rfkill switch allows wireless operation.
    fn is_wifi_hardware_enabled(&self) -> Result<bool, ServiceError>;

    /// Set software Wi-Fi state and wait until confirmation.
    fn set_wifi_enabled_and_wait(&self, enabled: bool, timeout: Duration) -> Result<(), ServiceError>;

    /// Set software Wi-Fi state with explicit cancellation token support.
    fn set_wifi_enabled_and_wait_with_cancel(
        &self,
        enabled: bool,
        timeout: Duration,
        token: Option<CancellationToken>,
    ) -> Result<(), ServiceError>;

    /// Request a hardware frequency scan, wait until completion, and return discovered access points.
    fn scan_and_get_access_points(&self, timeout: Duration) -> Result<Vec<WifiAccessPoint>, ServiceError>;

    /// Request a hardware frequency scan with explicit cancellation token support.
    fn scan_and_get_access_points_with_cancel(
        &self,
        timeout: Duration,
        token: Option<CancellationToken>,
    ) -> Result<Vec<WifiAccessPoint>, ServiceError>;

    /// Retrieve the currently cached access points without triggering a new hardware sweep.
    fn get_cached_access_points(&self) -> Result<Vec<WifiAccessPoint>, ServiceError>;

    /// Get the timestamp (in CLOCK_BOOTTIME ms) of the last finished scan.
    fn get_last_scan_time(&self) -> Result<i64, ServiceError>;

    /// Connect to a Wi-Fi network and await activation.
    fn connect_and_wait(&self, ssid: &str, password: Option<&str>) -> Result<(), ServiceError>;

    /// Disconnect from the active Wi-Fi connection.
    fn disconnect_and_wait(&self) -> Result<(), ServiceError>;

    /// Forget (delete) a saved network profile.
    fn forget_wifi(&self, ssid: &str) -> Result<(), ServiceError>;

    /// Retrieve all saved Wi-Fi networks cross-referenced with currently visible access points.
    fn get_saved_wifi_networks(&self) -> Result<Vec<SavedNetworkItem>, ServiceError>;

    /// Retrieve all saved NetworkManager profiles across all connection types.
    fn get_saved_profiles(&self) -> Result<Vec<SavedProfileItem>, ServiceError>;

    /// Update auto-connect setting for a saved connection by UUID.
    fn update_saved_wifi_autoconnect(&self, uuid: &str, autoconnect: bool) -> Result<(), ServiceError>;

    /// Update auto-connect setting for any saved profile by UUID.
    fn update_saved_profile_autoconnect(&self, uuid: &str, autoconnect: bool) -> Result<(), ServiceError>;

    /// Update auto-connect priority (-999..=999) for any saved profile by UUID.
    fn update_saved_profile_priority(&self, uuid: &str, priority: i32) -> Result<(), ServiceError>;

    /// Activate any saved profile by UUID.
    fn connect_saved_profile(&self, uuid: &str) -> Result<(), ServiceError>;

    /// Disconnect an active saved profile by UUID.
    fn disconnect_saved_profile(&self, uuid: &str) -> Result<(), ServiceError>;

    /// Delete a saved network profile by UUID.
    fn delete_saved_network(&self, uuid: &str) -> Result<(), ServiceError>;

    /// Subscribe to coalesced NetworkManager change events if supported by backend.
    fn subscribe_network_events(&self) -> Option<tokio::sync::mpsc::UnboundedReceiver<()>>;
}

// ─────────────────────────────────────────────────────────────────────────────
// 2. Types & Domain Models
// ─────────────────────────────────────────────────────────────────────────────

pub use crate::backend::wifi::{
    frequency_to_channel_and_band, group_access_points, parse_security, parse_ssid, BackendError, SavedConnectionKind,
    SavedProfile, SavedWifiNetwork, WifiAccessPoint, WifiBand, WifiSecurity,
};
pub use crate::backend::wifi::{WifiAccessPoint as AccessPoint, WifiBand as Band, WifiSecurity as Security};

/// A saved Wi-Fi network profile combined with live in-range scan info if currently available.
#[derive(Debug, Clone, PartialEq)]
pub struct SavedNetworkItem {
    pub profile: SavedWifiNetwork,
    pub in_range_ap: Option<WifiAccessPoint>,
}

/// Any saved NetworkManager profile combined with live Wi-Fi scan info when applicable.
#[derive(Debug, Clone, PartialEq)]
pub struct SavedProfileItem {
    pub profile: SavedProfile,
    pub in_range_ap: Option<WifiAccessPoint>,
}

/// High-level service errors with deterministic categories.
#[derive(Error, Debug, Clone, PartialEq, Eq)]
pub enum ServiceError {
    #[error("Wireless radio is disabled by hardware switch (rfkill)")]
    HardwareDisabled,
    #[error("Wi-Fi is currently disabled")]
    WifiDisabled,
    #[error("Operation timed out")]
    Timeout,
    #[error("Operation cancelled")]
    Cancelled,
    #[error("Communication error: {0}")]
    Communication(String),
    #[error("Operation failed: {0}")]
    General(String),
}

impl From<BackendError> for ServiceError {
    fn from(err: BackendError) -> Self {
        match err {
            BackendError::HardwareDisabled => ServiceError::HardwareDisabled,
            BackendError::Timeout => ServiceError::Timeout,
            BackendError::DbusError(e) => ServiceError::Communication(e),
            BackendError::General(e) => ServiceError::General(e),
        }
    }
}

// ─────────────────────────────────────────────────────────────────────────────
// 3. Concrete Service Implementation
// ─────────────────────────────────────────────────────────────────────────────

/// Orchestrator service providing deterministic Wi-Fi operations with signal and state verification.
#[derive(Clone)]
pub struct WifiService {
    backend: Arc<dyn WifiBackend>,
}

impl WifiService {
    /// Create a new WifiService orchestrator backed by the given driver.
    pub fn new(backend: Arc<dyn WifiBackend>) -> Self {
        Self { backend }
    }
}

impl WifiServiceInterface for WifiService {
    fn is_wifi_enabled(&self) -> Result<bool, ServiceError> {
        self.backend.is_wifi_enabled().map_err(ServiceError::from)
    }

    fn is_wifi_hardware_enabled(&self) -> Result<bool, ServiceError> {
        self.backend.is_wifi_hardware_enabled().map_err(ServiceError::from)
    }

    fn set_wifi_enabled_and_wait(&self, enabled: bool, timeout: Duration) -> Result<(), ServiceError> {
        self.set_wifi_enabled_and_wait_with_cancel(enabled, timeout, None)
    }

    fn set_wifi_enabled_and_wait_with_cancel(
        &self,
        enabled: bool,
        timeout: Duration,
        token: Option<CancellationToken>,
    ) -> Result<(), ServiceError> {
        if let Some(ref t) = token {
            if t.is_cancelled() {
                return Err(ServiceError::Cancelled);
            }
        }

        if enabled && !self.is_wifi_hardware_enabled()? {
            return Err(ServiceError::HardwareDisabled);
        }

        self.backend.set_wifi_enabled(enabled).map_err(ServiceError::from)?;

        let start = Instant::now();
        let poll_interval = Duration::from_millis(50);

        while start.elapsed() < timeout {
            if let Some(ref t) = token {
                if t.is_cancelled() {
                    return Err(ServiceError::Cancelled);
                }
            }
            if let Ok(current) = self.backend.is_wifi_enabled() {
                if current == enabled {
                    return Ok(());
                }
            }
            std::thread::sleep(poll_interval);
        }

        // Final check
        if let Ok(current) = self.backend.is_wifi_enabled() {
            if current == enabled {
                return Ok(());
            }
        }

        Err(ServiceError::Timeout)
    }

    fn scan_and_get_access_points(&self, timeout: Duration) -> Result<Vec<WifiAccessPoint>, ServiceError> {
        self.scan_and_get_access_points_with_cancel(timeout, None)
    }

    fn scan_and_get_access_points_with_cancel(
        &self,
        timeout: Duration,
        token: Option<CancellationToken>,
    ) -> Result<Vec<WifiAccessPoint>, ServiceError> {
        if let Some(ref t) = token {
            if t.is_cancelled() {
                return Err(ServiceError::Cancelled);
            }
        }

        if !self.is_wifi_enabled()? {
            return Err(ServiceError::WifiDisabled);
        }

        self.backend.scan_wifi_and_wait(timeout).map_err(ServiceError::from)?;

        if let Some(ref t) = token {
            if t.is_cancelled() {
                return Err(ServiceError::Cancelled);
            }
        }

        self.backend.get_wifi_access_points().map_err(ServiceError::from)
    }

    fn get_cached_access_points(&self) -> Result<Vec<WifiAccessPoint>, ServiceError> {
        if !self.is_wifi_enabled()? {
            return Ok(Vec::new());
        }
        self.backend.get_wifi_access_points().map_err(ServiceError::from)
    }

    fn get_last_scan_time(&self) -> Result<i64, ServiceError> {
        self.backend.get_last_scan_time().map_err(ServiceError::from)
    }

    fn connect_and_wait(&self, ssid: &str, password: Option<&str>) -> Result<(), ServiceError> {
        validate_ssid(ssid).map_err(ServiceError::General)?;

        if !self.is_wifi_enabled()? {
            return Err(ServiceError::WifiDisabled);
        }

        self.backend.connect_wifi(ssid, password).map_err(ServiceError::from)
    }

    fn disconnect_and_wait(&self) -> Result<(), ServiceError> {
        if !self.is_wifi_enabled()? {
            return Err(ServiceError::WifiDisabled);
        }

        self.backend.disconnect_wifi().map_err(ServiceError::from)
    }

    fn forget_wifi(&self, ssid: &str) -> Result<(), ServiceError> {
        validate_ssid(ssid).map_err(ServiceError::General)?;

        self.backend.forget_wifi(ssid).map_err(ServiceError::from)
    }

    fn get_saved_wifi_networks(&self) -> Result<Vec<SavedNetworkItem>, ServiceError> {
        Ok(self
            .get_saved_profiles()?
            .into_iter()
            .filter_map(|item| {
                item.profile.as_saved_wifi().map(|wifi| SavedNetworkItem {
                    profile: wifi,
                    in_range_ap: item.in_range_ap,
                })
            })
            .collect())
    }

    fn get_saved_profiles(&self) -> Result<Vec<SavedProfileItem>, ServiceError> {
        let profiles = self.backend.get_saved_profiles().map_err(ServiceError::from)?;
        let live_aps = self.backend.get_wifi_access_points().unwrap_or_default();

        let mut items: Vec<SavedProfileItem> = profiles
            .into_iter()
            .map(|profile| {
                let in_range_ap = match &profile.kind {
                    SavedConnectionKind::Wifi { ssid, .. } => live_aps.iter().find(|ap| ap.ssid == *ssid).cloned(),
                    _ => None,
                };
                SavedProfileItem { profile, in_range_ap }
            })
            .collect();

        items.sort_by(|a, b| {
            b.profile
                .is_active
                .cmp(&a.profile.is_active)
                .then_with(|| b.in_range_ap.is_some().cmp(&a.in_range_ap.is_some()))
                .then_with(|| a.profile.kind.sort_rank().cmp(&b.profile.kind.sort_rank()))
                .then_with(|| a.profile.name.to_lowercase().cmp(&b.profile.name.to_lowercase()))
                .then_with(|| a.profile.uuid.cmp(&b.profile.uuid))
        });

        Ok(items)
    }

    fn update_saved_wifi_autoconnect(&self, uuid: &str, autoconnect: bool) -> Result<(), ServiceError> {
        self.update_saved_profile_autoconnect(uuid, autoconnect)
    }

    fn update_saved_profile_autoconnect(&self, uuid: &str, autoconnect: bool) -> Result<(), ServiceError> {
        validate_uuid(uuid).map_err(ServiceError::General)?;
        self.backend
            .update_saved_profile_autoconnect(uuid, autoconnect)
            .map_err(ServiceError::from)
    }

    fn update_saved_profile_priority(&self, uuid: &str, priority: i32) -> Result<(), ServiceError> {
        validate_uuid(uuid).map_err(ServiceError::General)?;
        validate_autoconnect_priority(priority).map_err(ServiceError::General)?;
        self.backend
            .update_saved_profile_priority(uuid, priority)
            .map_err(ServiceError::from)
    }

    fn connect_saved_profile(&self, uuid: &str) -> Result<(), ServiceError> {
        validate_uuid(uuid).map_err(ServiceError::General)?;
        self.backend.connect_saved_profile(uuid).map_err(ServiceError::from)
    }

    fn disconnect_saved_profile(&self, uuid: &str) -> Result<(), ServiceError> {
        validate_uuid(uuid).map_err(ServiceError::General)?;
        self.backend.disconnect_saved_profile(uuid).map_err(ServiceError::from)
    }

    fn delete_saved_network(&self, uuid: &str) -> Result<(), ServiceError> {
        validate_uuid(uuid).map_err(ServiceError::General)?;
        self.backend.delete_saved_network(uuid).map_err(ServiceError::from)
    }

    fn subscribe_network_events(&self) -> Option<tokio::sync::mpsc::UnboundedReceiver<()>> {
        self.backend.subscribe_network_events()
    }
}

// Inherent method forwarding so callers can use either the struct directly or via trait
impl WifiService {
    pub fn is_wifi_enabled(&self) -> Result<bool, ServiceError> {
        WifiServiceInterface::is_wifi_enabled(self)
    }

    pub fn is_wifi_hardware_enabled(&self) -> Result<bool, ServiceError> {
        WifiServiceInterface::is_wifi_hardware_enabled(self)
    }

    pub fn set_wifi_enabled_and_wait(&self, enabled: bool, timeout: Duration) -> Result<(), ServiceError> {
        WifiServiceInterface::set_wifi_enabled_and_wait(self, enabled, timeout)
    }

    pub fn set_wifi_enabled_and_wait_with_cancel(
        &self,
        enabled: bool,
        timeout: Duration,
        token: Option<CancellationToken>,
    ) -> Result<(), ServiceError> {
        WifiServiceInterface::set_wifi_enabled_and_wait_with_cancel(self, enabled, timeout, token)
    }

    pub fn scan_and_get_access_points(&self, timeout: Duration) -> Result<Vec<WifiAccessPoint>, ServiceError> {
        WifiServiceInterface::scan_and_get_access_points(self, timeout)
    }

    pub fn scan_and_get_access_points_with_cancel(
        &self,
        timeout: Duration,
        token: Option<CancellationToken>,
    ) -> Result<Vec<WifiAccessPoint>, ServiceError> {
        WifiServiceInterface::scan_and_get_access_points_with_cancel(self, timeout, token)
    }

    pub fn get_cached_access_points(&self) -> Result<Vec<WifiAccessPoint>, ServiceError> {
        WifiServiceInterface::get_cached_access_points(self)
    }

    pub fn get_last_scan_time(&self) -> Result<i64, ServiceError> {
        WifiServiceInterface::get_last_scan_time(self)
    }

    pub fn connect_and_wait(&self, ssid: &str, password: Option<&str>) -> Result<(), ServiceError> {
        WifiServiceInterface::connect_and_wait(self, ssid, password)
    }

    pub fn disconnect_and_wait(&self) -> Result<(), ServiceError> {
        WifiServiceInterface::disconnect_and_wait(self)
    }

    pub fn forget_wifi(&self, ssid: &str) -> Result<(), ServiceError> {
        WifiServiceInterface::forget_wifi(self, ssid)
    }

    pub fn get_saved_wifi_networks(&self) -> Result<Vec<SavedNetworkItem>, ServiceError> {
        WifiServiceInterface::get_saved_wifi_networks(self)
    }

    pub fn get_saved_profiles(&self) -> Result<Vec<SavedProfileItem>, ServiceError> {
        WifiServiceInterface::get_saved_profiles(self)
    }

    pub fn update_saved_wifi_autoconnect(&self, uuid: &str, autoconnect: bool) -> Result<(), ServiceError> {
        WifiServiceInterface::update_saved_wifi_autoconnect(self, uuid, autoconnect)
    }

    pub fn update_saved_profile_autoconnect(&self, uuid: &str, autoconnect: bool) -> Result<(), ServiceError> {
        WifiServiceInterface::update_saved_profile_autoconnect(self, uuid, autoconnect)
    }

    pub fn update_saved_profile_priority(&self, uuid: &str, priority: i32) -> Result<(), ServiceError> {
        WifiServiceInterface::update_saved_profile_priority(self, uuid, priority)
    }

    pub fn connect_saved_profile(&self, uuid: &str) -> Result<(), ServiceError> {
        WifiServiceInterface::connect_saved_profile(self, uuid)
    }

    pub fn disconnect_saved_profile(&self, uuid: &str) -> Result<(), ServiceError> {
        WifiServiceInterface::disconnect_saved_profile(self, uuid)
    }

    pub fn delete_saved_network(&self, uuid: &str) -> Result<(), ServiceError> {
        WifiServiceInterface::delete_saved_network(self, uuid)
    }

    pub fn subscribe_network_events(&self) -> Option<tokio::sync::mpsc::UnboundedReceiver<()>> {
        WifiServiceInterface::subscribe_network_events(self)
    }
}
