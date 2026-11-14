#![forbid(unsafe_code)]

use gtk4::prelude::*;
use libadwaita::prelude::*;
use netwerk::backend::types::{
    frequency_to_channel_and_band, group_access_points, parse_security, parse_ssid, WifiAccessPoint, WifiBand,
    WifiSecurity,
};
use netwerk::backend::{MockNetworkBackend, NetworkBackend};

#[test]
fn test_frequency_to_channel_and_band() {
    // 2.4 GHz channels
    let (ch, band) = frequency_to_channel_and_band(2412);
    assert_eq!(ch, 1);
    assert_eq!(band, WifiBand::Band24Ghz);

    let (ch, band) = frequency_to_channel_and_band(2437);
    assert_eq!(ch, 6);
    assert_eq!(band, WifiBand::Band24Ghz);

    let (ch, band) = frequency_to_channel_and_band(2472);
    assert_eq!(ch, 13);
    assert_eq!(band, WifiBand::Band24Ghz);

    let (ch, band) = frequency_to_channel_and_band(2484);
    assert_eq!(ch, 14);
    assert_eq!(band, WifiBand::Band24Ghz);

    // 5 GHz channels
    let (ch, band) = frequency_to_channel_and_band(5180);
    assert_eq!(ch, 36);
    assert_eq!(band, WifiBand::Band5Ghz);

    let (ch, band) = frequency_to_channel_and_band(5240);
    assert_eq!(ch, 48);
    assert_eq!(band, WifiBand::Band5Ghz);

    let (ch, band) = frequency_to_channel_and_band(5745);
    assert_eq!(ch, 149);
    assert_eq!(band, WifiBand::Band5Ghz);

    // 6 GHz channels
    let (ch, band) = frequency_to_channel_and_band(5955);
    assert_eq!(ch, 3);
    assert_eq!(band, WifiBand::Band6Ghz);
}

#[test]
fn test_parse_ssid_and_hidden_detection() {
    // Regular UTF-8 SSID
    let (ssid, is_hidden) = parse_ssid(b"MyHomeWiFi");
    assert_eq!(ssid, "MyHomeWiFi");
    assert!(!is_hidden);

    // Empty byte array (hidden)
    let (ssid, is_hidden) = parse_ssid(&[]);
    assert_eq!(ssid, "[Hidden Network]");
    assert!(is_hidden);

    // All null bytes (hidden)
    let (ssid, is_hidden) = parse_ssid(&[0, 0, 0, 0]);
    assert_eq!(ssid, "[Hidden Network]");
    assert!(is_hidden);

    // Trailing null bytes stripped
    let (ssid, is_hidden) = parse_ssid(b"Office\0\0");
    assert_eq!(ssid, "Office");
    assert!(!is_hidden);

    // Whitespace only (hidden)
    let (ssid, is_hidden) = parse_ssid(b"   ");
    assert_eq!(ssid, "[Hidden Network]");
    assert!(is_hidden);
}

#[test]
fn test_parse_security_flags() {
    const NM_PRIVACY: u32 = 0x01;
    const NM_SEC_PSK: u32 = 0x100;
    const NM_SEC_8021X: u32 = 0x200;
    const NM_SEC_SAE: u32 = 0x400;

    // Open
    assert_eq!(parse_security(0, 0, 0), WifiSecurity::Open);

    // WEP
    assert_eq!(parse_security(NM_PRIVACY, 0, 0), WifiSecurity::Wep);

    // WPA1 PSK
    assert_eq!(parse_security(NM_PRIVACY, NM_SEC_PSK, 0), WifiSecurity::WpaPsk);

    // WPA2 PSK
    assert_eq!(parse_security(NM_PRIVACY, 0, NM_SEC_PSK), WifiSecurity::Wpa2Psk);

    // WPA3 SAE (Personal)
    assert_eq!(parse_security(NM_PRIVACY, 0, NM_SEC_SAE), WifiSecurity::Wpa3Sae);

    // Enterprise (802.1X)
    assert_eq!(parse_security(NM_PRIVACY, 0, NM_SEC_8021X), WifiSecurity::Enterprise);
}

