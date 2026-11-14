#![forbid(unsafe_code)]

use super::state::{
    AppAction, AppState, ConnectionStatus, DnsState, EthernetState, SavedState, UiNotification, WifiAction, WifiState,
};
use crate::service::{
    CancellationToken, EthernetServiceError, NetworkServices, ProfileDnsConfig, SavedConnectionKind, SavedProfileItem,
    ServiceError, WifiService, DEFAULT_WIFI_SCAN_TIMEOUT,
};
use std::collections::HashMap;
use std::sync::{Arc, Mutex, Weak};
use std::time::Duration;
use tokio::sync::mpsc::{unbounded_channel, UnboundedReceiver, UnboundedSender};

// ─────────────────────────────────────────────────────────────────────────────
// Shared Cancellation & Transition Infrastructure (SSOT)
// ─────────────────────────────────────────────────────────────────────────────

struct WifiCancellationSlots {
    power: Mutex<Option<CancellationToken>>,
    scan: Mutex<Option<CancellationToken>>,
    connection: Mutex<Option<CancellationToken>>,
    sync: Mutex<Option<CancellationToken>>,
}

impl Default for WifiCancellationSlots {
    fn default() -> Self {
        Self {
            power: Mutex::new(None),
            scan: Mutex::new(None),
            connection: Mutex::new(None),
            sync: Mutex::new(None),
        }
    }
}

fn cancel_slot_token(slot: &Mutex<Option<CancellationToken>>) {
    if let Some(old) = crate::lock_mutex(slot).take() {
        old.cancel();
    }
}

fn replace_slot_token(slot: &Mutex<Option<CancellationToken>>) -> CancellationToken {
    let token = CancellationToken::new();
    if let Some(old) = crate::lock_mutex(slot).replace(token.clone()) {
        old.cancel();
    }
    token
}

fn replace_keyed_token(map: &Mutex<HashMap<String, CancellationToken>>, key: &str) -> CancellationToken {
    let token = CancellationToken::new();
    if let Some(old) = crate::lock_mutex(map).insert(key.to_string(), token.clone()) {
        old.cancel();
    }
    token
}

fn cancel_keyed_token(map: &Mutex<HashMap<String, CancellationToken>>, key: &str) {
    if let Some(old) = crate::lock_mutex(map).remove(key) {
        old.cancel();
    }
}

trait WifiStatePort: Send + Sync {
    fn read_wifi(&self) -> WifiState;
    fn update_wifi<R>(&self, f: impl FnOnce(&mut WifiState) -> R) -> R;
    fn emit_wifi(&self);
    fn push_notification(&self, notification: UiNotification);
    fn on_wifi_profile_side_effect(&self) {}
}

struct WifiActionRunner<P: WifiStatePort + 'static> {
    service: Arc<WifiService>,
    port: Arc<P>,
    slots: WifiCancellationSlots,
}

