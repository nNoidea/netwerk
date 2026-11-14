#![forbid(unsafe_code)]

use netwerk::backend::types::{SavedWifiNetwork, WifiAccessPoint, WifiBand, WifiSecurity};
use netwerk::backend::{BackendError, MockNetworkBackend, WifiBackend};
use netwerk::service::WifiService;
use netwerk::ui::{ConnectionStatus, UiNotification, WifiAction, WifiController, WifiState};
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

type TestResult = Result<(), Box<dyn std::error::Error>>;

#[derive(Default)]
struct GateState {
    blocked_ssids: HashSet<String>,
    entered_ssids: HashSet<String>,
    connect_outcomes: HashMap<String, Result<(), BackendError>>,
    connect_generation: u64,
    block_scan: bool,
    scan_entered: bool,
}

struct ControlledFakeBackend {
    enabled: Mutex<bool>,
    hardware_enabled: Mutex<bool>,
    connected_ssid: Mutex<Option<String>>,
    aps: Mutex<Vec<WifiAccessPoint>>,
    scan_error: Mutex<Option<BackendError>>,
    last_scan_timeout: Mutex<Option<Duration>>,
    gate: Mutex<GateState>,
    gate_cv: Condvar,
}

impl ControlledFakeBackend {
    fn new(enabled: bool, hardware_enabled: bool) -> Self {
        let aps = vec![
            WifiAccessPoint {
                ssid: "CorpNet".to_string(),
                is_hidden: false,
                bssid: "02:00:00:00:01:01".to_string(),
                strength: 85,
                frequency: 5180,
                channel: 36,
                band: WifiBand::Band5Ghz,
                security: WifiSecurity::Wpa2Psk,
                max_bitrate_kbps: 866_000,
                is_active: false,
                is_saved: false,
            },
            WifiAccessPoint {
                ssid: "SlowNet".to_string(),
                is_hidden: false,
                bssid: "02:00:00:00:01:02".to_string(),
                strength: 75,
                frequency: 5240,
                channel: 48,
                band: WifiBand::Band5Ghz,
                security: WifiSecurity::Wpa2Psk,
                max_bitrate_kbps: 866_000,
                is_active: false,
                is_saved: false,
            },
            WifiAccessPoint {
                ssid: "FastNet".to_string(),
                is_hidden: false,
                bssid: "02:00:00:00:01:03".to_string(),
                strength: 95,
                frequency: 5220,
                channel: 44,
                band: WifiBand::Band5Ghz,
                security: WifiSecurity::Wpa2Psk,
                max_bitrate_kbps: 866_000,
                is_active: false,
                is_saved: false,
            },
        ];

        Self {
            enabled: Mutex::new(enabled),
            hardware_enabled: Mutex::new(hardware_enabled),
            connected_ssid: Mutex::new(None),
            aps: Mutex::new(aps),
            scan_error: Mutex::new(None),
            last_scan_timeout: Mutex::new(None),
            gate: Mutex::new(GateState::default()),
            gate_cv: Condvar::new(),
        }
    }

    fn set_hardware_enabled(&self, hw: bool) {
        *self
            .hardware_enabled
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = hw;
    }

    fn set_scan_error(&self, err: Option<BackendError>) {
        *self
            .scan_error
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = err;
    }

