#![forbid(unsafe_code)]

use gtk4::glib;
use libadwaita as adw;
use libadwaita::prelude::*;
use netwerk::backend::dns::{DnsBackend, DnsOverview, ProfileDnsUpdate};
use netwerk::backend::ethernet::{EthernetBackend, EthernetDevice, EthernetDeviceState, EthernetProfileSummary};
use netwerk::backend::types::{SavedWifiNetwork, WifiAccessPoint};
use netwerk::backend::wifi::{BackendError, MockNetworkBackend, WifiBackend};
use netwerk::service::{DnsService, EthernetService, NetworkServices, WifiService};
use netwerk::ui::components::{ethernet_icon_name, signal_icon_name, GuardedSwitch};
use netwerk::ui::controller::NetworkController;
use netwerk::ui::network_dialog::WifiNetworkDialog;
use netwerk::ui::pages::ethernet::EthernetPage;
use netwerk::ui::pages::wifi::WifiPage;
use netwerk::ui::state::{AppAction, WifiAction};
use netwerk::ui::window::NetwerkWindow;
use std::cell::Cell;
use std::path::Path;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

type TestResult = Result<(), Box<dyn std::error::Error + Send + Sync>>;

fn run_on_gtk_thread<F>(job: F) -> TestResult
where
    F: FnOnce() -> TestResult + Send + 'static,
{
    static SENDER: std::sync::OnceLock<std::sync::mpsc::Sender<Box<dyn FnOnce() + Send>>> = std::sync::OnceLock::new();

    let tx = SENDER.get_or_init(|| {
        let (tx, rx) = std::sync::mpsc::channel::<Box<dyn FnOnce() + Send>>();
        std::thread::spawn(move || {
            let initialized = adw::init().is_ok();
            while let Ok(task) = rx.recv() {
                if initialized {
                    task();
                }
            }
        });
        tx
    });

    let (res_tx, res_rx) = std::sync::mpsc::channel();
    let wrapped = Box::new(move || {
        let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(job));
        let res = match outcome {
            Ok(res) => res,
            Err(payload) => Err(format_panic_payload(payload).into()),
        };
        let _ = res_tx.send(res);
    });

    tx.send(wrapped)
        .map_err(|_| std::io::Error::other("GTK test worker disconnected"))?;

    match res_rx.recv_timeout(Duration::from_secs(30)) {
        Ok(res) => res,
        Err(std::sync::mpsc::RecvTimeoutError::Timeout) => Err("GTK test task timed out".into()),
        Err(e) => Err(e.into()),
    }
}

fn format_panic_payload(payload: Box<dyn std::any::Any + Send>) -> String {
    if let Some(msg) = payload.downcast_ref::<&str>() {
        format!("GTK test panicked: {msg}")
    } else if let Some(msg) = payload.downcast_ref::<String>() {
        format!("GTK test panicked: {msg}")
    } else {
        "GTK test panicked with non-string payload".to_string()
    }
}

fn pump_glib_events(duration: Duration) {
    let ctx = glib::MainContext::default();
    let deadline = Instant::now() + duration;
    while Instant::now() < deadline {
        while ctx.iteration(false) {}
        std::thread::sleep(Duration::from_millis(5));
    }
    while ctx.iteration(false) {}
}

fn pump_until<F>(max_wait: Duration, mut predicate: F) -> bool
where
    F: FnMut() -> bool,
{
    let ctx = glib::MainContext::default();
    let deadline = Instant::now() + max_wait;
    loop {
        while ctx.iteration(false) {}
        if predicate() {
            return true;
        }
        if Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(Duration::from_millis(2));
    }
}

fn wait_for_dns_editor_ready(root: &gtk4::Widget) {
    let ready = pump_until(Duration::from_secs(3), || {
        let mut combos = Vec::<adw::ComboRow>::new();
        collect_widgets(root, &mut combos);
        combos
            .iter()
            .any(|c| c.title().as_str().contains("Preset") && c.is_sensitive())
    });
    assert!(
        ready,
        "Timed out waiting for DNS settings editor controls to become ready"
    );
}

fn build_test_app() -> adw::Application {
    static NEXT_TEST_APP_ID: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let seq = NEXT_TEST_APP_ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    adw::Application::builder()
        .application_id(format!("io.github.nnoidea.Netwerk.Test.t{seq}"))
        .flags(gtk4::gio::ApplicationFlags::NON_UNIQUE)
        .build()
}

fn create_registered_test_app() -> Result<adw::Application, Box<dyn std::error::Error + Send + Sync>> {
    let app = build_test_app();
    app.register(None::<&gtk4::gio::Cancellable>)
        .map_err(|e| std::io::Error::other(format!("Failed to register test application: {e}")))?;
    Ok(app)
}

fn collect_widgets<W: IsA<gtk4::Widget>>(root: &gtk4::Widget, out: &mut Vec<W>) {
    if let Some(matched) = root.downcast_ref::<W>() {
        out.push(matched.clone());
    }
    let mut child = root.first_child();
    while let Some(widget) = child {
        collect_widgets(&widget, out);
        child = widget.next_sibling();
    }
}

fn collect_all_labels(root: &gtk4::Widget) -> Vec<String> {
    let mut labels = Vec::<gtk4::Label>::new();
    collect_widgets(root, &mut labels);
    labels.into_iter().map(|l| l.text().to_string()).collect()
}

fn collect_rs_files(dir: &Path, out: &mut Vec<std::path::PathBuf>) -> std::io::Result<()> {
    for entry in std::fs::read_dir(dir)? {
        let entry = entry?;
        let path = entry.path();
        if path.is_dir() {
            collect_rs_files(&path, out)?;
        } else if path.extension().and_then(|e| e.to_str()) == Some("rs") {
            out.push(path);
        }
    }
    Ok(())
}

#[test]
fn test_ui_source_uses_adw_spinner_never_gtk4_spinner() -> TestResult {
    let mut files = Vec::new();
    collect_rs_files(Path::new("src/ui"), &mut files)?;
    assert!(!files.is_empty());

    for file in files {
        let content = std::fs::read_to_string(&file)?;
        assert!(
            !content.contains("gtk4::Spinner"),
            "Found forbidden gtk4::Spinner in {} — use adw::Spinner so animations stay healthy across tab switches",
            file.display()
        );
    }
    Ok(())
}

#[test]
fn test_components_signal_icon_name_and_guarded_switch() -> TestResult {
    assert_eq!(signal_icon_name(100), "network-wireless-signal-excellent-symbolic");
    assert_eq!(signal_icon_name(80), "network-wireless-signal-excellent-symbolic");
    assert_eq!(signal_icon_name(79), "network-wireless-signal-good-symbolic");
    assert_eq!(signal_icon_name(55), "network-wireless-signal-good-symbolic");
    assert_eq!(signal_icon_name(54), "network-wireless-signal-ok-symbolic");
    assert_eq!(signal_icon_name(25), "network-wireless-signal-ok-symbolic");
    assert_eq!(signal_icon_name(24), "network-wireless-signal-weak-symbolic");
    assert_eq!(signal_icon_name(0), "network-wireless-signal-weak-symbolic");

    assert_eq!(
        ethernet_icon_name(EthernetDeviceState::Connected),
        "network-wired-symbolic"
    );
    assert_eq!(
        ethernet_icon_name(EthernetDeviceState::Disconnected),
        "network-wired-symbolic"
    );
    assert_eq!(
        ethernet_icon_name(EthernetDeviceState::CableUnplugged),
        "network-wired-disconnected-symbolic"
    );
    assert_eq!(
        ethernet_icon_name(EthernetDeviceState::Disconnecting),
        "network-wired-acquiring-symbolic"
    );
    assert_ne!(
        signal_icon_name(80),
        ethernet_icon_name(EthernetDeviceState::Connected),
        "Wi-Fi and Ethernet icons must be visually distinct"
    );

    run_on_gtk_thread(|| {
        let sw = GuardedSwitch::new(false);
        let fired_count = Rc::new(Cell::new(0usize));
        let last_val = Rc::new(Cell::new(false));
        let c = Rc::clone(&fired_count);
        let v = Rc::clone(&last_val);
        sw.connect_user_toggled(move |active| {
            c.set(c.get() + 1);
            v.set(active);
        });

        sw.set_active_silently(true);
        assert!(sw.widget().is_active());
        assert_eq!(
            fired_count.get(),
            0,
            "Programmatic set_active_silently must not trigger user callback"
        );

        sw.widget().set_active(false);
        assert!(!sw.widget().is_active());
        assert_eq!(fired_count.get(), 1, "User toggle must trigger callback once");
        assert!(!last_val.get());
        Ok(())
    })
}

