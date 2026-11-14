#![forbid(unsafe_code)]

use netwerk::backend::{BackendError, MockNetworkBackend, NetworkBackend};
use std::sync::Arc;
use std::thread;

type TestResult = Result<(), Box<dyn std::error::Error>>;

#[test]
fn test_mock_wifi_default_state() -> TestResult {
    let backend = MockNetworkBackend::new();
    assert!(backend.is_wifi_enabled()?);
    assert!(backend.is_wifi_hardware_enabled()?);
    Ok(())
}

#[test]
fn test_mock_wifi_turn_off_and_on() -> TestResult {
    let backend = MockNetworkBackend::new();

    // Turn off
    backend.set_wifi_enabled(false)?;
    assert!(!backend.is_wifi_enabled()?);

    // Turn on
    backend.set_wifi_enabled(true)?;
    assert!(backend.is_wifi_enabled()?);
    Ok(())
}

#[test]
fn test_mock_wifi_hardware_switch_blocking() -> TestResult {
    let backend = MockNetworkBackend::new();

    // Disable hardware switch (e.g. rfkill)
    backend.set_hardware_switch(false);
    assert!(!backend.is_wifi_hardware_enabled()?);

    // Attempting to turn Wi-Fi on while hardware is disabled must return HardwareDisabled error
    let result = backend.set_wifi_enabled(true);
    assert_eq!(result, Err(BackendError::HardwareDisabled));

    // Re-enabling hardware switch allows turning on
    backend.set_hardware_switch(true);
    assert!(backend.is_wifi_hardware_enabled()?);
    assert!(backend.set_wifi_enabled(true).is_ok());
    Ok(())
}

#[test]
fn test_mock_wifi_thread_safety() -> TestResult {
    let backend = Arc::new(MockNetworkBackend::new());
    let mut handles = Vec::new();

    for i in 0..10 {
        let b = Arc::clone(&backend);
        handles.push(thread::spawn(move || {
            let state = i % 2 == 0;
            let _ = b.set_wifi_enabled(state);
            let _ = b.is_wifi_enabled();
        }));
    }

    for h in handles {
        h.join().map_err(|_| "worker thread panicked")?;
    }
    Ok(())
}

#[test]
fn test_gui_window_initialization() {
    use gtk4::prelude::*;
    if gtk4::init().is_err() {
        // Skip in headless environments without a display server
        return;
    }
    let app = libadwaita::Application::builder()
        .application_id("io.github.nnoidea.Netwerk.Test")
        .flags(gtk4::gio::ApplicationFlags::NON_UNIQUE)
        .build();
    let backend: Arc<dyn NetworkBackend> = Arc::new(MockNetworkBackend::new());
    let service = Arc::new(netwerk::service::WifiService::new(backend));
    app.connect_activate(move |app| {
        let _window = netwerk::ui::NetwerkWindow::new(app, Arc::clone(&service));
    });
}

#[test]
fn test_service_set_wifi_enabled_and_wait() -> TestResult {
    let mock = Arc::new(MockNetworkBackend::new());
    let service = netwerk::service::WifiService::new(mock);

    // Initially on
    assert!(service.is_wifi_enabled()?);

    // Disable and wait
    service.set_wifi_enabled_and_wait(false, std::time::Duration::from_millis(500))?;
    assert!(!service.is_wifi_enabled()?);

    // Enable and wait
    service.set_wifi_enabled_and_wait(true, std::time::Duration::from_millis(500))?;
    assert!(service.is_wifi_enabled()?);
    Ok(())
}

#[test]
fn test_service_hardware_disabled_rejection() {
    let mock = Arc::new(MockNetworkBackend::new());
    let service = netwerk::service::WifiService::new(Arc::clone(&mock) as Arc<dyn NetworkBackend>);

    // Disable hardware switch
    mock.set_hardware_switch(false);

    let err = service
        .set_wifi_enabled_and_wait(true, std::time::Duration::from_millis(500))
        .err();
    assert_eq!(err, Some(netwerk::service::ServiceError::HardwareDisabled));
}

#[test]
fn test_service_cancellation_token_toggle() {
    let mock = Arc::new(MockNetworkBackend::new());
    let service = netwerk::service::WifiService::new(mock);
    let token = netwerk::service::CancellationToken::new();

    // Cancel token before invocation
    token.cancel();

    let res = service.set_wifi_enabled_and_wait_with_cancel(false, std::time::Duration::from_millis(500), Some(token));
    assert_eq!(res, Err(netwerk::service::ServiceError::Cancelled));
}

#[test]
fn test_service_cancellation_token_scan() {
    let mock = Arc::new(MockNetworkBackend::new());
    let service = netwerk::service::WifiService::new(mock);
    let token = netwerk::service::CancellationToken::new();

    token.cancel();

    let res = service.scan_and_get_access_points_with_cancel(std::time::Duration::from_millis(500), Some(token));
    assert_eq!(res, Err(netwerk::service::ServiceError::Cancelled));
}

#[test]
fn test_ui_modules_strictly_forbid_backend_imports() -> TestResult {
    use std::fs;
    use std::path::Path;

    fn check_dir(dir: &Path) -> TestResult {
        for entry in fs::read_dir(dir)? {
            let entry = entry?;
            let path = entry.path();
            if path.is_dir() {
                check_dir(&path)?;
            } else if path.extension().and_then(|s| s.to_str()) == Some("rs") {
                let content = fs::read_to_string(&path)?;
                for (line_num, line) in content.lines().enumerate() {
                    assert!(
                        !line.contains("crate::backend") && !line.contains("netwerk::backend"),
                        "Forbidden backend import in {}:{}: {}",
                        path.display(),
                        line_num + 1,
                        line
                    );
                }
            }
        }
        Ok(())
    }

    check_dir(Path::new("src/ui"))
}