    fn last_scan_timeout(&self) -> Option<Duration> {
        *self
            .last_scan_timeout
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn push_ap(&self, ap: WifiAccessPoint) {
        self.aps
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push(ap);
    }

    fn set_connected_ssid(&self, ssid: Option<&str>) {
        *self
            .connected_ssid
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = ssid.map(str::to_string);
    }

    fn block_connect(&self, ssid: &str, outcome: Result<(), BackendError>) {
        let mut gate = self.gate.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        gate.blocked_ssids.insert(ssid.to_string());
        gate.entered_ssids.remove(ssid);
        gate.connect_outcomes.insert(ssid.to_string(), outcome);
    }

    fn wait_connect_entered(&self, ssid: &str) -> Result<(), Box<dyn std::error::Error>> {
        let mut gate = self.gate.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let deadline = std::time::Instant::now() + Duration::from_secs(2);
        while !gate.entered_ssids.contains(ssid) {
            let remaining = deadline.saturating_duration_since(std::time::Instant::now());
            if remaining.is_zero() {
                return Err(format!("Timed out waiting for connect('{ssid}') to enter backend").into());
            }
            let (next, _) = self
                .gate_cv
                .wait_timeout(gate, remaining)
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            gate = next;
        }
        Ok(())
    }

    fn release_connect(&self, ssid: &str) {
        let mut gate = self.gate.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        gate.blocked_ssids.remove(ssid);
        self.gate_cv.notify_all();
    }

    fn block_scan(&self) {
        let mut gate = self.gate.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        gate.block_scan = true;
        gate.scan_entered = false;
    }

    fn wait_scan_entered(&self) -> Result<(), Box<dyn std::error::Error>> {
        let mut gate = self.gate.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let deadline = std::time::Instant::now() + Duration::from_secs(2);
        while !gate.scan_entered {
            let remaining = deadline.saturating_duration_since(std::time::Instant::now());
            if remaining.is_zero() {
                return Err("Timed out waiting for scan to enter backend".into());
            }
            let (next, _) = self
                .gate_cv
                .wait_timeout(gate, remaining)
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            gate = next;
        }
        Ok(())
    }

    fn release_scan(&self) {
        let mut gate = self.gate.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        gate.block_scan = false;
        self.gate_cv.notify_all();
    }
}

impl WifiBackend for ControlledFakeBackend {
    fn is_wifi_enabled(&self) -> Result<bool, BackendError> {
        Ok(*self.enabled.lock().unwrap_or_else(std::sync::PoisonError::into_inner))
    }

    fn set_wifi_enabled(&self, enabled: bool) -> Result<(), BackendError> {
        if enabled && !self.is_wifi_hardware_enabled()? {
            return Err(BackendError::HardwareDisabled);
        }
        *self.enabled.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = enabled;
        if !enabled {
            *self
                .connected_ssid
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner) = None;
        }
        Ok(())
    }

    fn is_wifi_hardware_enabled(&self) -> Result<bool, BackendError> {
        Ok(*self
            .hardware_enabled
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner))
    }

    fn scan_wifi(&self) -> Result<(), BackendError> {
        if let Some(err) = self
            .scan_error
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
        {
            return Err(err);
        }

        let mut gate = self.gate.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        gate.scan_entered = true;
        self.gate_cv.notify_all();
        while gate.block_scan {
            let (next, _) = self
                .gate_cv
                .wait_timeout(gate, Duration::from_secs(2))
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            gate = next;
        }
        Ok(())
    }

    fn scan_wifi_and_wait(&self, timeout: Duration) -> Result<(), BackendError> {
        *self
            .last_scan_timeout
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(timeout);
        self.scan_wifi()
    }

    fn get_last_scan_time(&self) -> Result<i64, BackendError> {
        Ok(100)
    }

    fn get_wifi_access_points(&self) -> Result<Vec<WifiAccessPoint>, BackendError> {
        if !self.is_wifi_enabled()? {
            return Ok(Vec::new());
        }
        let connected = self
            .connected_ssid
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        let mut aps = self
            .aps
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        for ap in &mut aps {
            ap.is_active = connected.as_deref() == Some(ap.ssid.as_str());
        }
        Ok(aps)
    }

    fn connect_wifi(&self, ssid: &str, _password: Option<&str>) -> Result<(), BackendError> {
        let mut gate = self.gate.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        gate.connect_generation += 1;
        let my_gen = gate.connect_generation;
        gate.entered_ssids.insert(ssid.to_string());
        self.gate_cv.notify_all();

        let deadline = std::time::Instant::now() + Duration::from_secs(3);
        while gate.blocked_ssids.contains(ssid) {
            let remaining = deadline.saturating_duration_since(std::time::Instant::now());
            if remaining.is_zero() {
                break;
            }
            let (next, _) = self
                .gate_cv
                .wait_timeout(gate, remaining)
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            gate = next;
        }
        let outcome = gate.connect_outcomes.get(ssid).cloned().unwrap_or(Ok(()));
        let is_latest = gate.connect_generation == my_gen;
        drop(gate);

        outcome?;
        if is_latest && self.is_wifi_enabled()? {
            *self
                .connected_ssid
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(ssid.to_string());
        }
        Ok(())
    }

    fn disconnect_wifi(&self) -> Result<(), BackendError> {
        *self
            .connected_ssid
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = None;
        Ok(())
    }

    fn forget_wifi(&self, _ssid: &str) -> Result<(), BackendError> {
        Ok(())
    }

    fn get_saved_wifi_networks(&self) -> Result<Vec<SavedWifiNetwork>, BackendError> {
        Ok(Vec::new())
    }

    fn update_saved_wifi_autoconnect(&self, _uuid: &str, _autoconnect: bool) -> Result<(), BackendError> {
        Ok(())
    }

    fn delete_saved_network(&self, _uuid: &str) -> Result<(), BackendError> {
        Ok(())
    }
}