impl<P: WifiStatePort + 'static> WifiActionRunner<P> {
    fn new(service: Arc<WifiService>, port: Arc<P>) -> Arc<Self> {
        Arc::new(Self {
            service,
            port,
            slots: WifiCancellationSlots::default(),
        })
    }

    fn dispatch(self: &Arc<Self>, action: WifiAction) {
        match action {
            WifiAction::TogglePower(enabled) => self.handle_toggle_power(enabled),
            WifiAction::Connect { ssid, password } => self.handle_connect(ssid, password),
            WifiAction::Disconnect => self.handle_disconnect(),
            WifiAction::Forget(ssid) => self.handle_forget(ssid),
            WifiAction::SyncQuickState => self.spawn_sync_quick_state(),
            WifiAction::RequestHardwareScan => self.handle_request_hardware_scan(),
        }
    }

    fn handle_toggle_power(self: &Arc<Self>, enabled: bool) {
        let token = replace_slot_token(&self.slots.power);
        cancel_slot_token(&self.slots.sync);
        if !enabled {
            cancel_slot_token(&self.slots.scan);
            cancel_slot_token(&self.slots.connection);
        }

        self.port.update_wifi(|state| {
            state.is_wifi_enabled = enabled;
            if !enabled {
                state.connection_status = ConnectionStatus::Disconnected;
                state.access_points.clear();
                state.is_scanning = false;
            } else {
                state.is_scanning = true;
            }
        });
        self.port.emit_wifi();

        let runner = Arc::clone(self);
        let service = Arc::clone(&self.service);
        let worker_token = token.clone();

        std::thread::spawn(move || {
            let result =
                service.set_wifi_enabled_and_wait_with_cancel(enabled, Duration::from_secs(4), Some(worker_token));

            if token.is_cancelled() {
                return;
            }

            match result {
                Ok(()) => {
                    if enabled {
                        runner.handle_sync_quick_state();
                        runner.handle_request_hardware_scan();
                    } else {
                        runner.port.on_wifi_profile_side_effect();
                    }
                }
                Err(ServiceError::Cancelled) => {}
                Err(err) => {
                    let actual_enabled = service.is_wifi_enabled().unwrap_or(!enabled);
                    let actual_hw_enabled = service
                        .is_wifi_hardware_enabled()
                        .unwrap_or(!matches!(err, ServiceError::HardwareDisabled));
                    let aborted = runner.port.update_wifi(|state| {
                        if token.is_cancelled() {
                            return true;
                        }
                        state.is_wifi_enabled = actual_enabled;
                        state.is_hardware_enabled = actual_hw_enabled;
                        state.is_scanning = false;
                        false
                    });
                    if !aborted {
                        runner.port.emit_wifi();
                        runner
                            .port
                            .push_notification(UiNotification::Error(format!("Failed to toggle Wi-Fi: {err}")));
                    }
                }
            }
        });
    }

    fn handle_connect(self: &Arc<Self>, ssid: String, password: Option<String>) {
        cancel_slot_token(&self.slots.scan);
        cancel_slot_token(&self.slots.sync);
        let token = replace_slot_token(&self.slots.connection);

        eprintln!(
            "[{}] [CONTROLLER] Connect dispatched for SSID: {:?}",
            crate::log_ts(),
            ssid
        );

        self.port.update_wifi(|state| {
            state.connection_status = ConnectionStatus::Connecting { ssid: ssid.clone() };
            state.is_scanning = false;
        });
        self.port.emit_wifi();

        let runner = Arc::clone(self);
        let service = Arc::clone(&self.service);

        std::thread::spawn(move || {
            let start_time = std::time::Instant::now();
            let result = service.connect_and_wait(&ssid, password.as_deref());

            eprintln!(
                "[{}] [CONTROLLER] service.connect_and_wait finished in {:.2?} -> Result: {:?}",
                crate::log_ts(),
                start_time.elapsed(),
                result
            );

            if token.is_cancelled() {
                return;
            }

            match result {
                Ok(()) => {
                    let fresh_aps = service.get_cached_access_points().unwrap_or_default();
                    let aborted = runner.port.update_wifi(|state| {
                        if token.is_cancelled() || !state.is_wifi_enabled {
                            return true;
                        }
                        state.connection_status = ConnectionStatus::Connected { ssid };
                        state.access_points = fresh_aps;
                        state.is_scanning = false;
                        false
                    });
                    if aborted {
                        return;
                    }
                    runner.port.emit_wifi();
                    runner.port.on_wifi_profile_side_effect();
                    eprintln!(
                        "[{}] [CONTROLLER] Fast-path connected state emitted instantly!",
                        crate::log_ts()
                    );
                    runner.handle_request_hardware_scan();
                }
                Err(err) => {
                    eprintln!(
                        "[{}] [CONTROLLER] Connection failed for {:?}: {}",
                        crate::log_ts(),
                        ssid,
                        err
                    );
                    let fresh_aps = service.get_cached_access_points().unwrap_or_default();
                    let aborted = runner.port.update_wifi(|state| {
                        if token.is_cancelled() {
                            return true;
                        }
                        state.connection_status = ConnectionStatus::Disconnected;
                        state.access_points = fresh_aps;
                        state.is_scanning = false;
                        false
                    });
                    if !aborted {
                        runner.port.emit_wifi();
                        runner
                            .port
                            .push_notification(UiNotification::Error(format!("Failed to connect to {ssid}: {err}")));
                    }
                }
            }
        });
    }

    fn handle_disconnect(self: &Arc<Self>) {
        cancel_slot_token(&self.slots.sync);
        let token = replace_slot_token(&self.slots.connection);
        let active_ssid = {
            let state = self.port.read_wifi();
            match &state.connection_status {
                ConnectionStatus::Connected { ssid } => ssid.clone(),
                _ => state
                    .active_access_point()
                    .map(|ap| ap.ssid.clone())
                    .unwrap_or_default(),
            }
        };

        eprintln!(
            "[{}] [CONTROLLER] Disconnect dispatched for active SSID: {:?}",
            crate::log_ts(),
            active_ssid
        );

        self.port.update_wifi(|state| {
            state.connection_status = ConnectionStatus::Disconnecting {
                ssid: active_ssid.clone(),
            };
        });
        self.port.emit_wifi();

        let runner = Arc::clone(self);
        let service = Arc::clone(&self.service);

        std::thread::spawn(move || {
            let result = service.disconnect_and_wait();
            if token.is_cancelled() {
                return;
            }
            match result {
                Ok(()) => {
                    let fresh_aps = service.get_cached_access_points().unwrap_or_default();
                    let aborted = runner.port.update_wifi(|state| {
                        if token.is_cancelled() {
                            return true;
                        }
                        state.connection_status = ConnectionStatus::Disconnected;
                        state.access_points = fresh_aps;
                        false
                    });
                    if aborted {
                        return;
                    }
                    runner.port.emit_wifi();
                    runner.port.on_wifi_profile_side_effect();
                    if !active_ssid.is_empty() {
                        runner
                            .port
                            .push_notification(UiNotification::Info(format!("Disconnected from {active_ssid}")));
                    }
                }
                Err(err) => {
                    runner.handle_sync_quick_state();
                    runner
                        .port
                        .push_notification(UiNotification::Error(format!("Failed to disconnect: {err}")));
                }
            }
        });
    }

    fn handle_forget(self: &Arc<Self>, ssid: String) {
        cancel_slot_token(&self.slots.sync);
        eprintln!(
            "[{}] [CONTROLLER] Forget dispatched for SSID: {:?}",
            crate::log_ts(),
            ssid
        );

        let runner = Arc::clone(self);
        let service = Arc::clone(&self.service);

        std::thread::spawn(move || match service.forget_wifi(&ssid) {
            Ok(()) => {
                let fresh_aps = service.get_cached_access_points().unwrap_or_default();
                runner.port.update_wifi(|state| {
                    state.access_points = fresh_aps;
                });
                runner.port.emit_wifi();
                runner.port.on_wifi_profile_side_effect();
                runner
                    .port
                    .push_notification(UiNotification::Info(format!("Forgotten network {ssid}")));
            }
            Err(err) => {
                runner
                    .port
                    .push_notification(UiNotification::Error(format!("Failed to forget network: {err}")));
            }
        });
    }

    fn spawn_sync_quick_state(self: &Arc<Self>) {
        let token = replace_slot_token(&self.slots.sync);
        let runner = Arc::clone(self);
        std::thread::spawn(move || {
            if runner.sync_quick_state_with_token(Some(&token)) && !token.is_cancelled() {
                runner.port.emit_wifi();
            }
        });
    }

    fn handle_sync_quick_state(&self) {
        if self.sync_quick_state_silent() {
            self.port.emit_wifi();
        }
    }

    fn sync_quick_state_silent(&self) -> bool {
        self.sync_quick_state_with_token(None)
    }

    fn sync_quick_state_with_token(&self, token: Option<&CancellationToken>) -> bool {
        if token.is_some_and(CancellationToken::is_cancelled) {
            return false;
        }
        let is_enabled = self.service.is_wifi_enabled().unwrap_or(false);
        let is_hw_enabled = self.service.is_wifi_hardware_enabled().unwrap_or(true);
        if token.is_some_and(CancellationToken::is_cancelled) {
            return false;
        }

        if !is_enabled {
            return self.port.update_wifi(|state| {
                if token.is_some_and(CancellationToken::is_cancelled) {
                    return false;
                }
                let changed = !state.is_loaded
                    || state.is_wifi_enabled
                    || state.is_hardware_enabled != is_hw_enabled
                    || state.is_scanning
                    || !state.access_points.is_empty()
                    || state.connection_status != ConnectionStatus::Disconnected;
                if changed {
                    state.is_loaded = true;
                    state.is_wifi_enabled = false;
                    state.is_hardware_enabled = is_hw_enabled;
                    state.connection_status = ConnectionStatus::Disconnected;
                    state.access_points.clear();
                    state.is_scanning = false;
                }
                changed
            });
        }

        let aps = self.service.get_cached_access_points().unwrap_or_default();
        if token.is_some_and(CancellationToken::is_cancelled) {
            return false;
        }
        let detected_active_ssid = aps.iter().find(|ap| ap.is_active).map(|ap| ap.ssid.clone());

        self.port.update_wifi(|state| {
            if token.is_some_and(CancellationToken::is_cancelled) {
                return false;
            }
            let next_status = match &state.connection_status {
                ConnectionStatus::Connecting { .. } | ConnectionStatus::Disconnecting { .. } => {
                    state.connection_status.clone()
                }
                _ => match detected_active_ssid {
                    Some(ssid) => ConnectionStatus::Connected { ssid },
                    None => ConnectionStatus::Disconnected,
                },
            };
            let changed = !state.is_loaded
                || state.is_wifi_enabled != is_enabled
                || state.is_hardware_enabled != is_hw_enabled
                || state.access_points != aps
                || state.connection_status != next_status;
            if changed {
                state.is_loaded = true;
                state.is_wifi_enabled = is_enabled;
                state.is_hardware_enabled = is_hw_enabled;
                state.access_points = aps;
                state.connection_status = next_status;
            }
            changed
        })
    }

    fn handle_request_hardware_scan(self: &Arc<Self>) {
        if !self.service.is_wifi_enabled().unwrap_or(false) {
            return;
        }

        let token = replace_slot_token(&self.slots.scan);

        self.port.update_wifi(|state| {
            state.is_scanning = true;
        });
        self.port.emit_wifi();

        let runner = Arc::clone(self);
        let service = Arc::clone(&self.service);
        let worker_token = token.clone();

        std::thread::spawn(move || {
            let result =
                match service.scan_and_get_access_points_with_cancel(DEFAULT_WIFI_SCAN_TIMEOUT, Some(worker_token)) {
                    Ok(aps) => Ok(aps),
                    Err(ServiceError::Timeout) => {
                        if token.is_cancelled() {
                            return;
                        }
                        // NetworkManager throttles/coalesces back-to-back scans (~10s cooldown) while
                        // RequestScan itself succeeds; refresh cached APs without surfacing an error toast.
                        service.get_cached_access_points()
                    }
                    Err(err) => Err(err),
                };

            if token.is_cancelled() {
                return;
            }

            match result {
                Ok(aps) => {
                    let updated = runner.port.update_wifi(|state| {
                        if token.is_cancelled() || !state.is_wifi_enabled {
                            return false;
                        }
                        if let Some(ssid) = aps.iter().find(|ap| ap.is_active).map(|ap| ap.ssid.clone()) {
                            if !matches!(state.connection_status, ConnectionStatus::Connecting { .. }) {
                                state.connection_status = ConnectionStatus::Connected { ssid };
                            }
                        }
                        state.access_points = aps;
                        state.is_scanning = false;
                        true
                    });
                    if updated {
                        runner.port.emit_wifi();
                    }
                }
                Err(ServiceError::Cancelled) => {
                    let updated = runner.port.update_wifi(|state| {
                        if token.is_cancelled() {
                            return false;
                        }
                        state.is_scanning = false;
                        true
                    });
                    if updated {
                        runner.port.emit_wifi();
                    }
                }
                Err(ServiceError::HardwareDisabled) => {
                    let updated = runner.port.update_wifi(|state| {
                        if token.is_cancelled() {
                            return false;
                        }
                        state.is_scanning = false;
                        state.is_hardware_enabled = false;
                        true
                    });
                    if updated {
                        runner.port.emit_wifi();
                        runner
                            .port
                            .push_notification(UiNotification::Error(ServiceError::HardwareDisabled.to_string()));
                    }
                }
                Err(err) => {
                    let updated = runner.port.update_wifi(|state| {
                        if token.is_cancelled() {
                            return false;
                        }
                        state.is_scanning = false;
                        true
                    });
                    if updated {
                        runner.port.emit_wifi();
                        runner
                            .port
                            .push_notification(UiNotification::Error(format!("Wi-Fi scan failed: {err}")));
                    }
                }
            }
        });
    }
}

