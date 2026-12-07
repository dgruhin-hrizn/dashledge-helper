//! Sensors and GPUs: what `/v1/sensors` and `/v1/gpu` report, and the readers that fill them.
//!
//! Each section is `null` where this platform has no reader yet, and an empty list where the
//! reader found nothing (a desktop has no battery). Readers only read: nothing here writes to
//! the hardware, and a label is the hardware's own name for a sensor, never a path.
use serde::Serialize;
use serde_json::{Value, json};
use std::sync::{Arc, RwLock};
use std::time::Duration;

/// Entries kept per list, so a machine with hundreds of sensors still answers in a few KB.
pub const MAX_ENTRIES: usize = 64;
/// GPU processes kept per GPU, the busiest first.
pub const MAX_PROCESSES: usize = 32;
/// Characters kept of a label, a model name or a process name.
pub const MAX_LABEL: usize = 64;

pub const SENSORS_EVERY: Duration = Duration::from_secs(2);
pub const GPU_EVERY: Duration = Duration::from_secs(1);

#[derive(Serialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Cpu,
    Gpu,
    Memory,
    Disk,
    Battery,
    Board,
    System,
    Other,
}

#[derive(Serialize, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Temperature {
    pub label: String,
    pub kind: Kind,
    pub celsius: Option<f64>,
    /// Where the hardware says it is too hot, when it says.
    pub critical_celsius: Option<f64>,
}

#[derive(Serialize, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Fan {
    pub label: String,
    pub rpm: Option<f64>,
    pub min_rpm: Option<f64>,
    pub max_rpm: Option<f64>,
}

#[derive(Serialize, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Power {
    pub label: String,
    pub kind: Kind,
    pub watts: Option<f64>,
}

#[derive(Serialize, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Battery {
    pub label: String,
    pub percent: Option<f64>,
    pub charging: Option<bool>,
    pub plugged_in: Option<bool>,
    pub minutes_to_empty: Option<u32>,
    pub minutes_to_full: Option<u32>,
    pub cycle_count: Option<u32>,
    /// Full charge capacity against design capacity.
    pub health_percent: Option<f64>,
}

#[derive(Serialize, Clone, Debug, Default, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Sensors {
    pub temperatures: Option<Vec<Temperature>>,
    pub fans: Option<Vec<Fan>>,
    pub power: Option<Vec<Power>>,
    pub batteries: Option<Vec<Battery>>,
}

#[derive(Serialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Vendor {
    Apple,
    Nvidia,
    Amd,
    Intel,
    Other,
}

#[derive(Serialize, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct GpuProcess {
    /// The executable's file name only: never its path, arguments or owner.
    pub name: String,
    pub memory_bytes: Option<u64>,
}

#[derive(Serialize, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Gpu {
    pub vendor: Vendor,
    pub model: Option<String>,
    pub cores: Option<u32>,
    pub utilization_percent: Option<f64>,
    pub memory_used_bytes: Option<u64>,
    pub memory_total_bytes: Option<u64>,
    /// The GPU uses the machine's own memory (Apple silicon, most integrated GPUs).
    pub shared_memory: Option<bool>,
    pub celsius: Option<f64>,
    pub watts: Option<f64>,
    pub processes: Option<Vec<GpuProcess>>,
}

/// One platform's readers. Each keeps whatever it opened between samples, opened on first use.
#[derive(Default)]
pub struct Readers {
    components: Option<sysinfo::Components>,
    batteries: Option<starship_battery::Manager>,
    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    memory_total: Option<u64>,
    #[cfg(any(target_os = "linux", target_os = "windows"))]
    nvidia: crate::nvidia_smi::Nvidia,
}

impl Readers {
    pub fn new() -> Readers {
        Readers::default()
    }

    pub fn sensors(&mut self) -> Sensors {
        Sensors {
            temperatures: self.temperatures(),
            fans: self.fans(),
            power: self.power(),
            batteries: self.batteries(),
        }
    }

    /// Fans from hwmon on Linux; `None` elsewhere until the SMC and PawnIO readers land.
    fn fans(&mut self) -> Option<Vec<Fan>> {
        #[cfg(target_os = "linux")]
        {
            Some(crate::linux_sysfs::fans(std::path::Path::new("/sys")))
        }
        #[cfg(not(target_os = "linux"))]
        {
            None
        }
    }

    /// Power draw from hwmon on Linux; `None` elsewhere.
    fn power(&mut self) -> Option<Vec<Power>> {
        #[cfg(target_os = "linux")]
        {
            Some(crate::linux_sysfs::power(std::path::Path::new("/sys")))
        }
        #[cfg(not(target_os = "linux"))]
        {
            None
        }
    }

