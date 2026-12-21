use url::Url;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ListenTogetherState {
    Idle,
    Hosting { session_code: String },
    Joined { session_code: String },
    BackendNotConfigured(String),
}

#[derive(Debug, Clone, PartialEq)]
pub struct ListenTogetherSession {
    pub state: ListenTogetherState,
    pub server_url: Option<String>,
    pub current_track_key: Option<String>,
    pub position_secs: f64,
    pub is_playing: bool,
}

impl Default for ListenTogetherSession {
    fn default() -> Self {
        Self {
            state: ListenTogetherState::Idle,
            server_url: None,
            current_track_key: None,
            position_secs: 0.0,
            is_playing: false,
        }
    }
}

/// Validates a custom Listen Together server URL per `upstream/BitChord/.../ListenTogether.kt`.
pub fn validate_listen_together_url(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.chars().any(char::is_whitespace) {
        return Err("URL must not be empty or contain whitespace".to_string());
    }
    let parsed = Url::parse(trimmed).map_err(|e| format!("malformed URL: {e}"))?;
    if !matches!(parsed.scheme(), "https" | "http" | "wss" | "ws") {
        return Err("invalid scheme (expected https/http/wss/ws)".to_string());
    }
    if parsed.host_str().is_none() {
        return Err("missing host".to_string());
    }
    if !parsed.path().is_empty() && parsed.path() != "/" {
        return Err("server root URL must not include a path".to_string());
    }
    if parsed.query().is_some() || parsed.fragment().is_some() {
        return Err("server root URL must not include query or fragment".to_string());
    }
    Ok(trimmed.trim_end_matches('/').to_string())
}