#[test]
fn test_ethernet_page_empty_and_connected_unplugged_states() -> TestResult {
    run_on_gtk_thread(|| {
        // 1. 0 wired NICs -> clear empty StatusPage
        let mock_empty = Arc::new(MockNetworkBackend::new());
        mock_empty.set_ethernet_devices(Vec::new());
        let empty_ctrl = NetworkController::new(NetworkServices::from_mock(&mock_empty));
        let empty_page = EthernetPage::with_controller(Arc::clone(&empty_ctrl));
        pump_until(Duration::from_secs(3), || {
            if !empty_ctrl.current_state().ethernet.is_loaded {
                return false;
            }
            let mut status_pages = Vec::<adw::StatusPage>::new();
            collect_widgets(&empty_page.widget, &mut status_pages);
            status_pages
                .iter()
                .any(|sp| sp.title().as_str().contains("No Ethernet"))
        });

        let mut status_pages = Vec::<adw::StatusPage>::new();
        collect_widgets(&empty_page.widget, &mut status_pages);
        assert!(
            status_pages
                .iter()
                .any(|sp| sp.title().as_str().contains("No Ethernet")),
            "0-device Ethernet page must render empty StatusPage"
        );

        // 2. Dual NIC (eth0 Connected + eth1 CableUnplugged)
        let mock = Arc::new(MockNetworkBackend::new());
        // Simulate real NM behavior where active_connection_id matches interface name
        mock.set_ethernet_devices(vec![
            EthernetDevice {
                interface: "eth0".to_string(),
                hw_address: "02:00:00:00:10:01".to_string(),
                permanent_hw_address: None,
                speed_mbps: None,
                active_connection_id: Some("eth0".to_string()),
                active_connection_uuid: Some("mock-uuid-wired-1".to_string()),
                state: EthernetDeviceState::Connected,
                ip4_address: Some("192.0.2.150/24".to_string()),
                ip6_address: None,
                saved_profiles: vec![EthernetProfileSummary {
                    uuid: "mock-uuid-wired-1".to_string(),
                    name: "eth0".to_string(),
                    interface_name: Some("eth0".to_string()),
                    autoconnect: true,
                }],
            },
            EthernetDevice {
                interface: "eth1".to_string(),
                hw_address: "02:00:00:00:10:02".to_string(),
                permanent_hw_address: None,
                speed_mbps: Some(0),
                active_connection_id: None,
                active_connection_uuid: None,
                state: EthernetDeviceState::CableUnplugged,
                ip4_address: None,
                ip6_address: None,
                saved_profiles: Vec::new(),
            },
        ]);

        let ctrl = NetworkController::new(NetworkServices::from_mock(&mock));
        let page = EthernetPage::with_controller(Arc::clone(&ctrl));
        pump_until(Duration::from_secs(3), || {
            ctrl.current_state().ethernet.is_loaded
                && collect_all_labels(&page.widget).iter().any(|l| l.contains("eth0"))
        });

        let labels = collect_all_labels(&page.widget);
        assert!(
            labels.iter().all(|l| !l.contains("Manage Ethernet adapters")),
            "Unnecessary Ethernet page description subtitle must be removed"
        );
        assert!(labels.iter().any(|l| l.contains("eth0")));
        assert!(labels.iter().any(|l| l.contains("eth1")));
        assert!(labels.iter().any(|l| l.contains("Unplugged")));

        let mut action_rows = Vec::<adw::ActionRow>::new();
        collect_widgets(&page.widget, &mut action_rows);
        assert!(
            action_rows
                .iter()
                .all(|r| r.title().as_str() != "MAC Address" && r.title().as_str() != "IPv4 Address"),
            "Ethernet tab must match Wi-Fi tab cleanly without duplicating technical details shown inside the dialog"
        );

        let active_nic_row = action_rows
            .iter()
            .find(|r| r.title().as_str() == "eth0")
            .ok_or("Expected ActionRow for eth0")?;
        assert!(
            active_nic_row.is_activatable(),
            "Ethernet adapter row must be clickable to open Details & Settings dialog"
        );
        assert_ne!(
            active_nic_row.subtitle().as_deref(),
            Some("eth0"),
            "Adapter row subtitle must never duplicate the interface name verbatim"
        );

        let unplugged_nic_row = action_rows
            .iter()
            .find(|r| r.title().as_str() == "eth1")
            .ok_or("Expected ActionRow for eth1")?;
        assert!(
            unplugged_nic_row.is_activatable(),
            "Unplugged Ethernet connector row must also open its dialog like Wi-Fi rows"
        );

        let mut buttons = Vec::<gtk4::Button>::new();
        collect_widgets(&page.widget, &mut buttons);
        assert!(
            buttons
                .iter()
                .all(|b| !matches!(b.label().as_deref(), Some("Connect" | "Disconnect"))),
            "Ethernet tab rows should match Wi-Fi tab cleanly without inline Connect/Disconnect pill clutter"
        );

        // Disconnecting via controller updates Ethernet tab cleanly just like dialog Disconnect
        ctrl.dispatch(netwerk::ui::state::AppAction::DisconnectEthernet {
            interface: "eth0".to_string(),
        });
        pump_until(Duration::from_secs(3), || {
            collect_all_labels(&page.widget).iter().any(|l| l == "Disconnected")
        });

        let after_labels = collect_all_labels(&page.widget);
        assert!(
            after_labels.iter().any(|l| l == "Disconnected"),
            "Disconnecting active NIC must transition Ethernet tab badge to Disconnected"
        );
        Ok(())
    })
}

#[test]
fn test_wifi_and_ethernet_saved_sections_without_duplication_or_other_types() -> TestResult {
    run_on_gtk_thread(|| {
        let mock = Arc::new(MockNetworkBackend::new());
        let ctrl = NetworkController::new(NetworkServices::from_mock(&mock));
        let toast_overlay = adw::ToastOverlay::new();
        let win_weak = glib::WeakRef::new();

        let wifi_page = WifiPage::with_controller(Arc::clone(&ctrl), toast_overlay, win_weak);
        let eth_page = EthernetPage::with_controller(Arc::clone(&ctrl));
        pump_until(Duration::from_secs(3), || {
            let s = ctrl.current_state();
            if !s.wifi.is_loaded || !s.ethernet.is_loaded || !s.saved.is_loaded {
                return false;
            }
            let mut wifi_rows = Vec::<adw::ActionRow>::new();
            collect_widgets(&wifi_page.widget, &mut wifi_rows);
            let mut eth_rows = Vec::<adw::ActionRow>::new();
            collect_widgets(&eth_page.widget, &mut eth_rows);
            wifi_rows.iter().any(|r| r.title().as_str() == "Office-Corporate")
                && eth_rows.iter().any(|r| r.title().as_str() == "eth0")
        });

        // 1. On Wi-Fi tab when Wi-Fi is ON:
        //    "Saved" shows out-of-range Wi-Fi profiles (Office-Corporate) WITHOUT duplicating
        //    active (Example-WiFi-5G) or nearby (Home-WiFi-2.4G) networks, and hides Ethernet/VPN/WireGuard.
        let mut wifi_groups = Vec::<adw::PreferencesGroup>::new();
        collect_widgets(&wifi_page.widget, &mut wifi_groups);
        let wifi_saved_group = wifi_groups
            .iter()
            .find(|g| g.title().as_str() == "Saved")
            .ok_or("Expected Saved section inside Wi-Fi tab")?;
        assert!(wifi_saved_group.is_visible());

        let mut wifi_saved_rows = Vec::<adw::ActionRow>::new();
        collect_widgets(wifi_saved_group.upcast_ref(), &mut wifi_saved_rows);
        assert!(
            wifi_saved_rows
                .iter()
                .any(|r| r.title().as_str() == "Office-Corporate" && r.is_activatable()),
            "Wi-Fi Saved section must list out-of-range saved Wi-Fi profile"
        );
        assert!(
            wifi_saved_rows
                .iter()
                .all(|r| r.title().as_str() != "Example-WiFi-5G" && r.title().as_str() != "Home-WiFi-2.4G"),
            "Wi-Fi Saved section must not duplicate connected or nearby networks when Wi-Fi is ON"
        );

        let all_wifi_labels = collect_all_labels(&wifi_page.widget);
        assert!(
            all_wifi_labels
                .iter()
                .all(|l| l != "Wired connection 1" && l != "Work VPN" && l != "Home WireGuard" && l != "lo"),
            "Wi-Fi tab must exclude Ethernet, VPN, WireGuard, and loopback profiles"
        );

        let mut wifi_expanders = Vec::<adw::ExpanderRow>::new();
        collect_widgets(&wifi_page.widget, &mut wifi_expanders);
        assert!(
            wifi_expanders.is_empty(),
            "Wi-Fi page rows must not inline ExpanderRows"
        );

        let mut wifi_spins = Vec::<gtk4::SpinButton>::new();
        collect_widgets(&wifi_page.widget, &mut wifi_spins);
        assert!(wifi_spins.is_empty(), "Wi-Fi page rows must not inline SpinButtons");

        // Turning Wi-Fi OFF must show ALL saved Wi-Fi profiles in the Saved section
        ctrl.dispatch(AppAction::Wifi(WifiAction::TogglePower(false)));
        pump_until(Duration::from_secs(3), || {
            if ctrl.current_state().wifi.is_wifi_enabled {
                return false;
            }
            let mut rows = Vec::<adw::ActionRow>::new();
            collect_widgets(wifi_saved_group.upcast_ref(), &mut rows);
            rows.iter().any(|r| r.title().as_str() == "Example-WiFi-5G")
                && rows.iter().any(|r| r.title().as_str() == "Home-WiFi-2.4G")
        });

        let mut wifi_saved_off_rows = Vec::<adw::ActionRow>::new();
        collect_widgets(wifi_saved_group.upcast_ref(), &mut wifi_saved_off_rows);
        assert!(
            wifi_saved_off_rows
                .iter()
                .any(|r| r.title().as_str() == "Example-WiFi-5G"),
            "When Wi-Fi is OFF, Saved section must show all saved Wi-Fi networks including previously active ones"
        );
        assert!(
            wifi_saved_off_rows
                .iter()
                .any(|r| r.title().as_str() == "Home-WiFi-2.4G"),
            "When Wi-Fi is OFF, Saved section must show Home-WiFi-2.4G"
        );
        assert!(
            wifi_saved_off_rows
                .iter()
                .any(|r| r.title().as_str() == "Office-Corporate"),
            "When Wi-Fi is OFF, Saved section must keep Office-Corporate"
        );

        // 2. On Ethernet tab: only physical adapters (Ethernet / Interfaces) — NO duplicate Saved section
        let mut eth_groups = Vec::<adw::PreferencesGroup>::new();
        collect_widgets(&eth_page.widget, &mut eth_groups);
        assert!(
            eth_groups.iter().all(|g| g.title().as_str() != "Saved"),
            "Ethernet tab must not show a duplicate Saved ports section"
        );

        let mut eth_rows = Vec::<adw::ActionRow>::new();
        collect_widgets(&eth_page.widget, &mut eth_rows);
        assert!(
            eth_rows
                .iter()
                .any(|r| r.title().as_str() == "eth0" && r.is_activatable()),
            "Ethernet tab must show hardware Ethernet adapter rows"
        );

        let all_eth_labels = collect_all_labels(&eth_page.widget);
        assert!(
            all_eth_labels.iter().all(|l| l != "Example-WiFi-5G"
                && l != "Office-Corporate"
                && l != "Work VPN"
                && l != "Home WireGuard"
                && l != "lo"),
            "Ethernet tab must only show Ethernet hardware interfaces"
        );

        Ok(())
    })
}

