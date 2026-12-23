//! The host's reading: CPU busy share over the last seconds, the load
//! average of the last minute, free memory and free disk. Admission and the
//! heavy-command queue decide on nothing else of the host's.

use std::path::Path;
use std::time::{Duration, Instant};

pub use factorium_domain::start::Reading;

/// How long the CPU's busy share is read over, if its reader reads as often:
/// docs/adr/0059-the-heavy-queue-starts-by-learned-cost.md has the measure.
const WINDOW: Duration = Duration::from_secs(5);

/// The CPU's tick samples of the last [`WINDOW`], and the one before it.
#[derive(Default)]
pub struct Cpu {
    samples: std::collections::VecDeque<(Instant, Ticks)>,
}

pub fn read(cpu: &mut Cpu, data: &Path) -> Reading {
    let disk_free = disk(data).unwrap_or(0);
    let cores = std::thread::available_parallelism().map_or(1, |n| n.get()) as u64;
    let ((cpu_busy, over), load) = (cpu.busy(), load(cores).unwrap_or(0));
    let cpu_over_ms = over.max(WINDOW).as_millis() as i64;
    let (free, used) = memory();
    let (memory_free, memory_used_mib) = (free.unwrap_or(100), used.unwrap_or(0));
    Reading { cpu_busy, cpu_over_ms, cores, load, memory_free, memory_used_mib, disk_free }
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
    /// The busy share, in percent, and how long it is over. Unread ticks
    /// read as idle, as unread memory reads as free.
    fn busy(&mut self) -> (u64, Duration) {
        loop {
            let now = Instant::now();
            let Some(ticks) = Ticks::read() else { return (0, Duration::ZERO) };
            self.samples.push_back((now, ticks));
            while self.samples.len() > 2 && now.duration_since(self.samples[1].0) >= WINDOW {
                self.samples.pop_front();
            }
            let (from, first) = self.samples[0];
            let over = now.duration_since(from);
            match ticks.busy_since(first) {
                Some(busy) if over.as_millis() >= 250 => return (busy, over),
                // Ticks that stand still for a whole window are unread.
                None if over >= WINDOW => return (0, over),
                _ => std::thread::sleep(Duration::from_millis(300)),
            }
        }
    }
}

/// The CPUs' ticks since boot, summed over them.
#[derive(Clone, Copy, Debug)]
pub struct Ticks {
    pub busy: u64,
    /// The busy and the idle.
    pub total: u64,
}

impl Ticks {
    /// The ticks now; unread, none. Not `host_statistics`' sum: the kernel
    /// answers that from a snapshot it renews about once a second, so two
    /// reads 300 ms apart mostly see no tick.
    #[cfg(target_os = "macos")]
    #[allow(unsafe_code)]
    pub fn read() -> Option<Ticks> {
        unsafe extern "C" {
            fn mach_host_self() -> libc::mach_port_t;
            static mach_task_self_: libc::mach_port_t;
        }
        let (mut cpus, mut info, mut count) = (0, std::ptr::null_mut(), 0);
        // SAFETY: each out pointer is a live local of the type the call writes.
        let answered = unsafe {
            let flavor = libc::PROCESSOR_CPU_LOAD_INFO;
            libc::host_processor_info(mach_host_self(), flavor, &mut cpus, &mut info, &mut count)
        };
        if answered != libc::KERN_SUCCESS {
            return None;
        }
        // SAFETY: the kernel answered `cpus` processor_cpu_load_info at `info`.
        let loads = unsafe { std::slice::from_raw_parts(info.cast::<libc::processor_cpu_load_info>(), cpus as usize) };
        let sum = |s: libc::c_int| loads.iter().map(|l| u64::from(l.cpu_ticks[s as usize])).sum::<u64>();
        let busy = sum(libc::CPU_STATE_USER) + sum(libc::CPU_STATE_SYSTEM) + sum(libc::CPU_STATE_NICE);
        let total = busy + sum(libc::CPU_STATE_IDLE);
        // SAFETY: `info` is `count` integers the kernel allocated in this task, read for the last time above;
        // `mach_task_self_` is this task's port, set before main.
        unsafe { libc::vm_deallocate(mach_task_self_, info as usize, count as usize * size_of::<i32>()) };
        Some(Ticks { busy, total })
    }

