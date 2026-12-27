//! Use of CPU and memory of the system.

use windows::Win32::Foundation::FILETIME;
use windows::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
use windows::Win32::System::Threading::GetSystemTimes;

fn ticks(t: FILETIME) -> u64 {
    ((t.dwHighDateTime as u64) << 32) | t.dwLowDateTime as u64
}

#[derive(Default)]
pub struct CpuMeter {
    last: Option<(u64, u64)>,
}

impl CpuMeter {
    /// Percentage of use since the previous sample (the first one gives no value).
    pub fn sample(&mut self) -> Option<u32> {
        let (mut idle, mut kernel, mut user) =
            (FILETIME::default(), FILETIME::default(), FILETIME::default());
        unsafe { GetSystemTimes(Some(&mut idle), Some(&mut kernel), Some(&mut user)) }.ok()?;
        // The kernel time already includes the idle time.
        let idle = ticks(idle);
        let total = ticks(kernel) + ticks(user);
        let usage = self.last.and_then(|(last_idle, last_total)| {
            let dt = total.checked_sub(last_total)?;
            let di = idle.checked_sub(last_idle)?;
            (dt > 0).then(|| ((dt.saturating_sub(di)) * 100 / dt) as u32)
        });
        self.last = Some((idle, total));
        usage
    }
}

pub fn memory_load() -> Option<u32> {
    let mut status = MEMORYSTATUSEX {
        dwLength: size_of::<MEMORYSTATUSEX>() as u32,
        ..Default::default()
    };
    unsafe { GlobalMemoryStatusEx(&mut status) }.ok()?;
    Some(status.dwMemoryLoad)
}
