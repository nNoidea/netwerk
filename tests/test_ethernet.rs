#![forbid(unsafe_code)]

use netwerk::backend::ethernet::{
    EthernetBackend, EthernetDevice, EthernetDeviceState, EthernetProfileSummary, MockEthernetBackend,
};
use netwerk::backend::{BackendError, MockNetworkBackend};
use netwerk::service::{CancellationToken, EthernetService, EthernetServiceError, EthernetServiceInterface};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn sample_device(interface: &str, state: EthernetDeviceState) -> EthernetDevice {
    EthernetDevice {
        interface: interface.to_string(),
        hw_address: "02:00:00:00:02:01".to_string(),
        permanent_hw_address: Some("02:00:00:00:02:00".to_string()),
        speed_mbps: if state == EthernetDeviceState::Connected {
            Some(1000)
        } else {
            Some(0)
        },
        active_connection_id: if state == EthernetDeviceState::Connected {
            Some("Wired connection 1".to_string())
        } else {
            None
        },
        active_connection_uuid: if state == EthernetDeviceState::Connected {
            Some("mock-uuid-wired-1".to_string())
        } else {
            None
        },
        state,
        ip4_address: if state == EthernetDeviceState::Connected {
            Some("192.0.2.15/24".to_string())
        } else {
            None
        },
        ip6_address: None,
        saved_profiles: vec![EthernetProfileSummary {
            uuid: "mock-uuid-wired-1".to_string(),
            name: "Wired connection 1".to_string(),
            interface_name: Some(interface.to_string()),
            autoconnect: true,
        }],
    }
}

#[test]
fn test_ethernet_service_empty_zero_devices() -> TestResult {
    let mock = Arc::new(MockEthernetBackend::with_devices(Vec::new()));
    let service = EthernetService::new(mock);

    let devices = service.list_devices()?;
    assert!(devices.is_empty());
    Ok(())
}

#[test]
fn test_ethernet_service_sorts_connected_before_disconnected_unplugged_unmanaged() -> TestResult {
    let devices = vec![
        sample_device("eth3", EthernetDeviceState::Unmanaged),
        sample_device("eth2", EthernetDeviceState::CableUnplugged),
        sample_device("eth1", EthernetDeviceState::Disconnected),
        sample_device("eth0", EthernetDeviceState::Connected),
    ];
    let mock = Arc::new(MockEthernetBackend::with_devices(devices));
    let service = EthernetService::new(mock);

    let sorted = service.list_devices()?;
    let ifaces: Vec<&str> = sorted.iter().map(|d| d.interface.as_str()).collect();
    assert_eq!(ifaces, vec!["eth0", "eth1", "eth2", "eth3"]);
    Ok(())
}

#[test]
fn test_ethernet_service_validates_inputs_before_backend() {
    struct SpyEthernetBackend {
        called: AtomicBool,
    }
    impl EthernetBackend for SpyEthernetBackend {
        fn list_ethernet_devices(&self) -> Result<Vec<EthernetDevice>, BackendError> {
            self.called.store(true, Ordering::SeqCst);
            Ok(Vec::new())
        }
        fn connect_ethernet(&self, _interface: &str, _profile_uuid: Option<&str>) -> Result<(), BackendError> {
            self.called.store(true, Ordering::SeqCst);
            Ok(())
        }
        fn disconnect_ethernet(&self, _connection_uuid: &str) -> Result<(), BackendError> {
            self.called.store(true, Ordering::SeqCst);
            Ok(())
        }
    }

    let spy = Arc::new(SpyEthernetBackend {
        called: AtomicBool::new(false),
    });
    let service = EthernetService::new(Arc::clone(&spy) as Arc<dyn EthernetBackend>);

    assert!(matches!(
        service.connect_interface("invalid/iface", None),
        Err(EthernetServiceError::Validation(_))
    ));
    assert!(matches!(
        service.connect_interface("too_long_interface_name", None),
        Err(EthernetServiceError::Validation(_))
    ));
    assert!(matches!(
        service.connect_interface("eth0", Some("bad/uuid")),
        Err(EthernetServiceError::Validation(_))
    ));
    assert!(matches!(
        service.disconnect_connection(""),
        Err(EthernetServiceError::Validation(_))
    ));
    assert!(matches!(
        service.disconnect_interface("eth0/bad"),
        Err(EthernetServiceError::Validation(_))
    ));
    assert!(
        !spy.called.load(Ordering::SeqCst),
        "Backend must not be invoked when validation fails"
    );
}

#[test]
fn test_ethernet_service_rejects_connect_when_cable_unplugged_or_unmanaged() {
    let unplugged = sample_device("eth0", EthernetDeviceState::CableUnplugged);
    let unmanaged = sample_device("eth1", EthernetDeviceState::Unmanaged);
    let mock = Arc::new(MockEthernetBackend::with_devices(vec![unplugged, unmanaged]));
    let service = EthernetService::new(mock);

    let err_unplugged = service.connect_interface("eth0", None);
    assert!(matches!(err_unplugged, Err(EthernetServiceError::CableUnplugged(_))));

    let err_unmanaged = service.connect_interface("eth1", None);
    assert!(matches!(err_unmanaged, Err(EthernetServiceError::Unmanaged(_))));

    let err_missing = service.connect_interface("eth99", None);
    assert!(matches!(err_missing, Err(EthernetServiceError::NotFound(_))));
}

