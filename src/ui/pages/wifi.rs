#![forbid(unsafe_code)]

use crate::service::{SavedConnectionKind, SavedProfileItem, WifiAccessPoint, WifiService};
use crate::ui::components::{build_saved_profile_row, build_scrolled_page, GuardedSwitch};
use crate::ui::controller::{NetworkController, WifiController};
use crate::ui::network_dialog::WifiNetworkDialog;
use crate::ui::network_row::WifiNetworkRow;
use crate::ui::state::{AppAction, ConnectionStatus, SavedState, UiNotification, WifiAction, WifiState};
use gtk4::glib;
use gtk4::prelude::*;
use libadwaita as adw;
use libadwaita::prelude::*;
use std::cell::RefCell;
use std::collections::HashSet;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::mpsc::UnboundedReceiver;

/// The Wi-Fi settings page built with Libadwaita preferences groups.
/// Implements responsive, optimistic UI and reactive Unidirectional Data Flow.
pub struct WifiPage {
    pub widget: gtk4::Widget,
}

struct WifiPageHooks {
    initial_state: WifiState,
    initial_saved: SavedState,
    state_rx: UnboundedReceiver<(WifiState, SavedState)>,
    service: Arc<WifiService>,
    network_controller: Option<Arc<NetworkController>>,
    toast_overlay: adw::ToastOverlay,
    window_weak: glib::WeakRef<adw::ApplicationWindow>,
    dispatch_wifi: Rc<dyn Fn(WifiAction)>,
    dispatch_after_dialog: Rc<dyn Fn()>,
}

impl WifiPage {
    /// Construct a standalone `WifiPage` backed by its own `WifiController`.
    pub fn new(
        service: Arc<WifiService>,
        toast_overlay: adw::ToastOverlay,
        window_weak: glib::WeakRef<adw::ApplicationWindow>,
    ) -> Self {
        let (controller, mut wifi_state_rx, mut notification_rx) = WifiController::new(Arc::clone(&service));
        let initial_state = controller.current_state();

        let (state_tx, state_rx) = tokio::sync::mpsc::unbounded_channel();
        let mut prev_wifi = initial_state.clone();
        glib::spawn_future_local(async move {
            while let Some(wifi) = wifi_state_rx.recv().await {
                if wifi != prev_wifi {
                    prev_wifi = wifi.clone();
                    if state_tx.send((wifi, SavedState::default())).is_err() {
                        break;
                    }
                }
            }
        });

        let toast_notify = toast_overlay.clone();
        glib::spawn_future_local(async move {
            while let Some(notification) = notification_rx.recv().await {
                match notification {
                    UiNotification::Info(message) | UiNotification::Error(message) => {
                        toast_notify.add_toast(adw::Toast::new(&message));
                    }
                }
            }
        });

        let ctrl_dispatch = Arc::clone(&controller);
        let ctrl_sync = Arc::clone(&controller);
        let page = Self::build_with_hooks(WifiPageHooks {
            initial_state: initial_state.clone(),
            initial_saved: SavedState::default(),
            state_rx,
            service,
            network_controller: None,
            toast_overlay,
            window_weak,
            dispatch_wifi: Rc::new(move |action| ctrl_dispatch.dispatch(action)),
            dispatch_after_dialog: Rc::new(move || ctrl_sync.dispatch(WifiAction::SyncQuickState)),
        });

        if initial_state.is_wifi_enabled {
            controller.dispatch(WifiAction::RequestHardwareScan);
        }

        page
    }

    /// Construct a `WifiPage` connected to the unified multi-tab `NetworkController`.
    pub fn with_controller(
        controller: Arc<NetworkController>,
        toast_overlay: adw::ToastOverlay,
        window_weak: glib::WeakRef<adw::ApplicationWindow>,
    ) -> Self {
        let initial_app = controller.current_state();
        let initial_state = initial_app.wifi;
        let initial_saved = initial_app.saved;
        let mut app_rx = controller.subscribe_state();
        let (wifi_tx, wifi_rx) = tokio::sync::mpsc::unbounded_channel();

        let ctrl_scan_once = Arc::clone(&controller);
        let mut prev_wifi = initial_state.clone();
        let mut prev_saved = initial_saved.clone();
        let mut initial_scan_sent = if initial_state.is_wifi_enabled {
            ctrl_scan_once.dispatch(AppAction::Wifi(WifiAction::RequestHardwareScan));
            true
        } else {
            false
        };
        glib::spawn_future_local(async move {
            while let Some(app_state) = app_rx.recv().await {
                if !initial_scan_sent && app_state.wifi.is_wifi_enabled {
                    initial_scan_sent = true;
                    ctrl_scan_once.dispatch(AppAction::Wifi(WifiAction::RequestHardwareScan));
                }
                if app_state.wifi != prev_wifi || app_state.saved != prev_saved {
                    prev_wifi = app_state.wifi;
                    prev_saved = app_state.saved;
                    if wifi_tx.send((prev_wifi.clone(), prev_saved.clone())).is_err() {
                        break;
                    }
                }
            }
        });

        let ctrl_dispatch = Arc::clone(&controller);
        let ctrl_dialog = Arc::clone(&controller);
        let service = Arc::clone(&controller.services().wifi);

        Self::build_with_hooks(WifiPageHooks {
            initial_state,
            initial_saved,
            state_rx: wifi_rx,
            service,
            network_controller: Some(controller),
            toast_overlay,
            window_weak,
            dispatch_wifi: Rc::new(move |action| ctrl_dispatch.dispatch(AppAction::Wifi(action))),
            dispatch_after_dialog: Rc::new(move || ctrl_dialog.dispatch(AppAction::RefreshAll)),
        })
    }

