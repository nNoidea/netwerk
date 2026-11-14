#![forbid(unsafe_code)]

use super::controller::NetworkController;
use super::pages::ethernet::EthernetPage;
use super::pages::wifi::WifiPage;
use super::state::{AppState, UiNotification};
use crate::service::{NetworkServices, WifiService};
use gtk4::glib;
use libadwaita as adw;
use libadwaita::prelude::*;
use std::cell::Cell;
use std::rc::Rc;
use std::sync::Arc;

pub struct NetwerkWindow {
    window: adw::ApplicationWindow,
}

impl NetwerkWindow {
    /// Constructs the main window from a standalone Wi-Fi service (pairs with mock Ethernet/DNS services).
    pub fn new(app: &adw::Application, service: Arc<WifiService>) -> Self {
        Self::with_services(app, NetworkServices::from_wifi_only(service))
    }

    /// Constructs the main window wired non-blockingly to the complete set of network services.
    pub fn with_services(app: &adw::Application, services: NetworkServices) -> Self {
        // ── Header Bar ────────────────────────────────────────────────────
        let header_bar = adw::HeaderBar::new();

        // ── View Stack ───────────────────────────────────────────────────
        let view_stack = adw::ViewStack::new();

        // ── Toast overlay wrapping the stack ─────────────────────────────
        let toast_overlay = adw::ToastOverlay::new();
        toast_overlay.set_child(Some(&view_stack));

        // ── Toolbar View ─────────────────────────────────────────────────
        let toolbar_view = adw::ToolbarView::new();
        toolbar_view.add_top_bar(&header_bar);
        toolbar_view.set_content(Some(&toast_overlay));

        // ── Window ────────────────────────────────────────────────────────
        let window = adw::ApplicationWindow::builder()
            .application(app)
            .title("Netwerk")
            .icon_name(crate::APP_ID)
            .default_width(720)
            .default_height(740)
            .content(&toolbar_view)
            .build();

        // ── ViewSwitcher in header (pill-style tabs) ──────────────────────
        let view_switcher = adw::ViewSwitcher::builder()
            .stack(&view_stack)
            .policy(adw::ViewSwitcherPolicy::Wide)
            .build();
        header_bar.set_title_widget(Some(&view_switcher));

        // ── Unified Controller & Central Notification Toast Bridge ───────
        let controller = NetworkController::new(services);
        let mut notif_rx = controller.subscribe_notifications();
        let toast_for_notify = toast_overlay.clone();
        let win_weak_notify = window.downgrade();
        glib::spawn_future_local(async move {
            while let Some(notif) = notif_rx.recv().await {
                let msg = match notif {
                    UiNotification::Info(msg) | UiNotification::Error(msg) => msg,
                };
                let toast_win = toast_for_notify.clone();
                let win_w = win_weak_notify.clone();
                // Run after pending state observers (e.g. closing a dialog on Save) so
                // `visible_dialog()` reflects whether the toast belongs above an open dialog or the window.
                glib::idle_add_local_once(move || {
                    deliver_toast_above_dialog(win_w.upgrade().as_ref(), &toast_win, &msg);
                });
            }
        });

        // ── Pages ─────────────────────────────────────────────────────────
        let wifi_page = WifiPage::with_controller(Arc::clone(&controller), toast_overlay, window.downgrade());
        view_stack.add_titled_with_icon(&wifi_page.widget, Some("wifi"), "Wi-Fi", "network-wireless-symbolic");

        let ethernet_page = EthernetPage::with_controller(Arc::clone(&controller));
        view_stack.add_titled_with_icon(
            &ethernet_page.widget,
            Some("ethernet"),
            "Ethernet",
            "network-wired-symbolic",
        );

        bind_initial_launch_tab(&window, &view_stack, &controller);

        Self { window }
    }

    pub fn widget_ref(&self) -> &adw::ApplicationWindow {
        &self.window
    }

    pub fn present(&self) {
        self.window.present();
    }

    /// Reuses and focuses an already-open application window, or creates and
    /// presents a new main window from `create_services`.
    pub fn activate_or_focus_with<F>(app: &adw::Application, create_services: F) -> gtk4::Window
    where
        F: FnOnce() -> NetworkServices,
    {
        if let Some(existing) = app.active_window().or_else(|| app.windows().into_iter().next()) {
            existing.present();
            return existing;
        }

        let window = Self::with_services(app, create_services());
        window.present();
        window.widget_ref().clone().upcast()
    }

    /// Connects `app`'s `activate` signal so repeated launches focus the open
    /// window instead of creating duplicates.
    pub fn connect_single_window_activate<F>(app: &adw::Application, create_services: F)
    where
        F: Fn() -> NetworkServices + 'static,
    {
        app.connect_activate(move |app| {
            let _ = Self::activate_or_focus_with(app, &create_services);
        });
    }
}

fn bind_initial_launch_tab(
    window: &adw::ApplicationWindow,
    view_stack: &adw::ViewStack,
    controller: &Arc<NetworkController>,
) {
    let initial_tab_resolved = Rc::new(Cell::new(false));
    let user_switched_tab = Rc::new(Cell::new(false));
    let programmatic_tab_switch = Rc::new(Cell::new(false));

    {
        let user_switched = Rc::clone(&user_switched_tab);
        let programmatic = Rc::clone(&programmatic_tab_switch);
        view_stack.connect_visible_child_name_notify(move |_| {
            if !programmatic.get() {
                user_switched.set(true);
            }
        });
    }

    let apply_initial_tab = {
        let stack = view_stack.clone();
        let resolved = Rc::clone(&initial_tab_resolved);
        let user_switched = Rc::clone(&user_switched_tab);
        let programmatic = Rc::clone(&programmatic_tab_switch);
        move |app_state: &AppState| -> bool {
            if resolved.get() {
                return true;
            }
            let Some(tab) = app_state.preferred_launch_tab() else {
                return false;
            };
            resolved.set(true);
            if !user_switched.get() && stack.visible_child_name().as_deref() != Some(tab) {
                programmatic.set(true);
                stack.set_visible_child_name(tab);
                programmatic.set(false);
            }
            true
        }
    };

    let mut state_rx = controller.subscribe_state();
    if apply_initial_tab(&controller.current_state()) {
        return;
    }

    let win_weak = window.downgrade();
    glib::spawn_future_local(async move {
        while let Some(app_state) = state_rx.recv().await {
            if win_weak.upgrade().is_none() || apply_initial_tab(&app_state) {
                break;
            }
        }
    });
}

fn deliver_toast_above_dialog(win: Option<&adw::ApplicationWindow>, window_toast: &adw::ToastOverlay, message: &str) {
    let target = win
        .and_then(|w| w.visible_dialog())
        .and_then(|dlg| dlg.child())
        .and_then(|child| child.downcast::<adw::ToastOverlay>().ok())
        .unwrap_or_else(|| window_toast.clone());
    target.add_toast(adw::Toast::new(message));
}
