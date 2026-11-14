#![forbid(unsafe_code)]

use netwerk::backend::dns::{DnsBackend, DnsOverview, ProfileDnsUpdate};
use netwerk::backend::ethernet::{EthernetBackend, EthernetDevice, EthernetDeviceState, EthernetProfileSummary};
use netwerk::backend::types::{SavedWifiNetwork, WifiAccessPoint};
use netwerk::backend::wifi::{BackendError, MockNetworkBackend, WifiBackend};
use netwerk::service::{DnsOverTlsMode, DnsPreset, DnsService, EthernetService, NetworkServices, WifiService};
use netwerk::ui::controller::NetworkController;
use netwerk::ui::state::{AppAction, AppState, ConnectionStatus, UiNotification, WifiAction};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::mpsc::UnboundedReceiver;

type TestResult = Result<(), Box<dyn std::error::Error>>;

struct SlowHydrationBackend {
    inner: MockNetworkBackend,
    delay: Duration,
}

impl SlowHydrationBackend {
    fn new(delay: Duration) -> Self {
        Self {
            inner: MockNetworkBackend::new(),
            delay,
        }
    }
}

impl WifiBackend for SlowHydrationBackend {
    fn is_wifi_enabled(&self) -> Result<bool, BackendError> {
        std::thread::sleep(self.delay);
        self.inner.is_wifi_enabled()
    }
    fn set_wifi_enabled(&self, enabled: bool) -> Result<(), BackendError> {
        self.inner.set_wifi_enabled(enabled)
    }
    fn is_wifi_hardware_enabled(&self) -> Result<bool, BackendError> {
        self.inner.is_wifi_hardware_enabled()
    }
    fn scan_wifi(&self) -> Result<(), BackendError> {
        self.inner.scan_wifi()
    }
    fn scan_wifi_and_wait(&self, timeout: Duration) -> Result<(), BackendError> {
        self.inner.scan_wifi_and_wait(timeout)
    }
    fn get_last_scan_time(&self) -> Result<i64, BackendError> {
        self.inner.get_last_scan_time()
    }
    fn get_wifi_access_points(&self) -> Result<Vec<WifiAccessPoint>, BackendError> {
        self.inner.get_wifi_access_points()
    }
    fn connect_wifi(&self, ssid: &str, password: Option<&str>) -> Result<(), BackendError> {
        self.inner.connect_wifi(ssid, password)
    }
    fn disconnect_wifi(&self) -> Result<(), BackendError> {
        self.inner.disconnect_wifi()
    }
    fn forget_wifi(&self, ssid: &str) -> Result<(), BackendError> {
        self.inner.forget_wifi(ssid)
    }
    fn get_saved_wifi_networks(&self) -> Result<Vec<SavedWifiNetwork>, BackendError> {
        self.inner.get_saved_wifi_networks()
    }
    fn update_saved_wifi_autoconnect(&self, uuid: &str, autoconnect: bool) -> Result<(), BackendError> {
        self.inner.update_saved_wifi_autoconnect(uuid, autoconnect)
    }
    fn delete_saved_network(&self, uuid: &str) -> Result<(), BackendError> {
        self.inner.delete_saved_network(uuid)
    }
}

impl EthernetBackend for SlowHydrationBackend {
    fn list_ethernet_devices(&self) -> Result<Vec<EthernetDevice>, BackendError> {
        std::thread::sleep(self.delay);
        self.inner.list_ethernet_devices()
    }
    fn connect_ethernet(&self, interface: &str, profile_uuid: Option<&str>) -> Result<(), BackendError> {
        self.inner.connect_ethernet(interface, profile_uuid)
    }
    fn disconnect_ethernet(&self, connection_uuid: &str) -> Result<(), BackendError> {
        self.inner.disconnect_ethernet(connection_uuid)
    }
}