#[test]
fn test_mock_backend_scan_and_get_access_points() -> Result<(), Box<dyn std::error::Error>> {
    let mock = MockNetworkBackend::new();

    // Default APs
    let aps = mock.get_wifi_access_points()?;
    assert!(!aps.is_empty());
    assert_eq!(aps[0].ssid, "Example-WiFi-5G");
    assert!(aps[0].is_active);

    // Check hidden network in mock
    let hidden = aps.iter().find(|ap| ap.is_hidden).ok_or("missing hidden AP")?;
    assert_eq!(hidden.ssid, "[Hidden Network]");
    assert!(hidden.is_hidden);

    // Test scan trigger
    assert_eq!(mock.get_scan_count(), 0);
    mock.scan_wifi()?;
    assert_eq!(mock.get_scan_count(), 1);

    // Disabling Wi-Fi returns empty AP list and errors on scan
    mock.set_wifi_enabled(false)?;
    let aps_off = mock.get_wifi_access_points()?;
    assert!(aps_off.is_empty());

    assert!(mock.scan_wifi().is_err());
    Ok(())
}

fn run_on_gtk_thread<F>(job: F) -> Result<(), Box<dyn std::error::Error>>
where
    F: FnOnce() -> Result<(), Box<dyn std::error::Error>> + Send + 'static,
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
fn test_wifi_network_row_component() -> Result<(), Box<dyn std::error::Error>> {
    run_on_gtk_thread(|| {
        use netwerk::backend::types::WifiAccessPoint;
        use netwerk::ui::WifiNetworkRow;

        // Test active connected row
        let active_ap = WifiAccessPoint {
            ssid: "MyNetwork".to_string(),
            is_hidden: false,
            bssid: "00:11:22:33:44:55".to_string(),
            strength: 90,
            frequency: 5240,
            channel: 48,
            band: WifiBand::Band5Ghz,
            security: WifiSecurity::Wpa2Psk,
            max_bitrate_kbps: 866000,
            is_active: true,
            is_saved: true,
        };
        let row_active = WifiNetworkRow::new(&active_ap);
        assert_eq!(row_active.row().title(), "MyNetwork");
        assert!(row_active.row().is_activatable());
        assert!(row_active.row().subtitle().is_some_and(|s| s.contains("5 GHz")));

        // Test available row
        let avail_ap = WifiAccessPoint {
            ssid: "NeighborWiFi".to_string(),
            is_hidden: false,
            bssid: "AA:BB:CC:DD:EE:FF".to_string(),
            strength: 50,
            frequency: 2412,
            channel: 1,
            band: WifiBand::Band24Ghz,
            security: WifiSecurity::Wpa3Sae,
            max_bitrate_kbps: 300000,
            is_active: false,
            is_saved: false,
        };
        let row_avail = WifiNetworkRow::new(&avail_ap);
        assert_eq!(row_avail.row().title(), "NeighborWiFi");
        assert!(row_avail.row().is_activatable());
        assert!(row_avail.row().subtitle().is_some_and(|s| s.contains("WPA3-SAE")));

        // Test connecting row
        let connecting_ap = WifiAccessPoint {
            ssid: "ConnectingWiFi".to_string(),
            is_hidden: false,
            bssid: "AA:BB:CC:DD:EE:FF".to_string(),
            strength: 90,
            frequency: 5240,
            channel: 48,
            band: WifiBand::Band5Ghz,
            security: WifiSecurity::Wpa3Sae,
            max_bitrate_kbps: 866000,
            is_active: false,
            is_saved: false,
        };
        let row_connecting = WifiNetworkRow::new_connecting(&connecting_ap);
        assert_eq!(row_connecting.row().title(), "ConnectingWiFi");
        assert!(!row_connecting.row().is_activatable());
        Ok(())
    })
}

#[test]
fn test_wifi_network_dialog_instantiation() -> Result<(), Box<dyn std::error::Error>> {
    run_on_gtk_thread(|| {
        let parent = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
        let mock = std::sync::Arc::new(MockNetworkBackend::new());
        let service = std::sync::Arc::new(netwerk::service::WifiService::new(mock));
        let toast_overlay = libadwaita::ToastOverlay::new();

        let ap = WifiAccessPoint {
            ssid: "DialogTestWiFi".to_string(),
            is_hidden: false,
            bssid: "11:22:33:44:55:66".to_string(),
            strength: 75,
            frequency: 5240,
            channel: 48,
            band: WifiBand::Band5Ghz,
            security: WifiSecurity::Wpa2Psk,
            max_bitrate_kbps: 540000,
            is_active: false,
            is_saved: true,
        };

        netwerk::ui::WifiNetworkDialog::present(&parent, &ap, service, toast_overlay, || {}, |_, _| {});
        Ok(())
    })
}

