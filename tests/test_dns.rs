#![forbid(unsafe_code)]

use netwerk::backend::dns::{
    decode_profile_dns_from_raw, encode_profile_dns_overlay, ActiveVpnDnsInfo, DnsBackend, DnsOverTlsMode, DnsOverview,
    DnsPreset, MockDnsBackend, ProfileDnsConfig, ProfileDnsSummary, ProfileDnsUpdate,
};
use netwerk::backend::{BackendError, MockNetworkBackend};
use netwerk::service::{DnsService, DnsServiceError, DnsServiceInterface};
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use zvariant::{OwnedValue, Value};

type TestResult = Result<(), Box<dyn std::error::Error>>;

#[test]
fn test_dns_overview_honestly_reports_no_fake_system_dns() -> TestResult {
    let mock = Arc::new(MockNetworkBackend::new());
    let service: Arc<dyn DnsServiceInterface> = Arc::new(DnsService::new(mock));

    let overview = service.get_overview(None)?;
    assert!(
        !overview.system_dns_inspection_supported,
        "Must honestly report active system/DHCP DNS inspection is unsupported in nmrs 3.5.2"
    );
    assert!(overview.active_vpn_dns.is_empty());
    assert!(
        !overview.profiles.is_empty(),
        "Saved profiles should be selectable for per-profile DNS"
    );

    let selected = overview
        .selected_profile
        .as_ref()
        .ok_or("Default overview should select first saved profile if available")?;
    assert!(
        selected.ipv4_dns.is_empty(),
        "Profile DNS must NOT be pre-seeded with fake 1.1.1.1/8.8.8.8 defaults"
    );
    assert!(!selected.ignore_auto_dns);
    Ok(())
}

#[test]
fn test_dns_overview_surfaces_active_vpn_dns_servers() -> TestResult {
    let mock = Arc::new(MockNetworkBackend::new());
    mock.set_active_vpn_dns(vec![ActiveVpnDnsInfo {
        name: "Work VPN".to_string(),
        interface: Some("tun0".to_string()),
        dns_servers: vec!["10.8.0.1".to_string()],
    }]);
    let service = DnsService::new(mock);

    let overview = service.get_overview(None)?;
    assert_eq!(overview.active_vpn_dns.len(), 1);
    assert_eq!(overview.active_vpn_dns[0].name, "Work VPN");
    assert_eq!(overview.active_vpn_dns[0].dns_servers, vec!["10.8.0.1".to_string()]);
    Ok(())
}

#[test]
fn test_dns_zvariant_raw_roundtrip_endianness_and_ipv6_bytes() -> TestResult {
    let mut raw: HashMap<String, HashMap<String, OwnedValue>> = HashMap::new();
    let mut ipv4 = HashMap::new();
    ipv4.insert("method".to_string(), OwnedValue::from(zvariant::Str::from("auto")));
    // Simulate legacy non-empty dns-data that must be cleared when writing ipv4.dns
    let legacy_dns_data = OwnedValue::try_from(Value::from(vec!["9.9.9.9".to_string()]))?;
    ipv4.insert("dns-data".to_string(), legacy_dns_data);
    raw.insert("ipv4".to_string(), ipv4);

    let mut ipv6 = HashMap::new();
    ipv6.insert("method".to_string(), OwnedValue::from(zvariant::Str::from("auto")));
    raw.insert("ipv6".to_string(), ipv6);

    let update = ProfileDnsUpdate {
        // Use asymmetric IPv4 (192.0.2.53) to verify network/native byte order is not reversed!
        ipv4_dns: vec!["192.0.2.53".to_string(), "1.1.1.1".to_string()],
        ipv6_dns: vec!["2606:4700:4700::1111".to_string()],
        ignore_auto_dns: true,
        search_domains: vec!["corp.example".to_string(), "~.".to_string()],
        dns_over_tls: DnsOverTlsMode::Strict,
        apply_now: false,
    };

    let overlay = encode_profile_dns_overlay(&raw, &update)?;

    // Legacy dns-data must be cleared to empty Vec<String> so NetworkManager doesn't reject/override
    let overlaid_dns_data = overlay
        .get("ipv4")
        .and_then(|s| s.get("dns-data"))
        .ok_or("Expected empty dns-data cleanup when prior dns-data existed")?;
    let cleared = Vec::<String>::try_from(overlaid_dns_data.clone())?;
    assert!(cleared.is_empty());

    // Merge overlay onto raw settings just as nmrs update_saved_connection does
    for (section, entries) in overlay {
        let target = raw.entry(section).or_default();
        for (k, v) in entries {
            target.insert(k, v);
        }
    }

    let decoded = decode_profile_dns_from_raw("mock-uuid-example-5g", "Example-WiFi-5G", "802-11-wireless", true, &raw);
    assert_eq!(decoded.ipv4_dns, vec!["192.0.2.53", "1.1.1.1"]);
    assert_eq!(decoded.ipv6_dns, vec!["2606:4700:4700::1111"]);
    assert!(decoded.ignore_auto_dns);
    assert_eq!(decoded.search_domains, vec!["corp.example", "~."]);
    assert_eq!(decoded.dns_over_tls, DnsOverTlsMode::Strict);
    Ok(())
}

