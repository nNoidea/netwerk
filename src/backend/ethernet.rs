#![forbid(unsafe_code)]

use super::client::NmrsClient;
use super::wifi::{to_backend_error, BackendError};
use nmrs::models::{ActiveConnection, DeviceState, SettingsSummary};
use nmrs::ConnectByUuidConfig;
use std::fmt;
use std::sync::{Arc, Mutex};

// ─────────────────────────────────────────────────────────────────────────────
// 1. Interface / Trait Contract
// ─────────────────────────────────────────────────────────────────────────────

/// Driver interface for wired Ethernet interface querying and control.
pub trait EthernetBackend: Send + Sync {
    /// List all discovered wired Ethernet network devices with correlated active & saved profiles.
    fn list_ethernet_devices(&self) -> Result<Vec<EthernetDevice>, BackendError>;

    /// Connect a wired interface using an optional saved connection profile UUID.
    fn connect_ethernet(&self, interface: &str, profile_uuid: Option<&str>) -> Result<(), BackendError>;

    /// Disconnect an active wired connection by its NetworkManager connection UUID.
    fn disconnect_ethernet(&self, connection_uuid: &str) -> Result<(), BackendError>;
}

// ─────────────────────────────────────────────────────────────────────────────
// 2. Types & Domain Models
// ─────────────────────────────────────────────────────────────────────────────

/// Link & activation state of a wired Ethernet interface derived from NetworkManager `DeviceState`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum EthernetDeviceState {
    Connected,
    Connecting,
    Disconnecting,
    Disconnected,
    Failed,
    CableUnplugged,
    Unmanaged,
    Unknown,
}

impl EthernetDeviceState {
    /// Whether this device is in a transitional connecting/disconnecting state.
    pub fn is_transitional(self) -> bool {
        matches!(self, Self::Connecting | Self::Disconnecting)
    }

    /// Sorting weight so active and usable wired interfaces appear first cleanly.
    pub fn sort_rank(self) -> u8 {
        match self {
            Self::Connected => 0,
            Self::Connecting | Self::Disconnecting => 1,
            Self::Disconnected => 2,
            Self::Failed => 3,
            Self::CableUnplugged => 4,
            Self::Unmanaged => 5,
            Self::Unknown => 6,
        }
    }
}

impl fmt::Display for EthernetDeviceState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Connected => write!(f, "Connected"),
            Self::Connecting => write!(f, "Connecting"),
            Self::Disconnecting => write!(f, "Disconnecting"),
            Self::Disconnected => write!(f, "Disconnected"),
            Self::Failed => write!(f, "Failed"),
            Self::CableUnplugged => write!(f, "Cable Unplugged"),
            Self::Unmanaged => write!(f, "Unmanaged"),
            Self::Unknown => write!(f, "Unknown"),
        }
    }
}

/// Summary of a saved wired connection profile applicable to an Ethernet interface.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EthernetProfileSummary {
    pub uuid: String,
    pub name: String,
    pub interface_name: Option<String>,
    pub autoconnect: bool,
}

/// Representation of a wired Ethernet interface and its active/saved profile bindings.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EthernetDevice {
    pub interface: String,
    pub hw_address: String,
    pub permanent_hw_address: Option<String>,
    pub speed_mbps: Option<u32>,
    pub active_connection_id: Option<String>,
    pub active_connection_uuid: Option<String>,
    pub state: EthernetDeviceState,
    pub ip4_address: Option<String>,
    pub ip6_address: Option<String>,
    pub saved_profiles: Vec<EthernetProfileSummary>,
}

// ─────────────────────────────────────────────────────────────────────────────
// 3. Shared Helpers (Production Mapping & Mock Transitions)
// ─────────────────────────────────────────────────────────────────────────────

fn map_device_state(state: DeviceState) -> EthernetDeviceState {
    match state {
        DeviceState::Activated => EthernetDeviceState::Connected,
        DeviceState::Prepare
        | DeviceState::Config
        | DeviceState::NeedAuth
        | DeviceState::IpConfig
        | DeviceState::IpCheck
        | DeviceState::Secondaries => EthernetDeviceState::Connecting,
        DeviceState::Deactivating => EthernetDeviceState::Disconnecting,
        DeviceState::Disconnected => EthernetDeviceState::Disconnected,
        DeviceState::Unavailable => EthernetDeviceState::CableUnplugged,
        DeviceState::Unmanaged => EthernetDeviceState::Unmanaged,
        DeviceState::Failed => EthernetDeviceState::Failed,
        _ => EthernetDeviceState::Unknown,
    }
}

