#![forbid(unsafe_code)]

use crate::service::{EthernetDeviceState, SavedConnectionKind, SavedProfileItem};
use crate::ui::controller::NetworkController;
use crate::ui::network_dialog::WifiNetworkDialog;
use gtk4::glib;
use gtk4::prelude::*;
use libadwaita as adw;
use libadwaita::prelude::*;
use std::cell::Cell;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

/// Canonical signal-strength symbolic icon mapper (SSOT across Wi-Fi rows, dialogs, and Saved).
pub fn signal_icon_name(strength: u8) -> &'static str {
    match strength {
        80..=100 => "network-wireless-signal-excellent-symbolic",
        55..=79 => "network-wireless-signal-good-symbolic",
        25..=54 => "network-wireless-signal-ok-symbolic",
        _ => "network-wireless-signal-weak-symbolic",
    }
}

/// Canonical wired Ethernet symbolic icon mapper (SSOT across Ethernet page, dialogs, and Settings).
pub fn ethernet_icon_name(state: EthernetDeviceState) -> &'static str {
    match state {
        EthernetDeviceState::CableUnplugged | EthernetDeviceState::Unmanaged | EthernetDeviceState::Unknown => {
            "network-wired-disconnected-symbolic"
        }
        EthernetDeviceState::Connecting | EthernetDeviceState::Disconnecting => "network-wired-acquiring-symbolic",
        EthernetDeviceState::Connected | EthernetDeviceState::Disconnected | EthernetDeviceState::Failed => {
            "network-wired-symbolic"
        }
    }
}

/// Standard trailing disclosure chevron for clickable `adw::ActionRow` entries (SSOT).
pub fn action_row_chevron() -> gtk4::Image {
    let chevron = gtk4::Image::from_icon_name("go-next-symbolic");
    chevron.set_pixel_size(16);
    chevron.add_css_class("dim-label");
    chevron.set_valign(gtk4::Align::Center);
    chevron
}

/// Canonical symbolic icon for a [`SavedProfileItem`] (SSOT across `Saved` list rows and dialogs).
pub fn saved_profile_icon_name(item: &SavedProfileItem) -> &'static str {
    match &item.profile.kind {
        SavedConnectionKind::Wifi { .. } => match &item.in_range_ap {
            Some(ap) => signal_icon_name(ap.strength),
            None => "network-wireless-offline-symbolic",
        },
        other => other.icon_name(),
    }
}

/// Canonical concise subtitle for a [`SavedProfileItem`] (SSOT across `Saved` list rows and dialogs).
pub fn saved_profile_subtitle(item: &SavedProfileItem) -> String {
    let p = &item.profile;
    match &p.kind {
        SavedConnectionKind::Wifi { security, .. } => {
            if let Some(ref ap) = item.in_range_ap {
                format!("{} • {} • {}%", ap.band, security, ap.strength)
            } else {
                format!("{security} • {}", format_relative_time(p.last_connected_unix))
            }
        }
        SavedConnectionKind::Ethernet { mac_address } => {
            let mut parts = Vec::new();
            if let Some(iface) = p.active_interface.as_ref().or(p.interface_name.as_ref()) {
                parts.push(iface.clone());
            }
            if let Some(ref mac) = mac_address {
                parts.push(mac.clone());
            }
            if let Some(ref ip4) = p.ip4_address {
                parts.push(ip4.clone());
            }
            if parts.is_empty() {
                format_relative_time(p.last_connected_unix)
            } else {
                parts.join(" • ")
            }
        }
        SavedConnectionKind::Vpn { service_type } => {
            let short_service = service_type.rsplit('.').next().unwrap_or(service_type);
            match &p.ip4_address {
                Some(ip4) => format!("{short_service} • {ip4}"),
                None => format!("{short_service} • {}", format_relative_time(p.last_connected_unix)),
            }
        }
        SavedConnectionKind::WireGuard { peer_count, endpoint } => match endpoint {
            Some(ep) => format!("{peer_count} peer(s) • {ep}"),
            None => format!("{peer_count} peer(s)"),
        },
        SavedConnectionKind::Bluetooth { bt_type } => {
            format!("{bt_type} • {}", format_relative_time(p.last_connected_unix))
        }
        SavedConnectionKind::Mobile { apn_or_number } => match apn_or_number {
            Some(apn) => format!("APN {apn}"),
            None => format_relative_time(p.last_connected_unix),
        },
        SavedConnectionKind::Other { raw_type } => {
            if raw_type.is_empty() {
                format_relative_time(p.last_connected_unix)
            } else {
                format!("{raw_type} • {}", format_relative_time(p.last_connected_unix))
            }
        }
    }
}

/// Whether an inactive [`SavedProfileItem`] can currently be activated from the UI.
pub fn can_connect_saved_profile(item: &SavedProfileItem) -> bool {
    !item.profile.is_active
        && match &item.profile.kind {
            SavedConnectionKind::Wifi { .. } => item.in_range_ap.is_some(),
            SavedConnectionKind::Vpn { .. }
            | SavedConnectionKind::WireGuard { .. }
            | SavedConnectionKind::Bluetooth { .. }
            | SavedConnectionKind::Mobile { .. } => true,
            SavedConnectionKind::Ethernet { .. } | SavedConnectionKind::Other { .. } => false,
        }
}

