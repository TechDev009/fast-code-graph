//! The pool of running servers: reuse, eviction and the crash circuit breaker.

use super::LspBroker;
use super::LspBrokerConfig;
use crate::client::LspClient;
use crate::error::LspError;
use crate::registry::builtin_spec;
use crate::registry::detect_project_root;
use crate::registry::resolve_server_binary;
use crate::registry::LspLanguage;
use crate::registry::ServerSpec;
use serde_json::Value;
use std::collections::HashMap;
use std::path::Path;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;
use std::time::Instant;

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(super) struct PoolKey {
    pub(super) project_root: PathBuf,
    pub(super) group: LspLanguage,
}

#[derive(Default)]
pub(super) struct CrashTracker {
    pub(super) timestamps: Vec<Instant>,
}

impl CrashTracker {
    pub(super) fn record_failure(&mut self, window: Duration) {
        let now = Instant::now();
        self.timestamps
            .retain(|ts| now.duration_since(*ts) < window);
        self.timestamps.push(now);
    }

    pub(super) fn is_open(&mut self, threshold: usize, window: Duration) -> bool {
        let now = Instant::now();
        self.timestamps
            .retain(|ts| now.duration_since(*ts) < window);
        self.timestamps.len() >= threshold
    }
}

pub(super) struct BrokerInner {
    pub(super) servers: HashMap<PoolKey, Arc<LspClient>>,
    pub(super) crashes: HashMap<PoolKey, CrashTracker>,
    pub(super) overrides: HashMap<LspLanguage, ServerSpec>,
    pub(super) config: LspBrokerConfig,
}

impl BrokerInner {
    pub(super) fn spec_for(&self, lang: LspLanguage) -> ServerSpec {
        let group = lang.server_group();
        self.overrides
            .get(&group)
            .cloned()
            .unwrap_or_else(|| builtin_spec(group))
    }

    pub(super) fn reap_idle(&mut self) {
        let now = Instant::now();
        let ttl = self.config.idle_ttl;
        self.servers.retain(|_, client| {
            if Arc::strong_count(client) > 1 {
                return true;
            }
            client.is_alive() && now.duration_since(client.last_used()) < ttl
        });
    }

    pub(super) fn evict_lru_if_full(&mut self) {
        while self.servers.len() >= self.config.max_servers {
            let oldest = self
                .servers
                .iter()
                .filter(|(_, c)| Arc::strong_count(c) == 1)
                .min_by_key(|(_, c)| c.last_used())
                .map(|(k, _)| k.clone());
            let Some(key) = oldest else {
                break;
            };
            self.servers.remove(&key);
        }
    }
}

impl LspBroker {
    /// Cleanly shuts down all running language servers managed by this broker.
    pub fn shutdown_all(&self) {
        if let Ok(mut inner) = self.inner.lock() {
            for (_, client) in inner.servers.drain() {
                client.shutdown();
            }
        }
    }

    pub(super) fn acquire_client(
        &self,
        canonical_root: &Path,
        canonical_file: &Path,
        lang: LspLanguage,
    ) -> Result<(Arc<LspClient>, PoolKey, Duration), LspError> {
        let group = lang.server_group();
        let (spec, init_timeout, req_timeout, key) = {
            let mut inner = self.inner.lock().map_err(|_| LspError::LockPoisoned)?;
            inner.reap_idle();

            let spec = inner.spec_for(group);
            let project_root =
                detect_project_root(canonical_root, canonical_file, &spec.root_markers);
            let key = PoolKey {
                project_root,
                group,
            };

            if let Some(existing) = inner.servers.get(&key) {
                if existing.is_alive() {
                    return Ok((Arc::clone(existing), key, inner.config.request_timeout));
                }
                inner.servers.remove(&key);
            }

            let threshold = inner.config.circuit_breaker_threshold;
            let window = inner.config.circuit_breaker_window;
            if let Some(tracker) = inner.crashes.get_mut(&key) {
                if tracker.is_open(threshold, window) {
                    return Err(LspError::ServerUnhealthy {
                        server: spec.server_name,
                    });
                }
            }

            (
                spec,
                inner.config.init_timeout,
                inner.config.request_timeout,
                key,
            )
        };

        // A background warmup and an interactive query may miss the same pool entry.
        let _start = self.starting.lock().map_err(|_| LspError::LockPoisoned)?;
        if let Some(existing) = self
            .inner
            .lock()
            .map_err(|_| LspError::LockPoisoned)?
            .servers
            .get(&key)
        {
            if existing.is_alive() {
                return Ok((Arc::clone(existing), key, req_timeout));
            }
        }
        let Some(bin) = resolve_server_binary(&spec) else {
            return Err(LspError::ServerNotFound {
                server: spec.server_name,
                hint: spec.install_hint,
            });
        };

        let started = match LspClient::start(&bin, &spec, &key.project_root, init_timeout) {
            Ok(c) => Arc::new(c),
            Err(err) => {
                // A trust refusal is not a crash, and must keep reporting its reason.
                if !matches!(err, LspError::InvalidInput(_)) {
                    self.record_crash(&key);
                }
                return Err(err);
            }
        };

        let mut inner = self.inner.lock().map_err(|_| LspError::LockPoisoned)?;
        inner.reap_idle();
        inner.evict_lru_if_full();
        inner.servers.insert(key.clone(), Arc::clone(&started));
        Ok((started, key, req_timeout))
    }

    pub(super) fn run_guarded<F>(&self, key: &PoolKey, op: F) -> Result<Value, LspError>
    where
        F: FnOnce() -> Result<Value, LspError>,
    {
        match op() {
            Ok(v) => Ok(v),
            Err(err) => {
                if matches!(err, LspError::ServerClosed | LspError::Io(_)) {
                    self.evict_and_record_crash(key);
                }
                Err(err)
            }
        }
    }

    pub(super) fn record_crash(&self, key: &PoolKey) {
        if let Ok(mut inner) = self.inner.lock() {
            let window = inner.config.circuit_breaker_window;
            inner
                .crashes
                .entry(key.clone())
                .or_default()
                .record_failure(window);
        }
    }

    pub(super) fn evict_and_record_crash(&self, key: &PoolKey) {
        if let Ok(mut inner) = self.inner.lock() {
            if let Some(client) = inner.servers.remove(key) {
                client.shutdown();
            }
            let window = inner.config.circuit_breaker_window;
            inner
                .crashes
                .entry(key.clone())
                .or_default()
                .record_failure(window);
        }
    }
}
