#![forbid(unsafe_code)]

use crate::service::{EthernetDevice, EthernetDeviceState};
use crate::ui::components::{
    action_row_chevron, build_scrolled_page, clear_box_children, ethernet_icon_name, loading_state_box, status_badge,
    transition_suffix,
};
use crate::ui::controller::NetworkController;
use crate::ui::network_dialog::WifiNetworkDialog;
use crate::ui::state::{AppAction, EthernetState};
use gtk4::glib;
use gtk4::prelude::*;
use libadwaita as adw;
use libadwaita::prelude::*;
use std::rc::Rc;
use std::sync::Arc;

/// Wired Ethernet connectors page mirroring `WifiPage` cleanliness: lists active and
/// available wired interfaces without duplicating technical details shown in the dialog.
pub struct EthernetPage {
    pub widget: gtk4::Widget,
}

impl Default for EthernetPage {
    fn default() -> Self {
        Self::new()
    }
}

impl EthernetPage {
    /// Constructs a static placeholder page when no controller is attached.
    pub fn new() -> Self {
        let status_page = adw::StatusPage::builder()
            .title("No Ethernet Interfaces")
            .description("Connect a wired adapter or dock to see Ethernet interfaces here.")
            .icon_name("network-wired-symbolic")
            .build();

        Self {
            widget: status_page.upcast(),
        }
    }

    /// Constructs a reactive `EthernetPage` wired into the shared `NetworkController`.
    pub fn with_controller(controller: Arc<NetworkController>) -> Self {
        let stack = gtk4::Stack::new();
        stack.set_transition_type(gtk4::StackTransitionType::Crossfade);

        // ── Loading State ─────────────────────────────────────────────────────
        stack.add_named(&loading_state_box(), Some("loading"));

        // ── Empty State ───────────────────────────────────────────────────────
        let empty_page = adw::StatusPage::builder()
            .title("No Ethernet Interfaces")
            .description("Connect a wired adapter or dock to see Ethernet interfaces here.")
            .icon_name("network-wired-symbolic")
            .build();
        stack.add_named(&empty_page, Some("empty"));

        // ── Populated State ───────────────────────────────────────────────────
        let (scrolled, content_box) = build_scrolled_page(650);
        stack.add_named(&scrolled, Some("list"));

        let render_state: Rc<dyn Fn(&EthernetState)> = {
            let stack = stack.clone();
            let controller = Arc::clone(&controller);

            Rc::new(move |eth: &EthernetState| {
                if !eth.is_loaded {
                    stack.set_visible_child_name("loading");
                    return;
                }

                if eth.devices.is_empty() {
                    clear_box_children(&content_box);
                    stack.set_visible_child_name("empty");
                    return;
                }

                stack.set_visible_child_name("list");
                clear_box_children(&content_box);

                let refresh_btn = gtk4::Button::builder()
                    .icon_name("view-refresh-symbolic")
                    .tooltip_text("Refresh Ethernet interfaces")
                    .css_classes(["flat", "circular"])
                    .valign(gtk4::Align::Center)
                    .build();
                let ctrl_refresh = Arc::clone(&controller);
                refresh_btn.connect_clicked(move |_| {
                    ctrl_refresh.dispatch(AppAction::RefreshEthernet);
                });

                let (active_devs, other_devs): (Vec<&EthernetDevice>, Vec<&EthernetDevice>) =
                    eth.devices.iter().partition(|dev| {
                        matches!(
                            dev.state,
                            EthernetDeviceState::Connected
                                | EthernetDeviceState::Connecting
                                | EthernetDeviceState::Disconnecting
                        )
                    });

                if !active_devs.is_empty() {
                    let active_group = adw::PreferencesGroup::builder().title("Ethernet").build();
                    active_group.set_header_suffix(Some(&refresh_btn));
                    for dev in active_devs {
                        let is_pending = eth.pending_interfaces.contains(&dev.interface);
                        active_group.add(&build_ethernet_row(dev, is_pending, &controller));
                    }
                    content_box.append(&active_group);

                    if !other_devs.is_empty() {
                        let connectors_group = adw::PreferencesGroup::builder().title("Interfaces").build();
                        for dev in other_devs {
                            let is_pending = eth.pending_interfaces.contains(&dev.interface);
                            connectors_group.add(&build_ethernet_row(dev, is_pending, &controller));
                        }
                        content_box.append(&connectors_group);
                    }
                } else {
                    let connectors_group = adw::PreferencesGroup::builder().title("Ethernet").build();
                    connectors_group.set_header_suffix(Some(&refresh_btn));
                    for dev in other_devs {
                        let is_pending = eth.pending_interfaces.contains(&dev.interface);
                        connectors_group.add(&build_ethernet_row(dev, is_pending, &controller));
                    }
                    content_box.append(&connectors_group);
                }
            })
        };

        let initial = controller.current_state().ethernet;
        render_state(&initial);

        let mut app_rx = controller.subscribe_state();
        let render_cb = Rc::clone(&render_state);
        glib::spawn_future_local(async move {
            let mut prev = initial;
            while let Some(app_state) = app_rx.recv().await {
                if app_state.ethernet != prev {
                    prev = app_state.ethernet;
                    render_cb(&prev);
                }
            }
        });

        Self { widget: stack.upcast() }
    }
}

