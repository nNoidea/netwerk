#![forbid(unsafe_code)]

use crate::backend::dns::DnsBackend;
use crate::service::validation::{validate_profile_dns_config, validate_uuid};
use std::sync::Arc;
use thiserror::Error;

// ─────────────────────────────────────────────────────────────────────────────
// 1. Interface / Trait Contract
// ─────────────────────────────────────────────────────────────────────────────

/// High-level interface for per-connection DNS management and active VPN DNS display.
pub trait DnsServiceInterface: Send + Sync {
    /// Retrieve DNS overview (active VPN DNS servers + saved profile DNS configuration).
    fn get_overview(&self, selected_uuid: Option<&str>) -> Result<DnsOverview, DnsServiceError>;

    /// Validate and update DNS settings for a saved connection profile.
    fn update_profile_dns(&self, uuid: &str, update: ProfileDnsUpdate) -> Result<(), DnsServiceError>;

    /// Apply a built-in DNS preset cleanly to a saved connection profile.
    fn apply_preset(
        &self,
        uuid: &str,
        preset: DnsPreset,
        search_domains: Vec<String>,
        dns_over_tls: DnsOverTlsMode,
        apply_now: bool,
    ) -> Result<(), DnsServiceError>;
}

// ─────────────────────────────────────────────────────────────────────────────
// 2. Types & Domain Models
// ─────────────────────────────────────────────────────────────────────────────

pub use crate::backend::dns::{
    ActiveVpnDnsInfo, DnsOverTlsMode, DnsOverTlsMode as OverTlsMode, DnsOverview, DnsOverview as Overview, DnsPreset,
    DnsPreset as Preset, ProfileDnsConfig, ProfileDnsSummary, ProfileDnsUpdate, ProfileDnsUpdate as DnsUpdate,
};

#[derive(Error, Debug, Clone, PartialEq, Eq)]
pub enum DnsServiceError {
    #[error("Invalid input: {0}")]
    Validation(String),
    #[error("Failed to query DNS settings: {0}")]
    QueryFailed(String),
    #[error("Failed to update DNS settings: {0}")]
    UpdateFailed(String),
}

// ─────────────────────────────────────────────────────────────────────────────
// 3. Concrete Implementation
// ─────────────────────────────────────────────────────────────────────────────

#[derive(Clone)]
pub struct DnsService {
    backend: Arc<dyn DnsBackend>,
}

impl DnsService {
    pub fn new(backend: Arc<dyn DnsBackend>) -> Self {
        Self { backend }
    }

    pub fn get_overview(&self, selected_uuid: Option<&str>) -> Result<DnsOverview, DnsServiceError> {
        if let Some(uuid) = selected_uuid {
            validate_uuid(uuid).map_err(DnsServiceError::Validation)?;
        }
        self.backend
            .get_dns_overview(selected_uuid)
            .map_err(|e| DnsServiceError::QueryFailed(e.to_string()))
    }

    pub fn update_profile_dns(&self, uuid: &str, update: ProfileDnsUpdate) -> Result<(), DnsServiceError> {
        validate_uuid(uuid).map_err(DnsServiceError::Validation)?;
        let validated = validate_profile_dns_config(
            &update.ipv4_dns,
            &update.ipv6_dns,
            &update.search_domains,
            update.ignore_auto_dns,
        )
        .map_err(DnsServiceError::Validation)?;

        let normalized_update = ProfileDnsUpdate {
            ipv4_dns: validated.ipv4_dns.into_iter().map(|ip| ip.to_string()).collect(),
            ipv6_dns: validated.ipv6_dns.into_iter().map(|ip| ip.to_string()).collect(),
            ignore_auto_dns: update.ignore_auto_dns,
            search_domains: validated.search_domains,
            dns_over_tls: update.dns_over_tls,
            apply_now: update.apply_now,
        };

        self.backend
            .update_profile_dns(uuid, &normalized_update)
            .map_err(|e| DnsServiceError::UpdateFailed(e.to_string()))
    }

    pub fn apply_preset(
        &self,
        uuid: &str,
        preset: DnsPreset,
        search_domains: Vec<String>,
        dns_over_tls: DnsOverTlsMode,
        apply_now: bool,
    ) -> Result<(), DnsServiceError> {
        let update = ProfileDnsUpdate {
            ipv4_dns: preset.ipv4_servers().iter().map(|s| (*s).to_string()).collect(),
            ipv6_dns: preset.ipv6_servers().iter().map(|s| (*s).to_string()).collect(),
            ignore_auto_dns: preset != DnsPreset::Automatic,
            search_domains,
            dns_over_tls,
            apply_now,
        };
        self.update_profile_dns(uuid, update)
    }
}

impl DnsServiceInterface for DnsService {
    fn get_overview(&self, selected_uuid: Option<&str>) -> Result<DnsOverview, DnsServiceError> {
        self.get_overview(selected_uuid)
    }

    fn update_profile_dns(&self, uuid: &str, update: ProfileDnsUpdate) -> Result<(), DnsServiceError> {
        self.update_profile_dns(uuid, update)
    }

    fn apply_preset(
        &self,
        uuid: &str,
        preset: DnsPreset,
        search_domains: Vec<String>,
        dns_over_tls: DnsOverTlsMode,
        apply_now: bool,
    ) -> Result<(), DnsServiceError> {
        self.apply_preset(uuid, preset, search_domains, dns_over_tls, apply_now)
    }
}