// ─────────────────────────────────────────────────────────────────────────────
// Standalone Wi-Fi Controller (Backward-Compatible Entry Point)
// ─────────────────────────────────────────────────────────────────────────────

struct WifiControllerPort {
    state: Arc<Mutex<WifiState>>,
    state_tx: UnboundedSender<WifiState>,
    notification_tx: UnboundedSender<UiNotification>,
}

impl WifiStatePort for WifiControllerPort {
    fn read_wifi(&self) -> WifiState {
        crate::lock_mutex(&self.state).clone()
    }

    fn update_wifi<R>(&self, f: impl FnOnce(&mut WifiState) -> R) -> R {
        let mut guard = crate::lock_mutex(&self.state);
        f(&mut guard)
    }

    fn emit_wifi(&self) {
        let snapshot = crate::lock_mutex(&self.state).clone();
        let _ = self.state_tx.send(snapshot);
    }

    fn push_notification(&self, notification: UiNotification) {
        let _ = self.notification_tx.send(notification);
    }
}

/// Standalone application controller for Wi-Fi management.
/// Implements Unidirectional Data Flow by dispatching user actions to worker threads
/// and emitting deterministic, immutable `WifiState` snapshots to the GTK main loop via Tokio channels.
pub struct WifiController {
    state: Arc<Mutex<WifiState>>,
    runner: Arc<WifiActionRunner<WifiControllerPort>>,
}