/// Builds a clean clickable row for a saved Wi-Fi or Ethernet profile inside its tab's `Saved` section (SSOT).
pub fn build_saved_profile_row(
    item: &SavedProfileItem,
    is_pending: bool,
    controller: &Arc<NetworkController>,
) -> adw::ActionRow {
    let p = &item.profile;
    let row = adw::ActionRow::builder()
        .title(glib::markup_escape_text(&p.name))
        .subtitle(glib::markup_escape_text(&saved_profile_subtitle(item)))
        .activatable(!is_pending)
        .build();

    let prefix_icon = gtk4::Image::from_icon_name(saved_profile_icon_name(item));
    prefix_icon.set_pixel_size(20);
    if !p.is_active && matches!(p.kind, SavedConnectionKind::Wifi { .. }) && item.in_range_ap.is_none() {
        prefix_icon.add_css_class("dim-label");
    }
    row.add_prefix(&prefix_icon);

    if is_pending {
        row.add_suffix(&transition_suffix("Updating"));
    } else {
        if p.is_active {
            row.add_suffix(&status_badge("Connected", &["success"]));
        }
        row.add_suffix(&action_row_chevron());
    }

    let item_for_dialog = item.clone();
    let ctrl_dialog = Arc::clone(controller);
    row.connect_activated(move |r| {
        WifiNetworkDialog::present_saved_profile_with_controller(r, &item_for_dialog, Arc::clone(&ctrl_dialog));
    });

    row
}

/// Builds a standard responsive scrollable page container clamped to `max_width` (SSOT).
pub fn build_scrolled_page(max_width: i32) -> (gtk4::ScrolledWindow, gtk4::Box) {
    let content_box = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Vertical)
        .spacing(24)
        .margin_top(24)
        .margin_bottom(24)
        .margin_start(16)
        .margin_end(16)
        .build();

    let clamp = adw::Clamp::builder()
        .maximum_size(max_width)
        .tightening_threshold(450)
        .child(&content_box)
        .build();

    let scrolled = gtk4::ScrolledWindow::builder()
        .hscrollbar_policy(gtk4::PolicyType::Never)
        .vscrollbar_policy(gtk4::PolicyType::Automatic)
        .propagate_natural_height(true)
        .child(&clamp)
        .build();

    (scrolled, content_box)
}

/// Builds a compact status pill/caption label (e.g. "Connected", "Unplugged", "VPN").
pub fn status_badge(label: &str, css_classes: &[&str]) -> gtk4::Label {
    let mut classes = Vec::with_capacity(css_classes.len() + 1);
    classes.extend_from_slice(css_classes);
    if !classes.contains(&"caption") {
        classes.push("caption");
    }
    gtk4::Label::builder()
        .label(label)
        .css_classes(classes)
        .valign(gtk4::Align::Center)
        .build()
}

/// Builds a transition suffix containing status text + always-active `adw::Spinner`.
pub fn transition_suffix(status_label: &str) -> gtk4::Box {
    let container = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Horizontal)
        .spacing(8)
        .valign(gtk4::Align::Center)
        .build();

    let label = status_badge(status_label, &["dim-label", "caption"]);
    let spinner = adw::Spinner::new();
    spinner.set_valign(gtk4::Align::Center);

    container.append(&label);
    container.append(&spinner);
    container
}

/// Builds the shared centered modal dialog header (64px symbolic icon, `title-1`, centered subtitle).
pub fn build_dialog_header(icon_name: &str, css_class: &str, title: &str, subtitle: &str) -> gtk4::Box {
    let large_icon = gtk4::Image::from_icon_name(icon_name);
    large_icon.set_pixel_size(64);
    large_icon.set_halign(gtk4::Align::Center);
    large_icon.add_css_class(css_class);

    let title_label = gtk4::Label::builder()
        .label(title)
        .css_classes(["title-1"])
        .halign(gtk4::Align::Center)
        .justify(gtk4::Justification::Center)
        .wrap(true)
        .wrap_mode(gtk4::pango::WrapMode::WordChar)
        .build();

    let subtitle_label = gtk4::Label::builder()
        .label(subtitle)
        .css_classes(["dim-label", "body"])
        .halign(gtk4::Align::Center)
        .justify(gtk4::Justification::Center)
        .wrap(true)
        .wrap_mode(gtk4::pango::WrapMode::WordChar)
        .build();

    let header = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Vertical)
        .spacing(8)
        .halign(gtk4::Align::Center)
        .margin_top(10)
        .margin_bottom(10)
        .build();
    header.append(&large_icon);
    header.append(&title_label);
    header.append(&subtitle_label);
    header
}

/// Builds an Adwaita property row (`title` small label over crisp selectable `value`).
pub fn detail_row(title: &str, value: &str) -> adw::ActionRow {
    adw::ActionRow::builder()
        .title(title)
        .subtitle(value)
        .subtitle_selectable(true)
        .css_classes(["property"])
        .build()
}

