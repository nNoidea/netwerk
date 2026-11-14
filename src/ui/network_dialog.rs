#![forbid(unsafe_code)]

use super::components::{
    build_dialog_header, can_connect_saved_profile, detail_row, ethernet_icon_name, format_relative_time,
    saved_profile_icon_name, saved_profile_subtitle, signal_icon_name, GuardedSwitch,
};
use super::controller::NetworkController;
use super::dns_editor::{DnsEditor, DnsEditorHandle};
use super::state::{AppAction, UiNotification, WifiAction};
use crate::service::{
    EthernetDevice, EthernetDeviceState, NetworkServices, SavedConnectionKind, SavedProfileItem, WifiAccessPoint,
    WifiSecurity, WifiService,
};
use gtk4::glib;
use gtk4::prelude::*;
use libadwaita as adw;
use libadwaita::prelude::*;
use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::rc::Rc;
use std::sync::Arc;

/// Unified modal Adwaita dialog for Wi-Fi, Ethernet, and Saved connection actions,
/// inline details, and per-network Settings (SSOT).
pub struct WifiNetworkDialog;

struct WifiDialogCallbacks {
    on_connect: Rc<dyn Fn(WifiAccessPoint, Option<String>)>,
    on_disconnect: Rc<dyn Fn(&WifiAccessPoint)>,
    on_forget: Rc<dyn Fn(&WifiAccessPoint)>,
}

impl WifiNetworkDialog {
    /// Whether the provided access point requires entering a password before connecting.
    pub fn requires_password(access_point: &WifiAccessPoint) -> bool {
        access_point.security != WifiSecurity::Open && !access_point.is_active && !access_point.is_saved
    }

    /// Whether connection submission is valid given whether a password is required.
    pub fn can_submit_connection(requires_password: bool, password: &str) -> bool {
        !requires_password || !password.is_empty()
    }

    /// Present the Wi-Fi network dialog using a standalone `WifiService` (legacy signature preserved).
    pub fn present<F, C>(
        parent_widget: &impl IsA<gtk4::Widget>,
        access_point: &WifiAccessPoint,
        service: Arc<WifiService>,
        toast_overlay: adw::ToastOverlay,
        on_action_success: F,
        on_connect_request: C,
    ) where
        F: Fn() + 'static,
        C: Fn(WifiAccessPoint, Option<String>) + 'static,
    {
        let dialog = Self::build(
            access_point,
            service,
            toast_overlay,
            on_action_success,
            on_connect_request,
        );
        dialog.present(Some(parent_widget));
    }

    /// Construct a Wi-Fi dialog backed by a standalone `WifiService` (routes actions via `NetworkController`).
    pub fn build<F, C>(
        access_point: &WifiAccessPoint,
        service: Arc<WifiService>,
        toast_overlay: adw::ToastOverlay,
        on_action_success: F,
        on_connect_request: C,
    ) -> adw::Dialog
    where
        F: Fn() + 'static,
        C: Fn(WifiAccessPoint, Option<String>) + 'static,
    {
        let compat_controller = NetworkController::new(NetworkServices::from_wifi_only(service));
        let mut notif_rx = compat_controller.subscribe_notifications();
        let on_success = Rc::new(on_action_success);
        let on_success_cb = Rc::clone(&on_success);
        glib::spawn_future_local(async move {
            while let Some(notif) = notif_rx.recv().await {
                match notif {
                    UiNotification::Info(msg) => {
                        toast_overlay.add_toast(adw::Toast::new(&msg));
                        on_success_cb();
                    }
                    UiNotification::Error(msg) => {
                        toast_overlay.add_toast(adw::Toast::new(&msg));
                    }
                }
            }
        });

        let ctrl_disconnect = Arc::clone(&compat_controller);
        let ctrl_forget = Arc::clone(&compat_controller);

        Self::build_wifi_dialog_core(
            access_point,
            None,
            None,
            WifiDialogCallbacks {
                on_connect: Rc::new(on_connect_request),
                on_disconnect: Rc::new(move |_| {
                    ctrl_disconnect.dispatch(AppAction::Wifi(WifiAction::Disconnect));
                }),
                on_forget: Rc::new(move |ap| {
                    ctrl_forget.dispatch(AppAction::Wifi(WifiAction::Forget(ap.ssid.clone())));
                }),
            },
        )
    }

    /// Present the unified Wi-Fi dialog connected to [`NetworkController`] (actions, details, and Settings).
    pub fn present_wifi_with_controller(
        parent_widget: &impl IsA<gtk4::Widget>,
        access_point: &WifiAccessPoint,
        controller: Arc<NetworkController>,
    ) {
        let dialog = Self::build_wifi_with_controller(access_point, controller);
        dialog.present(Some(parent_widget));
    }