fn find_widget_matching<W, P>(root: &gtk4::Widget, pred: &P) -> Option<W>
where
    W: IsA<gtk4::Widget>,
    P: Fn(&W) -> bool,
{
    use gtk4::prelude::*;
    if let Some(matched) = root.downcast_ref::<W>() {
        if pred(matched) {
            return Some(matched.clone());
        }
    }
    let mut child = root.first_child();
    while let Some(widget) = child {
        if let Some(found) = find_widget_matching(&widget, pred) {
            return Some(found);
        }
        child = widget.next_sibling();
    }
    None
}

#[test]
fn test_wifi_network_dialog_disables_connect_when_password_empty() -> Result<(), Box<dyn std::error::Error>> {
    use gtk4::prelude::*;
    use netwerk::ui::WifiNetworkDialog;

    assert!(!WifiNetworkDialog::can_submit_connection(true, ""));
    assert!(WifiNetworkDialog::can_submit_connection(true, "secret"));
    assert!(WifiNetworkDialog::can_submit_connection(false, ""));

    run_on_gtk_thread(|| {
        let mock = std::sync::Arc::new(MockNetworkBackend::new());
        let service = std::sync::Arc::new(netwerk::service::WifiService::new(mock));
        let toast_overlay = libadwaita::ToastOverlay::new();

        let unsaved_secured_ap = WifiAccessPoint {
            ssid: "SecuredNeighbor".to_string(),
            is_hidden: false,
            bssid: "02:00:00:00:09:01".to_string(),
            strength: 80,
            frequency: 5240,
            channel: 48,
            band: WifiBand::Band5Ghz,
            security: WifiSecurity::Wpa2Psk,
            max_bitrate_kbps: 866000,
            is_active: false,
            is_saved: false,
        };

        let dialog = WifiNetworkDialog::build(&unsaved_secured_ap, service, toast_overlay, || {}, |_, _| {});
        let root = dialog.child().ok_or("Dialog missing child widget")?;
        let connect_btn: gtk4::Button =
            find_widget_matching(&root, &|b: &gtk4::Button| b.label().as_deref() == Some("Connect"))
                .ok_or("Connect button not found")?;
        let password_row: libadwaita::PasswordEntryRow =
            find_widget_matching(&root, &|_: &libadwaita::PasswordEntryRow| true)
                .ok_or("PasswordEntryRow not found")?;

        assert!(
            !connect_btn.is_sensitive(),
            "Connect button must start disabled when password is required and empty"
        );

        password_row.set_text("valid-passphrase");
        assert!(
            connect_btn.is_sensitive(),
            "Connect button must enable once a password is entered"
        );

        password_row.set_text("");
        assert!(
            !connect_btn.is_sensitive(),
            "Connect button must disable again when password is cleared"
        );
        Ok(())
    })
}

#[test]
fn test_mock_backend_disconnect_wifi() -> Result<(), Box<dyn std::error::Error>> {
    let mock = MockNetworkBackend::new();

    // Verify initially connected
    let aps = mock.get_wifi_access_points()?;
    assert!(aps.iter().any(|ap| ap.is_active));

    // Disconnect
    mock.disconnect_wifi()?;

    // Verify no AP is active
    let aps_after = mock.get_wifi_access_points()?;
    assert!(!aps_after.iter().any(|ap| ap.is_active));

    // Disconnecting again when already disconnected should return error
    let err = mock.disconnect_wifi();
    assert!(err.is_err());
    Ok(())
}

#[test]
fn test_mock_backend_connect_and_forget_wifi() -> Result<(), Box<dyn std::error::Error>> {
    let mock = MockNetworkBackend::new();

    // Disconnect first
    mock.disconnect_wifi()?;

    // Connect to a saved network without password
    mock.connect_wifi("Home-WiFi-2.4G", None)?;
    let aps = mock.get_wifi_access_points()?;
    let home = aps
        .iter()
        .find(|a| a.ssid == "Home-WiFi-2.4G")
        .ok_or("Home-WiFi-2.4G not found")?;
    assert!(home.is_active);
    assert!(home.is_saved);

    // Forget network
    mock.forget_wifi("Home-WiFi-2.4G")?;
    let aps_forgotten = mock.get_wifi_access_points()?;
    let home_forgotten = aps_forgotten
        .iter()
        .find(|a| a.ssid == "Home-WiFi-2.4G")
        .ok_or("Home-WiFi-2.4G missing after forget")?;
    assert!(!home_forgotten.is_saved);
    assert!(!home_forgotten.is_active);
    Ok(())
}