impl WifiController {
    /// Construct a new controller and return its instance alongside state and notification receivers.
    pub fn new(
        service: Arc<WifiService>,
    ) -> (
        Arc<Self>,
        UnboundedReceiver<WifiState>,
        UnboundedReceiver<UiNotification>,
    ) {
        let (state_tx, state_rx) = unbounded_channel();
        let (notification_tx, notification_rx) = unbounded_channel();

        let initial_enabled = service.is_wifi_enabled().unwrap_or(false);
        let initial_hw_enabled = service.is_wifi_hardware_enabled().unwrap_or(true);
        let initial_aps = if initial_enabled {
            service.get_cached_access_points().unwrap_or_default()
        } else {
            Vec::new()
        };

        let initial_status = if let Some(active_ap) = initial_aps.iter().find(|ap| ap.is_active) {
            ConnectionStatus::Connected {
                ssid: active_ap.ssid.clone(),
            }
        } else {
            ConnectionStatus::Disconnected
        };

        let initial_state = WifiState {
            is_loaded: true,
            is_wifi_enabled: initial_enabled,
            is_hardware_enabled: initial_hw_enabled,
            connection_status: initial_status,
            access_points: initial_aps,
            is_scanning: false,
        };

        let state = Arc::new(Mutex::new(initial_state));
        let port = Arc::new(WifiControllerPort {
            state: Arc::clone(&state),
            state_tx,
            notification_tx,
        });
        let runner = WifiActionRunner::new(service, port);

        let controller = Arc::new(Self { state, runner });
        (controller, state_rx, notification_rx)
    }

    /// Read an immutable snapshot of the current state.
    pub fn current_state(&self) -> WifiState {
        crate::lock_mutex(&self.state).clone()
    }

    /// Dispatch an action to be processed by the controller.
    pub fn dispatch(self: &Arc<Self>, action: WifiAction) {
        self.runner.dispatch(action);
    }

    /// Fast-path synchronization using in-memory NetworkManager data (~5ms).
    pub fn handle_sync_quick_state(self: &Arc<Self>) {
        self.runner.handle_sync_quick_state();
    }
}

// ─────────────────────────────────────────────────────────────────────────────
// Unified Non-Blocking Multi-Screen NetworkController (SSOT)
// ─────────────────────────────────────────────────────────────────────────────

struct NetworkWifiPort {
    controller: Weak<NetworkController>,
}

impl WifiStatePort for NetworkWifiPort {
    fn read_wifi(&self) -> WifiState {
        self.controller
            .upgrade()
            .map(|c| c.current_state().wifi)
            .unwrap_or_default()
    }