impl DnsBackend for SlowHydrationBackend {
    fn get_dns_overview(&self, selected_uuid: Option<&str>) -> Result<DnsOverview, BackendError> {
        std::thread::sleep(self.delay);
        self.inner.get_dns_overview(selected_uuid)
    }
    fn update_profile_dns(&self, uuid: &str, update: &ProfileDnsUpdate) -> Result<(), BackendError> {
        self.inner.update_profile_dns(uuid, update)
    }
}

fn wait_for_state<F>(
    rx: &mut UnboundedReceiver<AppState>,
    timeout: Duration,
    predicate: F,
) -> Result<AppState, Box<dyn std::error::Error>>
where
    F: Fn(&AppState) -> bool,
{
    let deadline = Instant::now() + timeout;
    let mut last_state = AppState::default();
    while Instant::now() < deadline {
        match rx.try_recv() {
            Ok(state) => {
                if predicate(&state) {
                    return Ok(state);
                }
                last_state = state;
            }
            Err(_) => std::thread::sleep(Duration::from_millis(10)),
        }
    }
    Err(format!(
        "Timed out after {:?} waiting for AppState predicate; last wifi.enabled={}, eth.loaded={}, saved.loaded={}, dns.loaded={}",
        timeout,
        last_state.wifi.is_wifi_enabled,
        last_state.ethernet.is_loaded,
        last_state.saved.is_loaded,
        last_state.dns.is_loaded
    )
    .into())
}

fn wait_for_notification<F>(
    rx: &mut UnboundedReceiver<UiNotification>,
    timeout: Duration,
    predicate: F,
) -> Result<UiNotification, Box<dyn std::error::Error>>
where
    F: Fn(&UiNotification) -> bool,
{
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        match rx.try_recv() {
            Ok(notif) if predicate(&notif) => return Ok(notif),
            Ok(_) => {}
            Err(_) => std::thread::sleep(Duration::from_millis(10)),
        }
    }
    Err(format!("Timed out after {:?} waiting for UiNotification", timeout).into())
}

#[test]
fn test_network_controller_nonblocking_initial_hydration() -> TestResult {
    let slow = Arc::new(SlowHydrationBackend::new(Duration::from_millis(120)));
    let services = NetworkServices::new(
        Arc::new(WifiService::new(Arc::clone(&slow) as Arc<dyn WifiBackend>)),
        Arc::new(EthernetService::new(Arc::clone(&slow) as Arc<dyn EthernetBackend>)),
        Arc::new(DnsService::new(Arc::clone(&slow) as Arc<dyn DnsBackend>)),
    );

    let t0 = Instant::now();
    let controller = NetworkController::new(services);
    let elapsed = t0.elapsed();

    assert!(
        elapsed < Duration::from_millis(40),
        "NetworkController::new must NEVER block the UI startup thread (took {:?})",
        elapsed
    );

    let initial = controller.current_state();
    assert!(!initial.ethernet.is_loaded);
    assert!(!initial.saved.is_loaded);
    assert!(!initial.dns.is_loaded);

    let mut state_rx = controller.subscribe_state();
    let hydrated = wait_for_state(&mut state_rx, Duration::from_secs(3), |s| {
        s.wifi.is_wifi_enabled && s.ethernet.is_loaded && s.saved.is_loaded && s.dns.is_loaded
    })?;

    assert!(hydrated.wifi.is_wifi_enabled);
    assert_eq!(hydrated.ethernet.devices.len(), 2);
    assert!(!hydrated.saved.profiles.is_empty());
    assert!(hydrated.dns.selected_uuid.is_some());
    Ok(())
}