    /// `None` where this platform has no GPU reader yet.
    pub fn gpus(&mut self) -> Option<Vec<Gpu>> {
        #[cfg(target_os = "macos")]
        {
            let total = *self.memory_total.get_or_insert_with(|| {
                sysinfo::System::new().map_or(0, |mut s| {
                    s.refresh_memory();
                    s.total_memory()
                })
            });
            crate::gpu_macos::gpus(Some(total).filter(|t| *t > 0))
        }
        #[cfg(target_os = "linux")]
        {
            Some(crate::linux_sysfs::gpus(
                std::path::Path::new("/sys"),
                &mut self.nvidia,
            ))
        }
        #[cfg(target_os = "windows")]
        {
            // Only NVIDIA for now; other vendors arrive with the Windows sensor work.
            self.nvidia
                .read()
                .map(|l| l.into_iter().map(|r| r.gpu).collect())
        }
        #[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
        {
            None
        }
    }

    /// Temperatures from the OS's own sensors: HID sensors on Apple silicon, the SMC on Intel
    /// Macs, hwmon on Linux. Windows reports almost none to an unprivileged service without a
    /// driver, so it stays `null` there until the PawnIO reader lands.
    fn temperatures(&mut self) -> Option<Vec<Temperature>> {
        if cfg!(target_os = "windows") {
            return None;
        }
        let components = match self.components.as_mut() {
            Some(c) => {
                c.refresh(true);
                c
            }
            None => self
                .components
                .insert(sysinfo::Components::new_with_refreshed_list().ok()?),
        };
        let mut list: Vec<Temperature> = components
            .iter()
            .filter_map(|c| {
                let celsius = plausible(c.temperature()?)?;
                Some(Temperature {
                    label: label(c.label()),
                    kind: temperature_kind(c.label()),
                    celsius: Some(round1(celsius)),
                    critical_celsius: c.critical().and_then(plausible).map(round1),
                })
            })
            .collect();
        list.sort_by_key(|a| natural(&a.label));
        Some(list)
    }

    fn batteries(&mut self) -> Option<Vec<Battery>> {
        let manager = match self.batteries.as_ref() {
            Some(m) => m,
            None => self
                .batteries
                .insert(starship_battery::Manager::new().ok()?),
        };
        let list = manager.batteries().ok()?;
        Some(
            list.filter_map(Result::ok)
                .enumerate()
                .map(|(i, b)| battery(i, &b))
                .collect(),
        )
    }
}

fn battery(index: usize, b: &starship_battery::Battery) -> Battery {
    use starship_battery::State;
    use starship_battery::units::ratio::percent;
    use starship_battery::units::time::minute;
    let minutes = |t: Option<starship_battery::units::Time>| {
        t.map(|t| t.get::<minute>().round())
            .filter(|m| m.is_finite() && *m >= 0.0)
            .map(|m| m as u32)
    };
    let pct = |r: starship_battery::units::Ratio| {
        let p = f64::from(r.get::<percent>());
        (p.is_finite() && (0.0..=150.0).contains(&p)).then(|| round1(p.min(100.0)))
    };
    let state = b.state();
    Battery {
        // The model is the gauge chip's part number (bq40z651), which means nothing to a user.
        label: if index == 0 {
            "Battery".to_string()
        } else {
            format!("Battery {}", index + 1)
        },
        percent: pct(b.state_of_charge()),
        charging: match state {
            State::Charging => Some(true),
            State::Discharging | State::Full | State::Empty => Some(false),
            _ => None,
        },
        plugged_in: match state {
            State::Charging | State::Full => Some(true),
            State::Discharging => Some(false),
            _ => None,
        },
        minutes_to_empty: minutes(b.time_to_empty()),
        minutes_to_full: minutes(b.time_to_full()),
        cycle_count: b.cycle_count(),
        health_percent: pct(b.state_of_health()),
    }
}

/// A sort key that puts `tdie2` before `tdie10`.
fn natural(s: &str) -> Vec<(String, u64)> {
    let mut out = Vec::new();
    let (mut text, mut digits) = (String::new(), String::new());
    for c in s.chars() {
        if c.is_ascii_digit() {
            digits.push(c);
        } else {
            if !digits.is_empty() {
                out.push((
                    std::mem::take(&mut text),
                    digits.parse().unwrap_or(u64::MAX),
                ));
                digits.clear();
            }
            text.push(c.to_ascii_lowercase());
        }
    }
    out.push((text, digits.parse().unwrap_or(0)));
    out
}

/// A reading a sensor could really give. Some Apple sensors report −9200 °C when idle.
fn plausible(celsius: f32) -> Option<f64> {
    let c = f64::from(celsius);
    (c.is_finite() && (-40.0..=150.0).contains(&c)).then_some(c)
}