#[test]
fn test_per_network_dns_editor_in_wifi_and_ethernet_dialogs() -> TestResult {
    run_on_gtk_thread(|| {
        let mock = Arc::new(MockNetworkBackend::new());
        let ctrl = NetworkController::new(NetworkServices::from_mock(&mock));
        pump_until(Duration::from_secs(3), || {
            let s = ctrl.current_state();
            s.wifi.is_loaded && s.ethernet.is_loaded && s.saved.is_loaded && s.dns.is_loaded
        });

        // 1. Saved active Wi-Fi AP dialog: Disconnect & Forget above Details & Settings expanders,
        //    Presets dropdown populates without saving until Save is explicitly pressed.
        let wifi_ap = ctrl
            .current_state()
            .wifi
            .find_by_ssid("Example-WiFi-5G")
            .cloned()
            .ok_or("Expected Example-WiFi-5G")?;
        let wifi_dialog = WifiNetworkDialog::build_wifi_with_controller(&wifi_ap, Arc::clone(&ctrl));
        assert!(
            wifi_dialog.content_width() >= 540,
            "Dialog should be ~1.5x wider (~560px+)"
        );
        pump_until(Duration::from_secs(3), || wifi_dialog.child().is_some());

        let wifi_root = wifi_dialog.child().ok_or("Wi-Fi dialog missing child")?;

        // Enforce minimum width box inside dialog so even short-label dialogs never squish
        let mut wifi_boxes = Vec::<gtk4::Box>::new();
        collect_widgets(&wifi_root, &mut wifi_boxes);
        assert!(
            wifi_boxes.iter().any(|b| b.width_request() >= 520),
            "Dialog content must enforce a minimum width >= 520px"
        );

        // Large centered header icon (64px) and centered title
        let mut wifi_header_imgs = Vec::<gtk4::Image>::new();
        collect_widgets(&wifi_root, &mut wifi_header_imgs);
        assert!(
            wifi_header_imgs
                .iter()
                .any(|img| img.pixel_size() == 64 && img.halign() == gtk4::Align::Center),
            "Dialog header icon must be 64px and centered"
        );
        let mut wifi_header_labels = Vec::<gtk4::Label>::new();
        collect_widgets(&wifi_root, &mut wifi_header_labels);
        assert!(
            wifi_header_labels
                .iter()
                .any(|l| l.text().as_str() == "Example-WiFi-5G" && l.halign() == gtk4::Align::Center),
            "Dialog header title must be centered"
        );

        // Check linear traversal order: Disconnect & Forget appear before Details & Settings
        let mut all_buttons = Vec::<gtk4::Button>::new();
        collect_widgets(&wifi_root, &mut all_buttons);
        assert!(
            all_buttons.iter().any(|b| b.label().as_deref() == Some("Disconnect")),
            "Active Wi-Fi dialog must have Disconnect button"
        );
        assert!(
            all_buttons
                .iter()
                .all(|b| !b.label().as_deref().is_some_and(|t| t.contains("Cloudflare"))),
            "DNS presets must use a dropdown, not pill buttons"
        );

        let mut expanders = Vec::<adw::ExpanderRow>::new();
        collect_widgets(&wifi_root, &mut expanders);
        let details_exp = expanders
            .iter()
            .find(|r| r.title().as_str() == "Details")
            .ok_or("Saved Wi-Fi dialog must include inline Details ExpanderRow")?;
        let settings_exp = expanders
            .iter()
            .find(|r| r.title().as_str() == "Settings")
            .ok_or("Saved Wi-Fi dialog must include inline Settings ExpanderRow")?;
        assert!(
            expanders.iter().all(|r| r.title().as_str() != "DNS Settings"),
            "Settings row must be named 'Settings', not 'DNS Settings'"
        );

        // Verify Disconnect & Forget are positioned BEFORE Details & Settings in widget tree
        let mut ordered_tags = Vec::<String>::new();
        fn collect_marker_order(w: &gtk4::Widget, out: &mut Vec<String>) {
            if let Some(btn) = w.downcast_ref::<gtk4::Button>() {
                if btn.label().as_deref() == Some("Disconnect") {
                    out.push("Disconnect".to_string());
                } else {
                    let labels = collect_all_labels(w);
                    if labels.iter().any(|l| l == "Forget") {
                        out.push("Forget".to_string());
                    }
                }
            } else if let Some(exp) = w.downcast_ref::<adw::ExpanderRow>() {
                let title = exp.title().to_string();
                if title == "Details" || title == "Settings" {
                    out.push(title);
                }
            }
            let mut child = w.first_child();
            while let Some(c) = child {
                collect_marker_order(&c, out);
                child = c.next_sibling();
            }
        }
        collect_marker_order(&wifi_root, &mut ordered_tags);
        let idx_dis = ordered_tags
            .iter()
            .position(|t| t == "Disconnect")
            .ok_or("Disconnect marker missing")?;
        let idx_fgt = ordered_tags
            .iter()
            .position(|t| t == "Forget")
            .ok_or("Forget marker missing")?;
        let idx_det = ordered_tags
            .iter()
            .position(|t| t == "Details")
            .ok_or("Details marker missing")?;
        let idx_set = ordered_tags
            .iter()
            .position(|t| t == "Settings")
            .ok_or("Settings marker missing")?;
        assert!(
            idx_dis < idx_det && idx_dis < idx_set && idx_fgt < idx_det && idx_fgt < idx_set,
            "Disconnect and Forget must appear above Details and Settings: {ordered_tags:?}"
        );
        let _ = (details_exp, settings_exp);

        // Verify Wi-Fi dialog uses wireless icon, never generic workgroup
        let mut wifi_images = Vec::<gtk4::Image>::new();
        collect_widgets(&wifi_root, &mut wifi_images);
        let wifi_icons: Vec<String> = wifi_images
            .into_iter()
            .filter_map(|i| i.icon_name().map(|s| s.to_string()))
            .collect();
        assert!(wifi_icons.iter().any(|i| i.starts_with("network-wireless")));
        assert!(wifi_icons.iter().all(|i| i != "network-workgroup-symbolic"));

        // Expand Settings inline, change Preset dropdown to Cloudflare -> must NOT save prematurely
        settings_exp.set_expanded(true);
        wait_for_dns_editor_ready(&wifi_root);

        let mut combos = Vec::<adw::ComboRow>::new();
        collect_widgets(&wifi_root, &mut combos);
        let preset_combo = combos
            .into_iter()
            .find(|c| c.title().as_str().contains("Preset"))
            .ok_or("Expected Preset ComboRow dropdown inside Settings")?;
        preset_combo.set_selected(1); // Cloudflare
        let mut entry_rows = Vec::<adw::EntryRow>::new();
        collect_widgets(&wifi_root, &mut entry_rows);
        let ipv4_row = entry_rows
            .iter()
            .find(|r| r.title().as_str().contains("IPv4"))
            .ok_or("Expected IPv4 DNS Servers EntryRow")?;
        pump_until(Duration::from_secs(3), || {
            ipv4_row.text().as_str() == "1.1.1.1, 1.0.0.1"
        });
        assert_eq!(ipv4_row.text().as_str(), "1.1.1.1, 1.0.0.1");

        let before_save_dns = mock
            .get_dns_overview(Some("mock-uuid-example-5g"))?
            .selected_profile
            .ok_or("Missing Wi-Fi DNS config")?;
        assert!(
            before_save_dns.ipv4_dns.is_empty(),
            "Selecting a DNS preset must NOT save to backend until Save is clicked"
        );

        // Manual edit diverges from Cloudflare preset -> Preset switches to Custom (index 4), still unsaved
        ipv4_row.set_text("9.9.9.10");
        pump_until(Duration::from_secs(3), || preset_combo.selected() == 4);
        assert_eq!(
            preset_combo.selected(),
            4,
            "Manual edit must switch Preset dropdown to Custom"
        );
        let after_manual_edit = mock
            .get_dns_overview(Some("mock-uuid-example-5g"))?
            .selected_profile
            .ok_or("Missing Wi-Fi DNS config")?;
        assert!(
            after_manual_edit.ipv4_dns.is_empty(),
            "Manual edit must NOT save until Save is clicked"
        );

        // Select Cloudflare again and click Save
        preset_combo.set_selected(1);
        pump_until(Duration::from_secs(3), || {
            ipv4_row.text().as_str() == "1.1.1.1, 1.0.0.1"
        });

        let mut after_buttons = Vec::<gtk4::Button>::new();
        collect_widgets(&wifi_root, &mut after_buttons);
        let save_btn = after_buttons
            .into_iter()
            .find(|b| b.label().as_deref() == Some("Save"))
            .ok_or("Expected Save button inside Settings")?;
        save_btn.emit_clicked();
        pump_until(Duration::from_secs(3), || {
            mock.get_dns_overview(Some("mock-uuid-example-5g"))
                .ok()
                .and_then(|o| o.selected_profile)
                .is_some_and(|p| p.ipv4_dns == ["1.1.1.1", "1.0.0.1"])
        });

        let wifi_dns = mock
            .get_dns_overview(Some("mock-uuid-example-5g"))?
            .selected_profile
            .ok_or("Missing updated Wi-Fi DNS config")?;
        assert_eq!(wifi_dns.ipv4_dns, vec!["1.1.1.1", "1.0.0.1"]);
        assert!(wifi_dns.ignore_auto_dns);

        // 2. Ethernet adapter dialog ALSO exposes inline Details & Settings via SSOT editor + wired icon
        let eth0 = ctrl
            .current_state()
            .ethernet
            .devices
            .iter()
            .find(|d| d.interface == "eth0")
            .cloned()
            .ok_or("Expected eth0")?;
        let eth_dialog = WifiNetworkDialog::build_ethernet_with_controller(&eth0, Arc::clone(&ctrl));
        assert!(
            eth_dialog.content_width() >= 540,
            "Ethernet dialog must maintain the same wide minimum width"
        );
        pump_until(Duration::from_secs(3), || eth_dialog.child().is_some());

        let eth_root = eth_dialog.child().ok_or("Ethernet dialog missing child")?;
        let mut eth_boxes = Vec::<gtk4::Box>::new();
        collect_widgets(&eth_root, &mut eth_boxes);
        assert!(
            eth_boxes.iter().any(|b| b.width_request() >= 520),
            "Ethernet dialog content must keep minimum width >= 520px so it never cramps"
        );
        let mut eth_images = Vec::<gtk4::Image>::new();
        collect_widgets(&eth_root, &mut eth_images);
        let eth_icons: Vec<String> = eth_images
            .into_iter()
            .filter_map(|i| i.icon_name().map(|s| s.to_string()))
            .collect();
        assert!(eth_icons.iter().any(|i| i.starts_with("network-wired")));
        assert!(eth_icons.iter().all(|i| !i.starts_with("network-wireless")));

        let mut eth_expanders = Vec::<adw::ExpanderRow>::new();
        collect_widgets(&eth_root, &mut eth_expanders);
        let eth_settings = eth_expanders
            .iter()
            .find(|r| r.title().as_str() == "Settings")
            .ok_or("Ethernet dialog must include inline Settings ExpanderRow")?;
        eth_settings.set_expanded(true);
        wait_for_dns_editor_ready(&eth_root);

        let mut eth_combos = Vec::<adw::ComboRow>::new();
        collect_widgets(&eth_root, &mut eth_combos);
        let eth_preset_combo = eth_combos
            .into_iter()
            .find(|c| c.title().as_str().contains("Preset"))
            .ok_or("Expected Preset ComboRow inside Ethernet Settings")?;
        eth_preset_combo.set_selected(2); // Quad9
        pump_until(Duration::from_secs(3), || {
            let mut entries = Vec::<adw::EntryRow>::new();
            collect_widgets(&eth_root, &mut entries);
            entries
                .iter()
                .find(|r| r.title().as_str().contains("IPv4"))
                .is_some_and(|e| e.text().as_str() == "9.9.9.9, 149.112.112.112")
        });

        let eth_before_save = mock
            .get_dns_overview(Some("mock-uuid-wired-1"))?
            .selected_profile
            .ok_or("Missing Ethernet DNS config")?;
        assert!(
            eth_before_save.ipv4_dns.is_empty(),
            "Selecting Quad9 preset on Ethernet must not save before Save is clicked"
        );

        let mut eth_btns = Vec::<gtk4::Button>::new();
        collect_widgets(&eth_root, &mut eth_btns);
        let eth_save_btn = eth_btns
            .into_iter()
            .find(|b| b.label().as_deref() == Some("Save"))
            .ok_or("Expected Save button inside Ethernet Settings")?;
        eth_save_btn.emit_clicked();
        pump_until(Duration::from_secs(3), || {
            mock.get_dns_overview(Some("mock-uuid-wired-1"))
                .ok()
                .and_then(|o| o.selected_profile)
                .is_some_and(|p| p.ipv4_dns == ["9.9.9.9", "149.112.112.112"])
        });

        let eth_dns = mock
            .get_dns_overview(Some("mock-uuid-wired-1"))?
            .selected_profile
            .ok_or("Missing updated Ethernet DNS config")?;
        assert_eq!(eth_dns.ipv4_dns, vec!["9.9.9.9", "149.112.112.112"]);

        // 3. Unsaved Wi-Fi AP dialog does not allow editing DNS yet
        let unsaved_ap = ctrl
            .current_state()
            .wifi
            .find_by_ssid("CoffeeShop-Open")
            .cloned()
            .ok_or("Expected CoffeeShop-Open")?;
        let unsaved_dialog = WifiNetworkDialog::build_wifi_with_controller(&unsaved_ap, Arc::clone(&ctrl));
        let unsaved_root = unsaved_dialog.child().ok_or("Unsaved dialog missing child")?;
        let mut unsaved_expanders = Vec::<adw::ExpanderRow>::new();
        collect_widgets(&unsaved_root, &mut unsaved_expanders);
        assert!(
            !unsaved_expanders
                .iter()
                .any(|r| r.title().as_str() == "Settings" && r.is_sensitive()),
            "Unsaved Wi-Fi AP must not expose active Settings expander before connecting/saving"
        );
        // 4. Unified Saved profile dialogs inside Wi-Fi & Ethernet tabs:
        //    centered 64px icon header, action pills above Details & Settings expanders,
        //    plus Connect Automatically & Autoconnect Priority controls
        let mut wifi_switches = Vec::<gtk4::Switch>::new();
        collect_widgets(&wifi_root, &mut wifi_switches);
        assert!(
            !wifi_switches.is_empty(),
            "Saved Wi-Fi AP dialog must expose Connect Automatically switch"
        );
        let mut wifi_spins = Vec::<gtk4::SpinButton>::new();
        collect_widgets(&wifi_root, &mut wifi_spins);
        assert!(
            !wifi_spins.is_empty(),
            "Saved Wi-Fi AP dialog must expose Autoconnect Priority SpinButton"
        );

        let office_item = ctrl
            .current_state()
            .saved
            .profiles
            .into_iter()
            .find(|p| p.profile.uuid == "mock-uuid-office")
            .ok_or("Expected mock-uuid-office profile")?;
        let saved_wifi_dlg = WifiNetworkDialog::build_saved_profile_with_controller(&office_item, Arc::clone(&ctrl));
        assert!(
            saved_wifi_dlg.content_width() >= 540,
            "Saved Wi-Fi profile dialog should match wide dialog width"
        );
        pump_until(Duration::from_secs(3), || saved_wifi_dlg.child().is_some());
        let office_root = saved_wifi_dlg.child().ok_or("Saved Wi-Fi dialog missing child")?;

        let mut office_imgs = Vec::<gtk4::Image>::new();
        collect_widgets(&office_root, &mut office_imgs);
        assert!(
            office_imgs.iter().any(
                |i| i.icon_name().as_deref() == Some("network-wireless-offline-symbolic")
                    && i.pixel_size() == 64
                    && i.halign() == gtk4::Align::Center
            ),
            "Out-of-range Saved Wi-Fi dialog must feature centered 64px offline Wi-Fi icon"
        );

        let mut office_btns = Vec::<gtk4::Button>::new();
        collect_widgets(&office_root, &mut office_btns);
        assert!(
            office_btns.iter().all(|b| b.label().as_deref() != Some("Connect")),
            "Out-of-range Wi-Fi saved profile must not expose Connect button"
        );
        assert!(
            office_btns
                .iter()
                .any(|b| collect_all_labels(b.upcast_ref()).iter().any(|l| l == "Forget")),
            "Saved profile dialog must expose top Forget action pill"
        );

        let mut office_expanders = Vec::<adw::ExpanderRow>::new();
        collect_widgets(&office_root, &mut office_expanders);
        assert!(office_expanders.iter().any(|r| r.title().as_str() == "Details"));
        let office_settings = office_expanders
            .iter()
            .find(|r| r.title().as_str() == "Settings")
            .ok_or("Expected Settings ExpanderRow in saved Wi-Fi dialog")?;
        office_settings.set_expanded(true);
        wait_for_dns_editor_ready(&office_root);
        let mut office_combos = Vec::<adw::ComboRow>::new();
        collect_widgets(&office_root, &mut office_combos);
        assert!(office_combos.iter().any(|c| c.title().as_str() == "Preset"));
        let mut office_switches = Vec::<gtk4::Switch>::new();
        collect_widgets(&office_root, &mut office_switches);
        assert!(
            !office_switches.is_empty(),
            "Saved dialog must include Connect Automatically switch"
        );
        let mut office_spins = Vec::<gtk4::SpinButton>::new();
        collect_widgets(&office_root, &mut office_spins);
        assert!(
            !office_spins.is_empty(),
            "Saved dialog must include Autoconnect Priority SpinButton"
        );

        Ok(())
    })
}