async fn recv_state(
    rx: &mut tokio::sync::mpsc::UnboundedReceiver<WifiState>,
    label: &str,
) -> Result<WifiState, Box<dyn std::error::Error>> {
    let state = tokio::time::timeout(Duration::from_secs(3), rx.recv())
        .await
        .map_err(|_| format!("Timeout waiting for state: {label}"))?
        .ok_or_else(|| format!("State channel closed while waiting for: {label}"))?;
    Ok(state)
}

#[test]
fn test_wifi_controller_initial_state() -> TestResult {
    let mock = Arc::new(MockNetworkBackend::new());
    let service = Arc::new(WifiService::new(mock));
    let (controller, mut state_rx, _notify_rx) = WifiController::new(service);

    let state = controller.current_state();
    assert!(state.is_wifi_enabled);
    assert!(state.is_hardware_enabled);
    assert!(!state.access_points.is_empty());

    // Initially mock is connected to synthetic "Example-WiFi-5G"
    assert_eq!(
        state.connection_status,
        ConnectionStatus::Connected {
            ssid: "Example-WiFi-5G".to_string(),
        }
    );

    // Verify channel has not dropped
    assert!(state_rx.try_recv().is_err());
    Ok(())
}

#[tokio::test]
async fn test_wifi_controller_connect_flow() -> TestResult {
    let mock = Arc::new(MockNetworkBackend::new());
    let service = Arc::new(WifiService::new(mock));
    let (controller, mut state_rx, _notify_rx) = WifiController::new(service);

    controller.dispatch(WifiAction::Connect {
        ssid: "Home-WiFi-2.4G".to_string(),
        password: Some("pwd123".to_string()),
    });

    let state_connecting = recv_state(&mut state_rx, "Connecting").await?;
    assert_eq!(
        state_connecting.connection_status,
        ConnectionStatus::Connecting {
            ssid: "Home-WiFi-2.4G".to_string()
        }
    );

    let state_connected = recv_state(&mut state_rx, "Connected").await?;
    assert_eq!(
        state_connected.connection_status,
        ConnectionStatus::Connected {
            ssid: "Home-WiFi-2.4G".to_string()
        }
    );
    assert!(state_connected
        .access_points
        .iter()
        .any(|ap| ap.ssid == "Home-WiFi-2.4G" && ap.is_active));
    Ok(())
}

#[tokio::test]
async fn test_wifi_controller_disconnect_flow() -> TestResult {
    let mock = Arc::new(MockNetworkBackend::new());
    let service = Arc::new(WifiService::new(mock));
    let (controller, mut state_rx, _notify_rx) = WifiController::new(service);

    controller.dispatch(WifiAction::Disconnect);

    let state_disconnecting = recv_state(&mut state_rx, "Disconnecting").await?;
    assert!(matches!(
        state_disconnecting.connection_status,
        ConnectionStatus::Disconnecting { .. }
    ));

    let state_disconnected = recv_state(&mut state_rx, "Disconnected").await?;
    assert_eq!(state_disconnected.connection_status, ConnectionStatus::Disconnected);
    assert!(!state_disconnected.access_points.iter().any(|ap| ap.is_active));
    Ok(())
}

