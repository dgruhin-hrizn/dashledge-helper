//! Linux readings from sysfs: GPUs under `/sys/class/drm`, fans and power under
//! `/sys/class/hwmon`. Every reader takes the sysfs root, so tests run against a recorded tree.
//!
//! All of this is world-readable and works inside the systemd unit's sandbox
//! (`ProtectKernelTunables` makes `/sys` read-only, which is all the helper needs).

use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};

use crate::hw::{Fan, Gpu, MAX_ENTRIES, Power, Vendor, label, round1, temperature_kind};
use crate::nvidia_smi;

const NVIDIA: &str = "0x10de";
const AMD: &str = "0x1002";
const INTEL: &str = "0x8086";

fn text(p: &Path) -> Option<String> {
    let s = fs::read_to_string(p).ok()?;
    let s = s.trim();
    (!s.is_empty()).then(|| s.to_string())
}

fn number(p: &Path) -> Option<f64> {
    text(p)?.parse::<f64>().ok().filter(|n| n.is_finite())
}

/// The entries of a folder, sorted, at most `MAX_ENTRIES * 4` of them.
fn entries(dir: &Path) -> Vec<PathBuf> {
    let mut list: Vec<PathBuf> = match fs::read_dir(dir) {
        Ok(r) => r
            .flatten()
            .take(MAX_ENTRIES * 4)
            .map(|e| e.path())
            .collect(),
        Err(_) => Vec::new(),
    };
    list.sort();
    list
}

struct Card {
    bus: String,
    vendor: Vendor,
    device: PathBuf,
}

/// The GPUs sysfs knows, one per PCI device. Virtual display adapters (QEMU, virtio, VMware)
/// have other vendor IDs and are left out, so a VM doesn't report a GPU it doesn't have.
fn cards(root: &Path) -> Vec<Card> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for path in entries(&root.join("class/drm")) {
        let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
        let is_card = name
            .strip_prefix("card")
            .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()));
        if !is_card {
            continue;
        }
        let device = path.join("device");
        let Some(bus) = fs::canonicalize(&device).ok().and_then(|d| {
            d.file_name()
                .map(|n| n.to_string_lossy().to_ascii_lowercase())
        }) else {
            continue;
        };
        let vendor = match text(&device.join("vendor")).as_deref() {
            Some(NVIDIA) => Vendor::Nvidia,
            Some(AMD) => Vendor::Amd,
            Some(INTEL) => Vendor::Intel,
            _ => continue,
        };
        if seen.insert(bus.clone()) {
            out.push(Card {
                bus,
                vendor,
                device,
            });
        }
    }
    out
}

fn unread(vendor: Vendor) -> Gpu {
    Gpu {
        vendor,
        model: None,
        cores: None,
        utilization_percent: None,
        memory_used_bytes: None,
        memory_total_bytes: None,
        shared_memory: None,
        celsius: None,
        watts: None,
        processes: None,
    }
}

/// An AMD GPU from amdgpu's own files: load, VRAM, and its hwmon's edge temperature and power.
fn amd(device: &Path) -> Gpu {
    let hwmon = entries(&device.join("hwmon")).into_iter().next();
    let from_hwmon = |file: &str| hwmon.as_ref().and_then(|h| number(&h.join(file)));
    Gpu {
        model: text(&device.join("product_name")).map(|n| label(&n)),
        utilization_percent: number(&device.join("gpu_busy_percent")).map(|p| p.clamp(0.0, 100.0)),
        memory_used_bytes: number(&device.join("mem_info_vram_used")).map(|b| b as u64),
        memory_total_bytes: number(&device.join("mem_info_vram_total")).map(|b| b as u64),
        celsius: from_hwmon("temp1_input").map(|m| round1(m / 1000.0)),
        watts: from_hwmon("power1_average")
            .or_else(|| from_hwmon("power1_input"))
            .map(|uw| round1(uw / 1_000_000.0)),
        ..unread(Vendor::Amd)
    }
}