struct SlowEthBackend(MockNetworkBackend, Duration);

impl WifiBackend for SlowEthBackend {
    fn is_wifi_enabled(&self) -> Result<bool, BackendError> {
        self.0.is_wifi_enabled()
    }
    fn set_wifi_enabled(&self, enabled: bool) -> Result<(), BackendError> {
        self.0.set_wifi_enabled(enabled)
    }
    fn is_wifi_hardware_enabled(&self) -> Result<bool, BackendError> {
        self.0.is_wifi_hardware_enabled()
    }
    fn scan_wifi(&self) -> Result<(), BackendError> {
        self.0.scan_wifi()
    }
    fn scan_wifi_and_wait(&self, timeout: Duration) -> Result<(), BackendError> {
        self.0.scan_wifi_and_wait(timeout)
    }
    fn get_last_scan_time(&self) -> Result<i64, BackendError> {
        self.0.get_last_scan_time()
    }
    fn get_wifi_access_points(&self) -> Result<Vec<WifiAccessPoint>, BackendError> {
        self.0.get_wifi_access_points()
    }
    fn connect_wifi(&self, ssid: &str, password: Option<&str>) -> Result<(), BackendError> {
        self.0.connect_wifi(ssid, password)
    }
    fn disconnect_wifi(&self) -> Result<(), BackendError> {
        self.0.disconnect_wifi()
    }
    fn forget_wifi(&self, ssid: &str) -> Result<(), BackendError> {
        self.0.forget_wifi(ssid)
    }
    fn get_saved_wifi_networks(&self) -> Result<Vec<SavedWifiNetwork>, BackendError> {
        self.0.get_saved_wifi_networks()
    }
    fn update_saved_wifi_autoconnect(&self, uuid: &str, autoconnect: bool) -> Result<(), BackendError> {
        self.0.update_saved_wifi_autoconnect(uuid, autoconnect)
    }
    fn delete_saved_network(&self, uuid: &str) -> Result<(), BackendError> {
        self.0.delete_saved_network(uuid)
    }
}

impl EthernetBackend for SlowEthBackend {
    fn list_ethernet_devices(&self) -> Result<Vec<EthernetDevice>, BackendError> {
        std::thread::sleep(self.1);
        self.0.list_ethernet_devices()
    }
    fn connect_ethernet(&self, interface: &str, profile_uuid: Option<&str>) -> Result<(), BackendError> {
        self.0.connect_ethernet(interface, profile_uuid)
    }
    fn disconnect_ethernet(&self, connection_uuid: &str) -> Result<(), BackendError> {
        self.0.disconnect_ethernet(connection_uuid)
    }
}

impl DnsBackend for SlowEthBackend {
    fn get_dns_overview(&self, selected_uuid: Option<&str>) -> Result<DnsOverview, BackendError> {
        std::thread::sleep(self.1);
        self.0.get_dns_overview(selected_uuid)
    }
    fn update_profile_dns(&self, uuid: &str, update: &ProfileDnsUpdate) -> Result<(), BackendError> {
        self.0.update_profile_dns(uuid, update)
    }
}

#[test]
fn test_window_with_services_is_nonblocking_and_has_two_tabs() -> TestResult {
    run_on_gtk_thread(|| {
        let app = create_registered_test_app()?;
        let slow = Arc::new(SlowEthBackend(MockNetworkBackend::new(), Duration::from_millis(150)));
        let services = NetworkServices::new(
            Arc::new(WifiService::new(Arc::clone(&slow) as Arc<dyn WifiBackend>)),
            Arc::new(EthernetService::new(Arc::clone(&slow) as Arc<dyn EthernetBackend>)),
            Arc::new(DnsService::new(Arc::clone(&slow) as Arc<dyn DnsBackend>)),
        );

        let t0 = Instant::now();
        let window = NetwerkWindow::with_services(&app, services);
        let elapsed = t0.elapsed();

        assert_eq!(
            window.widget_ref().title().as_deref(),
            Some("Netwerk"),
            "Main window title must reflect renamed app 'Netwerk'"
        );

        let (def_w, def_h) = window.widget_ref().default_size();
        assert!(
            def_w >= 600 && def_h >= 680,
            "Main window should make generous use of screen space (got {def_w}x{def_h})"
        );

        assert!(
            elapsed < Duration::from_millis(120),
            "NetwerkWindow::with_services must not block GTK main thread on backend D-Bus calls (took {:?})",
            elapsed
        );

        let mut stacks = Vec::<adw::ViewStack>::new();
        collect_widgets(window.widget_ref().upcast_ref(), &mut stacks);
        let stack = stacks.into_iter().next().ok_or("Expected main ViewStack")?;
        let pages = stack.pages();
        assert_eq!(pages.n_items(), 2, "App must have exactly 2 tabs: Wi-Fi, Ethernet");
        assert!(stack.child_by_name("wifi").is_some());
        assert!(stack.child_by_name("ethernet").is_some());
        assert!(
            stack.child_by_name("saved").is_none(),
            "Dedicated Saved tab must be removed"
        );
        assert!(
            stack.child_by_name("dns").is_none(),
            "Dedicated DNS tab must be removed"
        );
        window.widget_ref().close();
        pump_glib_events(Duration::from_millis(5));
        Ok(())
    })
}