    fn update_wifi<R>(&self, f: impl FnOnce(&mut WifiState) -> R) -> R {
        if let Some(ctrl) = self.controller.upgrade() {
            let mut guard = crate::lock_mutex(&ctrl.state);
            f(&mut guard.wifi)
        } else {
            let mut fallback = WifiState::default();
            f(&mut fallback)
        }
    }

    fn emit_wifi(&self) {
        if let Some(ctrl) = self.controller.upgrade() {
            ctrl.emit_state();
        }
    }

    fn push_notification(&self, notification: UiNotification) {
        if let Some(ctrl) = self.controller.upgrade() {
            ctrl.notify(notification);
        }
    }

    fn on_wifi_profile_side_effect(&self) {
        if let Some(ctrl) = self.controller.upgrade() {
            ctrl.apply_saved_silent();
            ctrl.apply_dns_silent(None, None);
            ctrl.emit_state();
        }
    }
}

/// Non-blocking unified controller orchestrating Wi-Fi, Ethernet, Saved Profiles, and DNS screens.
pub struct NetworkController {
    services: NetworkServices,
    state: Arc<Mutex<AppState>>,
    state_subs: Arc<Mutex<Vec<UnboundedSender<AppState>>>>,
    notif_subs: Arc<Mutex<Vec<UnboundedSender<UiNotification>>>>,
    wifi_runner: Arc<WifiActionRunner<NetworkWifiPort>>,
    ethernet_lanes: Mutex<HashMap<String, CancellationToken>>,
    saved_lanes: Mutex<HashMap<String, CancellationToken>>,
    dns_lane: Mutex<Option<CancellationToken>>,
}

impl NetworkController {
    /// Constructs a controller immediately (zero blocking calls on caller thread)
    /// and asynchronously hydrates all 4 domain slices + listens to NetworkManager events.
    pub fn new(services: NetworkServices) -> Arc<Self> {
        let controller = Arc::new_cyclic(|weak| {
            let state = Arc::new(Mutex::new(AppState::default()));
            let port = Arc::new(NetworkWifiPort {
                controller: Weak::clone(weak),
            });
            let wifi_runner = WifiActionRunner::new(Arc::clone(&services.wifi), port);
            Self {
                services,
                state,
                state_subs: Arc::new(Mutex::new(Vec::new())),
                notif_subs: Arc::new(Mutex::new(Vec::new())),
                wifi_runner,
                ethernet_lanes: Mutex::new(HashMap::new()),
                saved_lanes: Mutex::new(HashMap::new()),
                dns_lane: Mutex::new(None),
            }
        });

        controller.spawn_initial_hydration();
        controller.spawn_nm_event_listener();
        controller
    }

    pub fn services(&self) -> &NetworkServices {
        &self.services
    }

    /// Reads an immutable snapshot of all four screens' state.
    pub fn current_state(&self) -> AppState {
        crate::lock_mutex(&self.state).clone()
    }

    /// Reads only the DNS slice without cloning Wi-Fi/Ethernet/Saved lists.
    pub fn dns_state(&self) -> DnsState {
        crate::lock_mutex(&self.state).dns.clone()
    }

    /// Returns the currently cached selected DNS profile if its UUID matches `uuid`.
    pub fn dns_profile_if_selected(&self, uuid: &str) -> Option<ProfileDnsConfig> {
        let guard = crate::lock_mutex(&self.state);
        guard
            .dns
            .overview
            .selected_profile
            .as_ref()
            .filter(|p| p.uuid == uuid)
            .cloned()
    }

    /// Finds a saved Wi-Fi profile item by SSID without cloning unrelated state slices.
    pub fn find_saved_wifi_profile(&self, ssid: &str) -> Option<SavedProfileItem> {
        let guard = crate::lock_mutex(&self.state);
        guard
            .saved
            .profiles
            .iter()
            .find(|item| match &item.profile.kind {
                SavedConnectionKind::Wifi { ssid: s, .. } => s == ssid,
                _ => false,
            })
            .cloned()
    }

    /// Subscribes a GTK view or observer to future unified state snapshots.
    pub fn subscribe_state(&self) -> UnboundedReceiver<AppState> {
        let (tx, rx) = unbounded_channel();
        crate::lock_mutex(&self.state_subs).push(tx);
        rx
    }

    /// Subscribes an observer (typically `NetwerkWindow` toast overlay) to UI notifications.
    pub fn subscribe_notifications(&self) -> UnboundedReceiver<UiNotification> {
        let (tx, rx) = unbounded_channel();
        crate::lock_mutex(&self.notif_subs).push(tx);
        rx
    }

    fn emit_state(&self) {
        let snapshot = crate::lock_mutex(&self.state).clone();
        let mut subs = crate::lock_mutex(&self.state_subs);
        subs.retain(|tx| tx.send(snapshot.clone()).is_ok());
    }

    fn notify(&self, notification: UiNotification) {
        let mut subs = crate::lock_mutex(&self.notif_subs);
        subs.retain(|tx| tx.send(notification.clone()).is_ok());
    }

    fn spawn_initial_hydration(self: &Arc<Self>) {
        let ctrl = Arc::clone(self);
        std::thread::spawn(move || {
            ctrl.refresh_all_now();
        });
    }

