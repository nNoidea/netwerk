#![forbid(unsafe_code)]

use gtk4::glib;
use gtk4::prelude::*;
use libadwaita as adw;
use libadwaita::prelude::*;
use netwerk::backend::dns::{DnsOverview, ProfileDnsUpdate};
use netwerk::backend::ethernet::EthernetDevice;
use netwerk::backend::types::{SavedConnectionKind, SavedProfile, SavedWifiNetwork, WifiAccessPoint, WifiSecurity};
use netwerk::backend::wifi::{is_manageable_connection_type, MockNetworkBackend};
use netwerk::backend::{BackendError, DnsBackend, EthernetBackend, WifiBackend};
use netwerk::service::{
    DnsService, EthernetDeviceState, EthernetService, NetworkServices, WifiSecurity as ServiceSecurity, WifiService,
    WifiServiceInterface,
};
use netwerk::ui::controller::NetworkController;
use netwerk::ui::network_dialog::WifiNetworkDialog;
use netwerk::ui::pages::ethernet::EthernetPage;
use netwerk::ui::pages::wifi::WifiPage;
use netwerk::ui::state::UiNotification;
use std::sync::Arc;
use std::time::Duration;

type TestResult = Result<(), Box<dyn std::error::Error>>;

#[test]
fn test_saved_networks_retrieval_and_cross_referencing() -> TestResult {
    let mock = Arc::new(MockNetworkBackend::new());
    let service = WifiService::new(mock);

    let saved = service.get_saved_wifi_networks()?;
    assert!(!saved.is_empty(), "Should have mock saved networks");

    // Example-WiFi-5G is saved AND in-range in the mock backend
    let example = saved
        .iter()
        .find(|item| item.profile.ssid == "Example-WiFi-5G")
        .ok_or("Example-WiFi-5G should be saved")?;
    assert_eq!(example.profile.security, ServiceSecurity::Wpa2Psk);
    assert!(example.profile.autoconnect);
    assert!(example.profile.last_connected_unix.is_some());
    let in_range = example
        .in_range_ap
        .as_ref()
        .ok_or("Example-WiFi-5G should be detected as in-range")?;
    assert!(in_range.is_active, "Example-WiFi-5G should be marked active");

    // Office-Corporate is saved but NOT broadcasting (out-of-range)
    let office = saved
        .iter()
        .find(|item| item.profile.ssid == "Office-Corporate")
        .ok_or("Office-Corporate should be saved")?;
    assert_eq!(office.profile.security, ServiceSecurity::Enterprise);
    assert!(
        office.in_range_ap.is_none(),
        "Office-Corporate should be detected as out-of-range"
    );
    Ok(())
}

#[test]
fn test_saved_networks_update_autoconnect() -> TestResult {
    let mock = Arc::new(MockNetworkBackend::new());
    let service = WifiService::new(mock);

    let initial = service.get_saved_wifi_networks()?;
    let target = initial
        .iter()
        .find(|item| item.profile.ssid == "Home-WiFi-2.4G")
        .ok_or("Home-WiFi-2.4G should be present")?;
    let uuid = target.profile.uuid.clone();
    assert!(!target.profile.autoconnect, "Initial autoconnect should be false");

    // Enable autoconnect
    service.update_saved_wifi_autoconnect(&uuid, true)?;

    let updated = service.get_saved_wifi_networks()?;
    let updated_target = updated
        .iter()
        .find(|item| item.profile.uuid == uuid)
        .ok_or("Updated profile missing")?;
    assert!(updated_target.profile.autoconnect, "Autoconnect should now be true");

    // Disable autoconnect again
    service.update_saved_wifi_autoconnect(&uuid, false)?;
    let reverted = service.get_saved_wifi_networks()?;
    let reverted_target = reverted
        .iter()
        .find(|item| item.profile.uuid == uuid)
        .ok_or("Reverted profile missing")?;
    assert!(!reverted_target.profile.autoconnect, "Autoconnect should now be false");
    Ok(())
}

#[test]
fn test_saved_networks_delete_profile() -> TestResult {
    let mock = Arc::new(MockNetworkBackend::new());
    let service = WifiService::new(mock);

    let initial = service.get_saved_wifi_networks()?;
    let initial_count = initial.len();
    let to_delete = initial.first().ok_or("No initial saved profiles")?.profile.uuid.clone();

    service.delete_saved_network(&to_delete)?;

    let after = service.get_saved_wifi_networks()?;
    assert_eq!(after.len(), initial_count - 1);
    assert!(after.iter().all(|item| item.profile.uuid != to_delete));

    // Deleting again should fail with error
    let err = service.delete_saved_network(&to_delete);
    assert!(err.is_err());
    Ok(())
}

