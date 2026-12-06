//! Non-blocking Host Internet HTTP/HTTPS Bridge for `esp32s3-soc`.
//!
//! When the virtual ESP32-S3 is connected to Wi-Fi inside `espsim`, guest `BoardHal::http_get()`
//! calls are transparently executed on a background host thread using the host machine's real
//! internet connection, without ever blocking the 60 FPS AMOLED render loop!

use std::collections::HashMap;
use std::process::Command;
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::sync::Arc;

use waveshare_175c_hal::types::{HttpPollResult, HttpState};

/// Result of a completed host HTTP/HTTPS GET request.
pub struct HttpCompleted {
    pub ok: bool,
    pub http_code: u16,
    pub body: Vec<u8>,
}

/// Optional custom host HTTP/HTTPS fetcher (e.g. Android `HttpURLConnection` via JNI).
pub type HttpFetcher = Arc<dyn Fn(&str) -> HttpCompleted + Send + Sync>;

/// Manages concurrent non-blocking host HTTP/HTTPS requests for the virtual ESP32-S3.
pub struct HostHttpBridge {
    next_id: u32,
    pending: HashMap<u32, Receiver<HttpCompleted>>,
    custom_fetcher: Option<HttpFetcher>,
}

impl Default for HostHttpBridge {
    fn default() -> Self {
        Self {
            next_id: 1,
            pending: HashMap::new(),
            custom_fetcher: None,
        }
    }
}

impl HostHttpBridge {
    /// Install a custom platform HTTP/HTTPS fetcher (overrides the default `curl` CLI fallback).
    pub fn set_custom_fetcher(&mut self, fetcher: Option<HttpFetcher>) {
        self.custom_fetcher = fetcher;
    }

    /// Start an asynchronous HTTP/HTTPS GET on a background thread.
    /// Returns a non-zero `req_id`, or `0` if the URL scheme is invalid.
    pub fn start_get(&mut self, url: &str) -> u32 {
        if !(url.starts_with("http://") || url.starts_with("https://")) {
            return 0;
        }
        let id = self.next_id;
        self.next_id = self.next_id.wrapping_add(1).max(1);

        let url_owned = url.to_string();
        let fetcher = self.custom_fetcher.clone();
        let (tx, rx) = mpsc::channel::<HttpCompleted>();

        std::thread::spawn(move || {
            let res = match fetcher {
                Some(f) => f(&url_owned),
                None => fetch_via_host_curl(&url_owned),
            };
            let _ = tx.send(res);
        });

        self.pending.insert(id, rx);
        id
    }

    /// Non-blocking poll for `req_id`. Copies response body into `out_buf` once complete.
    pub fn poll(&mut self, req_id: u32, out_buf: &mut [u8]) -> HttpPollResult {
        let Some(rx) = self.pending.get(&req_id) else {
            return HttpPollResult {
                state: HttpState::Idle,
                http_code: 0,
                body_len: 0,
            };
        };

        match rx.try_recv() {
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
            "-L",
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
        if body.len() > 32 * 1024 {
            body.truncate(32 * 1024);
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