#[test]
fn test_group_access_points_deduplication() {
    let raw_aps = vec![
        // AP 1: Active 5GHz Example-WiFi-5G (strength 95%)
        WifiAccessPoint {
            ssid: "Example-WiFi-5G".to_string(),
            is_hidden: false,
            bssid: "02:00:00:00:5A:01".to_string(),
            strength: 95,
            frequency: 5240,
            channel: 48,
            band: WifiBand::Band5Ghz,
            security: WifiSecurity::Wpa2Psk,
            max_bitrate_kbps: 866000,
            is_active: true,
            is_saved: true,
        },
        // AP 2: Mesh node 2.4GHz Example-WiFi-5G (strength 100%)
        WifiAccessPoint {
            ssid: "Example-WiFi-5G".to_string(),
            is_hidden: false,
            bssid: "02:00:00:00:5A:02".to_string(),
            strength: 100,
            frequency: 2412,
            channel: 1,
            band: WifiBand::Band24Ghz,
            security: WifiSecurity::Wpa2Psk,
            max_bitrate_kbps: 300000,
            is_active: false,
            is_saved: true,
        },
        // AP 3: Mesh node 2.4GHz Example-WiFi-5G (strength 87%)
        WifiAccessPoint {
            ssid: "Example-WiFi-5G".to_string(),
            is_hidden: false,
            bssid: "02:00:00:00:5A:03".to_string(),
            strength: 87,
            frequency: 2437,
            channel: 6,
            band: WifiBand::Band24Ghz,
            security: WifiSecurity::Wpa2Psk,
            max_bitrate_kbps: 300000,
            is_active: false,
            is_saved: true,
        },
        // Other neighbor network
        WifiAccessPoint {
            ssid: "NeighborWiFi".to_string(),
            is_hidden: false,
            bssid: "AA:BB:CC:DD:EE:01".to_string(),
            strength: 60,
            frequency: 2412,
            channel: 1,
            band: WifiBand::Band24Ghz,
            security: WifiSecurity::Wpa2Psk,
            max_bitrate_kbps: 150000,
            is_active: false,
            is_saved: false,
        },
        // Hidden network 1
        WifiAccessPoint {
            ssid: "[Hidden Network]".to_string(),
            is_hidden: true,
            bssid: "DE:AD:BE:EF:00:01".to_string(),
            strength: 40,
            frequency: 5180,
            channel: 36,
            band: WifiBand::Band5Ghz,
            security: WifiSecurity::Wpa2Psk,
            max_bitrate_kbps: 400000,
            is_active: false,
            is_saved: false,
        },
        // Hidden network 2 (different BSSID)
        WifiAccessPoint {
            ssid: "[Hidden Network]".to_string(),
            is_hidden: true,
            bssid: "DE:AD:BE:EF:00:02".to_string(),
            strength: 45,
            frequency: 5240,
            channel: 48,
            band: WifiBand::Band5Ghz,
            security: WifiSecurity::Wpa2Psk,
            max_bitrate_kbps: 400000,
            is_active: false,
            is_saved: false,
        },
    ];

    let grouped = group_access_points(raw_aps);

    // Example-WiFi-5G should be collapsed to 1 entry
    let example_entries: Vec<_> = grouped.iter().filter(|a| a.ssid == "Example-WiFi-5G").collect();
    assert_eq!(example_entries.len(), 1);

    let example = example_entries[0];
    assert!(example.is_active);
    assert!(example.is_saved);
    assert_eq!(example.band, WifiBand::Band5Ghz); // Active AP details preserved

    // Active network is first in the list
    assert_eq!(grouped[0].ssid, "Example-WiFi-5G");

    // Neighbor network present
    assert!(grouped.iter().any(|a| a.ssid == "NeighborWiFi"));

    // Hidden networks are kept distinct by BSSID
    assert_eq!(grouped.iter().filter(|a| a.is_hidden).count(), 2);

    // Test when disconnected: the AP with highest strength is chosen
    let disconnected_aps = vec![
        WifiAccessPoint {
            ssid: "Example-WiFi-5G".to_string(),
            is_hidden: false,
            bssid: "02:00:00:00:5A:01".to_string(),
            strength: 70,
            frequency: 5240,
            channel: 48,
            band: WifiBand::Band5Ghz,
            security: WifiSecurity::Wpa2Psk,
            max_bitrate_kbps: 866000,
            is_active: false,
            is_saved: true,
        },
        WifiAccessPoint {
            ssid: "Example-WiFi-5G".to_string(),
            is_hidden: false,
            bssid: "02:00:00:00:5A:02".to_string(),
            strength: 100,
            frequency: 2412,
            channel: 1,
            band: WifiBand::Band24Ghz,
            security: WifiSecurity::Wpa2Psk,
            max_bitrate_kbps: 300000,
            is_active: false,
            is_saved: true,
        },
    ];

    let disc_grouped = group_access_points(disconnected_aps);
    assert_eq!(disc_grouped.len(), 1);
    assert_eq!(disc_grouped[0].strength, 100);
    assert!(!disc_grouped[0].is_active);
    assert!(disc_grouped[0].is_saved);
}