#[test]
fn test_network_controller_ethernet_actions_and_unplugged_error() -> TestResult {
    let mock = Arc::new(MockNetworkBackend::new());
    mock.set_ethernet_devices(vec![
        EthernetDevice {
            interface: "eth0".to_string(),
            hw_address: "02:00:00:00:02:01".to_string(),
            permanent_hw_address: None,
            speed_mbps: Some(1000),
            active_connection_id: None,
            active_connection_uuid: None,
            state: EthernetDeviceState::Disconnected,
            ip4_address: None,
            ip6_address: None,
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
            speed_mbps: None,
            active_connection_id: None,
            active_connection_uuid: None,
            state: EthernetDeviceState::CableUnplugged,
            ip4_address: None,
            ip6_address: None,
            saved_profiles: Vec::new(),
        },
    ]);

    let services = NetworkServices::from_mock(&mock);
    let controller = NetworkController::new(services);
    let mut state_rx = controller.subscribe_state();
    let mut notif_rx = controller.subscribe_notifications();

    wait_for_state(&mut state_rx, Duration::from_secs(2), |s| s.ethernet.is_loaded)?;

    // Connect eth0 cleanly
    controller.dispatch(AppAction::ConnectEthernet {
        interface: "eth0".to_string(),
        profile_uuid: Some("mock-uuid-wired-1".to_string()),
    });

    let connected = wait_for_state(&mut state_rx, Duration::from_secs(2), |s| {
        !s.ethernet.pending_interfaces.contains("eth0")
            && s.ethernet
                .devices
                .iter()
                .any(|d| d.interface == "eth0" && d.state == EthernetDeviceState::Connected)
    })?;
    assert!(connected
        .saved
        .profiles
        .iter()
        .any(|p| p.profile.uuid == "mock-uuid-wired-1" && p.profile.is_active));

    // Trying to connect unplugged eth1 must fail cleanly without leaving eth1 pending
    controller.dispatch(AppAction::ConnectEthernet {
        interface: "eth1".to_string(),
        profile_uuid: None,
    });
    let err_notif = wait_for_notification(&mut notif_rx, Duration::from_secs(2), |n| {
        matches!(n, UiNotification::Error(_))
    })?;
    assert!(matches!(err_notif, UiNotification::Error(msg) if msg.to_lowercase().contains("unplugged")));

    let settled = wait_for_state(&mut state_rx, Duration::from_secs(2), |s| {
        !s.ethernet.pending_interfaces.contains("eth1")
    })?;
    assert_eq!(
        settled
            .ethernet
            .devices
            .iter()
            .find(|d| d.interface == "eth1")
            .ok_or("Expected eth1")?
            .state,
        EthernetDeviceState::CableUnplugged
    );

    Ok(())
}

#[test]
fn test_network_controller_saved_and_wifi_dns_cross_tab_sync() -> TestResult {
    let services = NetworkServices::mock();
    let controller = NetworkController::new(services);
    let mut state_rx = controller.subscribe_state();
    let mut notif_rx = controller.subscribe_notifications();

    wait_for_state(&mut state_rx, Duration::from_secs(2), |s| {
        s.wifi.is_wifi_enabled && s.saved.is_loaded && s.dns.is_loaded
    })?;

    // Out-of-bounds priority fails cleanly via validation before backend
    controller.dispatch(AppAction::SetSavedPriority {
        uuid: "mock-uuid-home-24g".to_string(),
        priority: 1500,
    });
    let err = wait_for_notification(&mut notif_rx, Duration::from_secs(2), |n| {
        matches!(n, UiNotification::Error(_))
    })?;
    assert!(matches!(err, UiNotification::Error(msg) if msg.contains("999")));

    // Connecting VPN profile via Saved propagates to Active VPN DNS slice
    controller.dispatch(AppAction::ConnectSavedProfile {
        uuid: "mock-uuid-vpn-work".to_string(),
    });
    let with_vpn = wait_for_state(&mut state_rx, Duration::from_secs(2), |s| {
        s.saved
            .profiles
            .iter()
            .any(|p| p.profile.uuid == "mock-uuid-vpn-work" && p.profile.is_active)
            && !s.dns.overview.active_vpn_dns.is_empty()
    })?;
    assert_eq!(with_vpn.dns.overview.active_vpn_dns[0].name, "Work VPN");

    // Select that Wi-Fi profile in DNS tab first, then delete it from Saved -> must cross-sync Wi-Fi, Saved, & DNS fallback
    controller.dispatch(AppAction::SelectDnsProfile {
        uuid: "mock-uuid-example-5g".to_string(),
    });
    wait_for_state(&mut state_rx, Duration::from_secs(2), |s| {
        s.dns.selected_uuid.as_deref() == Some("mock-uuid-example-5g")
    })?;

    controller.dispatch(AppAction::DeleteSavedProfile {
        uuid: "mock-uuid-example-5g".to_string(),
    });
    let synced = wait_for_state(&mut state_rx, Duration::from_secs(2), |s| {
        s.saved
            .profiles
            .iter()
            .all(|p| p.profile.uuid != "mock-uuid-example-5g")
            && s.wifi
                .access_points
                .iter()
                .any(|a| a.ssid == "Example-WiFi-5G" && !a.is_saved && !a.is_active)
            && s.dns.overview.profiles.iter().all(|p| p.uuid != "mock-uuid-example-5g")
            && s.dns.selected_uuid.as_deref() != Some("mock-uuid-example-5g")
    })?;

    assert_eq!(synced.wifi.connection_status, ConnectionStatus::Disconnected);
    assert!(synced.dns.selected_uuid.is_some());

    // Disconnecting/Forgetting via WifiAction also refreshes Saved list
    controller.dispatch(AppAction::Wifi(WifiAction::Forget("Home-WiFi-2.4G".to_string())));
    wait_for_state(&mut state_rx, Duration::from_secs(2), |s| {
        s.saved.profiles.iter().all(|p| p.profile.uuid != "mock-uuid-home-24g")
    })?;
    Ok(())
}

