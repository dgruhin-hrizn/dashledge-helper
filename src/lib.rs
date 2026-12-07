//! Dashledge Host Helper: a read-only service that reports this machine's hardware and live
//! readings over HTTPS to Dashledge, which adds the token and checks the certificate.
//! Nothing in it writes to the machine, runs a command or reads a user's files.

pub mod api;
pub mod config;
pub mod gate;
#[cfg(target_os = "macos")]
mod gpu_macos;
pub mod hw;
#[cfg(target_os = "linux")]
mod linux_sysfs;
pub mod net;
#[cfg(any(target_os = "linux", target_os = "windows"))]
mod nvidia_smi;
pub mod paths;
pub mod sampler;
pub mod tls;
pub mod tokens;

/// The API version `/v1/health` reports. A breaking change is a new `/v2/`.
pub const API_VERSION: u32 = 1;
pub const DEFAULT_PORT: u16 = 7820;

/// Milliseconds since the Unix epoch.
pub fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}