#[test]
fn test_ethernet_service_connect_and_disconnect_lifecycle_and_multiple_profiles() -> TestResult {
    let mut dev = sample_device("enp0s31f6", EthernetDeviceState::Disconnected);
    dev.saved_profiles.push(EthernetProfileSummary {
        uuid: "mock-uuid-wired-corp".to_string(),
        name: "Corporate LAN".to_string(),
        interface_name: Some("enp0s31f6".to_string()),
        autoconnect: false,
    });
    let mock = Arc::new(MockEthernetBackend::with_devices(vec![dev]));
    let service = EthernetService::new(mock);

    // Connect specific profile
    service.connect_interface("enp0s31f6", Some("mock-uuid-wired-corp"))?;
    let after_connect = service.list_devices()?;
    let iface = after_connect
        .iter()
        .find(|d| d.interface == "enp0s31f6")
        .ok_or("Missing interface after connect")?;
    assert_eq!(iface.state, EthernetDeviceState::Connected);
    assert_eq!(iface.active_connection_uuid.as_deref(), Some("mock-uuid-wired-corp"));
    assert_eq!(iface.active_connection_id.as_deref(), Some("Corporate LAN"));

    // Disconnect via interface lookup
    service.disconnect_interface("enp0s31f6")?;
    let after_disconnect = service.list_devices()?;
    let iface = after_disconnect
        .iter()
        .find(|d| d.interface == "enp0s31f6")
        .ok_or("Missing interface after disconnect")?;
    assert_eq!(iface.state, EthernetDeviceState::Disconnected);
    assert!(iface.active_connection_uuid.is_none());

    // Disconnecting an already disconnected interface fails cleanly
    assert!(matches!(
        service.disconnect_interface("enp0s31f6"),
        Err(EthernetServiceError::NotActive(_))
    ));
    Ok(())
}

#[test]
fn test_ethernet_service_cancellation_and_unified_mock_ssot() -> TestResult {
    let mock = Arc::new(MockNetworkBackend::new());
    let service: Arc<dyn EthernetServiceInterface> = Arc::new(EthernetService::new(mock));

    let devices = service.list_devices()?;
    assert!(
        !devices.is_empty(),
        "Unified MockNetworkBackend must expose Ethernet devices"
    );

    let token = CancellationToken::new();
    token.cancel();
    let cancelled = service.connect_interface_with_cancel("eth0", None, Duration::from_secs(1), Some(token));
    assert_eq!(cancelled, Err(EthernetServiceError::Cancelled));
    Ok(())
}

#[test]
fn test_ethernet_service_mid_connect_unplug_and_timeout_handling() {
    struct MidUnplugBackend;
    impl EthernetBackend for MidUnplugBackend {
        fn list_ethernet_devices(&self) -> Result<Vec<EthernetDevice>, BackendError> {
            // Alternate cleanly using call count: first call shows Disconnected, second shows CableUnplugged
            use std::sync::atomic::AtomicUsize;
            static CALLS: AtomicUsize = AtomicUsize::new(0);
            let n = CALLS.fetch_add(1, Ordering::SeqCst);
            let state = if n == 0 {
                EthernetDeviceState::Disconnected
            } else {
                EthernetDeviceState::CableUnplugged
            };
            Ok(vec![sample_device("eth0", state)])
        }
        fn connect_ethernet(&self, _interface: &str, _profile_uuid: Option<&str>) -> Result<(), BackendError> {
            Ok(())
        }
        fn disconnect_ethernet(&self, _connection_uuid: &str) -> Result<(), BackendError> {
            Ok(())
        }
    }

    let unplug_service = EthernetService::new(Arc::new(MidUnplugBackend));
    let res = unplug_service.connect_interface("eth0", None);
    assert!(matches!(res, Err(EthernetServiceError::CableUnplugged(_))));

    struct TimeoutBackend;
    impl EthernetBackend for TimeoutBackend {
        fn list_ethernet_devices(&self) -> Result<Vec<EthernetDevice>, BackendError> {
            Ok(vec![sample_device("eth0", EthernetDeviceState::Connecting)])
        }
        fn connect_ethernet(&self, _interface: &str, _profile_uuid: Option<&str>) -> Result<(), BackendError> {
            Ok(())
        }
        fn disconnect_ethernet(&self, _connection_uuid: &str) -> Result<(), BackendError> {
            Ok(())
        }
    }

    let timeout_service = EthernetService::new(Arc::new(TimeoutBackend));
    let timeout_res = timeout_service.connect_interface_with_cancel("eth0", None, Duration::from_millis(20), None);
    assert_eq!(timeout_res, Err(EthernetServiceError::Timeout));
}