    /// Construct the unified Wi-Fi dialog connected to [`NetworkController`].
    pub fn build_wifi_with_controller(
        access_point: &WifiAccessPoint,
        controller: Arc<NetworkController>,
    ) -> adw::Dialog {
        let matched_profile = find_wifi_profile(&controller, &access_point.ssid);

        let ctrl_connect = Arc::clone(&controller);
        let ctrl_disconnect = Arc::clone(&controller);
        let ctrl_forget = Arc::clone(&controller);

        Self::build_wifi_dialog_core(
            access_point,
            matched_profile,
            Some(controller),
            WifiDialogCallbacks {
                on_connect: Rc::new(move |ap, password| {
                    ctrl_connect.dispatch(AppAction::Wifi(WifiAction::Connect {
                        ssid: ap.ssid,
                        password,
                    }));
                }),
                on_disconnect: Rc::new(move |_| {
                    ctrl_disconnect.dispatch(AppAction::Wifi(WifiAction::Disconnect));
                }),
                on_forget: Rc::new(move |ap| {
                    ctrl_forget.dispatch(AppAction::Wifi(WifiAction::Forget(ap.ssid.clone())));
                }),
            },
        )
    }

    /// Present the unified Ethernet adapter dialog (Actions, Details, Settings, Profile/Autoconnect).
    pub fn present_ethernet_with_controller(
        parent_widget: &impl IsA<gtk4::Widget>,
        device: &EthernetDevice,
        controller: Arc<NetworkController>,
    ) {
        let dialog = Self::build_ethernet_with_controller(device, controller);
        dialog.present(Some(parent_widget));
    }