/// NVIDIA GPUs from `nvidia-smi`, AMD GPUs from sysfs, and the rest listed with what's known.
/// NVIDIA cards `nvidia-smi` didn't answer for still appear, with empty readings. Discrete
/// vendors come first, so a plugin that shows one GPU shows the one doing the work.
pub fn gpus(root: &Path, nvidia: &mut nvidia_smi::Nvidia) -> Vec<Gpu> {
    let mut list: Vec<(Vendor, Gpu)> = Vec::new();
    let mut covered = HashSet::new();
    for r in nvidia.read().unwrap_or_default() {
        covered.insert(r.bus);
        list.push((Vendor::Nvidia, r.gpu));
    }
    for card in cards(root) {
        let gpu = match card.vendor {
            Vendor::Nvidia if covered.contains(&card.bus) => continue,
            Vendor::Amd => amd(&card.device),
            v => unread(v),
        };
        list.push((card.vendor, gpu));
    }
    let rank = |v: &Vendor| match v {
        Vendor::Nvidia => 0,
        Vendor::Amd => 1,
        Vendor::Intel => 2,
        _ => 3,
    };
    list.sort_by_key(|(v, _)| rank(v));
    list.into_iter().map(|(_, g)| g).take(MAX_ENTRIES).collect()
}

/// Numbered inputs in a hwmon folder (`fan1_input` → 1), in order.
fn inputs(dir: &Path, prefix: &str, suffix: &str) -> Vec<u32> {
    let mut n: Vec<u32> = entries(dir)
        .iter()
        .filter_map(|p| {
            p.file_name()?
                .to_str()?
                .strip_prefix(prefix)?
                .strip_suffix(suffix)?
                .parse()
                .ok()
        })
        .collect();
    n.sort_unstable();
    n.dedup();
    n
}

fn chips(root: &Path) -> Vec<(String, PathBuf)> {
    entries(&root.join("class/hwmon"))
        .into_iter()
        .map(|d| (text(&d.join("name")).unwrap_or_default(), d))
        .collect()
}

/// Fans that report a speed. A fan reading 0 rpm is stopped (many stop when cool), not missing.
pub fn fans(root: &Path) -> Vec<Fan> {
    let mut out = Vec::new();
    for (chip, dir) in chips(root) {
        for n in inputs(&dir, "fan", "_input") {
            let file = |f: &str| dir.join(format!("fan{n}_{f}"));
            out.push(Fan {
                label: label(&text(&file("label")).unwrap_or_else(|| format!("{chip} fan {n}"))),
                rpm: number(&file("input")).filter(|r| *r >= 0.0),
                min_rpm: number(&file("min")).filter(|r| *r > 0.0),
                max_rpm: number(&file("max")).filter(|r| *r > 0.0),
            });
        }
    }
    out.truncate(MAX_ENTRIES);
    out
}