    fn spawn_nm_event_listener(self: &Arc<Self>) {
        let Some(mut events_rx) = self.services.wifi.subscribe_network_events() else {
            return;
        };
        let weak = Arc::downgrade(self);
        std::thread::spawn(move || {
            while events_rx.blocking_recv().is_some() {
                let Some(ctrl) = weak.upgrade() else {
                    break;
                };
                ctrl.refresh_all_now();
            }
        });
    }

    /// Dispatches a UI/system action asynchronously (never blocks caller thread).
    pub fn dispatch(self: &Arc<Self>, action: AppAction) {
        match action {
            AppAction::Wifi(wifi_action) => self.wifi_runner.dispatch(wifi_action),
            AppAction::RefreshEthernet => self.spawn_refresh_ethernet(),
            AppAction::ConnectEthernet {
                interface,
                profile_uuid,
            } => self.handle_connect_ethernet(interface, profile_uuid),
            AppAction::DisconnectEthernet { interface } => self.handle_disconnect_ethernet(interface),
            AppAction::RefreshSaved => self.spawn_refresh_saved(),
            AppAction::ConnectSavedProfile { uuid } => self.handle_connect_saved_profile(uuid),
            AppAction::DisconnectSavedProfile { uuid } => self.handle_disconnect_saved_profile(uuid),
            AppAction::SetSavedAutoconnect { uuid, autoconnect } => {
                self.handle_set_saved_autoconnect(uuid, autoconnect);
            }
            AppAction::SetSavedPriority { uuid, priority } => self.handle_set_saved_priority(uuid, priority),
            AppAction::DeleteSavedProfile { uuid } => self.handle_delete_saved_profile(uuid),
            AppAction::RefreshDns { selected_uuid } => self.spawn_refresh_dns(selected_uuid),
            AppAction::SelectDnsProfile { uuid } => self.handle_select_dns_profile(uuid),
            AppAction::UpdateProfileDns { uuid, update } => self.handle_update_profile_dns(uuid, update),
            AppAction::ApplyDnsPreset {
                uuid,
                preset,
                search_domains,
                dns_over_tls,
                apply_now,
            } => self.handle_apply_dns_preset(uuid, preset, search_domains, dns_over_tls, apply_now),
            AppAction::RefreshAll => {
                let ctrl = Arc::clone(self);
                std::thread::spawn(move || {
                    ctrl.refresh_all_now();
                });
            }
        }
    }

    fn refresh_all_now(&self) {
        self.wifi_runner.handle_sync_quick_state();
        self.refresh_ethernet_now();
        self.refresh_saved_now();
        self.refresh_dns_now(None);
    }

    fn sync_all_slices_silent(&self) {
        self.wifi_runner.sync_quick_state_silent();
        self.apply_ethernet_silent();
        self.apply_saved_silent();
        self.apply_dns_silent(None, None);
    }

    fn spawn_refresh_ethernet(self: &Arc<Self>) {
        let ctrl = Arc::clone(self);
        std::thread::spawn(move || {
            ctrl.refresh_ethernet_now();
        });
    }

    fn spawn_refresh_saved(self: &Arc<Self>) {
        let ctrl = Arc::clone(self);
        std::thread::spawn(move || {
            ctrl.refresh_saved_now();
        });
    }

    fn spawn_refresh_dns(self: &Arc<Self>, selected_uuid: Option<String>) {
        let token = replace_slot_token(&self.dns_lane);
        let ctrl = Arc::clone(self);
        std::thread::spawn(move || {
            if !token.is_cancelled() && ctrl.apply_dns_silent(selected_uuid, Some(&token)) {
                ctrl.emit_state();
            }
        });
    }

    fn apply_ethernet_silent(&self) -> bool {
        let result = self.services.ethernet.list_devices();
        let mut state = crate::lock_mutex(&self.state);
        let eth: &mut EthernetState = &mut state.ethernet;
        let prev = eth.clone();
        eth.is_loaded = true;
        match result {
            Ok(devices) => {
                eth.devices = devices;
                eth.last_error = None;
            }
            Err(err) => {
                eth.last_error = Some(err.to_string());
            }
        }
        *eth != prev
    }

    fn refresh_ethernet_now(&self) {
        if self.apply_ethernet_silent() {
            self.emit_state();
        }
    }

    fn apply_saved_silent(&self) -> bool {
        let result = self.services.wifi.get_saved_profiles();
        let mut state = crate::lock_mutex(&self.state);
        let saved: &mut SavedState = &mut state.saved;
        let prev = saved.clone();
        saved.is_loaded = true;
        match result {
            Ok(profiles) => {
                saved.profiles = profiles;
                saved.last_error = None;
            }
            Err(err) => {
                saved.last_error = Some(err.to_string());
            }
        }
        *saved != prev
    }

    fn refresh_saved_now(&self) {
        if self.apply_saved_silent() {
            self.emit_state();
        }
    }

    fn apply_dns_silent(&self, requested_uuid: Option<String>, token: Option<&CancellationToken>) -> bool {
        let desired = requested_uuid.or_else(|| crate::lock_mutex(&self.state).dns.selected_uuid.clone());
        let result = self.services.dns.get_overview(desired.as_deref());
        if token.is_some_and(CancellationToken::is_cancelled) {
            return false;
        }
        let mut state = crate::lock_mutex(&self.state);
        let dns: &mut DnsState = &mut state.dns;
        let prev = dns.clone();
        dns.is_loaded = true;
        match result {
            Ok(overview) => {
                dns.selected_uuid = overview.selected_profile.as_ref().map(|p| p.uuid.clone());
                dns.overview = overview;
                dns.last_error = None;
            }
            Err(err) => {
                dns.last_error = Some(err.to_string());
            }
        }
        *dns != prev
    }