#[test]
fn test_dns_save_closes_dialog_on_success_and_toasts_above_dialog_on_error() -> TestResult {
    run_on_gtk_thread(|| {
        let app = create_registered_test_app()?;
        let mock = Arc::new(MockNetworkBackend::new());
        let window = NetwerkWindow::with_services(&app, NetworkServices::from_mock(&mock));
        let win = window.widget_ref();
        pump_until(Duration::from_secs(3), || {
            let Some(content) = win.content() else {
                return false;
            };
            let mut rows = Vec::<adw::ActionRow>::new();
            collect_widgets(&content, &mut rows);
            rows.iter().any(|r| r.title().as_str() == "Example-WiFi-5G")
                && rows.iter().any(|r| r.title().as_str() == "eth0")
        });

        let win_content = win.content().ok_or("Expected main window content")?;

        // 1. Open active Wi-Fi dialog directly from the Wi-Fi tab row
        let mut rows = Vec::<adw::ActionRow>::new();
        collect_widgets(&win_content, &mut rows);
        let ap_row = rows
            .into_iter()
            .find(|r| r.title().as_str() == "Example-WiFi-5G")
            .ok_or("Expected Example-WiFi-5G row in main window")?;
        adw::prelude::ActionRowExt::activate(&ap_row);
        pump_until(Duration::from_secs(3), || win.visible_dialog().is_some());

        let dialog = win
            .visible_dialog()
            .ok_or("Activating Wi-Fi row must present a modal dialog on window")?;
        let dialog_toast_overlay = dialog
            .child()
            .and_then(|c| c.downcast::<adw::ToastOverlay>().ok())
            .ok_or(
                "Modal dialog must wrap its content in an adw::ToastOverlay so notifications render above the dialog",
            )?;
        let dialog_root: gtk4::Widget = dialog_toast_overlay.upcast();

        // 2. Notification while dialog stays open (Priority Set) must appear ABOVE dialog, never behind it
        let mut btns = Vec::<gtk4::Button>::new();
        collect_widgets(&dialog_root, &mut btns);
        let set_prio_btn = btns
            .into_iter()
            .find(|b| b.label().as_deref() == Some("Set"))
            .ok_or("Expected Autoconnect Priority Set button")?;
        set_prio_btn.emit_clicked();
        pump_until(Duration::from_secs(3), || {
            collect_all_labels(&dialog_root)
                .iter()
                .any(|l| l.contains("Priority set to 0"))
        });

        assert!(
            win.visible_dialog().is_some(),
            "Dialog must stay open after updating priority"
        );
        let dialog_labels = collect_all_labels(&dialog_root);
        let behind_labels = collect_all_labels(&win_content);
        assert!(
            dialog_labels.iter().any(|l| l.contains("Priority set to 0")),
            "Toast notification while dialog is open must render inside dialog ToastOverlay (found: {dialog_labels:?})"
        );
        assert!(
            behind_labels.iter().all(|l| !l.contains("Priority set to 0")),
            "Toast notification while dialog is open must NOT render behind dialog in main window"
        );

        // 3. Invalid DNS Save must keep dialog open and show error without closing
        let mut expanders = Vec::<adw::ExpanderRow>::new();
        collect_widgets(&dialog_root, &mut expanders);
        let settings_exp = expanders
            .into_iter()
            .find(|r| r.title().as_str() == "Settings")
            .ok_or("Expected Settings ExpanderRow")?;
        settings_exp.set_expanded(true);
        wait_for_dns_editor_ready(&dialog_root);

        let mut entries = Vec::<adw::EntryRow>::new();
        collect_widgets(&dialog_root, &mut entries);
        let ipv4_entry = entries
            .into_iter()
            .find(|e| e.title().as_str() == "IPv4 DNS Servers")
            .ok_or("Expected IPv4 DNS Servers EntryRow")?;
        ipv4_entry.set_text("999.999.999.999");

        let mut save_btns = Vec::<gtk4::Button>::new();
        collect_widgets(&dialog_root, &mut save_btns);
        let save_btn = save_btns
            .into_iter()
            .find(|b| b.label().as_deref() == Some("Save"))
            .ok_or("Expected Save button")?;
        save_btn.emit_clicked();
        pump_until(Duration::from_secs(3), || {
            collect_all_labels(&dialog_root)
                .iter()
                .any(|l| l.contains("Failed to update DNS") || l.contains("Invalid IPv4"))
        });

        assert!(
            win.visible_dialog().is_some(),
            "Dialog must remain open when DNS Save fails"
        );
        let behind_after_err = collect_all_labels(&win_content);
        assert!(
            behind_after_err.iter().all(|l| !l.contains("Failed to update DNS")),
            "DNS failure toast must render above dialog rather than behind it"
        );

        // 4. Valid DNS Save must apply changes and close the dialog automatically
        let mut combos = Vec::<adw::ComboRow>::new();
        collect_widgets(&dialog_root, &mut combos);
        let preset_combo = combos
            .into_iter()
            .find(|c| c.title().as_str() == "Preset")
            .ok_or("Expected Preset ComboRow")?;
        preset_combo.set_selected(1); // Cloudflare
        pump_until(Duration::from_secs(3), || {
            ipv4_entry.text().as_str() == "1.1.1.1, 1.0.0.1"
        });

        save_btn.emit_clicked();
        pump_until(Duration::from_secs(3), || {
            win.visible_dialog().is_none()
                && collect_all_labels(&win_content)
                    .iter()
                    .any(|l| l.contains("DNS configuration updated"))
        });

        assert!(
            win.visible_dialog().is_none(),
            "Dialog must close automatically after DNS Save succeeds"
        );
        let updated_dns = mock
            .get_dns_overview(Some("mock-uuid-example-5g"))?
            .selected_profile
            .ok_or("Missing updated DNS profile")?;
        assert_eq!(updated_dns.ipv4_dns, vec!["1.1.1.1", "1.0.0.1"]);

        let behind_after_save = collect_all_labels(&win_content);
        assert!(
            behind_after_save.iter().any(|l| l.contains("DNS configuration updated")),
            "After Save closes the dialog, confirmation toast must appear on main window (found: {behind_after_save:?})"
        );

        // 5. Ethernet dialog also closes automatically on valid DNS Save
        let mut eth_rows = Vec::<adw::ActionRow>::new();
        collect_widgets(&win_content, &mut eth_rows);
        let eth0_row = eth_rows
            .into_iter()
            .find(|r| r.title().as_str() == "eth0")
            .ok_or("Expected eth0 row in main window")?;
        adw::prelude::ActionRowExt::activate(&eth0_row);
        pump_until(Duration::from_secs(3), || win.visible_dialog().is_some());

        let eth_dialog = win
            .visible_dialog()
            .ok_or("Activating eth0 row must present Ethernet dialog")?;
        let eth_root = eth_dialog.child().ok_or("Ethernet dialog missing child")?;

        let mut eth_exps = Vec::<adw::ExpanderRow>::new();
        collect_widgets(&eth_root, &mut eth_exps);
        let eth_settings = eth_exps
            .into_iter()
            .find(|r| r.title().as_str() == "Settings")
            .ok_or("Expected Settings ExpanderRow in Ethernet dialog")?;
        eth_settings.set_expanded(true);
        wait_for_dns_editor_ready(&eth_root);

        let mut eth_combos = Vec::<adw::ComboRow>::new();
        collect_widgets(&eth_root, &mut eth_combos);
        let eth_preset = eth_combos
            .into_iter()
            .find(|c| c.title().as_str() == "Preset")
            .ok_or("Expected Preset ComboRow in Ethernet dialog")?;
        eth_preset.set_selected(2); // Quad9
        pump_until(Duration::from_secs(3), || {
            let mut eth_entries = Vec::<adw::EntryRow>::new();
            collect_widgets(&eth_root, &mut eth_entries);
            eth_entries
                .iter()
                .find(|r| r.title().as_str().contains("IPv4"))
                .is_some_and(|e| e.text().as_str() == "9.9.9.9, 149.112.112.112")
        });

        let mut eth_btns = Vec::<gtk4::Button>::new();
        collect_widgets(&eth_root, &mut eth_btns);
        let eth_save = eth_btns
            .into_iter()
            .find(|b| b.label().as_deref() == Some("Save"))
            .ok_or("Expected Save button in Ethernet dialog")?;
        eth_save.emit_clicked();
        pump_until(Duration::from_secs(3), || {
            win.visible_dialog().is_none()
                && mock
                    .get_dns_overview(Some("mock-uuid-wired-1"))
                    .ok()
                    .and_then(|o| o.selected_profile)
                    .is_some_and(|p| p.ipv4_dns == ["9.9.9.9", "149.112.112.112"])
        });

        assert!(
            win.visible_dialog().is_none(),
            "Ethernet dialog must close automatically after DNS Save succeeds"
        );
        let eth_dns = mock
            .get_dns_overview(Some("mock-uuid-wired-1"))?
            .selected_profile
            .ok_or("Missing updated Ethernet DNS config")?;
        assert_eq!(eth_dns.ipv4_dns, vec!["9.9.9.9", "149.112.112.112"]);

        win.close();
        pump_glib_events(Duration::from_millis(5));
        Ok(())
    })
}