    /// The ticks now; unread, none.
    #[cfg(not(target_os = "macos"))]
    pub fn read() -> Option<Ticks> {
        let stat = std::fs::read_to_string("/proc/stat").ok()?;
        let line = stat.lines().find(|l| l.starts_with("cpu "))?;
        let f: Vec<u64> = line.split_whitespace().skip(1).filter_map(|w| w.parse().ok()).collect();
        let idle = f.get(3)? + f.get(4).copied().unwrap_or(0);
        let total: u64 = f.iter().take(8).sum();
        Some(Ticks { busy: total.saturating_sub(idle), total })
    }

    /// The busy share since `earlier`, in percent; with no tick between
    /// them, none: that says nothing of how busy the CPU is.
    pub fn busy_since(self, earlier: Ticks) -> Option<u64> {
        let (busy, total) = (self.busy.saturating_sub(earlier.busy), self.total.saturating_sub(earlier.total));
        (busy.min(total) * 100 + total / 2).checked_div(total)
    }
}

#[cfg(target_os = "macos")]
fn memory() -> (Option<u64>, Option<u64>) {
    (memory_free(sysctl), memory_used_mib(sysctl, free_pages()))
}

/// Percent of memory available. A failed or short read tells nothing.
#[cfg(target_os = "macos")]
pub fn memory_free(read: impl FnOnce(&std::ffi::CStr, &mut [u8]) -> Option<usize>) -> Option<u64> {
    let mut level = [0; size_of::<libc::c_int>()];
    if read(c"kern.memorystatus_level", &mut level)? != level.len() {
        return None;
    }
    u64::try_from(libc::c_int::from_ne_bytes(level)).ok()
}

#[cfg(target_os = "macos")]
#[allow(unsafe_code)]
fn sysctl(name: &std::ffi::CStr, bytes: &mut [u8]) -> Option<usize> {
    let mut size = bytes.len();
    // SAFETY: sysctlbyname writes at most `size` bytes into `bytes`, and updates `size`.
    let read =
        unsafe { libc::sysctlbyname(name.as_ptr(), bytes.as_mut_ptr().cast(), &mut size, std::ptr::null_mut(), 0) };
    (read == 0).then_some(size)
}

/// Memory used, MiB: all but the `free` pages, given as their count and size.
/// A failed or short read tells nothing.
#[cfg(target_os = "macos")]
pub fn memory_used_mib(
    read: impl FnOnce(&std::ffi::CStr, &mut [u8]) -> Option<usize>,
    free: Option<(u64, u64)>,
) -> Option<u64> {
    let mut bytes = [0; size_of::<u64>()];
    if read(c"hw.memsize", &mut bytes)? != bytes.len() {
        return None;
    }
    let (pages, size) = free?;
    Some(u64::from_ne_bytes(bytes).saturating_sub(pages * size) >> 20)
}

/// The host's free pages and the size of one, bytes.
#[cfg(target_os = "macos")]
#[allow(unsafe_code)]
fn free_pages() -> Option<(u64, u64)> {
    unsafe extern "C" {
        fn mach_host_self() -> libc::mach_port_t;
    }
    let mut info: libc::vm_statistics64 = unsafe { std::mem::zeroed() };
    let mut count = libc::HOST_VM_INFO64_COUNT;
    // SAFETY: host_statistics64 writes at most `count` integers into `info`, a vm_statistics64 of that size.
    let answered =
        unsafe { libc::host_statistics64(mach_host_self(), libc::HOST_VM_INFO64, (&raw mut info).cast(), &mut count) };
    // SAFETY: vm_page_size is the kernel's page size, set before main.
    let size = unsafe { libc::vm_page_size } as u64;
    (answered == libc::KERN_SUCCESS).then(|| (u64::from(info.free_count), size))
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
fn disk(path: &Path) -> Option<u64> {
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
    Some(s.f_bavail as u64 * block)
}