#[test]
fn test_network_controller_dns_validation_and_preset_update() -> TestResult {
    let services = NetworkServices::mock();
    let controller = NetworkController::new(services);
    let mut state_rx = controller.subscribe_state();
    let mut notif_rx = controller.subscribe_notifications();

    let hydrated = wait_for_state(&mut state_rx, Duration::from_secs(2), |s| s.dns.is_loaded)?;
    let target_uuid = hydrated
        .dns
        .selected_uuid
        .ok_or("Expected initial selected DNS profile")?;

    // Attempt invalid blackhole config -> error notification, is_saving resets cleanly
    controller.dispatch(AppAction::UpdateProfileDns {
        uuid: target_uuid.clone(),
        update: ProfileDnsUpdate {
            ipv4_dns: Vec::new(),
            ipv6_dns: Vec::new(),
            ignore_auto_dns: true,
            search_domains: Vec::new(),
            dns_over_tls: DnsOverTlsMode::Default,
            apply_now: false,
        },
    });
    let err = wait_for_notification(&mut notif_rx, Duration::from_secs(2), |n| {
        matches!(n, UiNotification::Error(_))
    })?;
    assert!(matches!(err, UiNotification::Error(_)));
    wait_for_state(&mut state_rx, Duration::from_secs(2), |s| !s.dns.is_saving)?;

    // Apply Cloudflare preset cleanly
    controller.dispatch(AppAction::ApplyDnsPreset {
        uuid: target_uuid.clone(),
        preset: DnsPreset::Cloudflare,
        search_domains: vec!["corp.example".to_string()],
        dns_over_tls: DnsOverTlsMode::Opportunistic,
        apply_now: false,
    });

    let updated = wait_for_state(&mut state_rx, Duration::from_secs(2), |s| {
        !s.dns.is_saving
            && s.dns
                .overview
                .selected_profile
                .as_ref()
                .is_some_and(|p| p.uuid == target_uuid && p.ipv4_dns == vec!["1.1.1.1", "1.0.0.1"])
    })?;
    let selected = updated
        .dns
        .overview
        .selected_profile
        .ok_or("Expected updated DNS profile")?;
    assert!(selected.ignore_auto_dns);
    assert_eq!(selected.dns_over_tls, DnsOverTlsMode::Opportunistic);
    assert_eq!(selected.search_domains, vec!["corp.example"]);

    Ok(())
}
