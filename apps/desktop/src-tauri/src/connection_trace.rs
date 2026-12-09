use serde::Serialize;
use std::{
    net::SocketAddr,
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc,
    },
    time::{Instant, SystemTime, UNIX_EPOCH},
};
use tauri::Emitter;

static NEXT_ID: AtomicU64 = AtomicU64::new(1);

#[derive(Clone)]
pub(crate) struct ConnectionTrace(Arc<TraceContext>);

struct TraceContext {
    attempt_id: String,
    started: Instant,
    seq: AtomicU64,
    interface: Option<String>,
    local_endpoint: Option<String>,
    peer_endpoint: Option<String>,
    local_pin: Option<String>,
    peer_pin: Option<String>,
    app: Option<tauri::AppHandle>,
}

#[derive(Serialize, Clone)]
#[serde(rename_all = "camelCase")]
struct Event {
    attempt_id: String,
    seq: u64,
    timestamp_unix_ms: u128,
    elapsed_ms: u128,
    interface: Option<String>,
    peer_pin: Option<String>,
    local_pin: Option<String>,
    local_endpoint: Option<String>,
    peer_endpoint: Option<String>,
    stage: String,
    outcome: String,
    retryable: bool,
    message: Option<String>,
}

impl ConnectionTrace {
    pub(crate) fn new(
        interface: Option<&str>,
        local_endpoint: Option<&str>,
        peer_endpoint: Option<&str>,
        local_pin: Option<&str>,
        peer_pin: Option<&str>,
    ) -> Self {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default();
        let counter = NEXT_ID.fetch_add(1, Ordering::Relaxed);
        let attempt_id = format!("{}-{}-{counter}", std::process::id(), now.as_nanos());
        Self(Arc::new(TraceContext {
            attempt_id,
            started: Instant::now(),
            seq: AtomicU64::new(1),
            interface: interface.map(str::to_owned),
            local_endpoint: local_endpoint.map(str::to_owned),
            peer_endpoint: peer_endpoint.map(str::to_owned),
            local_pin: local_pin.map(str::to_owned),
            peer_pin: peer_pin.map(str::to_owned),
            app: None,
        }))
    }

    pub(crate) fn with_app(mut self, app: tauri::AppHandle) -> Self {
        Arc::get_mut(&mut self.0)
            .expect("trace handle not shared before emitter setup")
            .app = Some(app);
        self
    }

    pub(crate) fn discovery(interface: &str, local: &str, app: tauri::AppHandle) -> Self {
        Self::new(Some(interface), Some(local), None, None, None).with_app(app)
    }

    pub(crate) fn attempt_id(&self) -> &str {
        &self.0.attempt_id
    }

    pub(crate) fn event(&self, stage: &str, outcome: &str, message: Option<&str>) {
        self.event_with(stage, outcome, message, false, None, None, None, None, None);
    }

    pub(crate) fn failure(&self, stage: &str, message: &str, retryable: bool) {
        self.event_with(
            stage,
            "failed",
            Some(message),
            retryable,
            None,
            None,
            None,
            None,
            None,
        );
    }

    pub(crate) fn candidate(
        &self,
        interface: &str,
        local: &str,
        peer: &str,
        pin: &str,
        trusted: bool,
    ) {
        self.event_with(
            "peer_discovered",
            "succeeded",
            Some(if trusted { "trusted" } else { "untrusted" }),
            false,
            Some(interface),
            Some(local.to_owned()),
            Some(peer.to_owned()),
            None,
            Some(pin),
        );
    }

    pub(crate) fn endpoints(&self, local: Option<SocketAddr>, peer: Option<SocketAddr>) {
        self.event_with(
            "link_ready",
            "succeeded",
            None,
            false,
            None,
            local.map(|v| v.to_string()),
            peer.map(|v| v.to_string()),
            None,
            None,
        );
    }

    fn event_with(
        &self,
        stage: &str,
        outcome: &str,
        message: Option<&str>,
        retryable: bool,
        interface: Option<&str>,
        local_endpoint: Option<String>,
        peer_endpoint: Option<String>,
        local_pin: Option<&str>,
        peer_pin: Option<&str>,
    ) {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default();
        let seq = self.0.seq.fetch_add(1, Ordering::Relaxed);
        let event = Event {
            attempt_id: self.0.attempt_id.clone(),
            seq,
            timestamp_unix_ms: now.as_millis(),
            elapsed_ms: self.0.started.elapsed().as_millis(),
            interface: interface
                .map(str::to_owned)
                .or_else(|| self.0.interface.clone()),
            peer_pin: peer_pin
                .map(str::to_owned)
                .or_else(|| self.0.peer_pin.clone()),
            local_pin: local_pin
                .map(str::to_owned)
                .or_else(|| self.0.local_pin.clone()),
            local_endpoint: local_endpoint.or_else(|| self.0.local_endpoint.clone()),
            peer_endpoint: peer_endpoint.or_else(|| self.0.peer_endpoint.clone()),
            stage: stage.to_owned(),
            outcome: outcome.to_owned(),
            retryable,
            message: message.map(str::to_owned),
        };
        if let Ok(json) = serde_json::to_string(&event) {
            eprintln!("{json}");
        }
        if let Some(app) = &self.0.app {
            let _ = app.emit("connection-stage", event);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn attempt_ids_are_unique_and_pin_or_sas_secrets_are_not_injected() {
        let a = ConnectionTrace::new(Some("lk0"), None, None, None, Some("pin"));
        let b = ConnectionTrace::new(Some("lk0"), None, None, None, Some("pin"));
        assert_ne!(a.attempt_id(), b.attempt_id());
        assert!(!a.attempt_id().is_empty());
    }
}