/// Shared mock transition helper so `MockEthernetBackend` and `MockNetworkBackend` stay SSOT.
pub(crate) fn apply_mock_ethernet_connect(
    devices: &mut [EthernetDevice],
    interface: &str,
    profile_uuid: Option<&str>,
) -> Result<(String, String), BackendError> {
    let Some(dev) = devices.iter_mut().find(|d| d.interface == interface) else {
        return Err(BackendError::General(format!(
            "Ethernet interface '{interface}' not found"
        )));
    };

    match dev.state {
        EthernetDeviceState::CableUnplugged => {
            return Err(BackendError::General(format!("Cable is unplugged on '{interface}'")));
        }
        EthernetDeviceState::Unmanaged => {
            return Err(BackendError::General(format!("Interface '{interface}' is unmanaged")));
        }
        _ => {}
    }

    let chosen_profile = match profile_uuid {
        Some(uuid) => dev
            .saved_profiles
            .iter()
            .find(|p| p.uuid == uuid)
            .ok_or_else(|| BackendError::General(format!("Saved wired profile '{uuid}' not found")))?
            .clone(),
        None => dev
            .saved_profiles
            .first()
            .cloned()
            .unwrap_or_else(|| EthernetProfileSummary {
                uuid: format!("mock-uuid-wired-{interface}"),
                name: format!("Wired connection ({interface})"),
                interface_name: Some(interface.to_string()),
                autoconnect: true,
            }),
    };

    dev.state = EthernetDeviceState::Connected;
    dev.speed_mbps = Some(1000);
    dev.active_connection_uuid = Some(chosen_profile.uuid.clone());
    dev.active_connection_id = Some(chosen_profile.name.clone());
    if dev.ip4_address.is_none() {
        dev.ip4_address = Some("192.0.2.25/24".to_string());
    }

    Ok((chosen_profile.uuid, chosen_profile.name))
}

/// Shared mock disconnect helper.
pub(crate) fn apply_mock_ethernet_disconnect(
    devices: &mut [EthernetDevice],
    connection_uuid: &str,
) -> Result<(), BackendError> {
    let Some(dev) = devices
        .iter_mut()
        .find(|d| d.active_connection_uuid.as_deref() == Some(connection_uuid))
    else {
        return Err(BackendError::General(format!(
            "Active wired connection '{connection_uuid}' not found"
        )));
    };

    dev.state = EthernetDeviceState::Disconnected;
    dev.active_connection_uuid = None;
    dev.active_connection_id = None;
    dev.ip4_address = None;
    dev.ip6_address = None;
    Ok(())
}

// ─────────────────────────────────────────────────────────────────────────────
// 4. Production & Mock Implementations
// ─────────────────────────────────────────────────────────────────────────────

/// Production Ethernet backend powered by the shared `NmrsClient` session.
#[derive(Clone)]
pub struct NmrsEthernetBackend {
    client: Arc<NmrsClient>,
}

impl NmrsEthernetBackend {
    pub fn new() -> Result<Self, BackendError> {
        let client = NmrsClient::new()?;
        Ok(Self { client })
    }

    pub fn with_client(client: Arc<NmrsClient>) -> Self {
        Self { client }
    }
}