    /// Construct the unified Ethernet adapter dialog connected to [`NetworkController`].
    pub fn build_ethernet_with_controller(device: &EthernetDevice, controller: Arc<NetworkController>) -> adw::Dialog {
        let status_label = match device.state {
            EthernetDeviceState::Connected => "Connected • Active cable connection",
            EthernetDeviceState::Connecting => "Connecting • Activating wired profile",
            EthernetDeviceState::Disconnecting => "Disconnecting • Stopping interface",
            EthernetDeviceState::Disconnected => "Cable plugged in • Ready to connect",
            EthernetDeviceState::Failed => "Connection failed • Cable plugged in",
            EthernetDeviceState::CableUnplugged => "Cable unplugged • Plug in a cable to connect",
            EthernetDeviceState::Unmanaged => "Unmanaged by NetworkManager",
            EthernetDeviceState::Unknown => "Interface status unavailable",
        };
        let speed_part = device
            .speed_mbps
            .filter(|&s| s > 0)
            .map(|s| format!(" • {s} Mbps"))
            .unwrap_or_default();
        let subtitle = format!("{status_label}{speed_part}");

        let icon_css = match device.state {
            EthernetDeviceState::CableUnplugged | EthernetDeviceState::Unmanaged | EthernetDeviceState::Unknown => {
                "dim-label"
            }
            _ => "accent",
        };

        let content = build_dialog_content_box();
        content.append(&build_dialog_header(
            ethernet_icon_name(device.state),
            icon_css,
            &device.interface,
            &subtitle,
        ));

        let initial_uuid = device
            .active_connection_uuid
            .clone()
            .or_else(|| device.saved_profiles.first().map(|p| p.uuid.clone()));
        let selected_uuid = Rc::new(RefCell::new(initial_uuid.clone()));

        let dialog_window = create_modal_dialog(&device.interface);

        // ── Primary Action Buttons Directly Below Header ─────────────────────
        let actions_box = build_dialog_actions_box();
        match device.state {
            EthernetDeviceState::Connected | EthernetDeviceState::Disconnecting => {
                let btn = gtk4::Button::builder()
                    .label("Disconnect")
                    .css_classes(["pill"])
                    .build();
                btn.set_tooltip_text(Some("Deactivates IP connection while keeping cable plugged in"));
                let ctrl = Arc::clone(&controller);
                let iface = device.interface.clone();
                let dlg = dialog_window.clone();
                btn.connect_clicked(move |_| {
                    ctrl.dispatch(AppAction::DisconnectEthernet {
                        interface: iface.clone(),
                    });
                    close_dialog_if_presented(&dlg);
                });
                actions_box.append(&btn);
            }
            EthernetDeviceState::Disconnected | EthernetDeviceState::Failed | EthernetDeviceState::Connecting => {
                let btn = gtk4::Button::builder()
                    .label("Connect")
                    .css_classes(["suggested-action", "pill"])
                    .build();
                let ctrl = Arc::clone(&controller);
                let iface = device.interface.clone();
                let uuid_ref = Rc::clone(&selected_uuid);
                let dlg = dialog_window.clone();
                btn.connect_clicked(move |_| {
                    ctrl.dispatch(AppAction::ConnectEthernet {
                        interface: iface.clone(),
                        profile_uuid: uuid_ref.borrow().clone(),
                    });
                    close_dialog_if_presented(&dlg);
                });
                actions_box.append(&btn);
            }
            EthernetDeviceState::CableUnplugged | EthernetDeviceState::Unmanaged | EthernetDeviceState::Unknown => {
                let btn = gtk4::Button::builder()
                    .label("Connect")
                    .css_classes(["pill"])
                    .sensitive(false)
                    .build();
                let tip = match device.state {
                    EthernetDeviceState::CableUnplugged => "Connect an Ethernet cable to enable this interface",
                    EthernetDeviceState::Unmanaged => "Interface is unmanaged by NetworkManager",
                    _ => "Interface is currently unavailable",
                };
                btn.set_tooltip_text(Some(tip));
                actions_box.append(&btn);
            }
        }
        content.append(&actions_box);

        // ── Inline Collapsible Details & Settings (Zero Page Jumping) ────────
        let mut detail_items = vec![
            ("Interface", device.interface.clone()),
            ("Status", device.state.to_string()),
            ("MAC Address", device.hw_address.clone()),
        ];
        if let Some(ref perm) = device.permanent_hw_address {
            if perm != &device.hw_address {
                detail_items.push(("Hardware MAC", perm.clone()));
            }
        }
        if let Some(speed) = device.speed_mbps.filter(|&s| s > 0) {
            detail_items.push(("Link Speed", format!("{speed} Mbps")));
        }
        if let Some(ref ip4) = device.ip4_address {
            detail_items.push(("IPv4 Address", ip4.clone()));
        }
        if let Some(ref ip6) = device.ip6_address {
            detail_items.push(("IPv6 Address", ip6.clone()));
        }

        let details_summary = match (device.ip4_address.as_deref(), device.speed_mbps.filter(|&s| s > 0)) {
            (Some(ip4), Some(speed)) => format!("{ip4} • {speed} Mbps"),
            (Some(ip4), None) => ip4.to_string(),
            (None, Some(speed)) => format!("{speed} Mbps • {}", device.hw_address),
            (None, None) => device.hw_address.clone(),
        };

        let sections_group = adw::PreferencesGroup::new();
        sections_group.add(&build_details_expander_row(&details_summary, detail_items));

        let dns_handle: Option<DnsEditorHandle> = if let Some(ref u) = initial_uuid {
            let (settings_expander, handle) = build_attached_settings_expander(&controller, u.clone(), &dialog_window);
            sections_group.add(&settings_expander);
            Some(handle)
        } else {
            sections_group.add(&build_disabled_settings_row("No saved profile for this port yet"));
            None
        };
        content.append(&sections_group);

        // ── Optional Wired Profile Selector & Auto-Connect ───────────────────
        if !device.saved_profiles.is_empty() {
            let profile_group = adw::PreferencesGroup::builder().title("Wired Profile").build();

            let autoconnect_initial = initial_uuid
                .as_deref()
                .and_then(|u| device.saved_profiles.iter().find(|p| p.uuid == u))
                .map(|p| p.autoconnect)
                .unwrap_or(true);
            let (autoconnect_row, autoconnect_switch) =
                build_autoconnect_row(autoconnect_initial, "Activate when a cable is plugged in");

            {
                let ctrl_ac = Arc::clone(&controller);
                let uuid_ac = Rc::clone(&selected_uuid);
                autoconnect_switch.connect_user_toggled(move |enabled| {
                    if let Some(ref u) = *uuid_ac.borrow() {
                        ctrl_ac.dispatch(AppAction::SetSavedAutoconnect {
                            uuid: u.clone(),
                            autoconnect: enabled,
                        });
                    }
                });
            }

            if device.saved_profiles.len() > 1 {
                let model = gtk4::StringList::new(&[]);
                for prof in &device.saved_profiles {
                    model.append(&prof.name);
                }
                let selected_idx = initial_uuid
                    .as_deref()
                    .and_then(|u| device.saved_profiles.iter().position(|p| p.uuid == u))
                    .unwrap_or(0) as u32;
                let profile_combo = adw::ComboRow::builder()
                    .title("Profile")
                    .model(&model)
                    .selected(selected_idx)
                    .build();

                let profiles_list = device.saved_profiles.clone();
                let uuid_combo = Rc::clone(&selected_uuid);
                let ac_combo = autoconnect_switch;
                let dns_h = dns_handle;
                profile_combo.connect_selected_notify(move |combo| {
                    if let Some(prof) = profiles_list.get(combo.selected() as usize) {
                        *uuid_combo.borrow_mut() = Some(prof.uuid.clone());
                        ac_combo.set_active_silently(prof.autoconnect);
                        if let Some(ref h) = dns_h {
                            h.set_profile(prof.uuid.clone());
                        }
                    }
                });
                profile_group.add(&profile_combo);
            } else if let Some(prof) = device.saved_profiles.first() {
                profile_group.add(&detail_row("Profile", &prof.name));
            }

            profile_group.add(&autoconnect_row);
            content.append(&profile_group);
        }

        let toolbar = wrap_dialog_content(&content);
        dialog_window.set_child(Some(&toolbar));
        dialog_window
    }