#[test]
fn test_settings_save_button_sensitivity_tracks_unsaved_changes() -> TestResult {
    run_on_gtk_thread(|| {
        let mock = Arc::new(MockNetworkBackend::new());
        let ctrl = NetworkController::new(NetworkServices::from_mock(&mock));
        pump_until(Duration::from_secs(3), || {
            let s = ctrl.current_state();
            s.wifi.is_loaded && s.dns.is_loaded && s.wifi.find_by_ssid("Example-WiFi-5G").is_some()
        });

        let wifi_ap = ctrl
            .current_state()
            .wifi
            .find_by_ssid("Example-WiFi-5G")
            .cloned()
            .ok_or("Expected Example-WiFi-5G")?;
        let dialog = WifiNetworkDialog::build_wifi_with_controller(&wifi_ap, Arc::clone(&ctrl));
        pump_until(Duration::from_secs(3), || dialog.child().is_some());

        let root = dialog.child().ok_or("Wi-Fi dialog missing child")?;
        let mut expanders = Vec::<adw::ExpanderRow>::new();
        collect_widgets(&root, &mut expanders);
        let settings_exp = expanders
            .into_iter()
            .find(|r| r.title().as_str() == "Settings")
            .ok_or("Expected Settings ExpanderRow")?;
        settings_exp.set_expanded(true);
        wait_for_dns_editor_ready(&root);

        let mut buttons = Vec::<gtk4::Button>::new();
        collect_widgets(&root, &mut buttons);
        let save_btn = buttons
            .into_iter()
            .find(|b| b.label().as_deref() == Some("Save"))
            .ok_or("Expected Save button inside Settings")?;

        assert!(save_btn.is_visible(), "Save button must stay visible");
        assert!(
            !save_btn.is_sensitive(),
            "Save button must be grayed out (insensitive) initially when no settings changed"
        );

        let mut combos = Vec::<adw::ComboRow>::new();
        collect_widgets(&root, &mut combos);
        let preset_combo = combos
            .iter()
            .find(|c| c.title().as_str() == "Preset")
            .ok_or("Expected Preset ComboRow")?
            .clone();
        let dot_combo = combos
            .iter()
            .find(|c| c.title().as_str() == "DNS over TLS")
            .ok_or("Expected DNS over TLS ComboRow")?
            .clone();

        let mut entries = Vec::<adw::EntryRow>::new();
        collect_widgets(&root, &mut entries);
        let ipv4_entry = entries
            .iter()
            .find(|e| e.title().as_str() == "IPv4 DNS Servers")
            .ok_or("Expected IPv4 EntryRow")?
            .clone();
        let ipv6_entry = entries
            .iter()
            .find(|e| e.title().as_str() == "IPv6 DNS Servers")
            .ok_or("Expected IPv6 EntryRow")?
            .clone();
        let search_entry = entries
            .iter()
            .find(|e| e.title().as_str().contains("Search Domains"))
            .ok_or("Expected Search Domains EntryRow")?
            .clone();

        let mut action_rows = Vec::<adw::ActionRow>::new();
        collect_widgets(&root, &mut action_rows);
        let ignore_row = action_rows
            .into_iter()
            .find(|r| r.title().as_str() == "Ignore Automatic DNS")
            .ok_or("Expected Ignore Automatic DNS row")?;
        let mut ignore_switches = Vec::<gtk4::Switch>::new();
        collect_widgets(ignore_row.upcast_ref(), &mut ignore_switches);
        let ignore_sw = ignore_switches
            .into_iter()
            .next()
            .ok_or("Expected Switch inside Ignore Automatic DNS row")?;

        // 1. Preset change -> Save active; revert back to Automatic -> Save grayed out
        preset_combo.set_selected(1); // Cloudflare
        pump_until(Duration::from_millis(500), || save_btn.is_sensitive());
        assert!(save_btn.is_sensitive(), "Save must enable after selecting a preset");
        preset_combo.set_selected(0); // Automatic (applied state)
        pump_until(Duration::from_millis(500), || !save_btn.is_sensitive());
        assert!(
            !save_btn.is_sensitive(),
            "Save must gray out again when preset is reverted to applied setting"
        );

        // 2. IPv4 entry edit -> Save active; revert -> Save grayed out
        ipv4_entry.set_text("8.8.8.8");
        pump_until(Duration::from_millis(500), || save_btn.is_sensitive());
        assert!(save_btn.is_sensitive(), "Save must enable after editing IPv4 DNS");
        ipv4_entry.set_text("");
        pump_until(Duration::from_millis(500), || !save_btn.is_sensitive());
        assert!(
            !save_btn.is_sensitive(),
            "Save must gray out again after reverting IPv4 DNS"
        );

        // 3. IPv6 entry edit -> Save active; revert -> Save grayed out
        ipv6_entry.set_text("2606:4700:4700::1111");
        pump_until(Duration::from_millis(500), || save_btn.is_sensitive());
        assert!(save_btn.is_sensitive(), "Save must enable after editing IPv6 DNS");
        ipv6_entry.set_text("");
        pump_until(Duration::from_millis(500), || !save_btn.is_sensitive());
        assert!(
            !save_btn.is_sensitive(),
            "Save must gray out again after reverting IPv6 DNS"
        );

        // 4. Ignore Automatic DNS toggle -> Save active; revert -> Save grayed out
        ignore_sw.set_active(true);
        pump_until(Duration::from_millis(500), || save_btn.is_sensitive());
        assert!(
            save_btn.is_sensitive(),
            "Save must enable after toggling Ignore Automatic DNS"
        );
        ignore_sw.set_active(false);
        pump_until(Duration::from_millis(500), || !save_btn.is_sensitive());
        assert!(
            !save_btn.is_sensitive(),
            "Save must gray out again after reverting Ignore Automatic DNS"
        );

        // 5. Search domains edit -> Save active; revert -> Save grayed out
        search_entry.set_text("corp.example");
        pump_until(Duration::from_millis(500), || save_btn.is_sensitive());
        assert!(save_btn.is_sensitive(), "Save must enable after editing Search Domains");
        search_entry.set_text("");
        pump_until(Duration::from_millis(500), || !save_btn.is_sensitive());
        assert!(
            !save_btn.is_sensitive(),
            "Save must gray out again after reverting Search Domains"
        );

        // 6. DNS over TLS dropdown change -> Save active; revert -> Save grayed out
        dot_combo.set_selected(3); // Strict
        pump_until(Duration::from_millis(500), || save_btn.is_sensitive());
        assert!(save_btn.is_sensitive(), "Save must enable after changing DNS over TLS");
        dot_combo.set_selected(0); // Default
        pump_until(Duration::from_millis(500), || !save_btn.is_sensitive());
        assert!(
            !save_btn.is_sensitive(),
            "Save must gray out again after reverting DNS over TLS"
        );

        Ok(())
    })
}

#[test]
fn test_single_window_activate_focuses_existing_window_without_duplicates() -> TestResult {
    run_on_gtk_thread(|| {
        let app = build_test_app();

        let create_count = Rc::new(Cell::new(0usize));
        let create_count_cb = Rc::clone(&create_count);
        NetwerkWindow::connect_single_window_activate(&app, move || {
            create_count_cb.set(create_count_cb.get() + 1);
            let mock = Arc::new(MockNetworkBackend::new());
            NetworkServices::from_mock(&mock)
        });

        app.register(None::<&gtk4::gio::Cancellable>)
            .map_err(|e| std::io::Error::other(format!("Failed to register test application: {e}")))?;

        // First activation creates and presents a single main window.
        app.activate();
        pump_until(Duration::from_secs(3), || {
            create_count.get() == 1 && app.windows().len() == 1
        });
        assert_eq!(create_count.get(), 1, "First activation must construct services once");
        let windows_after_first = app.windows();
        assert_eq!(
            windows_after_first.len(),
            1,
            "First activation must open exactly one window"
        );
        let first_window = windows_after_first
            .into_iter()
            .next()
            .ok_or("Expected first application window")?;

        // Second activation while open reuses and focuses the existing window without constructing duplicates.
        app.activate();
        pump_glib_events(Duration::from_millis(40));
        assert_eq!(
            create_count.get(),
            1,
            "Re-activating an already open app must not re-initialize services or open another window"
        );
        let windows_after_second = app.windows();
        assert_eq!(
            windows_after_second.len(),
            1,
            "Second activation must keep exactly one window open"
        );
        let second_window = windows_after_second
            .into_iter()
            .next()
            .ok_or("Expected reused application window")?;
        assert_eq!(
            first_window, second_window,
            "Second activation must reuse the exact existing window instance"
        );

        // Once the window is closed, a subsequent activation opens a fresh main window.
        first_window.close();
        pump_until(Duration::from_secs(3), || app.windows().is_empty());
        assert!(
            app.windows().is_empty(),
            "Closing the sole window must clear active application windows"
        );

        app.activate();
        pump_until(Duration::from_secs(3), || {
            create_count.get() == 2 && app.windows().len() == 1
        });
        assert_eq!(
            create_count.get(),
            2,
            "Activating after closing the window must create a fresh main window"
        );
        assert_eq!(app.windows().len(), 1, "Re-opening after close must present one window");

        for win in app.windows() {
            win.close();
        }
        pump_until(Duration::from_secs(3), || app.windows().is_empty());

        Ok(())
    })
}

fn find_main_view_stack(window: &NetwerkWindow) -> Result<adw::ViewStack, Box<dyn std::error::Error + Send + Sync>> {
    let mut stacks = Vec::<adw::ViewStack>::new();
    collect_widgets(window.widget_ref().upcast_ref(), &mut stacks);
    stacks
        .into_iter()
        .next()
        .ok_or_else(|| "Expected main ViewStack".into())
}

fn is_ethernet_loaded(stack: &adw::ViewStack) -> bool {
    stack
        .child_by_name("ethernet")
        .and_then(|w| w.downcast::<gtk4::Stack>().ok())
        .is_some_and(|s| s.visible_child_name().as_deref() != Some("loading"))
}

#[test]
fn test_launch_focuses_ethernet_whenever_ethernet_is_connected() -> TestResult {
    run_on_gtk_thread(|| {
        let app = create_registered_test_app()?;

        // 1. Ethernet connected + Wi-Fi enabled but disconnected -> focus "ethernet"
        let mock_eth_only_wifi_disconn = Arc::new(MockNetworkBackend::new());
        mock_eth_only_wifi_disconn.disconnect_wifi()?;
        let win_wifi_disconn =
            NetwerkWindow::with_services(&app, NetworkServices::from_mock(&mock_eth_only_wifi_disconn));
        let stack_wifi_disconn = find_main_view_stack(&win_wifi_disconn)?;
        pump_until(Duration::from_millis(400), || {
            is_ethernet_loaded(&stack_wifi_disconn)
                && stack_wifi_disconn.visible_child_name().as_deref() == Some("ethernet")
        });
        assert_eq!(
            stack_wifi_disconn.visible_child_name().as_deref(),
            Some("ethernet"),
            "Launch must focus Ethernet tab when Ethernet is connected and Wi-Fi is disconnected"
        );
        win_wifi_disconn.widget_ref().close();

        // 2. Ethernet connected + Wi-Fi disabled -> focus "ethernet"
        let mock_eth_only_wifi_off = Arc::new(MockNetworkBackend::new());
        mock_eth_only_wifi_off.set_wifi_enabled(false)?;
        let win_wifi_off = NetwerkWindow::with_services(&app, NetworkServices::from_mock(&mock_eth_only_wifi_off));
        let stack_wifi_off = find_main_view_stack(&win_wifi_off)?;
        pump_until(Duration::from_millis(400), || {
            is_ethernet_loaded(&stack_wifi_off) && stack_wifi_off.visible_child_name().as_deref() == Some("ethernet")
        });
        assert_eq!(
            stack_wifi_off.visible_child_name().as_deref(),
            Some("ethernet"),
            "Launch must focus Ethernet tab when Ethernet is connected and Wi-Fi is disabled"
        );
        win_wifi_off.widget_ref().close();

        // 3. Both Ethernet and Wi-Fi connected -> focus "ethernet"
        let mock_both = Arc::new(MockNetworkBackend::new());
        let win_both = NetwerkWindow::with_services(&app, NetworkServices::from_mock(&mock_both));
        let stack_both = find_main_view_stack(&win_both)?;
        pump_until(Duration::from_millis(400), || {
            is_ethernet_loaded(&stack_both) && stack_both.visible_child_name().as_deref() == Some("ethernet")
        });
        assert_eq!(
            stack_both.visible_child_name().as_deref(),
            Some("ethernet"),
            "Launch must focus Ethernet tab when both Ethernet and Wi-Fi are connected"
        );
        win_both.widget_ref().close();

        // 4. Wi-Fi connected + Ethernet disconnected -> stay on "wifi"
        let mock_wifi_only = Arc::new(MockNetworkBackend::new());
        mock_wifi_only.disconnect_ethernet("mock-uuid-wired-1")?;
        let win_wifi_only = NetwerkWindow::with_services(&app, NetworkServices::from_mock(&mock_wifi_only));
        let stack_wifi_only = find_main_view_stack(&win_wifi_only)?;
        pump_until(Duration::from_millis(400), || is_ethernet_loaded(&stack_wifi_only));
        pump_glib_events(Duration::from_millis(5));
        assert_eq!(
            stack_wifi_only.visible_child_name().as_deref(),
            Some("wifi"),
            "Launch must stay on Wi-Fi tab when only Wi-Fi is connected"
        );
        win_wifi_only.widget_ref().close();

        // 5. Neither connected -> stay on "wifi"
        let mock_neither = Arc::new(MockNetworkBackend::new());
        mock_neither.disconnect_wifi()?;
        mock_neither.disconnect_ethernet("mock-uuid-wired-1")?;
        let win_neither = NetwerkWindow::with_services(&app, NetworkServices::from_mock(&mock_neither));
        let stack_neither = find_main_view_stack(&win_neither)?;
        pump_until(Duration::from_millis(400), || is_ethernet_loaded(&stack_neither));
        pump_glib_events(Duration::from_millis(5));
        assert_eq!(
            stack_neither.visible_child_name().as_deref(),
            Some("wifi"),
            "Launch must default to Wi-Fi tab when neither interface is connected"
        );
        win_neither.widget_ref().close();
        pump_glib_events(Duration::from_millis(5));

        Ok(())
    })
}

