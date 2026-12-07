//! NVIDIA GPUs from `nvidia-smi`, which ships with the driver on Linux and Windows.
//!
//! The Linux builds are static musl binaries, which can't `dlopen` NVML, so the helper asks
//! `nvidia-smi` instead: about 15 ms a call. It runs from a fixed path with an argument list,
//! an empty environment, no stdin, a capped reply and a hard timeout, and is killed when it
//! overruns. After a failure the reader rests for a minute rather than retrying every second.

use std::collections::HashMap;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use crate::hw::{Gpu, GpuProcess, MAX_PROCESSES, Vendor, label, process_name, round1};

const TIMEOUT: Duration = Duration::from_secs(3);
const REST_AFTER_FAILURE: Duration = Duration::from_secs(60);
const MAX_REPLY: u64 = 64 * 1024;
/// Processes change slowly and cost a second call, so they're read every fifth sample.
const PROCESSES_EVERY: u32 = 5;

const GPU_QUERY: &str = "--query-gpu=pci.bus_id,utilization.gpu,memory.used,memory.total,\
temperature.gpu,power.draw,name";
const APPS_QUERY: &str = "--query-compute-apps=gpu_bus_id,used_memory,process_name";

/// One NVIDIA GPU, keyed by its PCI address in sysfs form (`0000:01:00.0`).
pub struct Reading {
    pub bus: String,
    pub gpu: Gpu,
}

#[derive(Default)]
pub struct Nvidia {
    path: Option<Option<PathBuf>>,
    resting_until: Option<Instant>,
    samples: u32,
    processes: HashMap<String, Vec<GpuProcess>>,
}

impl Nvidia {
    /// A reader that finds no `nvidia-smi`, for the Linux sysfs tests.
    #[cfg(all(test, target_os = "linux"))]
    pub fn without_tool() -> Nvidia {
        Nvidia {
            path: Some(None),
            ..Nvidia::default()
        }
    }

    /// `None` when there's no `nvidia-smi` or it isn't answering.
    pub fn read(&mut self) -> Option<Vec<Reading>> {
        let path = self.path.get_or_insert_with(find).clone()?;
        if self.resting_until.is_some_and(|t| Instant::now() < t) {
            return None;
        }
        let Some(reply) = run(&path, &[GPU_QUERY, "--format=csv,noheader,nounits"]) else {
            self.resting_until = Some(Instant::now() + REST_AFTER_FAILURE);
            return None;
        };
        if self.samples.is_multiple_of(PROCESSES_EVERY) {
            self.processes = run(&path, &[APPS_QUERY, "--format=csv,noheader,nounits"])
                .map(|r| parse_processes(&r))
                .unwrap_or_default();
        }
        self.samples = self.samples.wrapping_add(1);
        let mut list = parse_gpus(&reply);
        for r in &mut list {
            r.gpu.processes = Some(self.processes.get(&r.bus).cloned().unwrap_or_default());
        }
        Some(list)
    }
}

fn find() -> Option<PathBuf> {
    let candidates: Vec<PathBuf> = if cfg!(windows) {
        let root = std::env::var_os("SystemRoot").unwrap_or_else(|| r"C:\Windows".into());
        vec![
            Path::new(&root).join(r"System32\nvidia-smi.exe"),
            PathBuf::from(r"C:\Program Files\NVIDIA Corporation\NVSMI\nvidia-smi.exe"),
        ]
    } else {
        [
            "/usr/bin/nvidia-smi",
            "/usr/local/bin/nvidia-smi",
            "/bin/nvidia-smi",
        ]
        .into_iter()
        .map(PathBuf::from)
        .collect()
    };
    candidates.into_iter().find(|p| p.is_file())
}

/// Runs the tool and returns its output, or `None` when it fails, says too much or overruns.
fn run(path: &Path, args: &[&str]) -> Option<String> {
    let mut child = Command::new(path)
        .args(args)
        .env_clear()
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let mut stdout = child.stdout.take()?;
    // Read on a thread so a tool that fills the pipe can't stall the timeout below.
    let reader = std::thread::spawn(move || {
        let mut out = String::new();
        let ok = (&mut stdout)
            .take(MAX_REPLY)
            .read_to_string(&mut out)
            .is_ok();
        ok.then_some(out)
    });
    let deadline = Instant::now() + TIMEOUT;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break Some(status),
            Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(10)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                break None;
            }
        }
    };
    let out = reader.join().ok().flatten();
    status.filter(|s| s.success()).and(out)
}