    /// Present the unified modal dialog for any saved network profile (used from `Saved` tab).
    pub fn present_saved_profile_with_controller(
        parent_widget: &impl IsA<gtk4::Widget>,
        item: &SavedProfileItem,
        controller: Arc<NetworkController>,
    ) {
        let dialog = Self::build_saved_profile_with_controller(item, controller);
        dialog.present(Some(parent_widget));
    }

    /// Construct the unified modal dialog for a saved profile with top action pills,
    /// inline `Details` & `Settings` expanders, and `Auto-Connect` settings.
    pub fn build_saved_profile_with_controller(
        item: &SavedProfileItem,
        controller: Arc<NetworkController>,
    ) -> adw::Dialog {
        let p = &item.profile;
        let dialog_window = create_modal_dialog(&p.name);
        let content = build_dialog_content_box();

        let icon_name = saved_profile_icon_name(item);
        let base_subtitle = saved_profile_subtitle(item);
        let header_subtitle = if p.is_active {
            format!("Connected • {base_subtitle}")
        } else {
            base_subtitle
        };
        let header_css = if p.is_active { "accent" } else { "dim-label" };
        content.append(&build_dialog_header(icon_name, header_css, &p.name, &header_subtitle));

        // ── Top Horizontal Actions (Disconnect/Connect + Forget) ─────────────
        let actions_box = build_dialog_actions_box();
        let can_connect_now = can_connect_saved_profile(item)
            && (!matches!(p.kind, SavedConnectionKind::Wifi { .. }) || controller.current_state().wifi.is_wifi_enabled);
        if p.is_active {
            let btn = gtk4::Button::builder()
                .label("Disconnect")
                .css_classes(["pill"])
                .build();
            let ctrl = Arc::clone(&controller);
            let uuid = p.uuid.clone();
            let dlg = dialog_window.clone();
            btn.connect_clicked(move |_| {
                ctrl.dispatch(AppAction::DisconnectSavedProfile { uuid: uuid.clone() });
                close_dialog_if_presented(&dlg);
            });
            actions_box.append(&btn);
        } else if can_connect_now {
            let btn = gtk4::Button::builder()
                .label("Connect")
                .css_classes(["suggested-action", "pill"])
                .build();
            let ctrl = Arc::clone(&controller);
            let uuid = p.uuid.clone();
            let dlg = dialog_window.clone();
            btn.connect_clicked(move |_| {
                ctrl.dispatch(AppAction::ConnectSavedProfile { uuid: uuid.clone() });
                close_dialog_if_presented(&dlg);
            });
            actions_box.append(&btn);
        }

        let ctrl_forget = Arc::clone(&controller);
        let uuid_forget = p.uuid.clone();
        let forget_btn = build_forget_button(dialog_window.clone(), move || {
            ctrl_forget.dispatch(AppAction::DeleteSavedProfile {
                uuid: uuid_forget.clone(),
            });
        });
        actions_box.append(&forget_btn);
        content.append(&actions_box);

        // ── Inline Collapsible Details & Settings ────────────────────────────
        let iface_text = p
            .active_interface
            .as_deref()
            .or(p.interface_name.as_deref())
            .unwrap_or("Any available")
            .to_string();
        let last_connected = format_relative_time(p.last_connected_unix);

        let mut detail_items = vec![
            ("Profile Type", p.kind.label().to_string()),
            ("Interface", iface_text.clone()),
        ];
        if let Some(ref ip4) = p.ip4_address {
            detail_items.push(("IPv4 Address", ip4.clone()));
        }
        if let Some(ref ip6) = p.ip6_address {
            detail_items.push(("IPv6 Address", ip6.clone()));
        }
        detail_items.push(("Last Connected", last_connected.clone()));
        detail_items.push(("UUID", p.uuid.clone()));

        let details_summary = match &p.ip4_address {
            Some(ip4) => format!("{ip4} • {last_connected}"),
            None => format!("{iface_text} • {last_connected}"),
        };

        let sections_group = adw::PreferencesGroup::new();
        sections_group.add(&build_details_expander_row(&details_summary, detail_items));
        let (settings_expander, _) = build_attached_settings_expander(&controller, p.uuid.clone(), &dialog_window);
        sections_group.add(&settings_expander);
        content.append(&sections_group);

        content.append(&build_saved_autoconnect_group(
            &controller,
            p.uuid.clone(),
            p.autoconnect,
            p.autoconnect_priority,
        ));

        let toolbar = wrap_dialog_content(&content);
        dialog_window.set_child(Some(&toolbar));
        dialog_window
    }

