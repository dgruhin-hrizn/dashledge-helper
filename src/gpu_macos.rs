//! Apple GPUs from IOKit: each `IOAccelerator` service's `PerformanceStatistics`, which any user
//! may read, so the helper needs neither root nor `powermetrics`.
//!
//! Every IOKit handle is released on every path (`Object`), and every CF object comes back as a
//! `CFRetained`, which releases itself.

use objc2_core_foundation::{CFDictionary, CFNumber, CFRetained, CFString, CFType};
use objc2_io_kit::{
    IOIteratorNext, IOObjectRelease, IORegistryEntryCreateCFProperties,
    IOServiceGetMatchingServices, IOServiceMatching, io_object_t, kIOMainPortDefault,
};

use crate::hw::{Gpu, Vendor, label};

/// The most accelerators read in one pass.
const MAX_GPUS: usize = 8;

/// An IOKit handle, released when dropped.
struct Object(io_object_t);

impl Drop for Object {
    fn drop(&mut self) {
        if self.0 != 0 {
            IOObjectRelease(self.0);
        }
    }
}

/// `None` when IOKit can't be asked; an empty list when it answers with no GPU.
pub fn gpus(memory_total: Option<u64>) -> Option<Vec<Gpu>> {
    // SAFETY: a valid NUL-terminated class name.
    let matching = unsafe { IOServiceMatching(c"IOAccelerator".as_ptr()) }?;
    let mut iter: io_object_t = 0;
    // SAFETY: a mutable dictionary is a dictionary. The call consumes `matching` and writes the
    // iterator, which `Object` releases.
    let status = unsafe {
        IOServiceGetMatchingServices(
            kIOMainPortDefault,
            Some(CFRetained::cast_unchecked::<CFDictionary>(matching)),
            &mut iter,
        )
    };
    let iter = Object(iter);
    if status != 0 {
        return None;
    }
    let mut out = Vec::new();
    loop {
        let service = Object(IOIteratorNext(iter.0));
        if service.0 == 0 {
            break;
        }
        // Keep walking past the cap so every handle is released.
        if out.len() < MAX_GPUS
            && let Some(gpu) = read(&service, memory_total)
        {
            out.push(gpu);
        }
    }
    Some(out)
}

fn read(service: &Object, memory_total: Option<u64>) -> Option<Gpu> {
    let mut props = std::ptr::null_mut();
    // SAFETY: on success `props` holds a +1 dictionary, which `CFRetained` takes over.
    let status = unsafe { IORegistryEntryCreateCFProperties(service.0, &mut props, None, 0) };
    if status != 0 {
        return None;
    }
    let props: CFRetained<CFDictionary> =
        unsafe { CFRetained::from_raw(std::ptr::NonNull::new(props)?.cast()) };
    let stats =
        get(&props, "PerformanceStatistics").and_then(|v| v.downcast::<CFDictionary>().ok());
    let int = |d: &CFDictionary, key: &'static str| {
        get(d, key)
            .and_then(|v| v.downcast::<CFNumber>().ok())
            .and_then(|n| n.as_i64())
    };
    let model = get(&props, "model")
        .and_then(|v| v.downcast::<CFString>().ok())
        .map(|s| label(&s.to_string()))
        .filter(|s| !s.is_empty());
    let vendor = match model.as_deref() {
        Some(m) if m.starts_with("Apple") => Vendor::Apple,
        Some(m) if m.contains("AMD") || m.contains("Radeon") => Vendor::Amd,
        Some(m) if m.contains("Intel") => Vendor::Intel,
        Some(m) if m.contains("NVIDIA") => Vendor::Nvidia,
        _ => Vendor::Other,
    };
    let apple = vendor == Vendor::Apple;
    Some(Gpu {
        vendor,
        model,
        cores: int(&props, "gpu-core-count").and_then(|c| u32::try_from(c).ok()),
        utilization_percent: stats
            .as_deref()
            .and_then(|s| int(s, "Device Utilization %"))
            .map(|p| p.clamp(0, 100) as f64),
        memory_used_bytes: stats
            .as_deref()
            .and_then(|s| int(s, "In use system memory").or_else(|| int(s, "vramUsedBytes")))
            .and_then(|b| u64::try_from(b).ok()),
        // Apple silicon shares the machine's memory; a discrete card on an Intel Mac reports its
        // own VRAM elsewhere, which this reader leaves unknown.
        memory_total_bytes: if apple { memory_total } else { None },
        shared_memory: apple.then_some(true),
        celsius: None,
        watts: None,
        processes: None,
    })
}

fn get(d: &CFDictionary, key: &'static str) -> Option<CFRetained<CFType>> {
    let key = CFString::from_static_str(key);
    // SAFETY: an IOKit property dictionary has CFString keys and CF values.
    let d: &CFDictionary<CFString, CFType> = unsafe { d.cast_unchecked() };
    d.get(&key)
}

#[cfg(test)]
mod tests {
    #[test]
    fn this_mac_reports_its_gpu() {
        let gpus = super::gpus(Some(1 << 30)).expect("IOKit answers");
        // CI runners are virtual machines and may have no accelerator.
        for g in &gpus {
            if let Some(p) = g.utilization_percent {
                assert!((0.0..=100.0).contains(&p));
            }
            if g.vendor == crate::hw::Vendor::Apple {
                assert_eq!(g.shared_memory, Some(true));
                assert_eq!(g.memory_total_bytes, Some(1 << 30));
            }
        }
    }
}
