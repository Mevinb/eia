use crate::server::DynState;
use std::io;
use std::sync::Arc;
use std::time::Instant;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::time::{Duration, timeout};

const MAX_HEADERS: usize = 8192;
const HEADER_TIMEOUT: Duration = Duration::from_secs(2);

/// Snapshot all counters while holding one short mutex guard.
pub fn render(state: &DynState) -> String {
    let mut guard = state
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    guard.sweep_expired(Instant::now());
    let stats = guard.stats();
    let values = [
        (
            "eia_production_hits_total",
            "counter",
            stats.production_hits.to_string(),
        ),
        (
            "eia_production_misses_total",
            "counter",
            stats.production_misses.to_string(),
        ),
        (
            "eia_shadow_lru_hits_total",
            "counter",
            stats.shadow_lru_hits.to_string(),
        ),
        (
            "eia_shadow_lru_misses_total",
            "counter",
            stats.shadow_lru_misses.to_string(),
        ),
        (
            "eia_production_cost_micro_usd_total",
            "counter",
            stats.production_cost_micro_usd.to_string(),
        ),
        (
            "eia_shadow_lru_cost_micro_usd_total",
            "counter",
            stats.shadow_lru_cost_micro_usd.to_string(),
        ),
        (
            "eia_eviction_savings_micro_usd",
            "gauge",
            stats.eviction_savings_micro_usd.to_string(),
        ),
        (
            "eia_stampede_avoided_micro_usd_total",
            "counter",
            stats.stampede_avoided_micro_usd.to_string(),
        ),
        (
            "eia_coalesced_waits_total",
            "counter",
            stats.coalesced_waits.to_string(),
        ),
        (
            "eia_evictions_total",
            "counter",
            guard.cache().evictions().to_string(),
        ),
        (
            "eia_expirations_total",
            "counter",
            guard.cache().expirations().to_string(),
        ),
        (
            "eia_entries_current",
            "gauge",
            guard.cache().entry_count().to_string(),
        ),
        (
            "eia_memory_bytes_current",
            "gauge",
            stats.production_bytes.to_string(),
        ),
        (
            "eia_shadow_metadata_bytes_current",
            "gauge",
            stats.shadow_metadata_bytes.to_string(),
        ),
        (
            "eia_active_leases_current",
            "gauge",
            guard.active_lease_count().to_string(),
        ),
    ];
    let mut output = String::new();
    for (name, kind, value) in values {
        output.push_str(&format!("# TYPE {name} {kind}\n{name} {value}\n"));
    }
    if let Some(adaptive) = guard.adaptive() {
        output.push_str(&format!(
            "# TYPE eia_active_policy gauge\neia_active_policy{{policy=\"{}\"}} 1\n",
            guard.policy_name("ADAPTIVE")
        ));
        output.push_str(&format!("# TYPE eia_adaptive_last_switch_info gauge\neia_adaptive_last_switch_info{{reason=\"{}\"}} 1\n", adaptive.last_reason_code()));
        output.push_str(&format!("# TYPE eia_active_policy_switches_total counter\neia_active_policy_switches_total {}\n", adaptive.switches()));
        output.push_str(&format!("# TYPE eia_adaptive_metadata_bytes_current gauge\neia_adaptive_metadata_bytes_current {}\n", adaptive.metadata_bytes()));
        output.push_str(&format!("# TYPE eia_adaptive_production_window_cost_micro_usd gauge\neia_adaptive_production_window_cost_micro_usd {}\n", adaptive.production_window_cost()));
        for (name, cost) in ["lru", "lfu", "gdsf_f1"]
            .into_iter()
            .zip(adaptive.window_costs())
        {
            output.push_str(&format!("# TYPE eia_adaptive_{name}_window_cost_micro_usd gauge\neia_adaptive_{name}_window_cost_micro_usd {cost}\n"));
        }
    }
    output
}

async fn handle(mut stream: TcpStream, state: DynState) -> io::Result<()> {
    let mut request = Vec::with_capacity(1024);
    let read_headers = async {
        loop {
            if request.windows(4).any(|w| w == b"\r\n\r\n") {
                return Ok::<(), io::Error>(());
            }
            if request.len() >= MAX_HEADERS {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "headers too large",
                ));
            }
            let mut chunk = [0u8; 1024];
            let n = stream.read(&mut chunk).await?;
            if n == 0 {
                return Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "incomplete headers",
                ));
            }
            request.extend_from_slice(&chunk[..n]);
            if request.len() > MAX_HEADERS {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "headers too large",
                ));
            }
        }
    };
    let header_result = timeout(HEADER_TIMEOUT, read_headers).await;
    let (status, body, content_type) = match header_result {
        Ok(Ok(())) => {
            let line = request.split(|b| *b == b'\n').next().unwrap_or_default();
            if line == b"GET /metrics HTTP/1.1\r" || line == b"GET /metrics HTTP/1.0\r" {
                ("200 OK", render(&state), "text/plain; version=0.0.4")
            } else {
                ("404 Not Found", "Not Found\n".to_owned(), "text/plain")
            }
        }
        _ => ("400 Bad Request", "Bad Request\n".to_owned(), "text/plain"),
    };
    let response = format!(
        "HTTP/1.1 {status}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    stream.write_all(response.as_bytes()).await?;
    Ok(())
}

pub async fn run(listener: TcpListener, state: DynState) -> io::Result<()> {
    loop {
        let (socket, _) = listener.accept().await?;
        let state = Arc::clone(&state);
        tokio::spawn(async move {
            if let Err(error) = handle(socket, state).await {
                tracing::debug!(%error,"metrics connection error");
            }
        });
    }
}