    fn build_wifi_dialog_core(
        access_point: &WifiAccessPoint,
        matched_profile: Option<SavedProfileItem>,
        controller: Option<Arc<NetworkController>>,
        callbacks: WifiDialogCallbacks,
    ) -> adw::Dialog {
        let content = build_dialog_content_box();

        let status_prefix = if access_point.is_active {
            "Connected • "
        } else if access_point.is_saved {
            "Saved • "
        } else {
            ""
        };
        let metadata_text = format!(
            "{}{} • {} • {}%",
            status_prefix, access_point.band, access_point.security, access_point.strength
        );
        content.append(&build_dialog_header(
            signal_icon_name(access_point.strength),
            "accent",
            &access_point.ssid,
            &metadata_text,
        ));

        let password_entry_row = if Self::requires_password(access_point) {
            let password_group = adw::PreferencesGroup::new();
            let row = adw::PasswordEntryRow::builder().title("Password").build();
            password_group.add(&row);
            content.append(&password_group);
            Some(row)
        } else {
            None
        };

        let dialog_window = create_modal_dialog(&access_point.ssid);

        // ── Primary Actions Row Directly Above Details & Settings ─────────────
        let actions_box = build_dialog_actions_box();
        if access_point.is_active {
            let disconnect_btn = gtk4::Button::builder()
                .label("Disconnect")
                .css_classes(["pill"])
                .build();
            let on_disconnect = callbacks.on_disconnect;
            let ap_dis = access_point.clone();
            let dlg_dis = dialog_window.clone();
            disconnect_btn.connect_clicked(move |_| {
                on_disconnect(&ap_dis);
                close_dialog_if_presented(&dlg_dis);
            });
            actions_box.append(&disconnect_btn);

            let forget_btn = build_forget_pill(access_point.clone(), callbacks.on_forget, dialog_window.clone());
            actions_box.append(&forget_btn);
        } else {
            let connect_btn = gtk4::Button::builder()
                .label("Connect")
                .css_classes(["suggested-action", "pill"])
                .build();

            if let Some(ref pwd_row) = password_entry_row {
                connect_btn.set_sensitive(Self::can_submit_connection(true, pwd_row.text().as_str()));
                let btn_for_pwd = connect_btn.clone();
                pwd_row.connect_changed(move |entry| {
                    btn_for_pwd.set_sensitive(Self::can_submit_connection(true, entry.text().as_str()));
                });

                let btn_for_activate = connect_btn.clone();
                pwd_row.connect_entry_activated(move |_| {
                    if btn_for_activate.is_sensitive() {
                        btn_for_activate.emit_clicked();
                    }
                });
            }

            let dlg_con = dialog_window.clone();
            let ap_con = access_point.clone();
            let on_connect = callbacks.on_connect;
            connect_btn.connect_clicked(move |_| {
                let requires_password = password_entry_row.is_some();
                let password_text = password_entry_row
                    .as_ref()
                    .map(|entry| entry.text().to_string())
                    .unwrap_or_default();
                if !Self::can_submit_connection(requires_password, &password_text) {
                    return;
                }
                let password_opt = if password_text.is_empty() {
                    None
                } else {
                    Some(password_text)
                };
                close_dialog_if_presented(&dlg_con);
                on_connect(ap_con.clone(), password_opt);
            });
            actions_box.append(&connect_btn);

            if access_point.is_saved {
                let forget_btn = build_forget_pill(access_point.clone(), callbacks.on_forget, dialog_window.clone());
                actions_box.append(&forget_btn);
            }
        }
        content.append(&actions_box);

        // ── Inline Collapsible Details & Settings (Zero Page Jumping) ────────
        let network_name_display = if access_point.is_hidden {
            "[Hidden Network]".to_string()
        } else {
            access_point.ssid.clone()
        };
        let mut detail_items = vec![
            ("Name", network_name_display),
            ("Signal Strength", format!("{}%", access_point.strength)),
            ("Channel", format!("{}", access_point.channel)),
            (
                "Frequency",
                format!("{} ({} MHz)", access_point.band, access_point.frequency),
            ),
            ("Security", access_point.security.to_string()),
            ("Hardware Address (BSSID)", access_point.bssid.clone()),
        ];
        if access_point.max_bitrate_kbps > 0 {
            detail_items.push((
                "Maximum Speed",
                format!("{} Mbps", access_point.max_bitrate_kbps / 1000),
            ));
        }

        let mut details_summary_parts = Vec::new();
        if let Some(ref prof_item) = matched_profile {
            if let Some(ref ip4) = prof_item.profile.ip4_address {
                details_summary_parts.push(ip4.clone());
            }
            if let Some(ref iface) = prof_item.profile.active_interface {
                detail_items.push(("Interface", iface.clone()));
            }
            if let Some(ref ip4) = prof_item.profile.ip4_address {
                detail_items.push(("IPv4 Address", ip4.clone()));
            }
            if let Some(ref ip6) = prof_item.profile.ip6_address {
                detail_items.push(("IPv6 Address", ip6.clone()));
            }
        }
        details_summary_parts.push(format!("{} • Channel {}", access_point.band, access_point.channel));
        let details_summary = details_summary_parts.join(" • ");

        let sections_group = adw::PreferencesGroup::new();
        sections_group.add(&build_details_expander_row(&details_summary, detail_items));

        if let (Some(ctrl), Some(prof_item)) = (controller.as_ref(), matched_profile.as_ref()) {
            let (settings_expander, _) =
                build_attached_settings_expander(ctrl, prof_item.profile.uuid.clone(), &dialog_window);
            sections_group.add(&settings_expander);
            content.append(&sections_group);
            content.append(&build_saved_autoconnect_group(
                ctrl,
                prof_item.profile.uuid.clone(),
                prof_item.profile.autoconnect,
                prof_item.profile.autoconnect_priority,
            ));
        } else {
            sections_group.add(&build_disabled_settings_row("Connect first to customize settings"));
            content.append(&sections_group);
        }

        let toolbar = wrap_dialog_content(&content);
        dialog_window.set_child(Some(&toolbar));
        dialog_window
    }
}