fn state_badge(state: EthernetDeviceState) -> (&'static str, &'static [&'static str]) {
    match state {
        EthernetDeviceState::Connected => ("Connected", &["success"]),
        EthernetDeviceState::Connecting => ("Connecting", &["accent"]),
        EthernetDeviceState::Disconnecting => ("Disconnecting", &["dim-label"]),
        EthernetDeviceState::Disconnected => ("Disconnected", &["dim-label"]),
        EthernetDeviceState::Failed => ("Failed", &["error"]),
        EthernetDeviceState::CableUnplugged => ("Unplugged", &["warning"]),
        EthernetDeviceState::Unmanaged => ("Unmanaged", &["dim-label"]),
        EthernetDeviceState::Unknown => ("Unavailable", &["dim-label"]),
    }
}

fn build_ethernet_subtitle(dev: &EthernetDevice) -> String {
    let custom_profile_name = dev
        .active_connection_id
        .as_deref()
        .filter(|id| !id.is_empty() && *id != dev.interface);

    match dev.state {
        EthernetDeviceState::Connected => {
            let mut parts = Vec::new();
            if let Some(conn) = custom_profile_name {
                parts.push(conn.to_string());
            }
            if let Some(ref ip4) = dev.ip4_address {
                parts.push(ip4.clone());
            }
            if let Some(speed) = dev.speed_mbps.filter(|&s| s > 0) {
                parts.push(format!("{speed} Mbps"));
            }
            if parts.is_empty() {
                "Active wired connection".to_string()
            } else {
                parts.join(" • ")
            }
        }
        EthernetDeviceState::Connecting => "Connecting…".to_string(),
        EthernetDeviceState::Disconnecting => "Disconnecting…".to_string(),
        EthernetDeviceState::Disconnected => match dev.speed_mbps.filter(|&s| s > 0) {
            Some(speed) => format!("Cable plugged in • {speed} Mbps"),
            None => "Cable plugged in".to_string(),
        },
        EthernetDeviceState::Failed => "Connection failed • Cable plugged in".to_string(),
        EthernetDeviceState::CableUnplugged => "Cable unplugged".to_string(),
        EthernetDeviceState::Unmanaged => "Unmanaged".to_string(),
        EthernetDeviceState::Unknown => "Interface unavailable".to_string(),
    }
}

fn build_ethernet_row(dev: &EthernetDevice, is_pending: bool, controller: &Arc<NetworkController>) -> adw::ActionRow {
    let summary = build_ethernet_subtitle(dev);

    let row = adw::ActionRow::builder()
        .title(glib::markup_escape_text(&dev.interface))
        .subtitle(glib::markup_escape_text(&summary))
        .activatable(true)
        .build();

    let nic_icon = gtk4::Image::from_icon_name(ethernet_icon_name(dev.state));
    nic_icon.set_pixel_size(20);
    if matches!(
        dev.state,
        EthernetDeviceState::CableUnplugged | EthernetDeviceState::Unmanaged | EthernetDeviceState::Unknown
    ) {
        nic_icon.add_css_class("dim-label");
    }
    row.add_prefix(&nic_icon);

    let transitioning = is_pending
        || matches!(
            dev.state,
            EthernetDeviceState::Connecting | EthernetDeviceState::Disconnecting
        );
    if transitioning {
        let label = match dev.state {
            EthernetDeviceState::Disconnecting => "Disconnecting",
            _ => "Connecting",
        };
        row.add_suffix(&transition_suffix(label));
    } else {
        let (badge_label, badge_css) = state_badge(dev.state);
        row.add_suffix(&status_badge(badge_label, badge_css));
        row.add_suffix(&action_row_chevron());
    }

    let dev_dialog = dev.clone();
    let ctrl_dialog = Arc::clone(controller);
    row.connect_activated(move |r| {
        WifiNetworkDialog::present_ethernet_with_controller(r, &dev_dialog, Arc::clone(&ctrl_dialog));
    });

    row
}
