//! Samples the machine on the helper's own clock: live readings every second, volumes every
//! 30 seconds, the system description every minute. Requests read the latest sample, so ten
//! placements polling at once cost the machine nothing extra.
use serde::Serialize;
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, RwLock};
use std::time::{Duration, Instant};
use sysinfo::{
    CpuRefreshKind, DiskKind, DiskRefreshKind, Disks, MemoryRefreshKind, Networks, Product, System,
};

#[derive(Default)]
pub struct Snapshot {
    pub system: Value,
    pub live: Value,
    pub disks: Value,
    pub sensors: Value,
    pub gpu: Value,
    /// Every non-loopback address of this machine, for the server certificate.
    pub addresses: Vec<std::net::IpAddr>,
}

pub type Shared = Arc<RwLock<Snapshot>>;

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Interface {
    name: String,
    received_bytes_per_second: u64,
    transmitted_bytes_per_second: u64,
}

pub struct Sampler {
    system: System,
    networks: Networks,
    disks: Disks,
    last: Instant,
    last_disks: Option<Instant>,
    last_system: Option<Instant>,
}

fn per_second(bytes: u64, elapsed: f64) -> u64 {
    if elapsed <= 0.0 {
        0
    } else {
        (bytes as f64 / elapsed).round() as u64
    }
}

fn round1(n: f32) -> f64 {
    (n as f64 * 10.0).round() / 10.0
}

impl Sampler {
    pub fn new() -> Sampler {
        let mut system = System::new().unwrap_or_else(|_| System::new_all().expect("sysinfo"));
        system.refresh_cpu_list(CpuRefreshKind::nothing().with_usage().with_frequency());
        system.refresh_memory_specifics(MemoryRefreshKind::everything());
        let networks = Networks::new_with_refreshed_list()
            .unwrap_or_else(|_| Networks::new().expect("sysinfo"));
        let disks = Disks::new_with_refreshed_list_specifics(DiskRefreshKind::everything())
            .unwrap_or_else(|_| Disks::new().expect("sysinfo"));
        Sampler {
            system,
            networks,
            disks,
            last: Instant::now(),
            last_disks: None,
            last_system: None,
        }
    }

    /// Takes one sample and stores it in `shared`.
    pub fn sample(&mut self, shared: &Shared) {
        let now = Instant::now();
        let elapsed = now.duration_since(self.last).as_secs_f64();
        self.last = now;
        let at = crate::now_ms();

        self.system.refresh_cpu_usage();
        self.system
            .refresh_memory_specifics(MemoryRefreshKind::everything());
        self.networks.refresh(true);
        self.disks
            .refresh_specifics(false, DiskRefreshKind::nothing().with_io_usage());

        let mut interfaces: Vec<Interface> = self
            .networks
            .into_iter()
            .map(|(name, data)| Interface {
                name: name.to_string_lossy().into_owned(),
                received_bytes_per_second: per_second(data.received(), elapsed),
                transmitted_bytes_per_second: per_second(data.transmitted(), elapsed),
            })
            .collect();
        interfaces.sort_by(|a, b| a.name.cmp(&b.name));

        // Volumes on one device share its counters; count each device once.
        let mut devices = HashSet::new();
        let (mut read, mut written) = (0u64, 0u64);
        for disk in &self.disks {
            if devices.insert(disk.name().to_os_string()) {
                let usage = disk.usage();
                read += usage.read_bytes;
                written += usage.written_bytes;
            }
        }

        let load = System::load_average()
            .ok()
            .filter(|_| !cfg!(target_os = "windows"));
        let live = json!({
            "sampledAt": at,
            "cpu": {
                "percent": round1(self.system.global_cpu_usage()),
                "cores": self.system.cpus().iter().map(|c| round1(c.usage())).collect::<Vec<_>>(),
                "load": load.map(|l| json!({"one": l.one, "five": l.five, "fifteen": l.fifteen})),
            },
            "memory": {
                "totalBytes": self.system.total_memory(),
                "usedBytes": self.system.used_memory(),
                "availableBytes": self.system.available_memory(),
                "swapTotalBytes": self.system.total_swap(),
                "swapUsedBytes": self.system.used_swap(),
            },
            "network": interfaces,
            "disk": {
                "readBytesPerSecond": per_second(read, elapsed),
                "writtenBytesPerSecond": per_second(written, elapsed),
            },
        });

        let disks = if self
            .last_disks
            .is_none_or(|t| now.duration_since(t) >= Duration::from_secs(30))
        {
            self.last_disks = Some(now);
            self.disks
                .refresh_specifics(true, DiskRefreshKind::nothing().with_storage().with_kind());
            Some(self.volumes(at))
        } else {
            None
        };

        let system = if self
            .last_system
            .is_none_or(|t| now.duration_since(t) >= Duration::from_secs(60))
        {
            self.last_system = Some(now);
            Some(self.describe(at, shared))
        } else {
            None
        };

        let mut snapshot = shared.write().unwrap();
        snapshot.live = live;
        if let Some(disks) = disks {
            snapshot.disks = disks;
        }
        if let Some(system) = system {
            snapshot.system = system;
            snapshot.addresses = self.addresses();
        }
    }