/// Centered loading view backed by `adw::Spinner` so animations stay smooth across tab switches.
pub fn loading_state_box() -> gtk4::Box {
    let loading_box = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Vertical)
        .spacing(12)
        .valign(gtk4::Align::Center)
        .halign(gtk4::Align::Center)
        .build();
    let spinner = adw::Spinner::new();
    spinner.set_width_request(32);
    spinner.set_height_request(32);
    loading_box.append(&spinner);
    loading_box
}

/// Switch wrapper that cleanly distinguishes programmatic state updates from user toggles (SSOT).
#[derive(Clone)]
pub struct GuardedSwitch {
    widget: gtk4::Switch,
    updating: Rc<Cell<bool>>,
}

impl GuardedSwitch {
    pub fn new(active: bool) -> Self {
        let widget = gtk4::Switch::builder()
            .active(active)
            .valign(gtk4::Align::Center)
            .build();
        Self {
            widget,
            updating: Rc::new(Cell::new(false)),
        }
    }

    pub fn widget(&self) -> &gtk4::Switch {
        &self.widget
    }

    pub fn set_active_silently(&self, active: bool) {
        self.updating.set(true);
        self.widget.set_active(active);
        self.widget.set_state(active);
        self.updating.set(false);
    }

    pub fn connect_user_toggled<F: Fn(bool) + 'static>(&self, on_toggle: F) {
        let updating = Rc::clone(&self.updating);
        self.widget.connect_state_set(move |_sw, new_state| {
            if !updating.get() {
                on_toggle(new_state);
            }
            glib::Propagation::Proceed
        });
    }
}

enum LoadingIdle {
    Text(String),
    Widget(gtk4::Widget),
}

/// Button wrapper that cleanly toggles between its idle label/icon and an `adw::Spinner` during async work.
#[derive(Clone)]
pub struct LoadingButton {
    button: gtk4::Button,
    idle: Rc<LoadingIdle>,
    is_loading: Rc<Cell<bool>>,
}

impl LoadingButton {
    pub fn with_label(label: &str, css_classes: &[&str]) -> Self {
        let button = gtk4::Button::builder()
            .label(label)
            .css_classes(css_classes)
            .valign(gtk4::Align::Center)
            .build();
        Self {
            button,
            idle: Rc::new(LoadingIdle::Text(label.to_string())),
            is_loading: Rc::new(Cell::new(false)),
        }
    }

    pub fn with_icon_and_label(icon_name: &str, label: &str, css_classes: &[&str]) -> Self {
        let content = adw::ButtonContent::builder().icon_name(icon_name).label(label).build();
        let button = gtk4::Button::builder()
            .child(&content)
            .css_classes(css_classes)
            .valign(gtk4::Align::Center)
            .build();
        Self {
            button,
            idle: Rc::new(LoadingIdle::Widget(content.upcast())),
            is_loading: Rc::new(Cell::new(false)),
        }
    }

    pub fn widget(&self) -> &gtk4::Button {
        &self.button
    }

    pub fn set_loading(&self, loading: bool) {
        if self.is_loading.get() == loading {
            return;
        }
        self.is_loading.set(loading);
        if loading {
            let spinner = adw::Spinner::new();
            spinner.set_width_request(16);
            spinner.set_height_request(16);
            self.button.set_child(Some(&spinner));
            self.button.set_sensitive(false);
        } else {
            match &*self.idle {
                LoadingIdle::Text(text) => self.button.set_label(text),
                LoadingIdle::Widget(w) => self.button.set_child(Some(w)),
            }
            self.button.set_sensitive(true);
        }
    }
}

/// Removes all child widgets from a vertical container (`gtk4::Box`).
pub fn clear_box_children(container: &gtk4::Box) {
    while let Some(child) = container.first_child() {
        container.remove(&child);
    }
}

/// Formats a Unix timestamp in seconds as a concise human-readable relative string.
pub fn format_relative_time(timestamp_unix: Option<u64>) -> String {
    let Some(ts) = timestamp_unix.filter(|&v| v > 0) else {
        return "Never connected".to_string();
    };

    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);

    if ts > now {
        return "Recently".to_string();
    }

    let diff = now - ts;
    if diff < 60 {
        "Just now".to_string()
    } else if diff < 3600 {
        format!("Connected {}m ago", diff / 60)
    } else if diff < 86_400 {
        let hours = diff / 3600;
        if hours == 1 {
            "Connected 1 hour ago".to_string()
        } else {
            format!("Connected {hours} hours ago")
        }
    } else if diff < 86_400 * 30 {
        let days = diff / 86_400;
        if days == 1 {
            "Connected yesterday".to_string()
        } else {
            format!("Connected {days} days ago")
        }
    } else {
        let months = diff / (86_400 * 30);
        if months <= 1 {
            "Connected 1 month ago".to_string()
        } else {
            format!("Connected {months} months ago")
        }
    }
}
