//! The host's reading: CPU busy share over the last seconds, the load
//! average of the last minute, free memory and free disk. Admission and the
//! heavy-command queue decide on nothing else of the host's.

use std::path::Path;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Reading {
    /// Percent of the CPU busy, over [`WINDOW`] where its reader has read for that long.
    pub cpu_busy: u64,
    /// How long before it was read the window `cpu_busy` is over may have
    /// begun, ms, [`WINDOW`] at least: a command started since is not yet
    /// read as it will run.
    pub cpu_over_ms: i64,
    /// The host's cores.
    pub cores: u64,
    /// The load average of the last minute, in percent of the cores.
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

/// How long the CPU's busy share is read over, if its reader reads as often:
/// docs/adr/0059-the-heavy-queue-starts-by-learned-cost.md has the measure.
const WINDOW: Duration = Duration::from_secs(5);

/// The CPU's tick samples of the last [`WINDOW`], and the one before it.
#[derive(Default)]
pub struct Cpu {
    samples: std::collections::VecDeque<(Instant, u64, u64)>,
}

pub fn read(cpu: &mut Cpu, data: &Path) -> Reading {
    let (disk_free, disk_total) = disk(data).unwrap_or((0, 0));
    let cores = std::thread::available_parallelism().map_or(1, |n| n.get()) as u64;
    let ((cpu_busy, over), load) = (cpu.busy(), load(cores).unwrap_or(0));
    let cpu_over_ms = over.max(WINDOW).as_millis() as i64;
    let (free, used) = memory();
    let (memory_free, memory_used_mib) = (free.unwrap_or(100), used.unwrap_or(0));
    Reading { cpu_busy, cpu_over_ms, cores, load, memory_free, memory_used_mib, disk_free, disk_total }
}

/// The last minute's load average, in percent of `cores`; unread, none.
#[allow(unsafe_code)]
fn load(cores: u64) -> Option<u64> {
    let mut avg = [0f64; 1];
    // SAFETY: getloadavg writes at most the 1 sample asked for into `avg`.
    if unsafe { libc::getloadavg(avg.as_mut_ptr(), 1) } != 1 {
        return None;
    }
    Some((avg[0] * 100.0 / cores as f64).round() as u64)
}

impl Cpu {
    /// The busy share, in percent, and how long it is over.
    fn busy(&mut self) -> (u64, Duration) {
        let now = Instant::now();
        // Unread ticks (never seen) read as idle, as unread memory reads as free.
        let (busy, total) = ticks().unwrap_or_default();
        self.samples.push_back((now, busy, total));
        while self.samples.len() > 2 && now.duration_since(self.samples[1].0) >= WINDOW {
            self.samples.pop_front();
        }
        if self.samples.len() < 2 || now.duration_since(self.samples[0].0).as_millis() < 250 {
            std::thread::sleep(std::time::Duration::from_millis(300));
            return self.busy();
        }
        let (from, b0, t0) = self.samples[0];
        let (db, dt) = (busy.saturating_sub(b0), total.saturating_sub(t0));
        ((db.min(dt) * 100 + dt / 2).checked_div(dt).unwrap_or(0), now.duration_since(from))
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
fn memory() -> (Option<u64>, Option<u64>) {
    (memory_free(), memory_used_mib())
}

#[cfg(target_os = "macos")]
fn memory_free() -> Option<u64> {
    crate::shell::output("sysctl", &["-n", "kern.memorystatus_level"]).ok()?.trim().parse().ok()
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
    // SAFETY: vm_page_size is the kernel's page size, set before main.
    let free = u64::from(info.free_count) * unsafe { libc::vm_page_size } as u64;
    (read == 0 && answered == libc::KERN_SUCCESS).then(|| total.saturating_sub(free) >> 20)
}

/// Percent of memory available, and memory used (all but the free), MiB: /proc/meminfo's, read once.
#[cfg(not(target_os = "macos"))]
fn memory() -> (Option<u64>, Option<u64>) {
    let info = std::fs::read_to_string("/proc/meminfo").unwrap_or_default();
    let field = |name: &str| -> Option<u64> {
        info.lines().find(|l| l.starts_with(name))?.split_whitespace().nth(1)?.parse().ok()
    };
    let (total, available, free) = (field("MemTotal:"), field("MemAvailable:"), field("MemFree:"));
    let free_pct = total.filter(|t| *t > 0).zip(available).map(|(t, a)| a * 100 / t);
    (free_pct, total.zip(free).map(|(t, f)| t.saturating_sub(f) >> 10))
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