impl EthernetBackend for NmrsEthernetBackend {
    fn list_ethernet_devices(&self) -> Result<Vec<EthernetDevice>, BackendError> {
        self.client.block_on(async {
            let nm = self.client.nm();
            let (wired_res, active_res, saved_res) = tokio::join!(
                nm.list_wired_device_details(),
                nm.list_active_connections(),
                nm.list_saved_connections()
            );

            let wired_devices = wired_res.map_err(to_backend_error)?;
            let active_connections = active_res.unwrap_or_default();
            let saved_connections = saved_res.unwrap_or_default();

            let all_wired_profiles: Vec<EthernetProfileSummary> = saved_connections
                .into_iter()
                .filter(|c| matches!(c.summary, SettingsSummary::Ethernet { .. }))
                .map(|c| EthernetProfileSummary {
                    uuid: c.uuid,
                    name: c.id,
                    interface_name: c.interface_name,
                    autoconnect: c.autoconnect,
                })
                .collect();

            let devices = wired_devices
                .into_iter()
                .map(|dev| {
                    let matched_active = active_connections.iter().find_map(|ac| match ac {
                        ActiveConnection::Wired(w) => {
                            let iface_match = w.interface.as_deref() == Some(dev.interface.as_str());
                            let id_match = dev.active_connection_id.as_ref().is_some_and(|id| id == &w.id);
                            if iface_match || id_match {
                                Some(w)
                            } else {
                                None
                            }
                        }
                        _ => None,
                    });

                    let active_connection_uuid = matched_active.map(|w| w.uuid.clone());
                    let ip4_address = dev
                        .ip4_address
                        .or_else(|| matched_active.and_then(|w| w.ip4_address.clone()));
                    let ip6_address = dev
                        .ip6_address
                        .or_else(|| matched_active.and_then(|w| w.ip6_address.clone()));

                    let saved_profiles = all_wired_profiles
                        .iter()
                        .filter(|p| {
                            p.interface_name.is_none() || p.interface_name.as_deref() == Some(dev.interface.as_str())
                        })
                        .cloned()
                        .collect();

                    EthernetDevice {
                        interface: dev.interface,
                        hw_address: dev.hw_address,
                        permanent_hw_address: dev.permanent_hw_address,
                        speed_mbps: dev.speed_mbps,
                        active_connection_id: dev.active_connection_id,
                        active_connection_uuid,
                        state: map_device_state(dev.state),
                        ip4_address,
                        ip6_address,
                        saved_profiles,
                    }
                })
                .collect();

            Ok(devices)
        })
    }

    fn connect_ethernet(&self, interface: &str, profile_uuid: Option<&str>) -> Result<(), BackendError> {
        self.client.block_on(async {
            let nm = self.client.nm();
            if let Some(uuid) = profile_uuid {
                let config = ConnectByUuidConfig::default().with_interface(interface);
                return nm.connect_by_uuid(uuid, config).await.map_err(to_backend_error);
            }

            // Prefer an existing saved profile matching this interface before calling generic connect_wired.
            if let Ok(saved) = nm.list_saved_connections().await {
                let bound_uuid = saved.iter().find_map(|c| {
                    if matches!(c.summary, SettingsSummary::Ethernet { .. })
                        && c.interface_name.as_deref() == Some(interface)
                    {
                        Some(c.uuid.clone())
                    } else {
                        None
                    }
                });
                let fallback_uuid = saved.iter().find_map(|c| {
                    if matches!(c.summary, SettingsSummary::Ethernet { .. }) && c.interface_name.is_none() {
                        Some(c.uuid.clone())
                    } else {
                        None
                    }
                });

                if let Some(uuid) = bound_uuid.or(fallback_uuid) {
                    let config = ConnectByUuidConfig::default().with_interface(interface);
                    return nm.connect_by_uuid(&uuid, config).await.map_err(to_backend_error);
                }
            }

            nm.connect_wired().await.map_err(to_backend_error)
        })
    }

    fn disconnect_ethernet(&self, connection_uuid: &str) -> Result<(), BackendError> {
        self.client
            .block_on(async { self.client.nm().disconnect_by_uuid(connection_uuid).await })
            .map_err(to_backend_error)
    }
}

/// Standalone mock Ethernet backend for focused unit/service tests.
#[derive(Default, Debug, Clone)]
pub struct MockEthernetBackend {
    devices: Arc<Mutex<Vec<EthernetDevice>>>,
}

impl MockEthernetBackend {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_devices(devices: Vec<EthernetDevice>) -> Self {
        Self {
            devices: Arc::new(Mutex::new(devices)),
        }
    }
}

impl EthernetBackend for MockEthernetBackend {
    fn list_ethernet_devices(&self) -> Result<Vec<EthernetDevice>, BackendError> {
        Ok(crate::lock_mutex(&self.devices).clone())
    }

    fn connect_ethernet(&self, interface: &str, profile_uuid: Option<&str>) -> Result<(), BackendError> {
        let mut devices = crate::lock_mutex(&self.devices);
        apply_mock_ethernet_connect(&mut devices, interface, profile_uuid)?;
        Ok(())
    }

    fn disconnect_ethernet(&self, connection_uuid: &str) -> Result<(), BackendError> {
        let mut devices = crate::lock_mutex(&self.devices);
        apply_mock_ethernet_disconnect(&mut devices, connection_uuid)
    }
}