#[tokio::test]
async fn test_wifi_controller_toggle_power_flow() -> TestResult {
    let mock = Arc::new(MockNetworkBackend::new());
    let service = Arc::new(WifiService::new(mock));
    let (controller, mut state_rx, _notify_rx) = WifiController::new(service);

    controller.dispatch(WifiAction::TogglePower(false));

    let state_off = recv_state(&mut state_rx, "disabled state").await?;
    assert!(!state_off.is_wifi_enabled);
    assert_eq!(state_off.connection_status, ConnectionStatus::Disconnected);
    assert!(state_off.access_points.is_empty());
    Ok(())
}

#[tokio::test]
async fn test_controller_toggle_power_off_cancels_inflight_connect() -> TestResult {
    let backend = Arc::new(ControlledFakeBackend::new(true, true));
    backend.block_connect("CorpNet", Ok(()));
    let service = Arc::new(WifiService::new(
        Arc::clone(&backend) as Arc<dyn netwerk::backend::WifiBackend>
    ));
    let (controller, mut state_rx, _notify_rx) = WifiController::new(service);

    controller.dispatch(WifiAction::Connect {
        ssid: "CorpNet".to_string(),
        password: Some("secret123".to_string()),
    });

    let connecting = recv_state(&mut state_rx, "Connecting").await?;
    assert_eq!(
        connecting.connection_status,
        ConnectionStatus::Connecting {
            ssid: "CorpNet".to_string(),
        }
    );
    backend.wait_connect_entered("CorpNet")?;

    controller.dispatch(WifiAction::TogglePower(false));
    let disabled = recv_state(&mut state_rx, "TogglePower(false)").await?;
    assert!(!disabled.is_wifi_enabled);
    assert_eq!(disabled.connection_status, ConnectionStatus::Disconnected);

    tokio::time::sleep(Duration::from_millis(50)).await;
    backend.release_connect("CorpNet");
    tokio::time::sleep(Duration::from_millis(150)).await;

    while let Ok(late_state) = state_rx.try_recv() {
        assert!(
            !late_state.is_wifi_enabled,
            "Stale connect must not re-enable Wi-Fi: {late_state:?}"
        );
        assert_eq!(
            late_state.connection_status,
            ConnectionStatus::Disconnected,
            "Stale connect must not overwrite Disconnected after TogglePower(false)"
        );
    }

    let final_state = controller.current_state();
    assert!(!final_state.is_wifi_enabled);
    assert_eq!(final_state.connection_status, ConnectionStatus::Disconnected);
    Ok(())
}

#[tokio::test]
async fn test_controller_newer_connect_supersedes_slow_connect() -> TestResult {
    let backend = Arc::new(ControlledFakeBackend::new(true, true));
    backend.block_connect("SlowNet", Ok(()));
    let service = Arc::new(WifiService::new(
        Arc::clone(&backend) as Arc<dyn netwerk::backend::WifiBackend>
    ));
    let (controller, mut state_rx, mut notify_rx) = WifiController::new(service);

    controller.dispatch(WifiAction::Connect {
        ssid: "SlowNet".to_string(),
        password: Some("secret123".to_string()),
    });
    let first_connecting = recv_state(&mut state_rx, "SlowNet Connecting").await?;
    assert_eq!(
        first_connecting.connection_status,
        ConnectionStatus::Connecting {
            ssid: "SlowNet".to_string(),
        }
    );
    backend.wait_connect_entered("SlowNet")?;

    controller.dispatch(WifiAction::Connect {
        ssid: "FastNet".to_string(),
        password: Some("secret123".to_string()),
    });
    let second_connecting = recv_state(&mut state_rx, "FastNet Connecting").await?;
    assert_eq!(
        second_connecting.connection_status,
        ConnectionStatus::Connecting {
            ssid: "FastNet".to_string(),
        }
    );
    let fast_connected = recv_state(&mut state_rx, "FastNet Connected").await?;
    assert_eq!(
        fast_connected.connection_status,
        ConnectionStatus::Connected {
            ssid: "FastNet".to_string(),
        }
    );

    backend.release_connect("SlowNet");
    tokio::time::sleep(Duration::from_millis(150)).await;

    while let Ok(late_state) = state_rx.try_recv() {
        assert_eq!(
            late_state.connection_status,
            ConnectionStatus::Connected {
                ssid: "FastNet".to_string(),
            },
            "SlowNet completion must not clobber newer FastNet connection"
        );
    }
    assert!(notify_rx.try_recv().is_err());
    assert_eq!(
        controller.current_state().connection_status,
        ConnectionStatus::Connected {
            ssid: "FastNet".to_string(),
        }
    );
    Ok(())
}