#[test]
fn test_launch_respects_manual_tab_switch_and_never_switches_mid_session() -> TestResult {
    run_on_gtk_thread(|| {
        let app = create_registered_test_app()?;

        // 1. Pre-hydration manual tab switch must not be overwritten when backend finishes loading.
        // SlowEthBackend delays Ethernet loading while Ethernet is connected and Wi-Fi is
        // disconnected (so automatic launch resolution would otherwise switch to "ethernet").
        let slow_inner = MockNetworkBackend::new();
        slow_inner.disconnect_wifi()?;
        let slow = Arc::new(SlowEthBackend(slow_inner, Duration::from_millis(25)));
        let services = NetworkServices::new(
            Arc::new(WifiService::new(Arc::clone(&slow) as Arc<dyn WifiBackend>)),
            Arc::new(EthernetService::new(Arc::clone(&slow) as Arc<dyn EthernetBackend>)),
            Arc::new(DnsService::new(Arc::clone(&slow) as Arc<dyn DnsBackend>)),
        );
        let slow_win = NetwerkWindow::with_services(&app, services);
        let slow_stack = find_main_view_stack(&slow_win)?;
        slow_stack.set_visible_child_name("ethernet");
        slow_stack.set_visible_child_name("wifi");
        pump_until(Duration::from_millis(400), || is_ethernet_loaded(&slow_stack));
        pump_glib_events(Duration::from_millis(10));
        assert_eq!(
            slow_stack.visible_child_name().as_deref(),
            Some("wifi"),
            "Initial hydration must not override a tab the user already selected"
        );
        slow_win.widget_ref().close();

        // 2. Once launch tab is resolved on "wifi", connecting Ethernet mid-session
        // must NOT yank the user away from the Wi-Fi tab.
        let mock = Arc::new(MockNetworkBackend::new());
        mock.disconnect_ethernet("mock-uuid-wired-1")?;
        let win = NetwerkWindow::with_services(&app, NetworkServices::from_mock(&mock));
        let stack = find_main_view_stack(&win)?;
        pump_until(Duration::from_millis(400), || is_ethernet_loaded(&stack));
        pump_glib_events(Duration::from_millis(5));
        assert_eq!(stack.visible_child_name().as_deref(), Some("wifi"));

        mock.connect_ethernet("eth0", Some("mock-uuid-wired-1"))?;
        let eth_page_widget = stack.child_by_name("ethernet").ok_or("Expected ethernet page")?;
        let mut eth_buttons = Vec::<gtk4::Button>::new();
        collect_widgets(&eth_page_widget, &mut eth_buttons);
        let refresh_btn = eth_buttons
            .into_iter()
            .find(|b| b.icon_name().as_deref() == Some("view-refresh-symbolic"))
            .ok_or("Expected Ethernet refresh button")?;
        refresh_btn.emit_clicked();
        pump_until(Duration::from_millis(400), || {
            collect_all_labels(&eth_page_widget).iter().any(|l| l == "Connected")
        });
        pump_glib_events(Duration::from_millis(15));

        assert_eq!(
            stack.visible_child_name().as_deref(),
            Some("wifi"),
            "Connecting Ethernet after launch must not auto-switch away from the active Wi-Fi tab"
        );
        win.widget_ref().close();
        pump_glib_events(Duration::from_millis(5));

        Ok(())
    })
}

struct CountingDnsMockBackend {
    inner: MockNetworkBackend,
    dns_queries: std::sync::Mutex<Vec<Option<String>>>,
}

impl CountingDnsMockBackend {
    fn new() -> Self {
        Self {
            inner: MockNetworkBackend::new(),
            dns_queries: std::sync::Mutex::new(Vec::new()),
        }
    }

    fn take_dns_queries(&self) -> Vec<Option<String>> {
        let mut guard = self
            .dns_queries
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        std::mem::take(&mut *guard)
    }
}

