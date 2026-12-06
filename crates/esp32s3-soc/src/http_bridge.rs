//! Non-blocking Host Internet HTTP/HTTPS Bridge for `esp32s3-soc`.
//!
//! When the virtual ESP32-S3 is connected to Wi-Fi inside `espsim`, guest `BoardHal::http_get()`
//! calls can be executed on a background host thread without blocking the 60 FPS AMOLED render loop.
//! Concurrency, response size, and lifetime are strictly bounded and cancelled on disconnect/drop.

use std::collections::HashMap;
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::sync::Arc;

use waveshare_175c_hal::types::{HttpPollResult, HttpState};

/// Maximum concurrent in-flight / unpolled HTTP requests per virtual board.
pub const MAX_PENDING_REQUESTS: usize = 8;
/// Maximum HTTP response body retained in host memory (32 KB).
pub const MAX_HTTP_BODY_BYTES: usize = 32 * 1024;
/// Maximum URL length accepted from guest OS.
pub const MAX_URL_BYTES: usize = 2048;

/// Result of a completed host HTTP/HTTPS GET request.
pub struct HttpCompleted {
    pub ok: bool,
    pub http_code: u16,
    pub body: Vec<u8>,
}

/// Optional custom host HTTP/HTTPS fetcher (e.g. Android `HttpURLConnection` via JNI).
pub type HttpFetcher = Arc<dyn Fn(&str) -> HttpCompleted + Send + Sync>;

struct PendingRequest {
    rx: Receiver<HttpCompleted>,
    cancelled: Arc<AtomicBool>,
}

/// Manages concurrent non-blocking host HTTP/HTTPS requests for the virtual ESP32-S3.
pub struct HostHttpBridge {
    next_id: u32,
    pending: HashMap<u32, PendingRequest>,
    custom_fetcher: Option<HttpFetcher>,
    pub allow_host_network: bool,
}

impl Default for HostHttpBridge {
    fn default() -> Self {
        Self {
            next_id: 1,
            pending: HashMap::new(),
            custom_fetcher: None,
            allow_host_network: true,
        }
    }
}

impl Drop for HostHttpBridge {
    fn drop(&mut self) {
        self.cancel_all();
    }
}

impl HostHttpBridge {
    /// Install a custom platform HTTP/HTTPS fetcher (overrides the default `curl` CLI fallback).
    pub fn set_custom_fetcher(&mut self, fetcher: Option<HttpFetcher>) {
        self.custom_fetcher = fetcher;
    }

    /// Cancel and discard all in-flight and unpolled requests (called on Wi-Fi off/disconnect/drop).
    pub fn cancel_all(&mut self) {
        for (_, req) in self.pending.drain() {
            req.cancelled.store(true, Ordering::Relaxed);
        }
    }

    /// Start an asynchronous HTTP/HTTPS GET on a background thread.
    /// Returns a non-zero `req_id`, or `0` if disallowed, invalid, or at capacity.
    pub fn start_get(&mut self, url: &str) -> u32 {
        if !self.allow_host_network {
            return 0;
        }
        if url.len() > MAX_URL_BYTES || !(url.starts_with("http://") || url.starts_with("https://"))
        {
            return 0;
        }
        // Reject control characters / whitespace in URLs
        if url.bytes().any(|b| b <= 0x20 || b == 0x7F) {
            return 0;
        }
        if self.pending.len() >= MAX_PENDING_REQUESTS {
            return 0;
        }

        let id = self.next_id;
        self.next_id = self.next_id.wrapping_add(1).max(1);

        let url_owned = url.to_string();
        let fetcher = self.custom_fetcher.clone();
        let cancelled = Arc::new(AtomicBool::new(false));
        let cancel_worker = Arc::clone(&cancelled);
        let (tx, rx) = mpsc::channel::<HttpCompleted>();

        std::thread::spawn(move || {
            if cancel_worker.load(Ordering::Relaxed) {
                return;
            }
            let mut res = match fetcher {
                Some(f) => f(&url_owned),
                None => fetch_via_host_curl(&url_owned),
            };
            if cancel_worker.load(Ordering::Relaxed) {
                return;
            }
            if res.body.len() > MAX_HTTP_BODY_BYTES {
                res.body.truncate(MAX_HTTP_BODY_BYTES);
            }
            let _ = tx.send(res);
        });

        self.pending.insert(id, PendingRequest { rx, cancelled });
        id
    }

    /// Non-blocking poll for `req_id`. Copies response body into `out_buf` once complete.
    pub fn poll(&mut self, req_id: u32, out_buf: &mut [u8]) -> HttpPollResult {
        let Some(entry) = self.pending.get(&req_id) else {
            return HttpPollResult {
                state: HttpState::Idle,
                http_code: 0,
                body_len: 0,
            };
        };

        match entry.rx.try_recv() {
            Ok(done) => {
                self.pending.remove(&req_id);
                if !done.ok {
                    return HttpPollResult {
                        state: HttpState::Error,
                        http_code: done.http_code,
                        body_len: 0,
                    };
                }
                let copy_len = done.body.len().min(out_buf.len());
                if copy_len > 0 {
                    out_buf[..copy_len].copy_from_slice(&done.body[..copy_len]);
                }
                HttpPollResult {
                    state: HttpState::Done,
                    http_code: done.http_code,
                    body_len: copy_len as u32,
                }
            }
            Err(TryRecvError::Empty) => HttpPollResult {
                state: HttpState::Pending,
                http_code: 0,
                body_len: 0,
            },
            Err(TryRecvError::Disconnected) => {
                self.pending.remove(&req_id);
                HttpPollResult {
                    state: HttpState::Error,
                    http_code: 0,
                    body_len: 0,
                }
            }
        }
    }
}

fn fetch_via_host_curl(url: &str) -> HttpCompleted {
    let bin = if cfg!(windows) { "curl.exe" } else { "curl" };
    let output = Command::new(bin)
        .args([
            "-sS",
            "--proto",
            "=http,https",
            "--proto-redir",
            "=http,https",
            "--max-redirs",
            "3",
            "--connect-timeout",
            "5",
            "--max-time",
            "8",
            "--max-filesize",
            "65536",
            "-w",
            "\n%{http_code}",
            "--",
            url,
        ])
        .output();

    let Ok(out) = output else {
        return HttpCompleted {
            ok: false,
            http_code: 0,
            body: Vec::new(),
        };
    };

    if !out.status.success() {
        return HttpCompleted {
            ok: false,
            http_code: 0,
            body: Vec::new(),
        };
    }

    let raw = out.stdout;
    // Extract trailing `\n<http_code>` written by `-w "\n%{http_code}"`
    if let Some(pos) = raw.iter().rposition(|&b| b == b'\n') {
        let code_str = std::str::from_utf8(&raw[pos + 1..]).unwrap_or("").trim();
        let code = code_str.parse::<u16>().unwrap_or(0);
        let mut body = raw[..pos].to_vec();
        if body.len() > MAX_HTTP_BODY_BYTES {
            body.truncate(MAX_HTTP_BODY_BYTES);
        }
        HttpCompleted {
            ok: code > 0,
            http_code: code,
            body,
        }
    } else {
        HttpCompleted {
            ok: false,
            http_code: 0,
            body: Vec::new(),
        }
    }
}