    fn refresh_dns_now(&self, requested_uuid: Option<String>) {
        if self.apply_dns_silent(requested_uuid, None) {
            self.emit_state();
        }
    }

    // ── Ethernet Handlers ───────────────────────────────────────────────────

    fn run_ethernet_task<F>(
        self: &Arc<Self>,
        interface: String,
        success_info: Option<String>,
        err_prefix: &'static str,
        op: F,
    ) where
        F: FnOnce(&NetworkServices, CancellationToken) -> Result<(), EthernetServiceError> + Send + 'static,
    {
        let token = replace_keyed_token(&self.ethernet_lanes, &interface);
        {
            let mut state = crate::lock_mutex(&self.state);
            state.ethernet.pending_interfaces.insert(interface.clone());
            state.ethernet.last_error = None;
        }
        self.emit_state();

        let ctrl = Arc::clone(self);
        let services = self.services.clone();
        std::thread::spawn(move || {
            let result = op(&services, token.clone());
            if token.is_cancelled() {
                return;
            }
            match result {
                Ok(()) => {
                    ctrl.apply_ethernet_silent();
                    ctrl.apply_saved_silent();
                    ctrl.apply_dns_silent(None, None);
                    {
                        let mut state = crate::lock_mutex(&ctrl.state);
                        state.ethernet.pending_interfaces.remove(&interface);
                    }
                    ctrl.emit_state();
                    if let Some(msg) = success_info {
                        ctrl.notify(UiNotification::Info(msg));
                    }
                }
                Err(EthernetServiceError::Cancelled) => {
                    {
                        let mut state = crate::lock_mutex(&ctrl.state);
                        state.ethernet.pending_interfaces.remove(&interface);
                    }
                    ctrl.emit_state();
                }
                Err(err) => {
                    let msg = format!("{err_prefix}: {err}");
                    ctrl.apply_ethernet_silent();
                    {
                        let mut state = crate::lock_mutex(&ctrl.state);
                        state.ethernet.pending_interfaces.remove(&interface);
                        state.ethernet.last_error = Some(msg.clone());
                    }
                    ctrl.emit_state();
                    ctrl.notify(UiNotification::Error(msg));
                }
            }
        });
    }

    fn handle_connect_ethernet(self: &Arc<Self>, interface: String, profile_uuid: Option<String>) {
        let info = Some(format!("Connected {interface}"));
        let iface = interface.clone();
        self.run_ethernet_task(interface, info, "Failed to connect Ethernet", move |services, token| {
            services.ethernet.connect_interface_with_cancel(
                &iface,
                profile_uuid.as_deref(),
                Duration::from_secs(10),
                Some(token),
            )
        });
    }

    fn handle_disconnect_ethernet(self: &Arc<Self>, interface: String) {
        let info = Some(format!("Disconnected {interface}"));
        let iface = interface.clone();
        self.run_ethernet_task(
            interface,
            info,
            "Failed to disconnect Ethernet",
            move |services, _token| services.ethernet.disconnect_interface(&iface),
        );
    }

    // ── Saved Profile Handlers ──────────────────────────────────────────────

    fn run_saved_task<F>(
        self: &Arc<Self>,
        uuid: String,
        success_info: Option<String>,
        err_prefix: &'static str,
        sync_all_slices: bool,
        op: F,
    ) where
        F: FnOnce(&WifiService) -> Result<(), ServiceError> + Send + 'static,
    {
        let token = replace_keyed_token(&self.saved_lanes, &uuid);
        {
            let mut state = crate::lock_mutex(&self.state);
            state.saved.pending_uuids.insert(uuid.clone());
            state.saved.last_error = None;
        }
        self.emit_state();

        let ctrl = Arc::clone(self);
        let wifi = Arc::clone(&self.services.wifi);
        std::thread::spawn(move || {
            let result = op(&wifi);
            if token.is_cancelled() {
                return;
            }
            match result {
                Ok(()) => {
                    if sync_all_slices {
                        ctrl.sync_all_slices_silent();
                    } else {
                        ctrl.apply_saved_silent();
                        ctrl.apply_ethernet_silent();
                    }
                    {
                        let mut state = crate::lock_mutex(&ctrl.state);
                        state.saved.pending_uuids.remove(&uuid);
                    }
                    ctrl.emit_state();
                    if let Some(msg) = success_info {
                        ctrl.notify(UiNotification::Info(msg));
                    }
                }
                Err(err) => {
                    let msg = format!("{err_prefix}: {err}");
                    ctrl.apply_saved_silent();
                    {
                        let mut state = crate::lock_mutex(&ctrl.state);
                        state.saved.pending_uuids.remove(&uuid);
                        state.saved.last_error = Some(msg.clone());
                    }
                    ctrl.emit_state();
                    ctrl.notify(UiNotification::Error(msg));
                }
            }
        });
    }

    fn handle_connect_saved_profile(self: &Arc<Self>, uuid: String) {
        let u = uuid.clone();
        self.run_saved_task(
            uuid,
            Some("Profile activated".to_string()),
            "Failed to connect profile",
            true,
            move |wifi| wifi.connect_saved_profile(&u),
        );
    }