#[tokio::test]
async fn test_controller_disconnect_cancels_inflight_connect() -> TestResult {
    let backend = Arc::new(ControlledFakeBackend::new(true, true));
    backend.block_connect("SlowNet", Ok(()));
    let service = Arc::new(WifiService::new(
        Arc::clone(&backend) as Arc<dyn netwerk::backend::WifiBackend>
    ));
    let (controller, mut state_rx, _notify_rx) = WifiController::new(service);

    controller.dispatch(WifiAction::Connect {
        ssid: "SlowNet".to_string(),
        password: Some("secret123".to_string()),
    });
    let _ = recv_state(&mut state_rx, "Connecting").await?;
    backend.wait_connect_entered("SlowNet")?;

    controller.dispatch(WifiAction::Disconnect);
    let _ = recv_state(&mut state_rx, "Disconnecting").await?;
    let disconnected = recv_state(&mut state_rx, "Disconnected").await?;
    assert_eq!(disconnected.connection_status, ConnectionStatus::Disconnected);

    backend.release_connect("SlowNet");
    tokio::time::sleep(Duration::from_millis(150)).await;

    assert_eq!(
        controller.current_state().connection_status,
        ConnectionStatus::Disconnected
    );
    Ok(())
}

#[tokio::test]
async fn test_controller_sync_quick_state_updates_hardware_switch_while_wifi_off() -> TestResult {
    let backend = Arc::new(ControlledFakeBackend::new(false, true));
    let service = Arc::new(WifiService::new(
        Arc::clone(&backend) as Arc<dyn netwerk::backend::WifiBackend>
    ));
    let (controller, mut state_rx, _notify_rx) = WifiController::new(service);

    assert!(!controller.current_state().is_wifi_enabled);
    assert!(controller.current_state().is_hardware_enabled);

    backend.set_hardware_enabled(false);
    controller.dispatch(WifiAction::SyncQuickState);

    let updated = recv_state(&mut state_rx, "hardware switch off while wifi off").await?;
    assert!(!updated.is_wifi_enabled);
    assert!(!updated.is_hardware_enabled);

    backend.set_hardware_enabled(true);
    controller.dispatch(WifiAction::SyncQuickState);

    let restored = recv_state(&mut state_rx, "hardware switch restored while wifi off").await?;
    assert!(!restored.is_wifi_enabled);
    assert!(restored.is_hardware_enabled);
    Ok(())
}

#[tokio::test]
async fn test_controller_hardware_scan_failure_emits_error_and_updates_rfkill() -> TestResult {
    let backend = Arc::new(ControlledFakeBackend::new(true, true));
    backend.set_scan_error(Some(BackendError::HardwareDisabled));
    let service = Arc::new(WifiService::new(
        Arc::clone(&backend) as Arc<dyn netwerk::backend::WifiBackend>
    ));
    let (controller, mut state_rx, mut notify_rx) = WifiController::new(service);

    controller.dispatch(WifiAction::RequestHardwareScan);

    let _scanning = recv_state(&mut state_rx, "is_scanning = true").await?;
    let settled = recv_state(&mut state_rx, "scan failure settled").await?;
    assert!(!settled.is_scanning);
    assert!(!settled.is_hardware_enabled);

    let notif = tokio::time::timeout(Duration::from_secs(2), notify_rx.recv())
        .await
        .map_err(|_| "Timed out waiting for error notification on failed hardware scan")?
        .ok_or("Notification channel closed")?;
    assert!(matches!(notif, UiNotification::Error(_)));
    Ok(())
}