/// What a temperature sensor measures, from its label: Apple's HID names, Linux hwmon's
/// `chip label` pairs, and common board names.
pub fn temperature_kind(label: &str) -> Kind {
    let l = label.to_ascii_lowercase();
    let has = |words: &[&str]| words.iter().any(|w| l.contains(w));
    if has(&["gpu", "amdgpu", "nouveau", "radeon", "edge", "junction"]) {
        Kind::Gpu
    } else if has(&["battery", "gas gauge", "bat0", "bat1"]) {
        Kind::Battery
    } else if has(&["nand", "nvme", "ssd", "drivetemp", "composite", "disk"]) {
        Kind::Disk
    } else if has(&["dimm", "memory", "dram", "spd5118", "jc42"]) {
        Kind::Memory
    } else if has(&[
        "tdie", "tctl", "tccd", "coretemp", "k10temp", "package", "cpu", "core ", "soc", "pacc",
        "eacc", "x86_pkg",
    ]) {
        Kind::Cpu
    } else if has(&[
        "acpitz",
        "pch",
        "board",
        "motherboard",
        "systin",
        "ambient",
        "tcal",
    ]) {
        Kind::Board
    } else {
        Kind::Other
    }
}

/// A label as the API shows it: trimmed, one line, at most `MAX_LABEL` characters.
pub fn label(s: &str) -> String {
    let one_line: String = s
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    one_line.trim().chars().take(MAX_LABEL).collect()
}

/// A process's file name from whatever the OS gave: a path or a bare name.
pub fn process_name(s: &str) -> String {
    let base = s.rsplit(['/', '\\']).next().unwrap_or(s);
    label(base)
}

/// Rounds to one decimal place.
pub fn round1(n: f64) -> f64 {
    (n * 10.0).round() / 10.0
}

fn capped<T>(list: Option<Vec<T>>) -> Option<Vec<T>> {
    list.map(|mut l| {
        l.truncate(MAX_ENTRIES);
        l
    })
}

pub fn sensors_json(sensors: Sensors, at: u64) -> Value {
    let sensors = Sensors {
        temperatures: capped(sensors.temperatures),
        fans: capped(sensors.fans),
        power: capped(sensors.power),
        batteries: capped(sensors.batteries),
    };
    let mut out = serde_json::to_value(sensors).unwrap_or_else(|_| json!({}));
    out["sampledAt"] = json!(at);
    out
}

pub fn gpu_json(gpus: Option<Vec<Gpu>>, at: u64) -> Value {
    let gpus = capped(gpus).map(|list| {
        list.into_iter()
            .map(|mut g| {
                if let Some(p) = g.processes.as_mut() {
                    p.sort_by_key(|a| std::cmp::Reverse(a.memory_bytes));
                    p.truncate(MAX_PROCESSES);
                }
                g
            })
            .collect::<Vec<_>>()
    });
    json!({ "sampledAt": at, "gpus": gpus })
}

/// The readings `/v1/system` lists under `missing`: each section this machine can't report.
pub fn missing(sensors: &Value, gpu: &Value) -> Vec<Value> {
    let mut out = vec![json!({ "reading": "disks.smart", "tool": "smartmontools" })];
    for section in ["temperatures", "fans", "power", "batteries"] {
        if sensors.get(section).is_none_or(Value::is_null) {
            out.push(json!({ "reading": format!("sensors.{section}"), "tool": Value::Null }));
        }
    }
    if gpu.get("gpus").is_none_or(Value::is_null) {
        out.push(json!({ "reading": "gpu", "tool": Value::Null }));
    }
    out
}