fn find_wifi_profile(controller: &Arc<NetworkController>, ssid: &str) -> Option<SavedProfileItem> {
    controller.find_saved_wifi_profile(ssid)
}

const BACKDROP_DISMISS_CONTROLLER: &str = "netwerk-backdrop-dismiss";
const BACKDROP_CLICK_DRAG_TOLERANCE_PX: f64 = 8.0;

fn create_modal_dialog(title: &str) -> adw::Dialog {
    let dialog = adw::Dialog::builder()
        .title(title)
        .content_width(580)
        .follows_content_size(true)
        .presentation_mode(adw::DialogPresentationMode::Auto)
        .build();
    enable_backdrop_click_dismiss(&dialog);
    dialog
}

fn enable_backdrop_click_dismiss(dialog: &adw::Dialog) {
    dialog.connect_parent_notify(|dlg| {
        if dlg.parent().is_some() {
            attach_backdrop_dismiss_controllers(dlg);
        }
    });
    dialog.connect_map(attach_backdrop_dismiss_controllers);
}

fn attach_backdrop_dismiss_controllers(dialog: &adw::Dialog) {
    let mut queue = VecDeque::new();
    queue.push_back(dialog.clone().upcast::<gtk4::Widget>());

    while let Some(widget) = queue.pop_front() {
        if widget.css_name().as_str() == "dimming" {
            attach_backdrop_dismiss_gesture(dialog, &widget);
            continue;
        }

        let mut child = widget.first_child();
        while let Some(next) = child {
            queue.push_back(next.clone());
            child = next.next_sibling();
        }
    }
}

fn attach_backdrop_dismiss_gesture(dialog: &adw::Dialog, backdrop: &gtk4::Widget) {
    let controllers = backdrop.observe_controllers();
    let already_attached = (0..controllers.n_items())
        .filter_map(|i| controllers.item(i))
        .filter_map(|obj| obj.downcast::<gtk4::EventController>().ok())
        .any(|ctrl| ctrl.name().as_deref() == Some(BACKDROP_DISMISS_CONTROLLER));
    if already_attached {
        return;
    }

    let gesture = gtk4::GestureClick::builder()
        .name(BACKDROP_DISMISS_CONTROLLER)
        .button(1)
        .propagation_phase(gtk4::PropagationPhase::Capture)
        .build();
    let press_origin: Rc<Cell<Option<(f64, f64)>>> = Rc::new(Cell::new(None));

    {
        let origin = Rc::clone(&press_origin);
        gesture.connect_pressed(move |_, _, x, y| {
            origin.set(Some((x, y)));
        });
    }
    {
        let origin = Rc::clone(&press_origin);
        gesture.connect_cancel(move |_, _| {
            origin.set(None);
        });
    }
    {
        let origin = Rc::clone(&press_origin);
        let dlg_weak = dialog.downgrade();
        gesture.connect_released(move |g, n_press, x, y| {
            let start = origin.take();
            if n_press < 1 {
                return;
            }
            let Some(widget) = g.widget() else {
                return;
            };
            if !widget.contains(x, y) {
                return;
            }
            let is_plain_click =
                start.is_some_and(|(px, py)| (x - px).hypot(y - py) <= BACKDROP_CLICK_DRAG_TOLERANCE_PX);
            if !is_plain_click {
                return;
            }
            if let Some(d) = dlg_weak.upgrade() {
                close_dialog_if_presented(&d);
            }
        });
    }

    backdrop.add_controller(gesture);
}