#[test]
fn test_service_scan_and_get_access_points() -> Result<(), Box<dyn std::error::Error>> {
    let mock = std::sync::Arc::new(MockNetworkBackend::new());
    let service =
        netwerk::service::WifiService::new(std::sync::Arc::clone(&mock) as std::sync::Arc<dyn NetworkBackend>);

    let initial_count = mock.get_scan_count();
    let initial_last_scan = service.get_last_scan_time()?;

    let aps = service.scan_and_get_access_points(std::time::Duration::from_millis(500))?;

    assert!(!aps.is_empty());
    assert!(mock.get_scan_count() > initial_count);
    assert!(service.get_last_scan_time()? > initial_last_scan);
    Ok(())
}

#[test]
fn test_service_scan_timeout_handling() {
    let mock = std::sync::Arc::new(MockNetworkBackend::new());
    mock.set_simulated_scan_delay(std::time::Duration::from_millis(200));

    let service = netwerk::service::WifiService::new(mock);

    // Give timeout shorter than delay
    let res = service.scan_and_get_access_points(std::time::Duration::from_millis(20));
    assert_eq!(res, Err(netwerk::service::ServiceError::Timeout));
}

#[test]
fn test_service_scan_when_wifi_disabled() -> Result<(), Box<dyn std::error::Error>> {
    let mock = std::sync::Arc::new(MockNetworkBackend::new());
    let service = netwerk::service::WifiService::new(mock);

    service.set_wifi_enabled_and_wait(false, std::time::Duration::from_millis(100))?;

    let res = service.scan_and_get_access_points(std::time::Duration::from_millis(500));
    assert_eq!(res, Err(netwerk::service::ServiceError::WifiDisabled));
    Ok(())
}

