#![forbid(unsafe_code)]

use crate::backend::ethernet::EthernetBackend;
use crate::backend::wifi::BackendError;
use crate::service::validation::{validate_interface_name, validate_uuid};
use crate::service::CancellationToken;
use std::sync::Arc;
use std::time::{Duration, Instant};
use thiserror::Error;

// ─────────────────────────────────────────────────────────────────────────────
// 1. Interface / Trait Contract
// ─────────────────────────────────────────────────────────────────────────────

/// High-level interface for wired Ethernet service orchestration.
pub trait EthernetServiceInterface: Send + Sync {
    /// List all discovered wired network interfaces ordered by connection state and name.
    fn list_devices(&self) -> Result<Vec<EthernetDevice>, EthernetServiceError>;

    /// Connect a wired interface (optionally activating a specific saved connection UUID).
    fn connect_interface(&self, interface: &str, profile_uuid: Option<&str>) -> Result<(), EthernetServiceError>;

    /// Connect a wired interface with deterministic state confirmation and cancellation support.
    fn connect_interface_with_cancel(
        &self,
        interface: &str,
        profile_uuid: Option<&str>,
        timeout: Duration,
        token: Option<CancellationToken>,
    ) -> Result<(), EthernetServiceError>;

    /// Disconnect an active wired interface by its connection UUID.
    fn disconnect_connection(&self, connection_uuid: &str) -> Result<(), EthernetServiceError>;

    /// Disconnect an active wired interface by resolving its active connection UUID cleanly.
    fn disconnect_interface(&self, interface: &str) -> Result<(), EthernetServiceError>;
}

// ─────────────────────────────────────────────────────────────────────────────
// 2. Types & Domain Models
// ─────────────────────────────────────────────────────────────────────────────

pub use crate::backend::ethernet::{
    EthernetDevice, EthernetDevice as Device, EthernetDeviceState, EthernetDeviceState as DeviceState,
    EthernetProfileSummary,
};

#[derive(Error, Debug, Clone, PartialEq, Eq)]
pub enum EthernetServiceError {
    #[error("Invalid input: {0}")]
    Validation(String),
    #[error("Ethernet interface '{0}' not found")]
    NotFound(String),
    #[error("Cable is unplugged on interface '{0}'")]
    CableUnplugged(String),
    #[error("Interface '{0}' is unmanaged by NetworkManager")]
    Unmanaged(String),
    #[error("Interface '{0}' has no active connection")]
    NotActive(String),
    #[error("Operation cancelled")]
    Cancelled,
    #[error("Operation timed out")]
    Timeout,
    #[error("Failed to query Ethernet devices: {0}")]
    QueryFailed(String),
    #[error("Ethernet operation failed: {0}")]
    OperationFailed(String),
}

impl EthernetServiceError {
    fn from_operation_backend(err: BackendError) -> Self {
        match err {
            BackendError::Timeout => Self::Timeout,
            other => Self::OperationFailed(other.to_string()),
        }
    }
}

// ─────────────────────────────────────────────────────────────────────────────
// 3. Concrete Implementation
// ─────────────────────────────────────────────────────────────────────────────

#[derive(Clone)]
pub struct EthernetService {
    backend: Arc<dyn EthernetBackend>,
}

impl EthernetService {
    pub fn new(backend: Arc<dyn EthernetBackend>) -> Self {
        Self { backend }
    }

    pub fn list_devices(&self) -> Result<Vec<EthernetDevice>, EthernetServiceError> {
        let mut devices = self
            .backend
            .list_ethernet_devices()
            .map_err(|e| EthernetServiceError::QueryFailed(e.to_string()))?;
        devices.sort_by(|a, b| {
            a.state
                .sort_rank()
                .cmp(&b.state.sort_rank())
                .then_with(|| a.interface.cmp(&b.interface))
        });
        Ok(devices)
    }

    pub fn connect_interface(&self, interface: &str, profile_uuid: Option<&str>) -> Result<(), EthernetServiceError> {
        self.connect_interface_with_cancel(interface, profile_uuid, Duration::from_secs(10), None)
    }

