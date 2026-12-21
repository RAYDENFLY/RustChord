use std::collections::HashMap;
use std::sync::RwLock;
use std::time::Duration;

use bitchord_settings::{
    ProxyConfig, ProxyMode, ProxyProtocol, ProxySettings, SourceProxyOverride,
};
use url::Url;

use crate::source::SourceError;

const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
const POOL_IDLE_TIMEOUT: Duration = Duration::from_secs(30);

/// Cache key for reusable `reqwest::Client` instances.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum ClientKey {
    Direct,
    System,
    Proxy {
        protocol: ProxyProtocol,
        host: String,
        port: u16,
        username: String,
        password: String,
    },
}

/// Reusable, fail-closed HTTP/HTTPS/SOCKS5 proxy router supporting global defaults,
/// per-source overrides, and per-CDN host bindings.
pub struct ProxyRouter {
    global: RwLock<ProxyConfig>,
    by_source: RwLock<HashMap<String, SourceProxyOverride>>,
    by_host: RwLock<HashMap<String, SourceProxyOverride>>,
    clients: RwLock<HashMap<ClientKey, reqwest::Client>>,
}

impl Default for ProxyRouter {
    fn default() -> Self {
        Self::new(ProxySettings::default())
    }
}

impl ProxyRouter {
    pub fn new(settings: ProxySettings) -> Self {
        let mut by_source = HashMap::new();
        if settings.youtube_music.mode != ProxyMode::Inherit {
            by_source.insert("youtube-music".to_string(), settings.youtube_music.clone());
        }
        for (id, ov) in settings.addons {
            by_source.insert(id, ov);
        }

        Self {
            global: RwLock::new(settings.global),
            by_source: RwLock::new(by_source),
            by_host: RwLock::new(HashMap::new()),
            clients: RwLock::new(HashMap::new()),
        }
    }

    pub fn set_global(&self, config: ProxyConfig) {
        if let Ok(mut w) = self.global.write() {
            *w = config;
        }
    }

    pub fn set_source_override(&self, source_id: impl Into<String>, ov: SourceProxyOverride) {
        if let Ok(mut w) = self.by_source.write() {
            w.insert(source_id.into(), ov);
        }
    }

    pub fn remember_stream_host(&self, source_id: &str, stream_url: &str) {
        let Ok(parsed) = Url::parse(stream_url) else {
            return;
        };
        let Some(host) = parsed.host_str().map(|h| h.to_ascii_lowercase()) else {
            return;
        };
        let route = self
            .by_source
            .read()
            .ok()
            .and_then(|m| m.get(source_id).cloned());
        if let Some(ov) = route
            && let Ok(mut hosts) = self.by_host.write()
        {
            hosts.insert(host, ov);
        }
    }

    /// Evicts cached pooled clients (e.g. after proxy configuration changes).
    pub fn evict_clients(&self) {
        if let Ok(mut w) = self.clients.write() {
            w.clear();
        }
    }

    /// Returns a reusable `reqwest::Client` for a given `source_id` (and optional target URL host).
    /// Fails closed (`SourceError::ProxyFailure`) if an explicit proxy is misconfigured.
    pub fn client_for(
        &self,
        source_id: Option<&str>,
        target_url: Option<&str>,
    ) -> Result<reqwest::Client, SourceError> {
        let key = self.resolve_client_key(source_id, target_url)?;

        if let Ok(guard) = self.clients.read()
            && let Some(existing) = guard.get(&key)
        {
            return Ok(existing.clone());
        }

        let built = build_client(&key)?;
        if let Ok(mut guard) = self.clients.write() {
            guard.insert(key, built.clone());
        }
        Ok(built)
    }

    fn resolve_client_key(
        &self,
        source_id: Option<&str>,
        target_url: Option<&str>,
    ) -> Result<ClientKey, SourceError> {
        // 1. Per-host override
        if let Some(raw) = target_url
            && let Ok(url) = Url::parse(raw)
        {
            if !matches!(url.scheme(), "http" | "https") {
                return Ok(ClientKey::Direct);
            }
            if let Some(host) = url.host_str().map(|h| h.to_ascii_lowercase())
                && let Ok(hosts) = self.by_host.read()
                && let Some(ov) = hosts.get(&host)
            {
                return self.key_for_override(ov);
            }
        }

        // 2. Per-source override
        if let Some(sid) = source_id
            && let Ok(sources) = self.by_source.read()
            && let Some(ov) = sources.get(sid)
        {
            return self.key_for_override(ov);
        }

        // 3. Global proxy
        let global = self.global.read().map(|g| g.clone()).unwrap_or_default();
        key_for_global(&global)
    }

    fn key_for_override(&self, ov: &SourceProxyOverride) -> Result<ClientKey, SourceError> {
        match ov.mode {
            ProxyMode::Direct => Ok(ClientKey::Direct),
            ProxyMode::Inherit => {
                let global = self.global.read().map(|g| g.clone()).unwrap_or_default();
                key_for_global(&global)
            }
            ProxyMode::Custom => {
                if !ov.config.enabled {
                    return Err(SourceError::ProxyFailure(
                        "Custom source proxy is disabled".into(),
                    ));
                }
                validate_proxy_config(&ov.config)?;
                Ok(config_to_key(&ov.config))
            }
        }
    }
}

fn key_for_global(cfg: &ProxyConfig) -> Result<ClientKey, SourceError> {
    if !cfg.enabled {
        return Ok(ClientKey::System);
    }
    validate_proxy_config(cfg)?;
    Ok(config_to_key(cfg))
}

fn validate_proxy_config(cfg: &ProxyConfig) -> Result<(), SourceError> {
    let host = cfg.host.trim();
    if host.is_empty() {
        return Err(SourceError::ProxyFailure(
            "Proxy host cannot be empty".into(),
        ));
    }
    if cfg.port == 0 {
        return Err(SourceError::ProxyFailure(
            "Proxy port must be between 1 and 65535".into(),
        ));
    }
    Ok(())
}

fn config_to_key(cfg: &ProxyConfig) -> ClientKey {
    ClientKey::Proxy {
        protocol: cfg.protocol,
        host: cfg.host.trim().to_string(),
        port: cfg.port,
        username: cfg.username.clone(),
        password: cfg.password.clone(),
    }
}

fn build_client(key: &ClientKey) -> Result<reqwest::Client, SourceError> {
    let mut builder = reqwest::Client::builder()
        .connect_timeout(CONNECT_TIMEOUT)
        .pool_idle_timeout(POOL_IDLE_TIMEOUT);

    match key {
        ClientKey::Direct => {
            builder = builder.no_proxy();
        }
        ClientKey::System => {}
        ClientKey::Proxy {
            protocol,
            host,
            port,
            username,
            password,
        } => {
            let scheme = match protocol {
                ProxyProtocol::Http => "http",
                ProxyProtocol::Https => "https",
                ProxyProtocol::Socks5 => "socks5h",
            };
            let formatted_host = if host.contains(':') && !host.starts_with('[') {
                format!("[{host}]")
            } else {
                host.clone()
            };
            let proxy_url = format!("{scheme}://{formatted_host}:{port}");
            let mut proxy = reqwest::Proxy::all(&proxy_url)
                .map_err(|e| SourceError::ProxyFailure(format!("Invalid proxy URL: {e}")))?;
            if !username.is_empty() {
                proxy = proxy.basic_auth(username, password);
            }
            builder = builder.proxy(proxy);
        }
    }

    builder
        .build()
        .map_err(|e| SourceError::ProxyFailure(format!("Failed to build HTTP client: {e}")))
}