    fn volumes(&self, at: u64) -> Value {
        // One entry per device: bind mounts and subvolumes of the same device (including the
        // folders systemd's sandbox mounts into the service) show once, at the shortest mount.
        let mut by_device: HashMap<std::ffi::OsString, &sysinfo::Disk> = HashMap::new();
        for disk in self.disks.into_iter().filter(|d| d.total_space() > 0) {
            let keep = by_device.get(disk.name()).is_none_or(|kept| {
                disk.mount_point().as_os_str().len() < kept.mount_point().as_os_str().len()
            });
            if keep {
                by_device.insert(disk.name().to_os_string(), disk);
            }
        }
        let mut volumes: Vec<Value> = by_device
            .into_values()
            .map(|d| {
                let total = d.total_space();
                let available = d.available_space().min(total);
                json!({
                    "mount": public_mount(&d.mount_point().to_string_lossy()),
                    "fileSystem": d.file_system().to_string_lossy(),
                    "kind": match d.kind() { DiskKind::SSD => "ssd", DiskKind::HDD => "hdd", _ => "unknown" },
                    "removable": d.is_removable(),
                    "totalBytes": total,
                    "availableBytes": available,
                    "usedBytes": total - available,
                    // SMART needs smartmontools; it comes with the opt-in tools step.
                    "smart": Value::Null,
                })
            })
            .collect();
        volumes.sort_by(|a, b| a["mount"].as_str().cmp(&b["mount"].as_str()));
        json!({ "sampledAt": at, "volumes": volumes })
    }

    fn describe(&self, at: u64, shared: &Shared) -> Value {
        let missing = {
            let s = shared.read().unwrap();
            crate::hw::missing(&s.sensors, &s.gpu)
        };
        let cpus = self.system.cpus();
        let first = cpus.first();
        let ok = |r: Result<String, _>| r.ok().filter(|s: &String| !s.trim().is_empty());
        json!({
            "sampledAt": at,
            "hostName": ok(System::host_name()),
            "os": {
                "name": ok(System::name()),
                "version": ok(System::os_version()),
                "longVersion": ok(System::long_os_version()),
                "kernel": ok(System::kernel_version()),
                "arch": System::cpu_arch(),
                "distribution": System::distribution_id(),
            },
            "cpu": {
                "brand": first.map(|c| c.brand().trim().to_string()).filter(|s| !s.is_empty()),
                "vendor": first.map(|c| c.vendor_id().trim().to_string()).filter(|s| !s.is_empty()),
                "physicalCores": System::physical_core_count().ok(),
                "logicalCores": cpus.len(),
                "frequencyMhz": first.map(|c| c.frequency()).filter(|f| *f > 0),
            },
            "memory": { "totalBytes": self.system.total_memory() },
            "bootTime": System::boot_time().ok().map(|s| s * 1000),
            "model": ok(Product::name()),
            "missing": missing,
        })
    }

    fn addresses(&self) -> Vec<std::net::IpAddr> {
        let mut out: Vec<std::net::IpAddr> = self
            .networks
            .into_iter()
            .flat_map(|(_, data)| data.ip_networks().iter().map(|n| n.addr))
            .filter(|a| !a.is_loopback() && !a.is_unspecified())
            .collect();
        out.sort();
        out.dedup();
        out
    }
}

