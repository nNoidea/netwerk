#![forbid(unsafe_code)]

use super::components::{action_row_chevron, signal_icon_name, status_badge, transition_suffix};
use crate::service::{WifiAccessPoint, WifiSecurity};
use libadwaita as adw;
use libadwaita::prelude::*;

/// Reusable Libadwaita ActionRow displaying safe Wi-Fi access point metadata and interactive affordance.
#[derive(Clone)]
pub struct WifiNetworkRow {
    action_row: adw::ActionRow,
}

impl WifiNetworkRow {
    /// Return the appropriate symbolic icon based on wireless signal strength percentage.
    pub fn signal_icon_name(strength: u8) -> &'static str {
        signal_icon_name(strength)
    }

    /// Create a standard `WifiNetworkRow` for a given access point.
    pub fn new(access_point: &WifiAccessPoint) -> Self {
        let signal_icon = gtk4::Image::from_icon_name(signal_icon_name(access_point.strength));
        signal_icon.set_pixel_size(20);

        let subtitle_text = format!(
            "{} • {} • {}%",
            access_point.band, access_point.security, access_point.strength
        );

        let action_row = adw::ActionRow::builder()
            .title(&access_point.ssid)
            .subtitle(&subtitle_text)
            .activatable(true)
            .build();

        action_row.add_prefix(&signal_icon);

        if access_point.is_active {
            action_row.add_suffix(&status_badge("Connected", &["success", "caption"]));
        } else {
            if access_point.is_saved {
                let saved_checkmark_icon = gtk4::Image::from_icon_name("object-select-symbolic");
                saved_checkmark_icon.set_pixel_size(16);
                saved_checkmark_icon.add_css_class("accent");
                saved_checkmark_icon.set_valign(gtk4::Align::Center);
                saved_checkmark_icon.set_tooltip_text(Some("Known network"));
                action_row.add_suffix(&saved_checkmark_icon);
            }
            if access_point.security != WifiSecurity::Open {
                let security_lock_icon = gtk4::Image::from_icon_name("channel-secure-symbolic");
                security_lock_icon.set_pixel_size(16);
                security_lock_icon.add_css_class("dim-label");
                security_lock_icon.set_valign(gtk4::Align::Center);
                action_row.add_suffix(&security_lock_icon);
            }
        }

        action_row.add_suffix(&action_row_chevron());

        Self { action_row }
    }

    /// Create a row indicating the network is actively establishing a connection.
    pub fn new_connecting(access_point: &WifiAccessPoint) -> Self {
        let signal_icon = gtk4::Image::from_icon_name(signal_icon_name(access_point.strength));
        signal_icon.set_pixel_size(20);

        let subtitle_text = format!(
            "{} • {} • {}%",
            access_point.band, access_point.security, access_point.strength
        );

        let action_row = adw::ActionRow::builder()
            .title(&access_point.ssid)
            .subtitle(&subtitle_text)
            .activatable(false)
            .build();

        action_row.add_prefix(&signal_icon);
        action_row.add_suffix(&transition_suffix("Connecting"));

        Self { action_row }
    }

    /// Create a neutral transitioning row when full AP telemetry is not yet available.
    pub fn new_transitioning(ssid: &str, status_label: &str) -> Self {
        let icon = gtk4::Image::from_icon_name("network-wireless-acquiring-symbolic");
        icon.set_pixel_size(20);

        let action_row = adw::ActionRow::builder()
            .title(ssid)
            .subtitle(format!("{status_label}..."))
            .activatable(false)
            .build();

        action_row.add_prefix(&icon);
        action_row.add_suffix(&transition_suffix(status_label));

        Self { action_row }
    }

    /// Access the underlying `adw::ActionRow` widget.
    pub fn row(&self) -> &adw::ActionRow {
        &self.action_row
    }
}
