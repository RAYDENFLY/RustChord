use std::collections::HashMap;
use std::time::Duration;

use tokio::sync::Mutex;
use tokio::time::Instant;

/// Enforces max ~2 requests/second (`>= 500ms` spacing) per remote host.
#[derive(Debug, Default)]
pub struct HostRateLimiter {
    last_request: Mutex<HashMap<String, Instant>>,
}

impl HostRateLimiter {
    pub fn new() -> Self {
        Self::default()
    }

    pub async fn wait_turn(&self, host: &str) {
        let min_gap = Duration::from_millis(500);
        let sleep_dur = {
            let mut map = self.last_request.lock().await;
            let now = Instant::now();
            if let Some(&prev) = map.get(host) {
                let elapsed = now.saturating_duration_since(prev);
                if elapsed < min_gap {
                    let wait = min_gap - elapsed;
                    map.insert(host.to_string(), now + wait);
                    Some(wait)
                } else {
                    map.insert(host.to_string(), now);
                    None
                }
            } else {
                map.insert(host.to_string(), now);
                None
            }
        };
        if let Some(d) = sleep_dur {
            tokio::time::sleep(d).await;
        }
    }
}
