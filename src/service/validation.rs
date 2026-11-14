#![forbid(unsafe_code)]

use std::collections::HashSet;
use std::net::{Ipv4Addr, Ipv6Addr};

/// Validated DNS profile inputs ready for backend serialization.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ValidatedProfileDnsInputs {
    pub ipv4_dns: Vec<Ipv4Addr>,
    pub ipv6_dns: Vec<Ipv6Addr>,
    pub search_domains: Vec<String>,
}

/// Splits user text on commas, semicolons, or whitespace, trimming and skipping empty tokens.
pub fn parse_token_list(raw: &str) -> Vec<String> {
    raw.split([',', ';', ' ', '\t', '\n', '\r'])
        .map(str::trim)
        .filter(|token| !token.is_empty())
        .map(ToOwned::to_owned)
        .collect()
}

/// Validates a Wi-Fi SSID (1 to 32 bytes/characters, no control chars).
pub fn validate_ssid(ssid: &str) -> Result<(), String> {
    if ssid.is_empty() || ssid.len() > 32 || ssid.chars().any(char::is_control) {
        return Err("Invalid SSID: must be 1 to 32 non-control characters".to_string());
    }
    Ok(())
}

/// Validates a NetworkManager connection UUID identifier.
pub fn validate_uuid(uuid: &str) -> Result<(), String> {
    if uuid.is_empty()
        || uuid.len() > 128
        || !uuid
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
    {
        return Err("Invalid connection UUID".to_string());
    }
    Ok(())
}

/// Validates a Linux network interface name (`IFNAMSIZ - 1` = max 15 safe chars).
pub fn validate_interface_name(interface: &str) -> Result<(), String> {
    if interface.is_empty()
        || interface.len() > 15
        || !interface
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b':'))
    {
        return Err("Invalid network interface name".to_string());
    }
    Ok(())
}

/// Validates NetworkManager's `connection.autoconnect-priority` documented range (`-999..=999`).
pub fn validate_autoconnect_priority(priority: i32) -> Result<i32, String> {
    if !(-999..=999).contains(&priority) {
        return Err("Autoconnect priority must be between -999 and 999".to_string());
    }
    Ok(priority)
}

/// Validates and deduplicates IPv4 DNS server addresses while preserving order.
pub fn validate_ipv4_dns_list(entries: &[String]) -> Result<Vec<Ipv4Addr>, String> {
    let mut parsed = Vec::new();
    let mut seen = HashSet::new();

    for raw in entries {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            continue;
        }
        let addr: Ipv4Addr = trimmed
            .parse()
            .map_err(|_| format!("Invalid IPv4 DNS address: '{trimmed}'"))?;
        if addr.is_unspecified() {
            return Err(format!("IPv4 DNS address cannot be unspecified: '{trimmed}'"));
        }
        if seen.insert(addr) {
            parsed.push(addr);
        }
    }

    if parsed.len() > 8 {
        return Err("At most 8 IPv4 DNS servers are allowed".to_string());
    }

    Ok(parsed)
}

/// Validates and deduplicates IPv6 DNS server addresses while preserving order.
pub fn validate_ipv6_dns_list(entries: &[String]) -> Result<Vec<Ipv6Addr>, String> {
    let mut parsed = Vec::new();
    let mut seen = HashSet::new();

    for raw in entries {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            continue;
        }
        let addr: Ipv6Addr = trimmed
            .parse()
            .map_err(|_| format!("Invalid IPv6 DNS address: '{trimmed}'"))?;
        if addr.is_unspecified() {
            return Err(format!("IPv6 DNS address cannot be unspecified: '{trimmed}'"));
        }
        if seen.insert(addr) {
            parsed.push(addr);
        }
    }

    if parsed.len() > 8 {
        return Err("At most 8 IPv6 DNS servers are allowed".to_string());
    }

    Ok(parsed)
}

fn is_valid_domain_label(label: &str) -> bool {
    !label.is_empty()
        && label.len() <= 63
        && !label.starts_with('-')
        && !label.ends_with('-')
        && label.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
}

/// Validates and deduplicates DNS search or `~` routing domains while preserving order.
pub fn validate_dns_search_domains(entries: &[String]) -> Result<Vec<String>, String> {
    let mut domains = Vec::new();
    let mut seen = HashSet::new();

    for raw in entries {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            continue;
        }
        if trimmed.chars().any(|c| c.is_whitespace() || c.is_control()) {
            return Err(format!("Invalid DNS search domain: '{trimmed}'"));
        }

        let normalized = trimmed.to_ascii_lowercase();
        if normalized == "~." {
            if seen.insert(normalized.clone()) {
                domains.push(normalized);
            }
            continue;
        }

        let domain_body = normalized.strip_prefix('~').unwrap_or(&normalized);
        let domain_trimmed = domain_body.strip_suffix('.').unwrap_or(domain_body);

        if domain_trimmed.is_empty()
            || domain_trimmed.len() > 253
            || !domain_trimmed.split('.').all(is_valid_domain_label)
        {
            return Err(format!("Invalid DNS search domain: '{trimmed}'"));
        }

        if seen.insert(normalized.clone()) {
            domains.push(normalized);
        }
    }

    if domains.len() > 16 {
        return Err("At most 16 DNS search domains are allowed".to_string());
    }

    Ok(domains)
}

/// Validates a complete profile DNS configuration, guarding against ignoring DHCP DNS with zero custom servers.
pub fn validate_profile_dns_config(
    ipv4_entries: &[String],
    ipv6_entries: &[String],
    search_entries: &[String],
    ignore_auto_dns: bool,
) -> Result<ValidatedProfileDnsInputs, String> {
    let ipv4_dns = validate_ipv4_dns_list(ipv4_entries)?;
    let ipv6_dns = validate_ipv6_dns_list(ipv6_entries)?;
    let search_domains = validate_dns_search_domains(search_entries)?;

    if ignore_auto_dns && ipv4_dns.is_empty() && ipv6_dns.is_empty() {
        return Err("Specify at least one IPv4 or IPv6 DNS server when ignoring automatic DNS".to_string());
    }

    Ok(ValidatedProfileDnsInputs {
        ipv4_dns,
        ipv6_dns,
        search_domains,
    })
}