impl WifiBackend for CountingDnsMockBackend {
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

impl EthernetBackend for CountingDnsMockBackend {
    fn list_ethernet_devices(&self) -> Result<Vec<EthernetDevice>, BackendError> {
        self.inner.list_ethernet_devices()
    }
    fn connect_ethernet(&self, interface: &str, profile_uuid: Option<&str>) -> Result<(), BackendError> {
        self.inner.connect_ethernet(interface, profile_uuid)
    }
    fn disconnect_ethernet(&self, connection_uuid: &str) -> Result<(), BackendError> {
        self.inner.disconnect_ethernet(connection_uuid)
    }
}

impl DnsBackend for CountingDnsMockBackend {
    fn get_dns_overview(&self, selected_uuid: Option<&str>) -> Result<DnsOverview, BackendError> {
        self.dns_queries
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push(selected_uuid.map(str::to_string));
        self.inner.get_dns_overview(selected_uuid)
    }
    fn update_profile_dns(&self, uuid: &str, update: &ProfileDnsUpdate) -> Result<(), BackendError> {
        self.inner.update_profile_dns(uuid, update)
    }
}

#[test]
fn test_opening_dialog_with_collapsed_settings_defers_dns_query_until_expanded() -> TestResult {
    run_on_gtk_thread(|| {
        let backend = Arc::new(CountingDnsMockBackend::new());
        let services = NetworkServices::new(
            Arc::new(WifiService::new(Arc::clone(&backend) as Arc<dyn WifiBackend>)),
            Arc::new(EthernetService::new(Arc::clone(&backend) as Arc<dyn EthernetBackend>)),
            Arc::new(DnsService::new(Arc::clone(&backend) as Arc<dyn DnsBackend>)),
        );
        let ctrl = NetworkController::new(services);
        pump_until(Duration::from_millis(400), || {
            let s = ctrl.current_state();
            s.wifi.is_loaded && s.ethernet.is_loaded && s.saved.is_loaded && s.dns.is_loaded
        });

        let mut state_rx = ctrl.subscribe_state();
        while state_rx.try_recv().is_ok() {}
        let _ = backend.take_dns_queries();

        let office_item = ctrl
            .current_state()
            .saved
            .profiles
            .into_iter()
            .find(|p| p.profile.uuid == "mock-uuid-office")
            .ok_or("Expected mock-uuid-office profile")?;

        let dialog = WifiNetworkDialog::build_saved_profile_with_controller(&office_item, Arc::clone(&ctrl));
        pump_glib_events(Duration::from_millis(35));

        let queries_while_collapsed = backend.take_dns_queries();
        assert!(
            queries_while_collapsed.is_empty(),
            "Opening a dialog with Settings collapsed must not query backend DNS eagerly (saw: {queries_while_collapsed:?})"
        );
        assert!(
            state_rx.try_recv().is_err(),
            "Opening a dialog with Settings collapsed must not emit AppState mid-animation"
        );

        let root = dialog.child().ok_or("Expected saved profile dialog child")?;
        let mut expanders = Vec::<adw::ExpanderRow>::new();
        collect_widgets(&root, &mut expanders);
        let settings_exp = expanders
            .into_iter()
            .find(|r| r.title().as_str() == "Settings")
            .ok_or("Expected Settings ExpanderRow")?;
        assert!(!settings_exp.is_expanded());

        settings_exp.set_expanded(true);
        pump_until(Duration::from_millis(400), || {
            ctrl.current_state()
                .dns
                .overview
                .selected_profile
                .as_ref()
                .is_some_and(|p| p.uuid == "mock-uuid-office")
        });

        let queries_after_expand = backend.take_dns_queries();
        assert!(
            queries_after_expand
                .iter()
                .any(|q| q.as_deref() == Some("mock-uuid-office")),
            "Expanding Settings must load profile DNS on demand (saw: {queries_after_expand:?})"
        );

        Ok(())
    })
}

#[test]
fn test_network_dialogs_float_centered_and_defer_collapsed_expander_rows() -> TestResult {
    run_on_gtk_thread(|| {
        let mock = Arc::new(MockNetworkBackend::new());
        let ctrl = NetworkController::new(NetworkServices::from_mock(&mock));
        pump_until(Duration::from_millis(400), || {
            let s = ctrl.current_state();
            s.wifi.is_loaded && s.ethernet.is_loaded && s.saved.is_loaded && s.dns.is_loaded
        });

        let wifi_ap = ctrl
            .current_state()
            .wifi
            .find_by_ssid("Example-WiFi-5G")
            .cloned()
            .ok_or("Expected Example-WiFi-5G")?;
        let eth0 = ctrl
            .current_state()
            .ethernet
            .devices
            .iter()
            .find(|d| d.interface == "eth0")
            .cloned()
            .ok_or("Expected eth0")?;
        let office_item = ctrl
            .current_state()
            .saved
            .profiles
            .into_iter()
            .find(|p| p.profile.uuid == "mock-uuid-office")
            .ok_or("Expected mock-uuid-office profile")?;

        let wifi_dlg = WifiNetworkDialog::build_wifi_with_controller(&wifi_ap, Arc::clone(&ctrl));
        let eth_dlg = WifiNetworkDialog::build_ethernet_with_controller(&eth0, Arc::clone(&ctrl));
        let saved_dlg = WifiNetworkDialog::build_saved_profile_with_controller(&office_item, Arc::clone(&ctrl));

        for (name, dlg) in [("wifi", &wifi_dlg), ("ethernet", &eth_dlg), ("saved", &saved_dlg)] {
            assert_eq!(
                dlg.presentation_mode(),
                adw::DialogPresentationMode::Auto,
                "{name} dialog must use Auto (centered floating) presentation mode rather than BottomSheet"
            );
        }

        let wifi_root = wifi_dlg.child().ok_or("Wi-Fi dialog missing child")?;
        let mut initial_property_rows = Vec::<adw::ActionRow>::new();
        collect_widgets(&wifi_root, &mut initial_property_rows);
        assert!(
            !initial_property_rows.iter().any(|r| r.has_css_class("property")),
            "Collapsed Details expander must defer building property rows until expanded"
        );

        let mut initial_combos = Vec::<adw::ComboRow>::new();
        collect_widgets(&wifi_root, &mut initial_combos);
        assert!(
            initial_combos.is_empty(),
            "Collapsed Settings expander must defer building Preset/DoT ComboRows until expanded"
        );

        let mut initial_entries = Vec::<adw::EntryRow>::new();
        collect_widgets(&wifi_root, &mut initial_entries);
        assert!(
            initial_entries.is_empty(),
            "Collapsed Settings expander must defer building DNS EntryRows until expanded"
        );

        let mut expanders = Vec::<adw::ExpanderRow>::new();
        collect_widgets(&wifi_root, &mut expanders);
        let details_exp = expanders
            .iter()
            .find(|r| r.title().as_str() == "Details")
            .ok_or("Expected Details ExpanderRow")?;
        let settings_exp = expanders
            .iter()
            .find(|r| r.title().as_str() == "Settings")
            .ok_or("Expected Settings ExpanderRow")?;

        // Expanding Details builds property rows once without duplicating on re-expand.
        details_exp.set_expanded(true);
        pump_glib_events(Duration::from_millis(20));
        let mut rows_after_first = Vec::<adw::ActionRow>::new();
        collect_widgets(&wifi_root, &mut rows_after_first);
        let count_first = rows_after_first.iter().filter(|r| r.has_css_class("property")).count();
        assert!(
            count_first >= 6,
            "Expanding Details must populate detail rows (got {count_first})"
        );
        details_exp.set_expanded(false);
        details_exp.set_expanded(true);
        pump_glib_events(Duration::from_millis(20));
        let mut rows_after_second = Vec::<adw::ActionRow>::new();
        collect_widgets(&wifi_root, &mut rows_after_second);
        let count_second = rows_after_second.iter().filter(|r| r.has_css_class("property")).count();
        assert_eq!(
            count_first, count_second,
            "Re-expanding Details must not duplicate rows"
        );

        // Expanding Settings builds DNS controls once on demand.
        settings_exp.set_expanded(true);
        pump_glib_events(Duration::from_millis(20));
        let mut expanded_combos = Vec::<adw::ComboRow>::new();
        collect_widgets(&wifi_root, &mut expanded_combos);
        assert!(expanded_combos.iter().any(|c| c.title().as_str() == "Preset"));
        let mut expanded_entries = Vec::<adw::EntryRow>::new();
        collect_widgets(&wifi_root, &mut expanded_entries);
        assert!(expanded_entries
            .iter()
            .any(|e| e.title().as_str() == "IPv4 DNS Servers"));

        Ok(())
    })
}

#[test]
fn test_ethernet_profile_switch_while_settings_collapsed_loads_new_profile_on_expand() -> TestResult {
    run_on_gtk_thread(|| {
        let backend = Arc::new(CountingDnsMockBackend::new());
        let services = NetworkServices::new(
            Arc::new(WifiService::new(Arc::clone(&backend) as Arc<dyn WifiBackend>)),
            Arc::new(EthernetService::new(Arc::clone(&backend) as Arc<dyn EthernetBackend>)),
            Arc::new(DnsService::new(Arc::clone(&backend) as Arc<dyn DnsBackend>)),
        );
        let ctrl = NetworkController::new(services);
        pump_until(Duration::from_millis(400), || {
            let s = ctrl.current_state();
            s.wifi.is_loaded && s.ethernet.is_loaded && s.saved.is_loaded && s.dns.is_loaded
        });

        let mut two_profile_eth = ctrl
            .current_state()
            .ethernet
            .devices
            .iter()
            .find(|d| d.interface == "eth0")
            .cloned()
            .ok_or("Expected eth0")?;
        two_profile_eth.saved_profiles = vec![
            EthernetProfileSummary {
                uuid: "mock-uuid-wired-1".to_string(),
                name: "Wired connection 1".to_string(),
                interface_name: Some("eth0".to_string()),
                autoconnect: true,
            },
            EthernetProfileSummary {
                uuid: "mock-uuid-office".to_string(),
                name: "Office Wired".to_string(),
                interface_name: Some("eth0".to_string()),
                autoconnect: false,
            },
        ];

        let _ = backend.take_dns_queries();
        let dialog = WifiNetworkDialog::build_ethernet_with_controller(&two_profile_eth, Arc::clone(&ctrl));
        pump_glib_events(Duration::from_millis(30));

        assert!(
            backend.take_dns_queries().is_empty(),
            "Ethernet dialog with collapsed Settings must not query DNS before expand"
        );

        let root = dialog.child().ok_or("Expected ethernet dialog child")?;
        let mut expanders = Vec::<adw::ExpanderRow>::new();
        collect_widgets(&root, &mut expanders);
        let settings_exp = expanders
            .into_iter()
            .find(|r| r.title().as_str() == "Settings")
            .ok_or("Expected Settings ExpanderRow")?;
        assert!(!settings_exp.is_expanded());

        let mut combos = Vec::<adw::ComboRow>::new();
        collect_widgets(&root, &mut combos);
        let profile_combo = combos
            .iter()
            .find(|c| c.title().as_str() == "Profile")
            .ok_or("Expected Profile ComboRow for 2-profile Ethernet device")?;
        assert!(
            !combos.iter().any(|c| c.title().as_str() == "Preset"),
            "Settings Preset ComboRow must remain deferred while collapsed"
        );

        // Switch active profile while Settings stays collapsed: no eager DNS query yet.
        profile_combo.set_selected(1);
        pump_glib_events(Duration::from_millis(30));
        assert!(
            backend.take_dns_queries().is_empty(),
            "Switching Ethernet Profile while Settings is collapsed must not trigger DNS query yet"
        );

        // Expanding Settings later must query the newly selected profile, not the initial one.
        settings_exp.set_expanded(true);
        pump_until(Duration::from_millis(400), || {
            ctrl.current_state()
                .dns
                .overview
                .selected_profile
                .as_ref()
                .is_some_and(|p| p.uuid == "mock-uuid-office")
        });

        let queries = backend.take_dns_queries();
        assert!(
            queries.iter().any(|q| q.as_deref() == Some("mock-uuid-office")),
            "Expanding Settings after switching profile must load newly selected profile DNS (saw: {queries:?})"
        );
        assert!(
            !queries.iter().any(|q| q.as_deref() == Some("mock-uuid-wired-1")),
            "Expanding Settings must not query stale initial profile UUID (saw: {queries:?})"
        );

        Ok(())
    })
}

fn find_descendant_by_css_name(root: &impl IsA<gtk4::Widget>, css_name: &str) -> Option<gtk4::Widget> {
    let mut queue = std::collections::VecDeque::new();
    queue.push_back(root.as_ref().clone());
    while let Some(w) = queue.pop_front() {
        if w.css_name().as_str() == css_name {
            return Some(w);
        }
        let mut child = w.first_child();
        while let Some(c) = child {
            queue.push_back(c.clone());
            child = c.next_sibling();
        }
    }
    None
}

#[test]
fn test_dialog_closes_on_backdrop_click_outside_sheet() -> TestResult {
    run_on_gtk_thread(|| {
        let app = create_registered_test_app()?;
        let mock = Arc::new(MockNetworkBackend::new());
        let window = NetwerkWindow::with_services(&app, NetworkServices::from_mock(&mock));
        let win = window.widget_ref().clone();

        let result = (|| -> TestResult {
            win.present();
            pump_until(Duration::from_secs(3), || {
                let Some(content) = win.content() else {
                    return false;
                };
                let mut rows = Vec::<adw::ActionRow>::new();
                collect_widgets(&content, &mut rows);
                win.is_mapped()
                    && win.width() > 0
                    && win.height() > 0
                    && rows.iter().any(|r| r.title().as_str() == "Example-WiFi-5G")
            });

            let win_content = win.content().ok_or("Expected main window content")?;
            let mut rows = Vec::<adw::ActionRow>::new();
            collect_widgets(&win_content, &mut rows);
            let ap_row = rows
                .into_iter()
                .find(|r| r.title().as_str() == "Example-WiFi-5G")
                .ok_or("Expected Example-WiFi-5G row")?;
            adw::prelude::ActionRowExt::activate(&ap_row);

            pump_until(Duration::from_secs(3), || {
                win.visible_dialog()
                    .and_then(|d| find_descendant_by_css_name(&d, "dimming"))
                    .is_some_and(|dim| {
                        dim.is_mapped() && dim.width() > 10 && dim.height() > 10 && dim.contains(6.0, 5.0)
                    })
            });

            let dialog = win.visible_dialog().ok_or("Expected visible dialog")?;
            if !dialog.can_close() {
                return Err("Dialog must remain closable via Esc/X/backdrop".into());
            }

            let sheet = find_descendant_by_css_name(&dialog, "sheet").ok_or("Expected floating sheet widget")?;
            let sheet_has_backdrop = (0..sheet.observe_controllers().n_items())
                .filter_map(|i| sheet.observe_controllers().item(i))
                .filter_map(|obj| obj.downcast::<gtk4::EventController>().ok())
                .any(|ctrl| ctrl.name().as_deref() == Some("netwerk-backdrop-dismiss"));
            if sheet_has_backdrop {
                return Err("Backdrop dismiss GestureClick must not attach to the inner sheet card".into());
            }

            let dimming = find_descendant_by_css_name(&dialog, "dimming").ok_or("Expected dimming backdrop widget")?;
            if !dimming.is_mapped() || !dimming.contains(6.0, 5.0) {
                return Err(format!(
                    "Dimming backdrop must be mapped and pickable at (6, 5) (got {}x{}, mapped={}, contains={})",
                    dimming.width(),
                    dimming.height(),
                    dimming.is_mapped(),
                    dimming.contains(6.0, 5.0),
                )
                .into());
            }
            let controllers = dimming.observe_controllers();
            let backdrop_click = (0..controllers.n_items())
                .filter_map(|i| controllers.item(i))
                .filter_map(|obj| obj.downcast::<gtk4::GestureClick>().ok())
                .find(|ctrl| ctrl.name().as_deref() == Some("netwerk-backdrop-dismiss"))
                .ok_or("Expected netwerk-backdrop-dismiss GestureClick on dimming backdrop")?;

            // Dragging on the dimming backdrop (e.g. window drag) must NOT dismiss the dialog.
            backdrop_click.emit_by_name::<()>("pressed", &[&1i32, &5.0f64, &5.0f64]);
            backdrop_click.emit_by_name::<()>("released", &[&1i32, &45.0f64, &45.0f64]);
            pump_glib_events(Duration::from_millis(80));
            if win.visible_dialog().is_none() {
                return Err("Dragging across the backdrop must not accidentally close the dialog".into());
            }

            // Releasing outside the dimming widget bounds must NOT dismiss the dialog.
            backdrop_click.emit_by_name::<()>("pressed", &[&1i32, &2.0f64, &5.0f64]);
            backdrop_click.emit_by_name::<()>("released", &[&1i32, &-3.0f64, &5.0f64]);
            pump_glib_events(Duration::from_millis(80));
            if win.visible_dialog().is_none() {
                return Err("Releasing outside backdrop bounds must not close the dialog".into());
            }

            // Plain click outside the sheet inside dimming bounds must close the dialog.
            backdrop_click.emit_by_name::<()>("pressed", &[&1i32, &5.0f64, &5.0f64]);
            backdrop_click.emit_by_name::<()>("released", &[&1i32, &6.0f64, &5.0f64]);
            pump_until(Duration::from_millis(1200), || win.visible_dialog().is_none());

            if win.visible_dialog().is_some() {
                return Err("Clicking outside the floating dialog must close it".into());
            }
            Ok(())
        })();

        win.close();
        pump_glib_events(Duration::from_millis(40));
        result
    })
}

#[test]
fn test_ui_screens_gtk_thread_recovers_after_panic() -> TestResult {
    let panicked = run_on_gtk_thread(|| {
        assert_eq!(1, 2, "simulated panic inside ui screens test");
        Ok(())
    });
    match panicked {
        Ok(()) => return Err("Expected simulated panic error".into()),
        Err(err) => {
            let msg = err.to_string();
            assert!(
                msg.contains("simulated panic inside ui screens test"),
                "Expected panic payload in error, got: {msg}"
            );
        }
    }

    run_on_gtk_thread(|| Ok(()))
}