#[tokio::test]
async fn test_controller_toggle_power_off_discards_stale_scan_results() -> TestResult {
    let backend = Arc::new(ControlledFakeBackend::new(true, true));
    backend.block_scan();
    let service = Arc::new(WifiService::new(
        Arc::clone(&backend) as Arc<dyn netwerk::backend::WifiBackend>
    ));
    let (controller, mut state_rx, _notify_rx) = WifiController::new(service);

    controller.dispatch(WifiAction::RequestHardwareScan);
    let scanning = recv_state(&mut state_rx, "is_scanning = true").await?;
    assert!(scanning.is_scanning);
    backend.wait_scan_entered()?;

    controller.dispatch(WifiAction::TogglePower(false));
    let off = recv_state(&mut state_rx, "TogglePower(false)").await?;
    assert!(!off.is_wifi_enabled);
    assert!(off.access_points.is_empty());

    tokio::time::sleep(Duration::from_millis(50)).await;
    backend.release_scan();
    tokio::time::sleep(Duration::from_millis(150)).await;

    let final_state = controller.current_state();
    assert!(!final_state.is_wifi_enabled);
    assert!(!final_state.is_scanning);
    assert!(final_state.access_points.is_empty());
    Ok(())
}

struct GateSyncBackend {
    inner: Arc<netwerk::backend::MockNetworkBackend>,
    state: Mutex<(bool, bool)>, // (block_ap_reads, entered)
    cv: Condvar,
}

impl GateSyncBackend {
    fn new() -> Self {
        Self {
            inner: Arc::new(netwerk::backend::MockNetworkBackend::new()),
            state: Mutex::new((false, false)),
            cv: Condvar::new(),
        }
    }

    fn arm_block(&self) {
        let mut guard = self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        *guard = (true, false);
    }

    fn wait_entered(&self) -> Result<(), Box<dyn std::error::Error>> {
        let mut guard = self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let deadline = std::time::Instant::now() + Duration::from_secs(2);
        while !guard.1 {
            let remaining = deadline.saturating_duration_since(std::time::Instant::now());
            if remaining.is_zero() {
                return Err("Timed out waiting for SyncQuickState worker to enter backend".into());
            }
            let (next, _) = self
                .cv
                .wait_timeout(guard, remaining)
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            guard = next;
        }
        Ok(())
    }

    fn release(&self) {
        let mut guard = self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.0 = false;
        self.cv.notify_all();
    }
}