#[test]
fn test_dns_overlay_rejects_custom_dns_on_disabled_or_link_local_method() -> TestResult {
    let mut raw: HashMap<String, HashMap<String, OwnedValue>> = HashMap::new();
    let mut ipv4 = HashMap::new();
    ipv4.insert(
        "method".to_string(),
        OwnedValue::from(zvariant::Str::from("link-local")),
    );
    raw.insert("ipv4".to_string(), ipv4);

    let mut ipv6 = HashMap::new();
    ipv6.insert("method".to_string(), OwnedValue::from(zvariant::Str::from("disabled")));
    raw.insert("ipv6".to_string(), ipv6);

    let bad_v4 = ProfileDnsUpdate {
        ipv4_dns: vec!["1.1.1.1".to_string()],
        ipv6_dns: Vec::new(),
        ignore_auto_dns: false,
        search_domains: Vec::new(),
        dns_over_tls: DnsOverTlsMode::Default,
        apply_now: false,
    };
    assert!(encode_profile_dns_overlay(&raw, &bad_v4).is_err());

    let bad_v6 = ProfileDnsUpdate {
        ipv4_dns: Vec::new(),
        ipv6_dns: vec!["2606:4700:4700::1111".to_string()],
        ignore_auto_dns: false,
        search_domains: Vec::new(),
        dns_over_tls: DnsOverTlsMode::Default,
        apply_now: false,
    };
    assert!(encode_profile_dns_overlay(&raw, &bad_v6).is_err());
    Ok(())
}

#[test]
fn test_dns_service_validation_blocks_invalid_inputs_before_backend() {
    struct SpyDnsBackend {
        updated: AtomicBool,
    }
    impl DnsBackend for SpyDnsBackend {
        fn get_dns_overview(&self, _selected_uuid: Option<&str>) -> Result<DnsOverview, BackendError> {
            Ok(DnsOverview {
                system_dns_inspection_supported: false,
                active_vpn_dns: Vec::new(),
                profiles: vec![ProfileDnsSummary {
                    uuid: "mock-uuid-1".to_string(),
                    name: "TestNet".to_string(),
                    connection_type: "802-11-wireless".to_string(),
                    is_active: false,
                }],
                selected_profile: Some(ProfileDnsConfig::new_empty(
                    "mock-uuid-1",
                    "TestNet",
                    "802-11-wireless",
                    false,
                )),
            })
        }
        fn update_profile_dns(&self, _uuid: &str, _update: &ProfileDnsUpdate) -> Result<(), BackendError> {
            self.updated.store(true, Ordering::SeqCst);
            Ok(())
        }
    }

    let spy = Arc::new(SpyDnsBackend {
        updated: AtomicBool::new(false),
    });
    let service = DnsService::new(Arc::clone(&spy) as Arc<dyn DnsBackend>);

    // Invalid UUID
    assert!(matches!(
        service.get_overview(Some("bad/uuid")),
        Err(DnsServiceError::Validation(_))
    ));
    assert!(matches!(
        service.update_profile_dns("bad/uuid", ProfileDnsUpdate::default()),
        Err(DnsServiceError::Validation(_))
    ));

    // Invalid IPv4
    assert!(matches!(
        service.update_profile_dns(
            "mock-uuid-1",
            ProfileDnsUpdate {
                ipv4_dns: vec!["999.1.1.1".to_string()],
                ..Default::default()
            }
        ),
        Err(DnsServiceError::Validation(_))
    ));

    // Invalid IPv6
    assert!(matches!(
        service.update_profile_dns(
            "mock-uuid-1",
            ProfileDnsUpdate {
                ipv6_dns: vec!["not::an::ipv6::addr".to_string()],
                ..Default::default()
            }
        ),
        Err(DnsServiceError::Validation(_))
    ));

    // Invalid search domain
    assert!(matches!(
        service.update_profile_dns(
            "mock-uuid-1",
            ProfileDnsUpdate {
                search_domains: vec!["-bad.example".to_string()],
                ..Default::default()
            }
        ),
        Err(DnsServiceError::Validation(_))
    ));

    // Ignore automatic DNS with empty servers
    assert!(matches!(
        service.update_profile_dns(
            "mock-uuid-1",
            ProfileDnsUpdate {
                ignore_auto_dns: true,
                ..Default::default()
            }
        ),
        Err(DnsServiceError::Validation(_))
    ));

    assert!(
        !spy.updated.load(Ordering::SeqCst),
        "Invalid DNS inputs must be rejected at service boundary before calling backend"
    );
}