    fn handle_disconnect_saved_profile(self: &Arc<Self>, uuid: String) {
        let u = uuid.clone();
        self.run_saved_task(
            uuid,
            Some("Profile disconnected".to_string()),
            "Failed to disconnect profile",
            true,
            move |wifi| wifi.disconnect_saved_profile(&u),
        );
    }

    fn handle_set_saved_autoconnect(self: &Arc<Self>, uuid: String, autoconnect: bool) {
        let u = uuid.clone();
        self.run_saved_task(uuid, None, "Failed to update auto-connect", false, move |wifi| {
            wifi.update_saved_profile_autoconnect(&u, autoconnect)
        });
    }

    fn handle_set_saved_priority(self: &Arc<Self>, uuid: String, priority: i32) {
        let u = uuid.clone();
        self.run_saved_task(
            uuid,
            Some(format!("Priority set to {priority}")),
            "Failed to update priority",
            false,
            move |wifi| wifi.update_saved_profile_priority(&u, priority),
        );
    }

    fn handle_delete_saved_profile(self: &Arc<Self>, uuid: String) {
        // Cancel any conflicting DNS edit on the deleted UUID
        if crate::lock_mutex(&self.state).dns.selected_uuid.as_deref() == Some(uuid.as_str()) {
            cancel_slot_token(&self.dns_lane);
        }
        cancel_keyed_token(&self.saved_lanes, &uuid);
        let u = uuid.clone();
        self.run_saved_task(
            uuid,
            Some("Saved profile removed".to_string()),
            "Failed to delete profile",
            true,
            move |wifi| wifi.delete_saved_network(&u),
        );
    }

    // ── DNS Handlers ────────────────────────────────────────────────────────

    fn handle_select_dns_profile(self: &Arc<Self>, uuid: String) {
        let already_loaded = {
            let state = crate::lock_mutex(&self.state);
            state.dns.is_loaded
                && state.dns.last_error.is_none()
                && state.dns.selected_uuid.as_deref() == Some(uuid.as_str())
                && state
                    .dns
                    .overview
                    .selected_profile
                    .as_ref()
                    .is_some_and(|p| p.uuid == uuid)
        };
        if already_loaded {
            cancel_slot_token(&self.dns_lane);
            self.emit_state();
            return;
        }
        let token = replace_slot_token(&self.dns_lane);
        let ctrl = Arc::clone(self);
        std::thread::spawn(move || {
            if ctrl.apply_dns_silent(Some(uuid), Some(&token)) {
                ctrl.emit_state();
            }
        });
    }

    fn run_dns_save_task<F>(self: &Arc<Self>, uuid: String, apply_now: bool, op: F)
    where
        F: FnOnce(&crate::service::DnsService) -> Result<(), crate::service::DnsServiceError> + Send + 'static,
    {
        let token = replace_slot_token(&self.dns_lane);
        {
            let mut state = crate::lock_mutex(&self.state);
            state.dns.selected_uuid = Some(uuid.clone());
            state.dns.is_saving = true;
            state.dns.last_error = None;
        }
        self.emit_state();

        let ctrl = Arc::clone(self);
        let dns = Arc::clone(&self.services.dns);
        std::thread::spawn(move || {
            let result = op(&dns);
            if token.is_cancelled() {
                return;
            }
            match result {
                Ok(()) => {
                    if !ctrl.apply_dns_silent(Some(uuid), Some(&token)) {
                        return;
                    }
                    if apply_now {
                        ctrl.wifi_runner.sync_quick_state_silent();
                        ctrl.apply_ethernet_silent();
                        ctrl.apply_saved_silent();
                    }
                    {
                        let mut state = crate::lock_mutex(&ctrl.state);
                        state.dns.is_saving = false;
                    }
                    ctrl.emit_state();
                    ctrl.notify(UiNotification::Info("DNS configuration updated".to_string()));
                }
                Err(err) => {
                    let msg = format!("Failed to update DNS: {err}");
                    let _ = ctrl.apply_dns_silent(Some(uuid), Some(&token));
                    if token.is_cancelled() {
                        return;
                    }
                    {
                        let mut state = crate::lock_mutex(&ctrl.state);
                        state.dns.is_saving = false;
                        state.dns.last_error = Some(msg.clone());
                    }
                    ctrl.emit_state();
                    ctrl.notify(UiNotification::Error(msg));
                }
            }
        });
    }

    fn handle_update_profile_dns(self: &Arc<Self>, uuid: String, update: crate::service::ProfileDnsUpdate) {
        let u = uuid.clone();
        let apply_now = update.apply_now;
        self.run_dns_save_task(uuid, apply_now, move |dns| dns.update_profile_dns(&u, update));
    }

    fn handle_apply_dns_preset(
        self: &Arc<Self>,
        uuid: String,
        preset: crate::service::DnsPreset,
        search_domains: Vec<String>,
        dns_over_tls: crate::service::DnsOverTlsMode,
        apply_now: bool,
    ) {
        let u = uuid.clone();
        self.run_dns_save_task(uuid, apply_now, move |dns| {
            dns.apply_preset(&u, preset, search_domains, dns_over_tls, apply_now)
        });
    }
}