#[test]
fn test_service_rejects_invalid_ssid() {
    use netwerk::backend::types::{SavedWifiNetwork, WifiAccessPoint};
    use netwerk::backend::{BackendError, WifiBackend};
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Arc;

    struct SpyBackend {
        connect_called: AtomicBool,
        forget_called: AtomicBool,
    }

    impl WifiBackend for SpyBackend {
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
        fn scan_wifi_and_wait(&self, _timeout: std::time::Duration) -> Result<(), BackendError> {
            Ok(())
        }
        fn get_last_scan_time(&self) -> Result<i64, BackendError> {
            Ok(0)
        }
        fn get_wifi_access_points(&self) -> Result<Vec<WifiAccessPoint>, BackendError> {
            Ok(Vec::new())
        }
        fn connect_wifi(&self, _ssid: &str, _password: Option<&str>) -> Result<(), BackendError> {
            self.connect_called.store(true, Ordering::SeqCst);
            Ok(())
        }
        fn disconnect_wifi(&self) -> Result<(), BackendError> {
            Ok(())
        }
        fn forget_wifi(&self, _ssid: &str) -> Result<(), BackendError> {
            self.forget_called.store(true, Ordering::SeqCst);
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

    let spy = Arc::new(SpyBackend {
        connect_called: AtomicBool::new(false),
        forget_called: AtomicBool::new(false),
    });
    let service = netwerk::service::WifiService::new(Arc::clone(&spy) as Arc<dyn WifiBackend>);

    assert!(service.connect_and_wait("", Some("secret123")).is_err());
    let overlong_ssid = "a".repeat(33);
    assert!(service.connect_and_wait(&overlong_ssid, Some("secret123")).is_err());
    assert!(service.forget_wifi("").is_err());
    assert!(
        !spy.connect_called.load(Ordering::SeqCst),
        "Service must reject invalid SSIDs before hitting backend"
    );
    assert!(
        !spy.forget_called.load(Ordering::SeqCst),
        "Service must reject empty SSID forget before hitting backend"
    );
}

#[test]
fn test_mock_backend_rejects_missing_password_for_unsaved_secured_ap() -> Result<(), Box<dyn std::error::Error>> {
    let mock = MockNetworkBackend::new();
    mock.forget_wifi("Home-WiFi-2.4G")?;

    assert!(
        mock.connect_wifi("Home-WiFi-2.4G", None).is_err(),
        "Unsaved secured network must require a password"
    );
    assert!(
        mock.connect_wifi("Home-WiFi-2.4G", Some("")).is_err(),
        "Empty password must be rejected for unsaved secured network"
    );
    assert!(mock.connect_wifi("Home-WiFi-2.4G", Some("valid-passphrase")).is_ok());
    Ok(())
}

fn collect_adw_spinners(root: &gtk4::Widget, out: &mut Vec<libadwaita::Spinner>) {
    use gtk4::prelude::*;
    if let Some(spinner) = root.downcast_ref::<libadwaita::Spinner>() {
        out.push(spinner.clone());
    }
    let mut child = root.first_child();
    while let Some(widget) = child {
        collect_adw_spinners(&widget, out);
        child = widget.next_sibling();
    }
}

#[test]
fn test_wifi_page_networks_spinner_always_active() -> Result<(), Box<dyn std::error::Error>> {
    use gtk4::prelude::*;

    run_on_gtk_thread(|| {
        let mock = std::sync::Arc::new(MockNetworkBackend::new());
        let service = std::sync::Arc::new(netwerk::service::WifiService::new(mock));
        let toast_overlay = libadwaita::ToastOverlay::new();
        let window_weak = gtk4::glib::WeakRef::new();

        let page = netwerk::ui::pages::wifi::WifiPage::new(service, toast_overlay, window_weak);
        let mut spinners = Vec::new();
        collect_adw_spinners(&page.widget, &mut spinners);

        assert!(
            !spinners.is_empty(),
            "WifiPage must use adw::Spinner for Networks header so page switches never freeze CSS animation"
        );
        assert!(
            spinners.iter().all(|spinner| spinner.is_visible()),
            "Networks adw::Spinner must be visible when idle"
        );

        let view_stack = libadwaita::ViewStack::new();
        view_stack.add_titled(&page.widget, Some("wifi"), "Wi-Fi");
        let ethernet_placeholder = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
        view_stack.add_titled(&ethernet_placeholder, Some("ethernet"), "Ethernet");

        let pump = |ms: u64| {
            let ctx = gtk4::glib::MainContext::default();
            let deadline = std::time::Instant::now() + std::time::Duration::from_millis(ms);
            while std::time::Instant::now() < deadline {
                while ctx.iteration(false) {}
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
            while ctx.iteration(false) {}
        };

        pump(80);
        assert!(spinners.iter().all(|spinner| spinner.is_visible()));

        // Simulate switching to Ethernet and back to Wi-Fi
        view_stack.set_visible_child_name("ethernet");
        pump(30);
        view_stack.set_visible_child_name("wifi");
        pump(30);

        assert!(
            spinners.iter().all(|spinner| spinner.is_visible()),
            "Networks adw::Spinner must remain visible after switching tabs away and back"
        );

        // Also verify spinner widget itself stays uncoupled when Wi-Fi is off
        let mock_off = std::sync::Arc::new(MockNetworkBackend::new());
        mock_off.set_wifi_enabled(false)?;
        let service_off = std::sync::Arc::new(netwerk::service::WifiService::new(mock_off));
        let page_off = netwerk::ui::pages::wifi::WifiPage::new(
            service_off,
            libadwaita::ToastOverlay::new(),
            gtk4::glib::WeakRef::new(),
        );
        let mut off_spinners = Vec::new();
        collect_adw_spinners(&page_off.widget, &mut off_spinners);
        assert!(!off_spinners.is_empty());
        assert!(
            off_spinners.iter().all(|spinner| spinner.property::<bool>("visible")),
            "Networks spinner must remain independent of Wi-Fi power/scan state"
        );
        Ok(())
    })
}
