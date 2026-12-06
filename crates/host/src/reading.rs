//! The host's reading: CPU busy share over the last minute, the load
//! average of the last minute, free memory and free disk. Admission and the
//! heavy-command queue decide on nothing else.

use std::path::Path;
use std::time::Instant;

use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Reading {
    /// Percent of the CPU busy, over up to the last minute.
    pub cpu_busy: u64,
    /// The load average of the last minute, in percent of the cores: what
    /// waits for a core shows here, past the 100% the busy share stops at.
    pub load: u64,
    /// Percent of memory free.
    pub memory_free: u64,
    /// Memory used, MiB: all but the free pages, as top's `PhysMem used`
    /// says it; unread, 0.
    pub memory_used_mib: u64,
    /// Bytes free on the disk factorium keeps its data on.
    pub disk_free: u64,
    /// Bytes on that disk.
    pub disk_total: u64,
}

/// The CPU's tick samples of the last minute.
#[derive(Default)]
pub struct Cpu {
    samples: std::collections::VecDeque<(Instant, u64, u64)>,
}

pub fn read(cpu: &mut Cpu, data: &Path) -> Reading {
    let (disk_free, disk_total) = disk(data).unwrap_or((0, 0));
    let (cpu_busy, load) = (cpu.busy(), load().unwrap_or(0));
    let (memory_free, memory_used_mib) = (memory_free().unwrap_or(100), memory_used_mib().unwrap_or(0));
    Reading { cpu_busy, load, memory_free, memory_used_mib, disk_free, disk_total }
}

/// The last minute's load average, in percent of the cores; unread, none.
#[allow(unsafe_code)]
fn load() -> Option<u64> {
    let mut avg = [0f64; 1];
    // SAFETY: getloadavg writes at most the 1 sample asked for into `avg`.
    if unsafe { libc::getloadavg(avg.as_mut_ptr(), 1) } != 1 {
        return None;
    }
    let cores = std::thread::available_parallelism().map_or(1, |n| n.get()) as f64;
    Some((avg[0] * 100.0 / cores).round() as u64)
}

impl Cpu {
    fn busy(&mut self) -> u64 {
        let now = Instant::now();
        // Unread ticks (never seen) read as idle, as unread memory reads as free.
        let (busy, total) = ticks().unwrap_or_default();
        self.samples.push_back((now, busy, total));
        while self.samples.len() > 2 && now.duration_since(self.samples[1].0).as_secs() >= 60 {
            self.samples.pop_front();
        }
        if self.samples.len() < 2 || now.duration_since(self.samples[0].0).as_millis() < 250 {
            std::thread::sleep(std::time::Duration::from_millis(300));
            return self.busy();
        }
        let (_, b0, t0) = self.samples[0];
        let (db, dt) = (busy.saturating_sub(b0), total.saturating_sub(t0));
        (db.min(dt) * 100 + dt / 2).checked_div(dt).unwrap_or(0)
    }
}

#[cfg(target_os = "macos")]
#[allow(unsafe_code)]
fn ticks() -> Option<(u64, u64)> {
    unsafe extern "C" {
        fn mach_host_self() -> libc::mach_port_t;
    }
    let mut info = libc::host_cpu_load_info { cpu_ticks: [0; libc::CPU_STATE_MAX as usize] };
    let mut count = libc::HOST_CPU_LOAD_INFO_COUNT;
    // SAFETY: host_statistics writes at most `count` integers into `info`,
    // which is a host_cpu_load_info of that size.
    let answered = unsafe {
        libc::host_statistics(mach_host_self(), libc::HOST_CPU_LOAD_INFO, (&raw mut info).cast(), &mut count)
    };
    if answered != libc::KERN_SUCCESS {
        return None;
    }
    let tick = |s: libc::c_int| u64::from(info.cpu_ticks[s as usize]);
    let busy = tick(libc::CPU_STATE_USER) + tick(libc::CPU_STATE_SYSTEM) + tick(libc::CPU_STATE_NICE);
    Some((busy, busy + tick(libc::CPU_STATE_IDLE)))
}

#[cfg(not(target_os = "macos"))]
fn ticks() -> Option<(u64, u64)> {
    let stat = std::fs::read_to_string("/proc/stat").ok()?;
    let line = stat.lines().find(|l| l.starts_with("cpu "))?;
    let f: Vec<u64> = line.split_whitespace().skip(1).filter_map(|w| w.parse().ok()).collect();
    let idle = f.get(3)? + f.get(4).copied().unwrap_or(0);
    let total: u64 = f.iter().take(8).sum();
    Some((total.saturating_sub(idle), total))
}

#[cfg(target_os = "macos")]
fn memory_free() -> Option<u64> {
    crate::shell::output("sysctl", &["-n", "kern.memorystatus_level"]).ok()?.trim().parse().ok()
}

#[cfg(not(target_os = "macos"))]
fn memory_free() -> Option<u64> {
    let info = std::fs::read_to_string("/proc/meminfo").ok()?;
    let field = |name: &str| -> Option<u64> {
        info.lines().find(|l| l.starts_with(name))?.split_whitespace().nth(1)?.parse().ok()
    };
    let (available, total) = (field("MemAvailable:")?, field("MemTotal:")?);
    (total > 0).then(|| available * 100 / total)
}

#[cfg(target_os = "macos")]
#[allow(unsafe_code)]
fn memory_used_mib() -> Option<u64> {
    unsafe extern "C" {
        fn mach_host_self() -> libc::mach_port_t;
    }
    let (mut total, mut size) = (0u64, std::mem::size_of::<u64>());
    // SAFETY: hw.memsize is a u64, written into `total` of `size` bytes.
    let read = unsafe {
        libc::sysctlbyname(c"hw.memsize".as_ptr(), (&raw mut total).cast(), &mut size, std::ptr::null_mut(), 0)
    };
    let mut info: libc::vm_statistics64 = unsafe { std::mem::zeroed() };
    let mut count = libc::HOST_VM_INFO64_COUNT;
    // SAFETY: host_statistics64 writes at most `count` integers into `info`, a vm_statistics64 of that size.
    let answered =
        unsafe { libc::host_statistics64(mach_host_self(), libc::HOST_VM_INFO64, (&raw mut info).cast(), &mut count) };
    if read != 0 || answered != libc::KERN_SUCCESS {
        return None;
    }
    // SAFETY: vm_page_size is the kernel's page size, set before main.
    let page = unsafe { libc::vm_page_size } as u64;
    Some(total.saturating_sub(u64::from(info.free_count) * page) >> 20)
}

#[cfg(not(target_os = "macos"))]
fn memory_used_mib() -> Option<u64> {
    let info = std::fs::read_to_string("/proc/meminfo").ok()?;
    let field = |name: &str| -> Option<u64> {
        info.lines().find(|l| l.starts_with(name))?.split_whitespace().nth(1)?.parse().ok()
    };
    Some(field("MemTotal:")?.saturating_sub(field("MemFree:")?) >> 10)
}

#[allow(unsafe_code)]
fn disk(path: &Path) -> Option<(u64, u64)> {
    let mut at = path;
    while !at.exists() {
        at = at.parent()?;
    }
    let c = std::ffi::CString::new(at.as_os_str().as_encoded_bytes()).ok()?;
    let mut s: libc::statvfs = unsafe { std::mem::zeroed() };
    // SAFETY: `c` is a NUL-terminated path and `s` a statvfs to fill.
    if unsafe { libc::statvfs(c.as_ptr(), &mut s) } != 0 {
        return None;
    }
    let block = s.f_frsize as u64;
    Some((s.f_bavail as u64 * block, s.f_blocks as u64 * block))
}