impl WifiBackend for GateSyncBackend {
    fn is_wifi_enabled(&self) -> Result<bool, BackendError> {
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
        {
            let mut guard = self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            guard.1 = true;
            self.cv.notify_all();
            while guard.0 {
                let (next, _) = self
                    .cv
                    .wait_timeout(guard, Duration::from_secs(2))
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                guard = next;
            }
        }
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

#[tokio::test]
async fn test_controller_sync_quick_state_is_nonblocking_and_skips_redundant_emits() -> TestResult {
    let backend = Arc::new(GateSyncBackend::new());
    let service = Arc::new(WifiService::new(Arc::clone(&backend) as Arc<dyn WifiBackend>));
    let (controller, mut state_rx, _notify_rx) = WifiController::new(service);

    // 1. Dispatching SyncQuickState must return immediately off-thread while backend is busy
    backend.arm_block();
    let releaser_backend = Arc::clone(&backend);
    let releaser = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(80));
        releaser_backend.release();
    });

    let t0 = std::time::Instant::now();
    controller.dispatch(WifiAction::SyncQuickState);
    let dispatch_elapsed = t0.elapsed();

    assert!(
        dispatch_elapsed < Duration::from_millis(30),
        "WifiAction::SyncQuickState must never block the GTK/caller thread (took {:?})",
        dispatch_elapsed
    );

    backend.wait_entered()?;
    let _ = releaser.join();
    tokio::time::sleep(Duration::from_millis(40)).await;

    // 2. When Wi-Fi state & AP list did not change, SyncQuickState must NOT emit redundant state
    assert!(
        state_rx.try_recv().is_err(),
        "SyncQuickState must not emit Wi-Fi state when nothing changed"
    );

    // 3. When active connection changes externally, SyncQuickState MUST emit the new state
    backend.inner.disconnect_wifi()?;
    controller.dispatch(WifiAction::SyncQuickState);
    let updated = recv_state(&mut state_rx, "external disconnect detected by quick sync").await?;
    assert_eq!(updated.connection_status, ConnectionStatus::Disconnected);

    Ok(())
}

#[tokio::test]
async fn test_controller_hardware_scan_uses_timeout_above_nm_cooldown() -> TestResult {
    let backend = Arc::new(ControlledFakeBackend::new(true, true));
    let service = Arc::new(WifiService::new(
        Arc::clone(&backend) as Arc<dyn netwerk::backend::WifiBackend>
    ));
    let (controller, mut state_rx, _notify_rx) = WifiController::new(service);

    controller.dispatch(WifiAction::RequestHardwareScan);

    let scanning = recv_state(&mut state_rx, "hardware scan started").await?;
    assert!(scanning.is_scanning);
    let settled = recv_state(&mut state_rx, "hardware scan settled").await?;
    assert!(!settled.is_scanning);

    let used_timeout = backend
        .last_scan_timeout()
        .ok_or("scan_wifi_and_wait was not invoked")?;
    assert!(
        used_timeout >= Duration::from_secs(15),
        "hardware scan timeout ({used_timeout:?}) must exceed NetworkManager's ~10s inter-scan cooldown"
    );

    Ok(())
}

#[tokio::test]
async fn test_controller_hardware_scan_timeout_refreshes_cached_aps_without_error_toast() -> TestResult {
    let backend = Arc::new(ControlledFakeBackend::new(true, true));
    let service = Arc::new(WifiService::new(
        Arc::clone(&backend) as Arc<dyn netwerk::backend::WifiBackend>
    ));
    let (controller, mut state_rx, mut notify_rx) = WifiController::new(service);

    backend.set_scan_error(Some(BackendError::Timeout));
    backend.push_ap(WifiAccessPoint {
        ssid: "Example-WiFi-5G".to_string(),
        is_hidden: false,
        bssid: "02:00:00:00:01:04".to_string(),
        strength: 88,
        frequency: 5180,
        channel: 36,
        band: WifiBand::Band5Ghz,
        security: WifiSecurity::Wpa2Psk,
        max_bitrate_kbps: 866_000,
        is_active: false,
        is_saved: false,
    });
    backend.set_connected_ssid(Some("Example-WiFi-5G"));

    controller.dispatch(WifiAction::RequestHardwareScan);

    let scanning = recv_state(&mut state_rx, "hardware scan started").await?;
    assert!(scanning.is_scanning);
    let settled = recv_state(&mut state_rx, "hardware scan settled after timeout").await?;
    assert!(!settled.is_scanning);
    assert!(
        settled.access_points.iter().any(|ap| ap.ssid == "Example-WiFi-5G"),
        "scan timeout should still refresh cached APs"
    );
    assert_eq!(
        settled.connection_status,
        ConnectionStatus::Connected {
            ssid: "Example-WiFi-5G".to_string(),
        }
    );

    assert!(
        tokio::time::timeout(Duration::from_millis(120), notify_rx.recv())
            .await
            .is_err(),
        "throttled/timed-out hardware scan should not emit an error toast notification"
    );

    Ok(())
}