fn run_on_gtk_thread<F>(job: F) -> TestResult
where
    F: FnOnce() -> TestResult + Send + 'static,
{
    static SENDER: std::sync::OnceLock<std::sync::mpsc::Sender<Box<dyn FnOnce() + Send>>> = std::sync::OnceLock::new();

    let tx = SENDER.get_or_init(|| {
        let (tx, rx) = std::sync::mpsc::channel::<Box<dyn FnOnce() + Send>>();
        std::thread::spawn(move || {
            for task in rx {
                task();
            }
        });
        tx
    });

    let (done_tx, done_rx) = std::sync::mpsc::sync_channel::<Result<(), String>>(1);
    tx.send(Box::new(move || {
        if gtk4::init().is_err() {
            let _ = done_tx.send(Ok(()));
            return;
        }
        let _ = libadwaita::init();
        let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(job));
        let res = match outcome {
            Ok(Ok(())) => Ok(()),
            Ok(Err(err)) => Err(err.to_string()),
            Err(payload) => Err(format_panic_payload(payload)),
        };
        let _ = done_tx.send(res);
    }))
    .map_err(|err| format!("Failed to dispatch GTK test task: {err}"))?;

    done_rx
        .recv()
        .map_err(|err| format!("GTK test thread aborted: {err}"))?
        .map_err(Into::into)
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

#[test]
fn test_wifi_and_ethernet_saved_section_instantiation() -> TestResult {
    run_on_gtk_thread(|| {
        let ctrl = NetworkController::new(NetworkServices::mock());
        let toast_overlay = libadwaita::ToastOverlay::new();
        let dummy_window_weak = glib::WeakRef::new();

        let wifi_page = WifiPage::with_controller(Arc::clone(&ctrl), toast_overlay, dummy_window_weak);
        let eth_page = EthernetPage::with_controller(Arc::clone(&ctrl));
        let settled = pump_until(Duration::from_secs(3), || {
            let state = ctrl.current_state();
            state.wifi.is_loaded
                && state.ethernet.is_loaded
                && state.saved.is_loaded
                && wifi_page.widget.first_child().is_some()
                && eth_page.widget.first_child().is_some()
        });
        assert!(settled, "Timed out waiting for Wi-Fi and Ethernet pages to hydrate");

        assert!(wifi_page.widget.first_child().is_some());
        assert!(eth_page.widget.first_child().is_some());
        Ok(())
    })
}

struct FailingSavedBackend;

impl WifiBackend for FailingSavedBackend {
    fn is_wifi_enabled(&self) -> Result<bool, BackendError> {
        Ok(true)
    }
    fn set_wifi_enabled(&self, _enabled: bool) -> Result<(), BackendError> {
        Ok(())
    }
    fn is_wifi_hardware_enabled(&self) -> Result<bool, BackendError> {
        Ok(true)
    }
    fn scan_wifi(&self) -> Result<(), BackendError> {
        Ok(())
    }
    fn scan_wifi_and_wait(&self, _timeout: Duration) -> Result<(), BackendError> {
        Ok(())
    }
    fn get_last_scan_time(&self) -> Result<i64, BackendError> {
        Ok(0)
    }
    fn get_wifi_access_points(&self) -> Result<Vec<WifiAccessPoint>, BackendError> {
        Ok(Vec::new())
    }
    fn connect_wifi(&self, _ssid: &str, _password: Option<&str>) -> Result<(), BackendError> {
        Ok(())
    }
    fn disconnect_wifi(&self) -> Result<(), BackendError> {
        Ok(())
    }
    fn forget_wifi(&self, _ssid: &str) -> Result<(), BackendError> {
        Err(BackendError::General("simulated failure".to_string()))
    }
    fn get_saved_wifi_networks(&self) -> Result<Vec<SavedWifiNetwork>, BackendError> {
        Ok(vec![SavedWifiNetwork {
            uuid: "mock-uuid-failing".to_string(),
            name: "FailingNet".to_string(),
            ssid: "FailingNet".to_string(),
            security: WifiSecurity::Wpa2Psk,
            autoconnect: false,
            autoconnect_priority: 0,
            last_connected_unix: Some(1_726_400_000),
        }])
    }
    fn update_saved_wifi_autoconnect(&self, _uuid: &str, _autoconnect: bool) -> Result<(), BackendError> {
        Err(BackendError::General("simulated autoconnect failure".to_string()))
    }
    fn delete_saved_network(&self, _uuid: &str) -> Result<(), BackendError> {
        Err(BackendError::General("simulated delete failure".to_string()))
    }
}

