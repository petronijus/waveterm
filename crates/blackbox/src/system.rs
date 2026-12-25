//! Facts about the computer.

use crate::report::System;

pub fn describe() -> System {
    System {
        name: name(),
        version: version(),
        arch: std::env::consts::ARCH.into(),
        processors: std::thread::available_parallelism().map_or(1, usize::from),
        memory_mb: memory_mb(),
    }
}

fn name() -> String {
    match std::env::consts::OS {
        "macos" => "macOS".into(),
        "windows" => "Windows".into(),
        "linux" => linux_release("NAME").unwrap_or_else(|| "Linux".into()),
        other => other.into(),
    }
}

fn linux_release(key: &str) -> Option<String> {
    let release = std::fs::read_to_string("/etc/os-release").ok()?;
    let value = release.lines().find_map(|line| line.strip_prefix(key)?.strip_prefix('='))?;
    Some(value.trim_matches('"').to_owned())
}

#[cfg(target_os = "macos")]
mod asked {
    use std::ffi::CStr;
    use std::mem::MaybeUninit;

    pub fn text(name: &CStr) -> Option<String> {
        let mut value = vec![0u8; 256];
        let mut size = value.len();
        // SAFETY: the buffer has the size it is told.
        let result =
            unsafe { libc::sysctlbyname(name.as_ptr(), value.as_mut_ptr().cast(), &mut size, std::ptr::null_mut(), 0) };
        value.truncate(size);
        (result == 0).then(|| String::from_utf8_lossy(&value).trim_end_matches('\0').to_owned())
    }

    /// `T` has to be plain data that is valid whatever its bytes are.
    pub unsafe fn number<T>(name: &CStr) -> Option<T> {
        let mut value = MaybeUninit::<T>::zeroed();
        let mut size = size_of::<T>();
        // SAFETY: the buffer has the size it is told, and is read only when
        // all of it was filled.
        unsafe {
            let result =
                libc::sysctlbyname(name.as_ptr(), value.as_mut_ptr().cast(), &mut size, std::ptr::null_mut(), 0);
            (result == 0 && size == size_of::<T>()).then(|| value.assume_init())
        }
    }
}

#[cfg(target_os = "macos")]
fn version() -> String {
    let version = asked::text(c"kern.osproductversion").unwrap_or_default();
    let build = asked::text(c"kern.osversion").unwrap_or_default();
    format!("{version} ({build})")
}

#[cfg(not(target_os = "macos"))]
fn version() -> String {
    let kernel = sysinfo::System::kernel_version().unwrap_or_default();
    let version = sysinfo::System::os_version().unwrap_or_default();
    format!("{version} (kernel {kernel})").trim_start().to_owned()
}

#[cfg(target_os = "macos")]
fn memory_mb() -> u64 {
    // SAFETY: it is a number.
    unsafe { asked::number::<u64>(c"hw.memsize") }.unwrap_or_default() >> 20
}

#[cfg(not(target_os = "macos"))]
fn memory_mb() -> u64 {
    let mut system = sysinfo::System::new();
    system.refresh_memory();
    system.total_memory() >> 20
}

/// How much of the computer is taken: load for each processor, and megabytes
/// of memory that had to go to the disk. A slow program on a computer that is
/// out of memory is no fault of the program.
#[cfg(target_os = "macos")]
pub fn strain() -> (f32, u64) {
    let mut load = [0f64; 3];
    // SAFETY: there is room for as many as it is told.
    unsafe { libc::getloadavg(load.as_mut_ptr(), 3) };
    // SAFETY: the structure consists of numbers.
    let swap = unsafe { asked::number::<libc::xsw_usage>(c"vm.swapusage") };
    (per_processor(load[0]), swap.map_or(0, |swap| swap.xsu_used >> 20))
}

#[cfg(not(target_os = "macos"))]
pub fn strain() -> (f32, u64) {
    let mut system = sysinfo::System::new();
    system.refresh_memory_specifics(sysinfo::MemoryRefreshKind::nothing().with_swap());
    (per_processor(sysinfo::System::load_average().one), system.used_swap() >> 20)
}

fn per_processor(load: f64) -> f32 {
    (load / std::thread::available_parallelism().map_or(1, usize::from) as f64) as f32
}

#[cfg(unix)]
pub fn host() -> Option<String> {
    let mut name = vec![0u8; 256];
    // SAFETY: the buffer has the size it is told.
    let result = unsafe { libc::gethostname(name.as_mut_ptr().cast(), name.len()) };
    let end = name.iter().position(|&byte| byte == 0)?;
    // The part after the first dot belongs to the network.
    let name = String::from_utf8_lossy(&name[..end]).split('.').next()?.to_owned();
    (result == 0).then_some(name)
}

#[cfg(windows)]
pub fn host() -> Option<String> {
    std::env::var("COMPUTERNAME").ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_computer_is_described() {
        let system = describe();
        assert!(!system.name.is_empty() && system.version.chars().any(|c| c.is_ascii_digit()), "{system:?}");
        assert!(system.processors > 0 && system.memory_mb > 500, "{system:?}");
        assert!(host().is_some());
        assert!(strain().0 >= 0.0);
    }
}