fn build_dialog_content_box() -> gtk4::Box {
    gtk4::Box::builder()
        .orientation(gtk4::Orientation::Vertical)
        .spacing(16)
        .width_request(540)
        .margin_top(4)
        .margin_bottom(24)
        .margin_start(20)
        .margin_end(20)
        .build()
}

fn build_dialog_actions_box() -> gtk4::Box {
    gtk4::Box::builder()
        .orientation(gtk4::Orientation::Horizontal)
        .spacing(10)
        .homogeneous(true)
        .halign(gtk4::Align::Fill)
        .build()
}

fn close_dialog_if_presented(dialog: &adw::Dialog) {
    if dialog.parent().is_some() {
        dialog.close();
    }
}

fn wrap_dialog_content(content: &gtk4::Box) -> adw::ToastOverlay {
    let header_bar = adw::HeaderBar::new();
    header_bar.set_show_title(false);

    let clamp = adw::Clamp::builder()
        .maximum_size(600)
        .tightening_threshold(480)
        .child(content)
        .build();

    let scrolled = gtk4::ScrolledWindow::builder()
        .hscrollbar_policy(gtk4::PolicyType::Never)
        .vscrollbar_policy(gtk4::PolicyType::Automatic)
        .propagate_natural_height(true)
        .child(&clamp)
        .build();

    let toolbar = adw::ToolbarView::new();
    toolbar.add_top_bar(&header_bar);
    toolbar.set_content(Some(&scrolled));

    let toast_overlay = adw::ToastOverlay::new();
    toast_overlay.set_child(Some(&toolbar));
    toast_overlay
}

fn build_details_expander_row(subtitle: &str, items: Vec<(&'static str, String)>) -> adw::ExpanderRow {
    let expander = adw::ExpanderRow::builder()
        .title("Details")
        .subtitle(glib::markup_escape_text(subtitle))
        .build();
    let info_icon = gtk4::Image::from_icon_name("dialog-information-symbolic");
    info_icon.set_pixel_size(18);
    info_icon.add_css_class("dim-label");
    expander.add_prefix(&info_icon);

    // Defer creating selectable property rows until the user expands Details so opening a dialog stays sub-frame.
    let pending_items = Rc::new(RefCell::new(Some(items)));
    expander.connect_expanded_notify(move |exp| {
        if !exp.is_expanded() {
            return;
        }
        let Some(rows) = pending_items.borrow_mut().take() else {
            return;
        };
        for (label, value) in rows {
            exp.add_row(&detail_row(
                &glib::markup_escape_text(label),
                &glib::markup_escape_text(&value),
            ));
        }
    });
    expander
}

fn build_attached_settings_expander(
    controller: &Arc<NetworkController>,
    uuid: String,
    dialog: &adw::Dialog,
) -> (adw::ExpanderRow, DnsEditorHandle) {
    let current_summary = controller
        .dns_profile_if_selected(&uuid)
        .map(|p| DnsEditor::format_summary(Some(&p)))
        .unwrap_or_else(|| "Automatic or custom DNS resolvers".to_string());

    let settings_expander = build_settings_expander_row(&current_summary);
    let dlg_weak = dialog.downgrade();
    let on_saved: Rc<dyn Fn()> = Rc::new(move || {
        if let Some(dlg) = dlg_weak.upgrade() {
            close_dialog_if_presented(&dlg);
        }
    });
    let handle =
        DnsEditor::attach_to_expander_with_on_saved(&settings_expander, Arc::clone(controller), uuid, Some(on_saved));
    (settings_expander, handle)
}

fn build_autoconnect_row(initial: bool, subtitle: &str) -> (adw::ActionRow, GuardedSwitch) {
    let autoconnect_switch = GuardedSwitch::new(initial);
    let autoconnect_row = adw::ActionRow::builder()
        .title("Connect Automatically")
        .subtitle(subtitle)
        .activatable_widget(autoconnect_switch.widget())
        .build();
    autoconnect_row.add_suffix(autoconnect_switch.widget());
    (autoconnect_row, autoconnect_switch)
}

fn build_saved_autoconnect_group(
    controller: &Arc<NetworkController>,
    uuid: String,
    initial_autoconnect: bool,
    initial_priority: i32,
) -> adw::PreferencesGroup {
    let ac_group = adw::PreferencesGroup::builder().title("Auto-Connect").build();
    let (autoconnect_row, autoconnect_switch) =
        build_autoconnect_row(initial_autoconnect, "Connect automatically when available");
    {
        let ctrl_ac = Arc::clone(controller);
        let uuid_ac = uuid.clone();
        autoconnect_switch.connect_user_toggled(move |enabled| {
            ctrl_ac.dispatch(AppAction::SetSavedAutoconnect {
                uuid: uuid_ac.clone(),
                autoconnect: enabled,
            });
        });
    }
    ac_group.add(&autoconnect_row);

    let priority_spin = gtk4::SpinButton::with_range(-999.0, 999.0, 1.0);
    priority_spin.set_value(f64::from(initial_priority));
    priority_spin.set_valign(gtk4::Align::Center);
    priority_spin.set_width_chars(4);
    priority_spin.set_tooltip_text(Some("Higher values take precedence (-999 to 999)"));

    let priority_apply_btn = gtk4::Button::builder()
        .label("Set")
        .css_classes(["flat"])
        .valign(gtk4::Align::Center)
        .build();
    {
        let ctrl_prio = Arc::clone(controller);
        let uuid_prio = uuid.clone();
        let spin = priority_spin.clone();
        priority_apply_btn.connect_clicked(move |_| {
            ctrl_prio.dispatch(AppAction::SetSavedPriority {
                uuid: uuid_prio.clone(),
                priority: spin.value_as_int(),
            });
        });
    }

    let priority_box = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Horizontal)
        .spacing(6)
        .valign(gtk4::Align::Center)
        .build();
    priority_box.append(&priority_spin);
    priority_box.append(&priority_apply_btn);

    let priority_row = adw::ActionRow::builder()
        .title("Autoconnect Priority")
        .subtitle("Higher priority profiles connect first")
        .build();
    priority_row.add_suffix(&priority_box);
    ac_group.add(&priority_row);

    // Sync Auto-Connect switch & priority when async controller actions finish or revert on error
    let target_uuid = uuid;
    let initial_saved = controller.current_state().saved;
    let mut app_rx = controller.subscribe_state();
    let switch_weak = autoconnect_switch.widget().downgrade();
    let spin_weak = priority_spin.downgrade();
    let set_weak = priority_apply_btn.downgrade();
    let ac_guard = autoconnect_switch;

    glib::spawn_future_local(async move {
        let mut prev = initial_saved;
        while let Some(app_state) = app_rx.recv().await {
            let Some(sw) = switch_weak.upgrade() else {
                break;
            };
            if app_state.saved != prev {
                prev = app_state.saved;
                let is_pending = prev.pending_uuids.contains(&target_uuid);
                sw.set_sensitive(!is_pending);
                if let Some(btn) = set_weak.upgrade() {
                    btn.set_sensitive(!is_pending);
                }
                if !is_pending {
                    if let Some(updated) = prev.profiles.iter().find(|i| i.profile.uuid == target_uuid) {
                        if sw.is_active() != updated.profile.autoconnect {
                            ac_guard.set_active_silently(updated.profile.autoconnect);
                        }
                        if let Some(spin) = spin_weak.upgrade() {
                            if !spin.has_focus() && spin.value_as_int() != updated.profile.autoconnect_priority {
                                spin.set_value(f64::from(updated.profile.autoconnect_priority));
                            }
                        }
                    }
                }
            }
        }
    });

    ac_group
}