fn pump_until<F>(timeout: Duration, mut predicate: F) -> bool
where
    F: FnMut() -> bool,
{
    let ctx = glib::MainContext::default();
    let deadline = std::time::Instant::now() + timeout;
    loop {
        while ctx.iteration(false) {}
        if predicate() {
            return true;
        }
        if std::time::Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn collect_widgets_by_type<W: IsA<gtk4::Widget>>(root: &gtk4::Widget, out: &mut Vec<W>) {
    if let Some(matched) = root.downcast_ref::<W>() {
        out.push(matched.clone());
    }
    let mut child = root.first_child();
    while let Some(widget) = child {
        collect_widgets_by_type(&widget, out);
        child = widget.next_sibling();
    }
}

fn widget_label_texts(root: &gtk4::Widget) -> Vec<String> {
    let mut labels = Vec::<gtk4::Label>::new();
    collect_widgets_by_type(root, &mut labels);
    labels.into_iter().map(|l| l.text().to_string()).collect()
}

fn wait_for_pages_hydrated(ctrl: &NetworkController, wifi_page: &WifiPage, eth_page: &EthernetPage) {
    let settled = pump_until(Duration::from_secs(3), || {
        let state = ctrl.current_state();
        if !state.wifi.is_loaded || !state.ethernet.is_loaded || !state.saved.is_loaded {
            return false;
        }
        let wifi_texts = widget_label_texts(&wifi_page.widget);
        let mut eth_rows = Vec::<adw::ActionRow>::new();
        collect_widgets_by_type(&eth_page.widget, &mut eth_rows);
        wifi_texts.iter().any(|t| t.contains("Example-WiFi-5G"))
            && wifi_texts.iter().any(|t| t.contains("Office-Corporate"))
            && eth_rows.iter().any(|r| r.title().as_str() == "eth0")
    });
    assert!(settled, "Timed out waiting for Wi-Fi and Ethernet pages to hydrate");
}

fn button_has_text(btn: &gtk4::Button, needle: &str) -> bool {
    if btn.label().as_deref() == Some(needle) {
        return true;
    }
    widget_label_texts(btn.upcast_ref())
        .into_iter()
        .any(|text| text == needle)
}

#[test]
fn test_saved_networks_forget_button_reenables_on_error() -> TestResult {
    run_on_gtk_thread(|| {
        let backend: Arc<dyn WifiBackend> = Arc::new(FailingSavedBackend);
        let service = Arc::new(WifiService::new(backend));
        let ctrl = NetworkController::new(NetworkServices::from_wifi_only(service));
        let mut notif_rx = ctrl.subscribe_notifications();
        let toast_overlay = libadwaita::ToastOverlay::new();
        let win_weak = glib::WeakRef::new();
        let page = WifiPage::with_controller(Arc::clone(&ctrl), toast_overlay, win_weak);

        let hydrated = pump_until(Duration::from_secs(3), || {
            let state = ctrl.current_state();
            state.saved.is_loaded && state.saved.profiles.iter().any(|p| p.profile.name == "FailingNet")
        });
        assert!(hydrated, "Timed out waiting for FailingNet profile hydration");

        let item = ctrl
            .current_state()
            .saved
            .profiles
            .into_iter()
            .find(|p| p.profile.name == "FailingNet")
            .ok_or("Expected FailingNet saved profile")?;

        let dialog = WifiNetworkDialog::build_saved_profile_with_controller(&item, Arc::clone(&ctrl));
        assert!(
            pump_until(Duration::from_secs(3), || dialog.child().is_some()),
            "Timed out waiting for saved profile dialog child"
        );
        let dialog_root = dialog.child().ok_or("Saved profile dialog missing child")?;

        let mut buttons = Vec::<gtk4::Button>::new();
        collect_widgets_by_type(&dialog_root, &mut buttons);
        let forget_btn = buttons
            .into_iter()
            .find(|btn| button_has_text(btn, "Forget"))
            .ok_or("Expected Forget button in saved profile dialog")?;

        assert!(forget_btn.is_sensitive());
        forget_btn.emit_clicked();

        let mut saw_error = false;
        let recovered = pump_until(Duration::from_secs(3), || {
            while let Ok(notif) = notif_rx.try_recv() {
                if matches!(notif, UiNotification::Error(_)) {
                    saw_error = true;
                }
            }
            if !saw_error || !ctrl.current_state().saved.pending_uuids.is_empty() {
                return false;
            }
            let mut rows = Vec::<adw::ActionRow>::new();
            collect_widgets_by_type(&page.widget, &mut rows);
            rows.into_iter()
                .any(|r| r.title().as_str() == "FailingNet" && r.is_activatable() && r.is_sensitive())
        });
        assert!(recovered, "Expected delete failure error and recovered FailingNet row");
        Ok(())
    })
}

#[test]
fn test_saved_networks_autoconnect_switch_reverts_on_error() -> TestResult {
    run_on_gtk_thread(|| {
        let backend: Arc<dyn WifiBackend> = Arc::new(FailingSavedBackend);
        let service = Arc::new(WifiService::new(backend));
        let ctrl = NetworkController::new(NetworkServices::from_wifi_only(service));

        let hydrated = pump_until(Duration::from_secs(3), || {
            let state = ctrl.current_state();
            state.saved.is_loaded && state.saved.profiles.iter().any(|p| p.profile.name == "FailingNet")
        });
        assert!(hydrated, "Timed out waiting for FailingNet profile hydration");

        let item = ctrl
            .current_state()
            .saved
            .profiles
            .into_iter()
            .find(|p| p.profile.name == "FailingNet")
            .ok_or("Expected FailingNet saved profile")?;

        let dialog = WifiNetworkDialog::build_saved_profile_with_controller(&item, Arc::clone(&ctrl));
        assert!(
            pump_until(Duration::from_secs(3), || dialog.child().is_some()),
            "Timed out waiting for saved profile dialog child"
        );
        let dialog_root = dialog.child().ok_or("Saved profile dialog missing child")?;

        let mut ac_rows = Vec::<adw::ActionRow>::new();
        collect_widgets_by_type(&dialog_root, &mut ac_rows);
        let autoconnect_row = ac_rows
            .into_iter()
            .find(|r| r.title().as_str() == "Connect Automatically")
            .ok_or("Expected Connect Automatically row in saved profile dialog")?;

        let mut switches = Vec::<gtk4::Switch>::new();
        collect_widgets_by_type(autoconnect_row.upcast_ref(), &mut switches);
        let sw = switches
            .into_iter()
            .next()
            .ok_or("Expected autoconnect switch inside Connect Automatically row")?;

        assert!(!sw.is_active(), "Initial autoconnect must be false");
        sw.set_active(true);
        let reverted = pump_until(Duration::from_secs(3), || {
            ctrl.current_state().saved.pending_uuids.is_empty() && !sw.is_active()
        });

        assert!(
            reverted && !sw.is_active(),
            "Autoconnect switch must revert to false if backend update fails"
        );
        Ok(())
    })
}

#[test]
fn test_saved_profiles_unified_all_connection_kinds_and_sorting() -> TestResult {
    let mock = Arc::new(MockNetworkBackend::new());
    // Inject Bluetooth, Mobile, and Other profiles in addition to default Wi-Fi/Ethernet/VPN/WireGuard
    mock.set_extra_saved_profiles(vec![
        SavedProfile {
            uuid: "mock-uuid-bt-pan".to_string(),
            name: "Phone Tethering".to_string(),
            kind: SavedConnectionKind::Bluetooth {
                bt_type: "panu".to_string(),
            },
            interface_name: None,
            autoconnect: false,
            autoconnect_priority: 0,
            last_connected_unix: None,
            is_active: false,
            active_interface: None,
            ip4_address: None,
            ip6_address: None,
        },
        SavedProfile {
            uuid: "mock-uuid-gsm-lte".to_string(),
            name: "Mobile Broadband".to_string(),
            kind: SavedConnectionKind::Mobile {
                apn_or_number: Some("internet.example".to_string()),
            },
            interface_name: None,
            autoconnect: false,
            autoconnect_priority: 0,
            last_connected_unix: None,
            is_active: false,
            active_interface: None,
            ip4_address: None,
            ip6_address: None,
        },
        SavedProfile {
            uuid: "mock-uuid-other-bridge".to_string(),
            name: "Lab Bridge".to_string(),
            kind: SavedConnectionKind::Other {
                raw_type: "bridge".to_string(),
            },
            interface_name: Some("br0".to_string()),
            autoconnect: true,
            autoconnect_priority: 0,
            last_connected_unix: None,
            is_active: false,
            active_interface: None,
            ip4_address: None,
            ip6_address: None,
        },
    ]);

    let service: Arc<dyn WifiServiceInterface> = Arc::new(WifiService::new(mock));
    let all = service.get_saved_profiles()?;

    // Verify all distinct kinds appear with distinct labels and icons
    assert!(all
        .iter()
        .any(|p| matches!(p.profile.kind, SavedConnectionKind::Wifi { .. })
            && p.profile.kind.icon_name() == "network-wireless-symbolic"));
    assert!(all
        .iter()
        .any(|p| matches!(p.profile.kind, SavedConnectionKind::Ethernet { .. })
            && p.profile.kind.icon_name() == "network-wired-symbolic"));
    assert!(all
        .iter()
        .any(|p| matches!(p.profile.kind, SavedConnectionKind::Vpn { .. })
            && p.profile.kind.icon_name() == "network-vpn-symbolic"));
    assert!(all
        .iter()
        .any(|p| matches!(p.profile.kind, SavedConnectionKind::WireGuard { .. })
            && p.profile.kind.label() == "WireGuard"));
    assert!(all
        .iter()
        .any(|p| matches!(p.profile.kind, SavedConnectionKind::Bluetooth { .. })
            && p.profile.kind.icon_name() == "bluetooth-symbolic"));
    assert!(all
        .iter()
        .any(|p| matches!(p.profile.kind, SavedConnectionKind::Mobile { .. })
            && p.profile.kind.icon_name() == "network-cellular-symbolic"));
    assert!(all
        .iter()
        .any(|p| matches!(p.profile.kind, SavedConnectionKind::Other { .. })
            && p.profile.kind.icon_name() == "network-workgroup-symbolic"));

    // Active profiles must sort before inactive profiles
    let first_inactive_idx = all
        .iter()
        .position(|p| !p.profile.is_active)
        .ok_or("Expected inactive profiles")?;
    assert!(
        all[..first_inactive_idx].iter().all(|p| p.profile.is_active),
        "Active profiles must always sort ahead of inactive profiles"
    );
    Ok(())
}

#[test]
fn test_saved_profile_priority_validates_bounds_and_updates() -> TestResult {
    let mock = Arc::new(MockNetworkBackend::new());
    let service = WifiService::new(mock);

    // Out-of-range priority and bad UUID rejected cleanly at service layer
    assert!(service.update_saved_profile_priority("bad uuid!", 0).is_err());
    assert!(service
        .update_saved_profile_priority("mock-uuid-home-24g", -1000)
        .is_err());
    assert!(service
        .update_saved_profile_priority("mock-uuid-home-24g", 1000)
        .is_err());

    // Valid NM boundaries succeed and reflect in both unified and Wi-Fi listings
    service.update_saved_profile_priority("mock-uuid-home-24g", 250)?;
    let profiles = service.get_saved_profiles()?;
    let updated = profiles
        .iter()
        .find(|p| p.profile.uuid == "mock-uuid-home-24g")
        .ok_or("Missing Home-WiFi-2.4G")?;
    assert_eq!(updated.profile.autoconnect_priority, 250);

    service.update_saved_profile_priority("mock-uuid-home-24g", -999)?;
    let wifi_only = service.get_saved_wifi_networks()?;
    let wifi_updated = wifi_only
        .iter()
        .find(|w| w.profile.uuid == "mock-uuid-home-24g")
        .ok_or("Missing Wi-Fi item")?;
    assert_eq!(wifi_updated.profile.autoconnect_priority, -999);
    Ok(())
}

#[test]
fn test_saved_profile_connect_disconnect_and_ssot_cross_sync() -> TestResult {
    let mock = Arc::new(MockNetworkBackend::new());
    let wifi_service = WifiService::new(Arc::clone(&mock) as Arc<dyn WifiBackend>);
    let eth_service = EthernetService::new(Arc::clone(&mock) as Arc<dyn EthernetBackend>);
    let dns_service = DnsService::new(Arc::clone(&mock) as Arc<dyn DnsBackend>);

    // Disconnect active wired connection via Saved service -> Ethernet & DNS must reflect disconnect
    wifi_service.disconnect_saved_profile("mock-uuid-wired-1")?;
    let devs = eth_service.list_devices()?;
    let eth0 = devs.iter().find(|d| d.interface == "eth0").ok_or("Expected eth0")?;
    assert_eq!(eth0.state, EthernetDeviceState::Disconnected);
    assert!(eth0.active_connection_uuid.is_none());

    let dns = dns_service.get_overview(Some("mock-uuid-wired-1"))?;
    let wired_dns = dns.selected_profile.ok_or("Expected wired DNS profile")?;
    assert!(!wired_dns.is_active);

    // Reconnect wired connection via Saved service -> Ethernet & DNS reflect Connected
    wifi_service.connect_saved_profile("mock-uuid-wired-1")?;
    let devs = eth_service.list_devices()?;
    let eth0 = devs.iter().find(|d| d.interface == "eth0").ok_or("Expected eth0")?;
    assert_eq!(eth0.state, EthernetDeviceState::Connected);
    assert_eq!(eth0.active_connection_uuid.as_deref(), Some("mock-uuid-wired-1"));

    // Connect VPN profile via Saved service -> Saved & Active VPN DNS reflect active VPN
    wifi_service.connect_saved_profile("mock-uuid-vpn-work")?;
    let all = wifi_service.get_saved_profiles()?;
    let vpn = all
        .iter()
        .find(|p| p.profile.uuid == "mock-uuid-vpn-work")
        .ok_or("Expected mock VPN profile")?;
    assert!(vpn.profile.is_active);
    let dns_after_vpn = dns_service.get_overview(None)?;
    assert!(
        dns_after_vpn.active_vpn_dns.iter().any(|v| v.name == "Work VPN"),
        "Connecting VPN via Saved must surface in Active VPN DNS"
    );

    // Toggling autoconnect on wired profile syncs to EthernetDevice::saved_profiles
    wifi_service.update_saved_profile_autoconnect("mock-uuid-wired-1", false)?;
    let eth0 = eth_service
        .list_devices()?
        .into_iter()
        .find(|d| d.interface == "eth0")
        .ok_or("Expected eth0")?;
    assert!(!eth0.saved_profiles[0].autoconnect);
    Ok(())
}

#[test]
fn test_saved_profile_delete_clears_wifi_ethernet_and_dns_ssot() -> TestResult {
    let mock = Arc::new(MockNetworkBackend::new());
    let wifi_service = WifiService::new(Arc::clone(&mock) as Arc<dyn WifiBackend>);
    let eth_service = EthernetService::new(Arc::clone(&mock) as Arc<dyn EthernetBackend>);
    let dns_service = DnsService::new(Arc::clone(&mock) as Arc<dyn DnsBackend>);

    // Delete active Wi-Fi profile -> AP becomes unsaved & inactive, and vanishes from DNS profiles
    wifi_service.delete_saved_network("mock-uuid-example-5g")?;
    let aps = wifi_service.get_cached_access_points()?;
    let ap = aps
        .iter()
        .find(|a| a.ssid == "Example-WiFi-5G")
        .ok_or("AP should still be visible in scan")?;
    assert!(!ap.is_saved, "Deleting saved profile must mark AP unsaved");
    assert!(!ap.is_active, "Deleting active Wi-Fi profile must mark AP inactive");
    let dns = dns_service.get_overview(None)?;
    assert!(dns.profiles.iter().all(|p| p.uuid != "mock-uuid-example-5g"));

    // Delete active Ethernet profile -> eth0 disconnects & profile disappears from Ethernet + DNS
    wifi_service.delete_saved_network("mock-uuid-wired-1")?;
    let eth0 = eth_service
        .list_devices()?
        .into_iter()
        .find(|d| d.interface == "eth0")
        .ok_or("Expected eth0")?;
    assert_eq!(eth0.state, EthernetDeviceState::Disconnected);
    assert!(eth0.saved_profiles.is_empty());
    let dns = dns_service.get_overview(None)?;
    assert!(dns.profiles.iter().all(|p| p.uuid != "mock-uuid-wired-1"));

    Ok(())
}

#[test]
fn test_saved_profiles_filters_out_kernel_loopback() -> TestResult {
    assert!(!is_manageable_connection_type("loopback"));
    assert!(is_manageable_connection_type("802-11-wireless"));
    assert!(is_manageable_connection_type("802-3-ethernet"));

    let mock = Arc::new(MockNetworkBackend::new());
    mock.set_extra_saved_profiles(vec![SavedProfile {
        uuid: "mock-uuid-loopback-lo".to_string(),
        name: "lo".to_string(),
        kind: SavedConnectionKind::Other {
            raw_type: "loopback".to_string(),
        },
        interface_name: Some("lo".to_string()),
        autoconnect: true,
        autoconnect_priority: 0,
        last_connected_unix: None,
        is_active: true,
        active_interface: Some("lo".to_string()),
        ip4_address: Some("127.0.0.1/8".to_string()),
        ip6_address: Some("::1/128".to_string()),
    }]);

    let service = WifiService::new(mock);
    let profiles = service.get_saved_profiles()?;
    assert!(
        profiles.iter().all(|p| p.profile.name != "lo"),
        "Kernel loopback interface 'lo' must never appear in saved profiles"
    );
    Ok(())
}

#[test]
fn test_saved_networks_page_hides_ethernet_and_loopback_and_no_out_of_range_connect() -> TestResult {
    run_on_gtk_thread(|| {
        let mock = Arc::new(MockNetworkBackend::new());
        mock.set_extra_saved_profiles(vec![SavedProfile {
            uuid: "mock-uuid-loopback-lo".to_string(),
            name: "lo".to_string(),
            kind: SavedConnectionKind::Other {
                raw_type: "loopback".to_string(),
            },
            interface_name: Some("lo".to_string()),
            autoconnect: true,
            autoconnect_priority: 0,
            last_connected_unix: None,
            is_active: true,
            active_interface: Some("lo".to_string()),
            ip4_address: Some("127.0.0.1/8".to_string()),
            ip6_address: None,
        }]);

        let ctrl = NetworkController::new(NetworkServices::from_mock(&mock));
        let toast_overlay = libadwaita::ToastOverlay::new();
        let win_weak = glib::WeakRef::new();
        let wifi_page = WifiPage::with_controller(Arc::clone(&ctrl), toast_overlay, win_weak);
        let eth_page = EthernetPage::with_controller(Arc::clone(&ctrl));
        wait_for_pages_hydrated(&ctrl, &wifi_page, &eth_page);

        let wifi_texts = widget_label_texts(&wifi_page.widget);

        assert!(
            wifi_texts.iter().all(|t| t != "lo" && t != "loopback"),
            "Wi-Fi page must never show kernel loopback interface"
        );
        assert!(
            wifi_texts
                .iter()
                .all(|t| t != "Wired connection 1" && t != "Ethernet" && t != "Work VPN" && t != "Home WireGuard"),
            "Wi-Fi page must exclude Ethernet and VPN/WireGuard profiles"
        );
        assert!(wifi_texts.iter().any(|t| t.contains("Example-WiFi-5G")));
        assert!(wifi_texts.iter().any(|t| t.contains("Office-Corporate")));

        let mut wifi_groups = Vec::<adw::PreferencesGroup>::new();
        collect_widgets_by_type(&wifi_page.widget, &mut wifi_groups);
        let wifi_saved_group = wifi_groups
            .iter()
            .find(|g| g.title().as_str() == "Saved")
            .ok_or("Expected Saved section in Wi-Fi tab")?;

        let mut saved_rows = Vec::<adw::ActionRow>::new();
        collect_widgets_by_type(wifi_saved_group.upcast_ref(), &mut saved_rows);
        assert!(
            saved_rows
                .iter()
                .any(|r| r.title().as_str() == "Office-Corporate" && r.is_activatable()),
            "Out-of-range Wi-Fi profile must render as clickable ActionRow inside Saved section"
        );
        assert!(
            saved_rows
                .iter()
                .all(|r| r.title().as_str() != "Example-WiFi-5G" && r.title().as_str() != "Home-WiFi-2.4G"),
            "Wi-Fi Saved section must not duplicate active or nearby Wi-Fi networks"
        );

        let mut eth_groups = Vec::<adw::PreferencesGroup>::new();
        collect_widgets_by_type(&eth_page.widget, &mut eth_groups);
        assert!(
            eth_groups.iter().all(|g| g.title().as_str() != "Saved"),
            "Ethernet tab must not render a duplicate Saved section"
        );

        let mut eth_rows = Vec::<adw::ActionRow>::new();
        collect_widgets_by_type(&eth_page.widget, &mut eth_rows);
        assert!(
            eth_rows
                .iter()
                .any(|r| r.title().as_str() == "eth0" && r.is_activatable()),
            "Ethernet tab must render clickable interface rows"
        );

        let mut eth_btns = Vec::<gtk4::Button>::new();
        collect_widgets_by_type(&eth_page.widget, &mut eth_btns);
        assert!(
            eth_btns
                .iter()
                .all(|b| !button_has_text(b, "Connect") && !button_has_text(b, "Disconnect")),
            "Ethernet rows must match minimal ActionRow design without Connect/Disconnect pill clutter"
        );

        // Out-of-range Wi-Fi dialog must NOT offer a Connect button
        let office_item = ctrl
            .current_state()
            .saved
            .profiles
            .into_iter()
            .find(|p| p.profile.name == "Office-Corporate")
            .ok_or("Expected Office-Corporate saved profile")?;
        let office_dlg = WifiNetworkDialog::build_saved_profile_with_controller(&office_item, Arc::clone(&ctrl));
        assert!(
            pump_until(Duration::from_secs(3), || office_dlg.child().is_some()),
            "Timed out waiting for office saved profile dialog child"
        );
        let office_root = office_dlg.child().ok_or("Office dialog missing child")?;
        let mut office_btns = Vec::<gtk4::Button>::new();
        collect_widgets_by_type(&office_root, &mut office_btns);
        assert!(
            office_btns.iter().all(|b| !button_has_text(b, "Connect")),
            "Out-of-range Wi-Fi profile dialog must not show a Connect button"
        );
        assert!(
            office_btns.iter().any(|b| button_has_text(b, "Forget")),
            "Out-of-range Wi-Fi profile dialog must show a Forget button"
        );
        Ok(())
    })
}

struct DelayedMockBackend {
    inner: MockNetworkBackend,
    delay: Duration,
}

impl DelayedMockBackend {
    fn new(delay: Duration) -> Self {
        Self {
            inner: MockNetworkBackend::new(),
            delay,
        }
    }
}

impl WifiBackend for DelayedMockBackend {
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
    fn get_saved_profiles(&self) -> Result<Vec<SavedProfile>, BackendError> {
        std::thread::sleep(self.delay);
        self.inner.get_saved_profiles()
    }
    fn update_saved_profile_autoconnect(&self, uuid: &str, autoconnect: bool) -> Result<(), BackendError> {
        self.inner.update_saved_profile_autoconnect(uuid, autoconnect)
    }
    fn update_saved_profile_priority(&self, uuid: &str, priority: i32) -> Result<(), BackendError> {
        self.inner.update_saved_profile_priority(uuid, priority)
    }
    fn connect_saved_profile(&self, uuid: &str) -> Result<(), BackendError> {
        self.inner.connect_saved_profile(uuid)
    }
    fn disconnect_saved_profile(&self, uuid: &str) -> Result<(), BackendError> {
        self.inner.disconnect_saved_profile(uuid)
    }
}

impl EthernetBackend for DelayedMockBackend {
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

impl DnsBackend for DelayedMockBackend {
    fn get_dns_overview(&self, selected_uuid: Option<&str>) -> Result<DnsOverview, BackendError> {
        std::thread::sleep(self.delay);
        self.inner.get_dns_overview(selected_uuid)
    }
    fn update_profile_dns(&self, uuid: &str, update: &ProfileDnsUpdate) -> Result<(), BackendError> {
        self.inner.update_profile_dns(uuid, update)
    }
}

#[test]
fn test_run_on_gtk_thread_preserves_panic_message() -> TestResult {
    let result = run_on_gtk_thread(|| {
        assert_eq!(1, 2, "expected detailed gtk assertion context");
        Ok(())
    });
    match result {
        Ok(()) => Err("Expected run_on_gtk_thread to report panic".into()),
        Err(err) => {
            let msg = err.to_string();
            assert!(
                msg.contains("expected detailed gtk assertion context"),
                "Expected panic payload in error message, got: {msg}"
            );
            Ok(())
        }
    }
}

#[test]
fn test_saved_networks_pages_handle_delayed_initial_hydration() -> TestResult {
    run_on_gtk_thread(|| {
        let backend = Arc::new(DelayedMockBackend::new(Duration::from_millis(180)));
        let services = NetworkServices::new(
            Arc::new(WifiService::new(Arc::clone(&backend) as Arc<dyn WifiBackend>)),
            Arc::new(EthernetService::new(Arc::clone(&backend) as Arc<dyn EthernetBackend>)),
            Arc::new(DnsService::new(Arc::clone(&backend) as Arc<dyn DnsBackend>)),
        );
        let ctrl = NetworkController::new(services);
        let toast_overlay = libadwaita::ToastOverlay::new();
        let win_weak = glib::WeakRef::new();
        let wifi_page = WifiPage::with_controller(Arc::clone(&ctrl), toast_overlay, win_weak);
        let eth_page = EthernetPage::with_controller(Arc::clone(&ctrl));

        wait_for_pages_hydrated(&ctrl, &wifi_page, &eth_page);

        let wifi_texts = widget_label_texts(&wifi_page.widget);

        assert!(
            wifi_texts.iter().any(|t| t.contains("Example-WiFi-5G")),
            "Expected Example-WiFi-5G after hydration"
        );
        assert!(
            wifi_texts.iter().any(|t| t.contains("Office-Corporate")),
            "Expected Office-Corporate after hydration"
        );

        let mut eth_rows = Vec::<adw::ActionRow>::new();
        collect_widgets_by_type(&eth_page.widget, &mut eth_rows);
        assert!(
            eth_rows.iter().any(|r| r.title().as_str() == "eth0"),
            "Expected eth0 row after hydration"
        );
        Ok(())
    })
}