/// Power draw where a chip reports it (amdgpu, some CPUs and boards), in watts.
pub fn power(root: &Path) -> Vec<Power> {
    let mut out = Vec::new();
    for (chip, dir) in chips(root) {
        let mut ns = inputs(&dir, "power", "_average");
        ns.extend(inputs(&dir, "power", "_input"));
        ns.sort_unstable();
        ns.dedup();
        for n in ns {
            let file = |f: &str| dir.join(format!("power{n}_{f}"));
            let watts = number(&file("average"))
                .or_else(|| number(&file("input")))
                .filter(|w| *w >= 0.0)
                .map(|uw| round1(uw / 1_000_000.0));
            let name = text(&file("label")).unwrap_or_else(|| chip.clone());
            out.push(Power {
                kind: temperature_kind(&format!("{chip} {name}")),
                label: label(&name),
                watts,
            });
        }
    }
    out.truncate(MAX_ENTRIES);
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;

    fn write(root: &Path, rel: &str, body: &str) {
        let p = root.join(rel);
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(p, format!("{body}\n")).unwrap();
    }

    /// A machine with an Intel iGPU, an AMD card, an NVIDIA card and a VM's virtual adapter.
    fn tree() -> tempfile::TempDir {
        let t = tempfile::tempdir().unwrap();
        let r = t.path();
        for (card, bus, vendor) in [
            ("card0", "0000:00:02.0", "0x8086"),
            ("card1", "0000:03:00.0", "0x1002"),
            ("card2", "0000:01:00.0", "0x10de"),
            ("card3", "0000:00:01.0", "0x1234"),
        ] {
            write(r, &format!("devices/{bus}/vendor"), vendor);
            fs::create_dir_all(r.join(format!("class/drm/{card}"))).unwrap();
            symlink(
                r.join(format!("devices/{bus}")),
                r.join(format!("class/drm/{card}/device")),
            )
            .unwrap();
            fs::create_dir_all(r.join(format!("class/drm/{card}-DP-1"))).unwrap();
        }
        let amd = "devices/0000:03:00.0";
        write(r, &format!("{amd}/gpu_busy_percent"), "42");
        write(r, &format!("{amd}/mem_info_vram_used"), "1073741824");
        write(r, &format!("{amd}/mem_info_vram_total"), "17163091968");
        write(r, &format!("{amd}/hwmon/hwmon3/temp1_input"), "51000");
        write(r, &format!("{amd}/hwmon/hwmon3/power1_average"), "87000000");
        write(r, "class/hwmon/hwmon0/name", "nct6798");
        write(r, "class/hwmon/hwmon0/fan1_input", "1180");
        write(r, "class/hwmon/hwmon0/fan1_min", "0");
        write(r, "class/hwmon/hwmon0/fan2_input", "0");
        write(r, "class/hwmon/hwmon0/fan2_label", "Pump");
        write(r, "class/hwmon/hwmon1/name", "amdgpu");
        write(r, "class/hwmon/hwmon1/power1_average", "87000000");
        write(r, "class/hwmon/hwmon1/power1_label", "PPT");
        write(r, "class/hwmon/hwmon2/name", "coretemp");
        write(r, "class/hwmon/hwmon2/temp1_input", "40000");
        t
    }

    #[test]
    fn gpus_come_from_sysfs_without_nvidia_smi() {
        let t = tree();
        let list = gpus(t.path(), &mut nvidia_smi::Nvidia::without_tool());
        let vendors: Vec<Vendor> = list.iter().map(|g| g.vendor).collect();
        // The NVIDIA card is listed with empty readings; the QEMU adapter is left out.
        assert_eq!(vendors, [Vendor::Nvidia, Vendor::Amd, Vendor::Intel]);
        assert_eq!(list[0].utilization_percent, None);
        let a = &list[1];
        assert_eq!(a.utilization_percent, Some(42.0));
        assert_eq!(a.memory_used_bytes, Some(1 << 30));
        assert_eq!(a.celsius, Some(51.0));
        assert_eq!(a.watts, Some(87.0));
    }

    #[test]
    fn fans_and_power_come_from_hwmon() {
        let t = tree();
        let f = fans(t.path());
        assert_eq!(f.len(), 2);
        assert_eq!(f[0].label, "nct6798 fan 1");
        assert_eq!((f[0].rpm, f[0].min_rpm), (Some(1180.0), None));
        assert_eq!((f[1].label.as_str(), f[1].rpm), ("Pump", Some(0.0)));
        let p = power(t.path());
        assert_eq!(p.len(), 1);
        assert_eq!(
            (p[0].label.as_str(), p[0].kind, p[0].watts),
            ("PPT", crate::hw::Kind::Gpu, Some(87.0))
        );
    }

    #[test]
    fn an_empty_tree_reads_as_nothing() {
        let t = tempfile::tempdir().unwrap();
        assert!(fans(t.path()).is_empty());
        assert!(power(t.path()).is_empty());
        assert!(gpus(t.path(), &mut nvidia_smi::Nvidia::without_tool()).is_empty());
    }
}