/// Reads sensors every 2 seconds and GPUs every second, each on its own thread, so a slow
/// reader only ages its own section and never holds up `/v1/live`. Fills both once before it
/// returns.
pub fn start(shared: &crate::sampler::Shared) {
    let mut sensors = Readers::new();
    let mut gpus = Readers::new();
    {
        let at = crate::now_ms();
        let mut s = shared.write().unwrap();
        s.sensors = sensors_json(sensors.sensors(), at);
        s.gpu = gpu_json(gpus.gpus(), at);
    }
    let shared_sensors = shared.clone();
    std::thread::Builder::new()
        .name("sensors".into())
        .spawn(move || {
            loop {
                std::thread::sleep(SENSORS_EVERY);
                let reading = sensors_json(sensors.sensors(), crate::now_ms());
                shared_sensors.write().unwrap().sensors = reading;
            }
        })
        .expect("sensors thread");
    let shared_gpu: Arc<RwLock<_>> = shared.clone();
    std::thread::Builder::new()
        .name("gpu".into())
        .spawn(move || {
            loop {
                std::thread::sleep(GPU_EVERY);
                let reading = gpu_json(gpus.gpus(), crate::now_ms());
                shared_gpu.write().unwrap().gpu = reading;
            }
        })
        .expect("gpu thread");
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(n: usize) -> Temperature {
        Temperature {
            label: format!("t{n}"),
            kind: Kind::Cpu,
            celsius: Some(40.0),
            critical_celsius: None,
        }
    }

    #[test]
    fn unknown_sections_are_null_and_empty_ones_are_lists() {
        let v = sensors_json(
            Sensors {
                batteries: Some(vec![]),
                ..Sensors::default()
            },
            5,
        );
        assert_eq!(v["temperatures"], Value::Null);
        assert_eq!(v["batteries"], json!([]));
        assert_eq!(v["sampledAt"], 5);
        assert_eq!(gpu_json(None, 5), json!({"sampledAt": 5, "gpus": null}));
    }

    #[test]
    fn lists_and_processes_are_capped() {
        let v = sensors_json(
            Sensors {
                temperatures: Some((0..500).map(temp).collect()),
                ..Sensors::default()
            },
            1,
        );
        assert_eq!(v["temperatures"].as_array().unwrap().len(), MAX_ENTRIES);
        let gpu = Gpu {
            vendor: Vendor::Nvidia,
            model: None,
            cores: None,
            utilization_percent: None,
            memory_used_bytes: None,
            memory_total_bytes: None,
            shared_memory: None,
            celsius: None,
            watts: None,
            processes: Some(
                (0..100)
                    .map(|i| GpuProcess {
                        name: format!("p{i}"),
                        memory_bytes: Some(i),
                    })
                    .collect(),
            ),
        };
        let v = gpu_json(Some(vec![gpu]), 1);
        let processes = v["gpus"][0]["processes"].as_array().unwrap();
        assert_eq!(processes.len(), MAX_PROCESSES);
        assert_eq!(processes[0]["name"], "p99", "the most memory first");
    }

    #[test]
    fn names_never_carry_a_path_or_a_second_line() {
        assert_eq!(
            process_name("/Applications/Foo.app/Contents/MacOS/Foo"),
            "Foo"
        );
        assert_eq!(
            process_name("C:\\Program Files\\Game\\game.exe"),
            "game.exe"
        );
        assert_eq!(process_name("python3"), "python3");
        assert_eq!(label("  CPU\nDie\t"), "CPU Die");
        assert_eq!(label(&"x".repeat(200)).len(), MAX_LABEL);
    }

    #[test]
    fn sensor_labels_map_to_kinds() {
        for (label, kind) in [
            ("PMU tdie3", Kind::Cpu),
            ("k10temp Tctl", Kind::Cpu),
            ("coretemp Package id 0", Kind::Cpu),
            ("amdgpu edge", Kind::Gpu),
            ("gas gauge battery", Kind::Battery),
            ("NAND CH0 temp", Kind::Disk),
            ("nvme Composite", Kind::Disk),
            ("spd5118 temp1", Kind::Memory),
            ("acpitz temp1", Kind::Board),
            ("PMU tcal", Kind::Board),
            ("mystery", Kind::Other),
        ] {
            assert_eq!(temperature_kind(label), kind, "{label}");
        }
    }

    #[test]
    fn labels_sort_by_their_numbers() {
        let mut l = vec!["PMU tdie10", "PMU tdie2", "NAND CH0 temp", "PMU tdie1"];
        l.sort_by_key(|s| natural(s));
        assert_eq!(l, ["NAND CH0 temp", "PMU tdie1", "PMU tdie2", "PMU tdie10"]);
    }

    #[test]
    fn impossible_readings_are_dropped() {
        assert_eq!(plausible(-9199.4), None);
        assert_eq!(plausible(f32::NAN), None);
        assert_eq!(plausible(400.0), None);
        assert_eq!(plausible(52.5), Some(52.5));
    }

    #[test]
    fn this_machine_reports_temperatures_and_batteries_where_supported() {
        let s = Readers::new().sensors();
        assert_eq!(s.temperatures.is_some(), !cfg!(target_os = "windows"));
        for t in s.temperatures.iter().flatten() {
            let c = t.celsius.unwrap();
            assert!((-40.0..=150.0).contains(&c), "{t:?}");
        }
        for b in s.batteries.iter().flatten() {
            assert!(
                b.percent.is_none_or(|p| (0.0..=100.0).contains(&p)),
                "{b:?}"
            );
        }
    }

    #[test]
    fn missing_lists_every_null_section() {
        let sensors = sensors_json(
            Sensors {
                temperatures: Some(vec![]),
                ..Sensors::default()
            },
            1,
        );
        let readings: Vec<String> = missing(&sensors, &gpu_json(None, 1))
            .iter()
            .map(|m| m["reading"].as_str().unwrap().to_string())
            .collect();
        assert_eq!(
            readings,
            [
                "disks.smart",
                "sensors.fans",
                "sensors.power",
                "sensors.batteries",
                "gpu"
            ]
        );
    }
}