    pub fn connect_interface_with_cancel(
        &self,
        interface: &str,
        profile_uuid: Option<&str>,
        timeout: Duration,
        token: Option<CancellationToken>,
    ) -> Result<(), EthernetServiceError> {
        validate_interface_name(interface).map_err(EthernetServiceError::Validation)?;
        if let Some(uuid) = profile_uuid {
            validate_uuid(uuid).map_err(EthernetServiceError::Validation)?;
        }

        if token.as_ref().is_some_and(CancellationToken::is_cancelled) {
            return Err(EthernetServiceError::Cancelled);
        }

        let devices = self.list_devices()?;
        let dev = devices
            .iter()
            .find(|d| d.interface == interface)
            .ok_or_else(|| EthernetServiceError::NotFound(interface.to_string()))?;

        match dev.state {
            EthernetDeviceState::CableUnplugged => {
                return Err(EthernetServiceError::CableUnplugged(interface.to_string()));
            }
            EthernetDeviceState::Unmanaged => {
                return Err(EthernetServiceError::Unmanaged(interface.to_string()));
            }
            _ => {}
        }

        self.backend
            .connect_ethernet(interface, profile_uuid)
            .map_err(EthernetServiceError::from_operation_backend)?;

        let start = Instant::now();
        loop {
            if token.as_ref().is_some_and(CancellationToken::is_cancelled) {
                return Err(EthernetServiceError::Cancelled);
            }

            if let Ok(latest) = self.backend.list_ethernet_devices() {
                if let Some(updated) = latest.into_iter().find(|d| d.interface == interface) {
                    match updated.state {
                        EthernetDeviceState::Connected => return Ok(()),
                        EthernetDeviceState::CableUnplugged => {
                            return Err(EthernetServiceError::CableUnplugged(interface.to_string()));
                        }
                        EthernetDeviceState::Failed => {
                            return Err(EthernetServiceError::OperationFailed(format!(
                                "Connection failed on '{interface}'"
                            )));
                        }
                        _ => {}
                    }
                }
            }

            if start.elapsed() >= timeout {
                return Err(EthernetServiceError::Timeout);
            }
            std::thread::sleep(Duration::from_millis(80));
        }
    }

    pub fn disconnect_connection(&self, connection_uuid: &str) -> Result<(), EthernetServiceError> {
        validate_uuid(connection_uuid).map_err(EthernetServiceError::Validation)?;
        self.backend
            .disconnect_ethernet(connection_uuid)
            .map_err(EthernetServiceError::from_operation_backend)
    }

    pub fn disconnect_interface(&self, interface: &str) -> Result<(), EthernetServiceError> {
        validate_interface_name(interface).map_err(EthernetServiceError::Validation)?;
        let devices = self.list_devices()?;
        let dev = devices
            .into_iter()
            .find(|d| d.interface == interface)
            .ok_or_else(|| EthernetServiceError::NotFound(interface.to_string()))?;

        let uuid = dev
            .active_connection_uuid
            .ok_or_else(|| EthernetServiceError::NotActive(interface.to_string()))?;
        self.disconnect_connection(&uuid)
    }
}

impl EthernetServiceInterface for EthernetService {
    fn list_devices(&self) -> Result<Vec<EthernetDevice>, EthernetServiceError> {
        self.list_devices()
    }

    fn connect_interface(&self, interface: &str, profile_uuid: Option<&str>) -> Result<(), EthernetServiceError> {
        self.connect_interface(interface, profile_uuid)
    }

    fn connect_interface_with_cancel(
        &self,
        interface: &str,
        profile_uuid: Option<&str>,
        timeout: Duration,
        token: Option<CancellationToken>,
    ) -> Result<(), EthernetServiceError> {
        self.connect_interface_with_cancel(interface, profile_uuid, timeout, token)
    }

    fn disconnect_connection(&self, connection_uuid: &str) -> Result<(), EthernetServiceError> {
        self.disconnect_connection(connection_uuid)
    }

    fn disconnect_interface(&self, interface: &str) -> Result<(), EthernetServiceError> {
        self.disconnect_interface(interface)
    }
}
