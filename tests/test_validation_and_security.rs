#![forbid(unsafe_code)]

use netwerk::backend::sanitize_error_message;
use netwerk::service::validation::{
    parse_token_list, validate_autoconnect_priority, validate_dns_search_domains, validate_interface_name,
    validate_ipv4_dns_list, validate_ipv6_dns_list, validate_profile_dns_config, validate_ssid, validate_uuid,
};

#[test]
fn test_validate_ssid_edge_cases() {
    assert!(validate_ssid("Home-WiFi-5G").is_ok());
    assert!(validate_ssid("").is_err());
    assert!(validate_ssid(&"x".repeat(33)).is_err());
    assert!(validate_ssid("Bad\nSSID").is_err());
    assert!(validate_ssid("Bad\0SSID").is_err());
}

#[test]
fn test_validate_uuid_edge_cases() {
    assert!(validate_uuid("550e8400-e29b-41d4-a716-446655440000").is_ok());
    assert!(validate_uuid("mock-uuid-example-5g").is_ok());
    assert!(validate_uuid("").is_err());
    assert!(validate_uuid("   ").is_err());
    assert!(validate_uuid("bad uuid with space").is_err());
    assert!(validate_uuid("/org/freedesktop/NetworkManager/Settings/1").is_err());
    assert!(validate_uuid(&"a".repeat(129)).is_err());
}

#[test]
fn test_validate_interface_name_edge_cases() {
    assert!(validate_interface_name("eth0").is_ok());
    assert!(validate_interface_name("enp0s31f6").is_ok());
    assert!(validate_interface_name("br-lan.10").is_ok());
    assert!(validate_interface_name("").is_err());
    assert!(validate_interface_name("too_long_iface16").is_err());
    assert!(validate_interface_name("eth0/1").is_err());
    assert!(validate_interface_name("eth 0").is_err());
    assert!(validate_interface_name("eth0\n").is_err());
}

#[test]
fn test_validate_autoconnect_priority_bounds() {
    assert_eq!(validate_autoconnect_priority(-999), Ok(-999));
    assert_eq!(validate_autoconnect_priority(0), Ok(0));
    assert_eq!(validate_autoconnect_priority(999), Ok(999));
    assert!(validate_autoconnect_priority(-1000).is_err());
    assert!(validate_autoconnect_priority(1000).is_err());
}

#[test]
fn test_validate_ipv4_dns_list() {
    let valid = parse_token_list(" 1.1.1.1, 8.8.8.8 , 1.1.1.1 ");
    let parsed = validate_ipv4_dns_list(&valid);
    assert!(parsed.is_ok());
    assert_eq!(
        parsed.ok().map(|v| v.len()),
        Some(2),
        "Duplicates must be deduplicated in order"
    );

    assert!(validate_ipv4_dns_list(&["999.1.1.1".to_string()]).is_err());
    assert!(validate_ipv4_dns_list(&["0.0.0.0".to_string()]).is_err());
    assert!(validate_ipv4_dns_list(&["2001:4860:4860::8888".to_string()]).is_err());
    assert!(validate_ipv4_dns_list(&["1.1.1.1;id".to_string()]).is_err());
    let nine: Vec<String> = (1..=9).map(|i| format!("1.1.1.{i}")).collect();
    assert!(validate_ipv4_dns_list(&nine).is_err());
}

#[test]
fn test_validate_ipv6_dns_list() {
    let valid = parse_token_list("2606:4700:4700::1111\n2606:4700:4700::1001");
    let parsed = validate_ipv6_dns_list(&valid);
    assert!(parsed.is_ok());
    assert_eq!(parsed.ok().map(|v| v.len()), Some(2));

    assert!(validate_ipv6_dns_list(&["::".to_string()]).is_err());
    assert!(validate_ipv6_dns_list(&["1.1.1.1".to_string()]).is_err());
    assert!(validate_ipv6_dns_list(&["not-an-ipv6".to_string()]).is_err());
}

#[test]
fn test_validate_dns_search_domains() {
    let valid = validate_dns_search_domains(&[
        "corp.example".to_string(),
        "~routing.example".to_string(),
        "~.".to_string(),
        "corp.example".to_string(),
    ]);
    assert_eq!(
        valid,
        Ok(vec![
            "corp.example".to_string(),
            "~routing.example".to_string(),
            "~.".to_string(),
        ])
    );

    assert!(validate_dns_search_domains(&["-bad.example".to_string()]).is_err());
    assert!(validate_dns_search_domains(&["bad-.example".to_string()]).is_err());
    assert!(validate_dns_search_domains(&["bad..example".to_string()]).is_err());
    assert!(validate_dns_search_domains(&["has space".to_string()]).is_err());
    assert!(validate_dns_search_domains(&["ctl\x07.com".to_string()]).is_err());
}

#[test]
fn test_validate_profile_dns_config_prevents_dns_blackhole() {
    assert!(validate_profile_dns_config(&[], &[], &[], true).is_err());
    assert!(validate_profile_dns_config(&[], &[], &[], false).is_ok());
    assert!(validate_profile_dns_config(&["1.1.1.1".to_string()], &[], &[], true).is_ok());
}

#[test]
fn test_sanitize_error_message_redacts_dbus_paths_and_secrets() {
    let raw = "D-Bus activation failed on /org/freedesktop/NetworkManager/ActiveConnection/42 with psk=\"my-super-secret\" and password=hunter2";
    let sanitized = sanitize_error_message(raw);
    assert!(!sanitized.contains("/org/freedesktop/NetworkManager"));
    assert!(!sanitized.contains("my-super-secret"));
    assert!(!sanitized.contains("hunter2"));
    assert!(sanitized.contains("[internal path]") || sanitized.contains("[REDACTED]"));
}