impl Default for Sampler {
    fn default() -> Self {
        Self::new()
    }
}

/// A mount point without the account name in it. Linux mounts removable media under
/// `/run/media/<user>/` or `/media/<user>/`, and anything may mount under a home folder.
pub fn public_mount(mount: &str) -> String {
    let parts: Vec<&str> = mount.split('/').collect();
    match parts.as_slice() {
        ["", "run", "media", _user, rest @ ..] if !rest.is_empty() => {
            format!("/run/media/{}", rest.join("/"))
        }
        ["", "media", _user, rest @ ..] if !rest.is_empty() => format!("/media/{}", rest.join("/")),
        ["", "home" | "Users", _user, rest @ ..] => format!("~/{}", rest.join("/"))
            .trim_end_matches('/')
            .to_string(),
        _ => mount.to_string(),
    }
}

/// Starts sampling on a background thread and returns the shared snapshot, filled once.
pub fn start() -> Shared {
    let shared: Shared = Arc::default();
    // Sensors and GPUs first, so the first system description knows what's missing.
    crate::hw::start(&shared);
    let mut sampler = Sampler::new();
    // CPU usage needs two refreshes some time apart before it means anything.
    std::thread::sleep(sysinfo::MINIMUM_CPU_UPDATE_INTERVAL.max(Duration::from_millis(250)));
    sampler.sample(&shared);
    let thread_shared = shared.clone();
    std::thread::Builder::new()
        .name("sampler".into())
        .spawn(move || {
            loop {
                std::thread::sleep(Duration::from_secs(1));
                sampler.sample(&thread_shared);
            }
        })
        .expect("sampler thread");
    shared
}

/// `/v1/live` trimmed to the requested top-level fields; `sampledAt` always stays.
pub fn pick(live: &Value, fields: Option<&str>) -> Value {
    let Some(fields) = fields else {
        return live.clone();
    };
    let wanted: HashSet<&str> = fields.split(',').map(str::trim).collect();
    let mut out = HashMap::new();
    if let Some(object) = live.as_object() {
        for (k, v) in object {
            if k == "sampledAt" || wanted.contains(k.as_str()) {
                out.insert(k.clone(), v.clone());
            }
        }
    }
    json!(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_sample_has_every_section_with_units_in_the_names() {
        let shared: Shared = Arc::default();
        let mut sampler = Sampler::new();
        std::thread::sleep(sysinfo::MINIMUM_CPU_UPDATE_INTERVAL);
        sampler.sample(&shared);
        let s = shared.read().unwrap();
        assert!(s.live["memory"]["totalBytes"].as_u64().unwrap() > 0);
        assert!(!s.live["cpu"]["cores"].as_array().unwrap().is_empty());
        assert!(s.system["cpu"]["logicalCores"].as_u64().unwrap() >= 1);
        assert!(s.disks["volumes"].is_array());
        assert!(s.live["sampledAt"].as_u64().unwrap() > 0);
    }

    #[test]
    fn mounts_leave_out_account_names() {
        assert_eq!(
            public_mount("/run/media/alice/USB STICK"),
            "/run/media/USB STICK"
        );
        assert_eq!(public_mount("/media/alice/Backup"), "/media/Backup");
        assert_eq!(public_mount("/home/alice/mnt/nas"), "~/mnt/nas");
        assert_eq!(public_mount("/Users/alice"), "~");
        assert_eq!(public_mount("/media"), "/media");
        assert_eq!(public_mount("/Volumes/Backup"), "/Volumes/Backup");
        assert_eq!(public_mount("C:\\"), "C:\\");
    }

    #[test]
    fn fields_trim_the_live_reply() {
        let live = json!({"sampledAt": 1, "cpu": {}, "memory": {}, "network": []});
        let picked = pick(&live, Some("cpu, memory,nonsense"));
        assert_eq!(picked, json!({"sampledAt": 1, "cpu": {}, "memory": {}}));
        assert_eq!(pick(&live, None), live);
    }
}