/// `00000000:01:00.0` → `0000:01:00.0`, as sysfs names it.
pub fn sysfs_bus(id: &str) -> String {
    let id = id.trim().to_ascii_lowercase();
    match id.split_once(':') {
        Some((domain, rest)) if domain.len() > 4 => {
            format!("{}:{rest}", &domain[domain.len() - 4..])
        }
        _ => id,
    }
}

/// A number, or `None` for `[N/A]`, `[Not Supported]` and the like.
fn number(s: &str) -> Option<f64> {
    s.trim()
        .parse::<f64>()
        .ok()
        .filter(|n| n.is_finite() && *n >= 0.0)
}

const MIB: f64 = 1024.0 * 1024.0;

fn parse_gpus(reply: &str) -> Vec<Reading> {
    reply
        .lines()
        .filter_map(|line| {
            // The name is last because it is the one field that could hold a comma.
            let f: Vec<&str> = line.splitn(7, ',').map(str::trim).collect();
            let [bus, util, used, total, temp, watts, name] = f.as_slice() else {
                return None;
            };
            Some(Reading {
                bus: sysfs_bus(bus),
                gpu: Gpu {
                    vendor: Vendor::Nvidia,
                    model: Some(label(name)).filter(|n| !n.is_empty()),
                    cores: None,
                    utilization_percent: number(util).map(|p| p.min(100.0)),
                    memory_used_bytes: number(used).map(|m| (m * MIB) as u64),
                    memory_total_bytes: number(total).map(|m| (m * MIB) as u64),
                    shared_memory: Some(false),
                    celsius: number(temp).map(round1),
                    watts: number(watts).map(round1),
                    processes: None,
                },
            })
        })
        .collect()
}

fn parse_processes(reply: &str) -> HashMap<String, Vec<GpuProcess>> {
    let mut out: HashMap<String, Vec<GpuProcess>> = HashMap::new();
    for line in reply.lines() {
        let f: Vec<&str> = line.splitn(3, ',').map(str::trim).collect();
        let [bus, used, name] = f.as_slice() else {
            continue;
        };
        let name = process_name(name);
        if name.is_empty() {
            continue;
        }
        out.entry(sysfs_bus(bus)).or_default().push(GpuProcess {
            name,
            memory_bytes: number(used).map(|m| (m * MIB) as u64),
        });
    }
    for list in out.values_mut() {
        list.sort_by_key(|p| std::cmp::Reverse(p.memory_bytes));
        list.truncate(MAX_PROCESSES);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gpu_rows_parse() {
        // Recorded from an RTX 5080 under load and an idle RTX 5060 Ti in a VM that hides power.
        let reply = "00000000:01:00.0, 100, 14522, 16303, 65, 314.72, NVIDIA GeForce RTX 5080\n\
                     00000000:02:00.0, 0, 2143, 16311, 36, [N/A], NVIDIA GeForce RTX 5060 Ti\n\
                     garbage\n";
        let list = parse_gpus(reply);
        assert_eq!(list.len(), 2);
        assert_eq!(list[0].bus, "0000:01:00.0");
        let g = &list[0].gpu;
        assert_eq!(g.model.as_deref(), Some("NVIDIA GeForce RTX 5080"));
        assert_eq!(g.utilization_percent, Some(100.0));
        assert_eq!(g.memory_used_bytes, Some(14522 * 1024 * 1024));
        assert_eq!(g.celsius, Some(65.0));
        assert_eq!(g.watts, Some(314.7));
        assert_eq!(list[1].gpu.watts, None);
    }

    #[test]
    fn processes_keep_only_the_file_name() {
        let reply = "00000000:01:00.0, 174, /usr/lib/ffmpeg/7.0/bin/ffmpeg\n\
                     00000000:01:00.0, 1946, frigate.embeddings_manager\n\
                     00000000:01:00.0, [N/A], C:\\Program Files\\App\\app.exe\n";
        let p = &parse_processes(reply)["0000:01:00.0"];
        let names: Vec<&str> = p.iter().map(|p| p.name.as_str()).collect();
        assert_eq!(names, ["frigate.embeddings_manager", "ffmpeg", "app.exe"]);
    }

    #[test]
    fn bus_ids_match_sysfs() {
        assert_eq!(sysfs_bus("00000000:01:00.0"), "0000:01:00.0");
        assert_eq!(sysfs_bus("0000:0A:00.0"), "0000:0a:00.0");
    }
}
