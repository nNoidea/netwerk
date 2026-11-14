#![forbid(unsafe_code)]

use super::wifi::{to_backend_error, BackendError};
use futures_util::StreamExt;
use std::future::Future;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::mpsc::{unbounded_channel, UnboundedReceiver};

const NM_DBUS_PATH_PREFIX: &str = "/org/freedesktop/NetworkManager";
const SECRET_KEYS: [&str; 8] = [
    "psk=",
    "password=",
    "secret=",
    "private-key=",
    "private_key=",
    "wep-key0=",
    "wep-key=",
    "pin=",
];

/// Sanitizes backend/D-Bus error strings by redacting raw NetworkManager object paths
/// and any accidental inline credential assignments before surfacing messages upward.
pub fn sanitize_error_message(raw: &str) -> String {
    let mut result = redact_nm_paths(raw);
    for key in SECRET_KEYS {
        result = redact_secret_assignment(&result, key);
    }
    result
}

fn redact_nm_paths(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut rest = input;

    while let Some(idx) = rest.find(NM_DBUS_PATH_PREFIX) {
        out.push_str(&rest[..idx]);
        out.push_str("[internal path]");
        let after = &rest[idx + NM_DBUS_PATH_PREFIX.len()..];
        let path_len = after
            .find(|c: char| !c.is_ascii_alphanumeric() && !matches!(c, '/' | '_' | '-' | '.'))
            .unwrap_or(after.len());
        rest = &after[path_len..];
    }
    out.push_str(rest);
    out
}

fn redact_secret_assignment(input: &str, key_eq: &str) -> String {
    let lower = input.to_ascii_lowercase();
    let mut out = String::with_capacity(input.len());
    let mut cursor = 0;

    while let Some(rel_idx) = lower[cursor..].find(key_eq) {
        let start = cursor + rel_idx;
        let boundary_ok = start == 0
            || input[..start]
                .chars()
                .next_back()
                .is_some_and(|ch| !ch.is_ascii_alphanumeric() && ch != '_' && ch != '-');

        if !boundary_ok {
            let step = start + key_eq.len();
            out.push_str(&input[cursor..step]);
            cursor = step;
            continue;
        }

        let val_start = start + key_eq.len();
        out.push_str(&input[cursor..val_start]);
        out.push_str("[REDACTED]");

        let tail = &input[val_start..];
        let val_end_rel = if let Some(quote @ ('"' | '\'')) = tail.chars().next() {
            tail[1..].find(quote).map(|pos| pos + 2).unwrap_or(tail.len())
        } else {
            tail.find(|c: char| c.is_whitespace() || matches!(c, ',' | ';' | ')' | ']' | '}'))
                .unwrap_or(tail.len())
        };

        cursor = val_start + val_end_rel;
    }

    out.push_str(&input[cursor..]);
    out
}

/// Shared NetworkManager D-Bus session and Tokio runtime used across all backend modules (SSOT).
pub struct NmrsClient {
    nm: nmrs::NetworkManager,
    runtime: Arc<tokio::runtime::Runtime>,
}

impl NmrsClient {
    /// Connects once to NetworkManager via `nmrs` and builds a shared Tokio runtime.
    pub fn new() -> Result<Arc<Self>, BackendError> {
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .map_err(|e| BackendError::General(sanitize_error_message(&e.to_string())))?;

        let nm = rt.block_on(async {
            tokio::time::timeout(Duration::from_millis(3000), nmrs::NetworkManager::new())
                .await
                .map_err(|_| BackendError::Timeout)?
                .map_err(to_backend_error)
        })?;

        Ok(Arc::new(Self {
            nm,
            runtime: Arc::new(rt),
        }))
    }

    /// Wraps an existing `nmrs::NetworkManager` instance and Tokio runtime into a shared client.
    pub fn from_parts(nm: nmrs::NetworkManager, runtime: Arc<tokio::runtime::Runtime>) -> Arc<Self> {
        Arc::new(Self { nm, runtime })
    }

    /// Access the shared `nmrs::NetworkManager` handle.
    pub fn nm(&self) -> &nmrs::NetworkManager {
        &self.nm
    }

    /// Access the shared Tokio runtime.
    pub fn runtime(&self) -> &Arc<tokio::runtime::Runtime> {
        &self.runtime
    }

    /// Runs an async future on the shared backend runtime.
    pub fn block_on<F: Future>(&self, future: F) -> F::Output {
        self.runtime.block_on(future)
    }

    /// Subscribes to `nmrs`'s unified `network_events()` stream and coalesces rapid bursts
    /// into lightweight refresh signals until the returned receiver is dropped.
    pub fn subscribe_network_events(&self) -> UnboundedReceiver<()> {
        let (tx, rx) = unbounded_channel();
        let nm = self.nm.clone();

        self.runtime.spawn(async move {
            let Ok(mut events) = nm.network_events().await else {
                return;
            };

            let mut last_emit = Instant::now() - Duration::from_secs(1);
            while let Some(item) = events.next().await {
                if item.is_err() {
                    continue;
                }
                if last_emit.elapsed() >= Duration::from_millis(120) {
                    last_emit = Instant::now();
                    if tx.send(()).is_err() {
                        break;
                    }
                }
            }
        });

        rx
    }
}