#[test]
fn test_dns_service_presets_and_error_rollback() -> TestResult {
    let mock = Arc::new(MockNetworkBackend::new());
    let service = DnsService::new(mock);

    let overview = service.get_overview(None)?;
    let uuid = overview
        .selected_profile
        .as_ref()
        .ok_or("Expected initial profile")?
        .uuid
        .clone();

    service.apply_preset(
        &uuid,
        DnsPreset::Cloudflare,
        vec!["home.arpa".to_string()],
        DnsOverTlsMode::Opportunistic,
        false,
    )?;

    let updated = service.get_overview(Some(&uuid))?;
    let cfg = updated.selected_profile.ok_or("Missing updated profile")?;
    assert_eq!(cfg.ipv4_dns, vec!["1.1.1.1", "1.0.0.1"]);
    assert_eq!(cfg.ipv6_dns, vec!["2606:4700:4700::1111", "2606:4700:4700::1001"]);
    assert!(cfg.ignore_auto_dns);
    assert_eq!(cfg.search_domains, vec!["home.arpa"]);
    assert_eq!(cfg.dns_over_tls, DnsOverTlsMode::Opportunistic);
    assert!(DnsPreset::Cloudflare.matches_config(&cfg));

    // Revert to Automatic clears custom DNS and disables ignore_auto_dns
    service.apply_preset(&uuid, DnsPreset::Automatic, Vec::new(), DnsOverTlsMode::Default, true)?;
    let auto_cfg = service
        .get_overview(Some(&uuid))?
        .selected_profile
        .ok_or("Missing auto profile")?;
    assert!(auto_cfg.ipv4_dns.is_empty());
    assert!(auto_cfg.ipv6_dns.is_empty());
    assert!(!auto_cfg.ignore_auto_dns);
    assert!(DnsPreset::Automatic.matches_config(&auto_cfg));

    // Standalone MockDnsBackend error rollback test
    let mock_dns = Arc::new(MockDnsBackend::new());
    mock_dns.set_fail_updates(true);
    let fail_service = DnsService::new(Arc::clone(&mock_dns) as Arc<dyn DnsBackend>);
    let err = fail_service.apply_preset(
        "mock-uuid-default",
        DnsPreset::Quad9,
        Vec::new(),
        DnsOverTlsMode::Strict,
        false,
    );
    assert!(err.is_err());
    let preserved = fail_service
        .get_overview(Some("mock-uuid-default"))?
        .selected_profile
        .ok_or("Expected preserved profile")?;
    assert!(
        preserved.ipv4_dns.is_empty(),
        "Failed update must not mutate prior state"
    );
    Ok(())
}