    fn build_ap_row(
        ap: &WifiAccessPoint,
        service: Arc<WifiService>,
        network_controller: Option<Arc<NetworkController>>,
        toast_overlay: adw::ToastOverlay,
        dispatch_wifi: Rc<dyn Fn(WifiAction)>,
        dispatch_after_dialog: Rc<dyn Fn()>,
    ) -> adw::ActionRow {
        let network_row = WifiNetworkRow::new(ap);
        let action_row = network_row.row().clone();
        let ap_for_dialog = ap.clone();

        action_row.connect_activated(move |row| {
            if let Some(ref ctrl) = network_controller {
                WifiNetworkDialog::present_wifi_with_controller(row, &ap_for_dialog, Arc::clone(ctrl));
                return;
            }
            let after_dialog = Rc::clone(&dispatch_after_dialog);
            let dispatch_connect = Rc::clone(&dispatch_wifi);

            WifiNetworkDialog::present(
                row,
                &ap_for_dialog,
                Arc::clone(&service),
                toast_overlay.clone(),
                move || after_dialog(),
                move |target_ap, password_opt| {
                    dispatch_connect(WifiAction::Connect {
                        ssid: target_ap.ssid,
                        password: password_opt,
                    });
                },
            );
        });

        action_row
    }

    fn build_with_hooks(hooks: WifiPageHooks) -> Self {
        let WifiPageHooks {
            initial_state,
            initial_saved,
            mut state_rx,
            service,
            network_controller,
            toast_overlay,
            window_weak,
            dispatch_wifi,
            dispatch_after_dialog,
        } = hooks;

        // ─────────────────────────────────────────────────────────────────────
        // Widget Construction (SSOT shared layout + GuardedSwitch)
        // ─────────────────────────────────────────────────────────────────────
        let power_switch = GuardedSwitch::new(initial_state.is_wifi_enabled);
        if !initial_state.is_hardware_enabled {
            power_switch.widget().set_sensitive(false);
        }

        let active_connection_group = adw::PreferencesGroup::builder()
            .title("Wi-Fi")
            .header_suffix(power_switch.widget())
            .build();

        // Always-visible reassurance spinner decoupled from scan state
        let scan_activity_spinner = adw::Spinner::new();
        let available_networks_group = adw::PreferencesGroup::builder()
            .title("Networks")
            .header_suffix(&scan_activity_spinner)
            .visible(initial_state.is_wifi_enabled)
            .build();

        let saved_networks_group = adw::PreferencesGroup::builder().title("Saved").visible(false).build();

        let (scrolled_window, content_box) = build_scrolled_page(650);
        content_box.append(&active_connection_group);
        content_box.append(&available_networks_group);
        content_box.append(&saved_networks_group);

        let current_active_row: Rc<RefCell<Option<adw::ActionRow>>> = Rc::new(RefCell::new(None));
        let current_available_rows: Rc<RefCell<Vec<adw::ActionRow>>> = Rc::new(RefCell::new(Vec::new()));
        let current_saved_rows: Rc<RefCell<Vec<adw::ActionRow>>> = Rc::new(RefCell::new(Vec::new()));

        let render_view = {
            let power_switch = power_switch.clone();
            let service = Arc::clone(&service);
            let network_controller = network_controller;
            let dispatch_wifi = Rc::clone(&dispatch_wifi);
            let dispatch_after = Rc::clone(&dispatch_after_dialog);
            let current_active_row = Rc::clone(&current_active_row);
            let current_available_rows = Rc::clone(&current_available_rows);
            let current_saved_rows = Rc::clone(&current_saved_rows);

            move |state: &WifiState, saved: &SavedState| {
                if power_switch.widget().is_active() != state.is_wifi_enabled {
                    power_switch.set_active_silently(state.is_wifi_enabled);
                }

                power_switch.widget().set_sensitive(state.is_hardware_enabled);
                available_networks_group.set_visible(state.is_wifi_enabled);

                if let Some(old_row) = current_active_row.borrow_mut().take() {
                    active_connection_group.remove(&old_row);
                }
                for old_row in current_available_rows.borrow_mut().drain(..) {
                    available_networks_group.remove(&old_row);
                }
                for old_row in current_saved_rows.borrow_mut().drain(..) {
                    saved_networks_group.remove(&old_row);
                }

                let mut listed_ssids: HashSet<String> = HashSet::new();

                if state.is_wifi_enabled {
                    let mut active_or_connecting_ssid: Option<String> = None;

                    match &state.connection_status {
                        ConnectionStatus::Connecting { ssid } => {
                            active_or_connecting_ssid = Some(ssid.clone());
                            listed_ssids.insert(ssid.clone());
                            let connecting_row = match state.find_by_ssid(ssid) {
                                Some(ap) => WifiNetworkRow::new_connecting(ap),
                                None => WifiNetworkRow::new_transitioning(ssid, "Connecting"),
                            };
                            let action_row = connecting_row.row().clone();
                            active_connection_group.add(&action_row);
                            *current_active_row.borrow_mut() = Some(action_row);
                        }
                        ConnectionStatus::Disconnecting { ssid } => {
                            if !ssid.is_empty() {
                                active_or_connecting_ssid = Some(ssid.clone());
                                listed_ssids.insert(ssid.clone());
                                let disconnecting_row = WifiNetworkRow::new_transitioning(ssid, "Disconnecting");
                                let action_row = disconnecting_row.row().clone();
                                active_connection_group.add(&action_row);
                                *current_active_row.borrow_mut() = Some(action_row);
                            }
                        }
                        ConnectionStatus::Connected { ssid } => {
                            active_or_connecting_ssid = Some(ssid.clone());
                            listed_ssids.insert(ssid.clone());
                            if let Some(active_ap) = state.find_by_ssid(ssid).or_else(|| state.active_access_point()) {
                                let mut ap_clone = active_ap.clone();
                                ap_clone.is_active = true;
                                listed_ssids.insert(ap_clone.ssid.clone());
                                let action_row = Self::build_ap_row(
                                    &ap_clone,
                                    Arc::clone(&service),
                                    network_controller.clone(),
                                    toast_overlay.clone(),
                                    Rc::clone(&dispatch_wifi),
                                    Rc::clone(&dispatch_after),
                                );
                                active_connection_group.add(&action_row);
                                *current_active_row.borrow_mut() = Some(action_row);
                            }
                        }
                        ConnectionStatus::Disconnected => {}
                    }

                    for access_point in &state.access_points {
                        if let Some(ref active_ssid) = active_or_connecting_ssid {
                            if &access_point.ssid == active_ssid {
                                continue;
                            }
                        }
                        listed_ssids.insert(access_point.ssid.clone());
                        let action_row = Self::build_ap_row(
                            access_point,
                            Arc::clone(&service),
                            network_controller.clone(),
                            toast_overlay.clone(),
                            Rc::clone(&dispatch_wifi),
                            Rc::clone(&dispatch_after),
                        );
                        available_networks_group.add(&action_row);
                        current_available_rows.borrow_mut().push(action_row);
                    }
                }

                // Populate `Saved` section cleanly without duplicating nearby/active SSIDs
                if let Some(ref ctrl) = network_controller {
                    let saved_wifi: Vec<&SavedProfileItem> = if saved.is_loaded {
                        saved
                            .profiles
                            .iter()
                            .filter(|item| match &item.profile.kind {
                                SavedConnectionKind::Wifi { ssid, .. } => {
                                    !state.is_wifi_enabled || !listed_ssids.contains(ssid)
                                }
                                _ => false,
                            })
                            .collect()
                    } else {
                        Vec::new()
                    };

                    saved_networks_group.set_visible(!saved_wifi.is_empty());
                    for item in saved_wifi {
                        let is_pending = saved.pending_uuids.contains(&item.profile.uuid);
                        let row = build_saved_profile_row(item, is_pending, ctrl);
                        saved_networks_group.add(&row);
                        current_saved_rows.borrow_mut().push(row);
                    }
                } else {
                    saved_networks_group.set_visible(false);
                }
            }
        };

        render_view(&initial_state, &initial_saved);

        let render_rc = Rc::new(render_view);
        glib::spawn_future_local(async move {
            while let Some((new_wifi, new_saved)) = state_rx.recv().await {
                render_rc(&new_wifi, &new_saved);
            }
        });

        let dispatch_toggle = Rc::clone(&dispatch_wifi);
        power_switch.connect_user_toggled(move |new_state| {
            dispatch_toggle(WifiAction::TogglePower(new_state));
        });

        // Fast-path sync timer (external nmtui/gnome-shell changes)
        let dispatch_sync = Rc::clone(&dispatch_wifi);
        let win_sync = window_weak.clone();
        glib::timeout_add_local(Duration::from_secs(2), move || {
            let Some(win) = win_sync.upgrade() else {
                return glib::ControlFlow::Break;
            };
            if win.is_visible() {
                dispatch_sync(WifiAction::SyncQuickState);
            }
            glib::ControlFlow::Continue
        });

        // Periodic background hardware sweep
        let dispatch_scan = dispatch_wifi;
        let win_scan = window_weak;
        glib::timeout_add_local(Duration::from_secs(25), move || {
            let Some(win) = win_scan.upgrade() else {
                return glib::ControlFlow::Break;
            };
            if win.is_visible() {
                dispatch_scan(WifiAction::RequestHardwareScan);
            }
            glib::ControlFlow::Continue
        });

        Self {
            widget: scrolled_window.upcast(),
        }
    }
}
