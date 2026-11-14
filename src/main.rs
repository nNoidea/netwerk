#![forbid(unsafe_code)]
#![cfg_attr(
    test,
    allow(
        clippy::unwrap_used,
        clippy::expect_used,
        clippy::panic,
        clippy::let_underscore_must_use
    )
)]

use gtk4::prelude::*;
use libadwaita as adw;
use netwerk::backend::NmrsClient;
use netwerk::service::{NetworkServices, WifiAccessPoint, WifiService, DEFAULT_WIFI_SCAN_TIMEOUT};
use netwerk::ui::NetwerkWindow;
use std::time::Duration;

fn init_network_services() -> NetworkServices {
    match NmrsClient::new() {
        Ok(client) => {
            println!("Connected to NetworkManager via nmrs backend.");
            NetworkServices::from_nmrs_client(&client)
        }
        Err(e) => {
            println!("Could not connect to NetworkManager via nmrs ({e}). Initializing in mock mode.");
            NetworkServices::mock()
        }
    }
}

fn handle_cli_command(cmd: &str, service: &WifiService) {
    match cmd {
        "on" => {
            print!("Enabling Wi-Fi and waiting for confirmation... ");
            match service.set_wifi_enabled_and_wait(true, Duration::from_secs(4)) {
                Ok(()) => println!("OK (Wi-Fi enabled)."),
                Err(e) => eprintln!("Failed: {}", e),
            }
        }
        "off" => {
            print!("Disabling Wi-Fi and waiting for confirmation... ");
            match service.set_wifi_enabled_and_wait(false, Duration::from_secs(4)) {
                Ok(()) => println!("OK (Wi-Fi disabled)."),
                Err(e) => eprintln!("Failed: {}", e),
            }
        }
        "status" => {
            let wifi = service.is_wifi_enabled();
            let hw = service.is_wifi_hardware_enabled();
            println!("--- Wi-Fi Status ---");
            println!("Software Wi-Fi Enabled: {:?}", wifi);
            println!("Hardware Wi-Fi Enabled: {:?}", hw);
        }
        "scan" => {
            println!("Triggering Wi-Fi scan and waiting for hardware sweep...");
            match service.scan_and_get_access_points(DEFAULT_WIFI_SCAN_TIMEOUT) {
                Ok(aps) => {
                    println!("Scan completed successfully (found {} access points).", aps.len());
                    if !aps.is_empty() {
                        print_ap_table(&aps);
                    }
                }
                Err(e) => eprintln!("Scan request failed: {}", e),
            }
        }
        "list" => {
            println!("Fetching cached Wi-Fi access points...");
            match service.get_cached_access_points() {
                Ok(aps) => {
                    if aps.is_empty() {
                        println!("No Wi-Fi access points cached.");
                    } else {
                        print_ap_table(&aps);
                    }
                }
                Err(e) => eprintln!("Failed to retrieve access points: {}", e),
            }
        }
        "disconnect" => {
            println!("Disconnecting active Wi-Fi connection...");
            match service.disconnect_and_wait() {
                Ok(()) => println!("Wi-Fi disconnected successfully."),
                Err(e) => eprintln!("Failed to disconnect: {}", e),
            }
        }
        _ => {}
    }
}

fn main() -> gtk4::glib::ExitCode {
    let args: Vec<String> = std::env::args().collect();

    if args.len() > 1 {
        let handled = match args[1].as_str() {
            "on" | "off" | "status" | "scan" | "list" | "disconnect" => {
                let services = init_network_services();
                handle_cli_command(args[1].as_str(), &services.wifi);
                true
            }
            "--help" | "-h" => {
                println!("Usage: netwerk [on | off | status | scan | list | disconnect]");
                true
            }
            _ => false,
        };
        if handled {
            return gtk4::glib::ExitCode::SUCCESS;
        }
    }

    // Launch Libadwaita GUI
    gtk4::glib::set_prgname(Some(netwerk::APP_ID));
    let app = adw::Application::builder().application_id(netwerk::APP_ID).build();

    app.connect_startup(|_| {
        gtk4::Window::set_default_icon_name(netwerk::APP_ID);
    });

    NetwerkWindow::connect_single_window_activate(&app, init_network_services);

    app.run()
}

fn print_ap_table(aps: &[WifiAccessPoint]) {
    println!(
        "{:<3} {:<24} {:<18} {:<8} {:<8} {:<10} {:<12}",
        "ACT", "SSID", "BSSID", "SIGNAL", "CHAN", "BAND", "SECURITY"
    );
    println!("{}", "-".repeat(85));
    for ap in aps {
        let act = if ap.is_active { "*" } else { " " };
        println!(
            "{:<3} {:<24} {:<18} {:>3}%    {:<8} {:<10} {:<12}",
            act,
            ap.ssid,
            ap.bssid,
            ap.strength,
            ap.channel,
            ap.band.to_string(),
            ap.security.to_string()
        );
    }
}