fn build_settings_expander_row(subtitle: &str) -> adw::ExpanderRow {
    let expander = adw::ExpanderRow::builder()
        .title("Settings")
        .subtitle(glib::markup_escape_text(subtitle))
        .build();
    let settings_icon = gtk4::Image::from_icon_name("preferences-system-symbolic");
    settings_icon.set_pixel_size(18);
    settings_icon.add_css_class("dim-label");
    expander.add_prefix(&settings_icon);
    expander
}

fn build_disabled_settings_row(subtitle: &str) -> adw::ActionRow {
    let row = adw::ActionRow::builder()
        .title("Settings")
        .subtitle(glib::markup_escape_text(subtitle))
        .activatable(false)
        .sensitive(false)
        .build();
    let settings_icon = gtk4::Image::from_icon_name("preferences-system-symbolic");
    settings_icon.set_pixel_size(18);
    settings_icon.add_css_class("dim-label");
    row.add_prefix(&settings_icon);
    row
}

fn build_forget_button(dialog: adw::Dialog, on_forget: impl Fn() + 'static) -> gtk4::Button {
    let forget_content = adw::ButtonContent::builder()
        .icon_name("user-trash-symbolic")
        .label("Forget")
        .build();
    let forget_btn = gtk4::Button::builder()
        .child(&forget_content)
        .css_classes(["destructive-action", "pill"])
        .build();
    forget_btn.connect_clicked(move |_| {
        on_forget();
        close_dialog_if_presented(&dialog);
    });
    forget_btn
}

fn build_forget_pill(
    ap: WifiAccessPoint,
    on_forget: Rc<dyn Fn(&WifiAccessPoint)>,
    dialog: adw::Dialog,
) -> gtk4::Button {
    build_forget_button(dialog, move || {
        on_forget(&ap);
    })
}
