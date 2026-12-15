//! System info: memory, CPU, drives, admin rights.

use serde::Serialize;
use std::ptr::{null, null_mut};
use windows_sys::Win32::{
    Foundation::FILETIME,
    Storage::FileSystem::{GetDiskFreeSpaceExW, GetDriveTypeW, GetLogicalDrives, GetVolumeInformationW},
    System::{
        SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX},
        Threading::GetSystemTimes,
    },
    UI::Shell::{IsUserAnAdmin, ShellExecuteW},
};

pub fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// (total, available) physical memory in bytes.
pub fn mem_status() -> (u64, u64) {
    unsafe {
        let mut m: MEMORYSTATUSEX = std::mem::zeroed();
        m.dwLength = std::mem::size_of::<MEMORYSTATUSEX>() as u32;
        if GlobalMemoryStatusEx(&mut m) != 0 {
            (m.ullTotalPhys, m.ullAvailPhys)
        } else {
            (0, 0)
        }
    }
}

pub fn mem_pct() -> f32 {
    let (total, avail) = mem_status();
    if total == 0 {
        0.0
    } else {
        (total - avail) as f32 / total as f32 * 100.0
    }
}

/// Measures CPU use between two calls.
#[derive(Default)]
pub struct CpuSampler {
    prev: Option<(u64, u64)>, // (idle, total)
}

impl CpuSampler {
    pub fn sample(&mut self) -> f32 {
        let ft = |f: FILETIME| ((f.dwHighDateTime as u64) << 32) | f.dwLowDateTime as u64;
        let (mut idle, mut kernel, mut user) = unsafe { std::mem::zeroed::<(FILETIME, FILETIME, FILETIME)>() };
        if unsafe { GetSystemTimes(&mut idle, &mut kernel, &mut user) } == 0 {
            return 0.0;
        }
        let (idle, total) = (ft(idle), ft(kernel) + ft(user)); // kernel time includes idle
        let pct = match self.prev {
            Some((pi, pt)) if total > pt => {
                let busy = (total - pt).saturating_sub(idle - pi);
                busy as f32 / (total - pt) as f32 * 100.0
            }
            _ => 0.0,
        };
        self.prev = Some((idle, total));
        pct.clamp(0.0, 100.0)
    }
}

#[derive(Serialize)]
pub struct Drive {
    pub letter: String,
    pub label: String,
    pub removable: bool,
    pub total: u64,
    pub free: u64,
}

/// Fixed and removable drives with their free space.
pub fn drives() -> Vec<Drive> {
    let mask = unsafe { GetLogicalDrives() };
    let mut out = Vec::new();
    for i in 0..26u32 {
        if mask & (1 << i) == 0 {
            continue;
        }
        let letter = format!("{}:", (b'A' + i as u8) as char);
        let root = wide(&format!("{letter}\\"));
        let kind = unsafe { GetDriveTypeW(root.as_ptr()) };
        if kind != 3 && kind != 2 {
            continue; // 3 = fixed, 2 = removable
        }
        let (mut avail, mut total, mut free) = (0u64, 0u64, 0u64);
        if unsafe { GetDiskFreeSpaceExW(root.as_ptr(), &mut avail, &mut total, &mut free) } == 0 || total == 0 {
            continue;
        }
        let mut name = [0u16; 261];
        let ok = unsafe {
            GetVolumeInformationW(root.as_ptr(), name.as_mut_ptr(), name.len() as u32,
                null_mut(), null_mut(), null_mut(), null_mut(), 0)
        };
        let label = if ok != 0 {
            let len = name.iter().position(|&c| c == 0).unwrap_or(0);
            String::from_utf16_lossy(&name[..len])
        } else {
            String::new()
        };
        let label = if label.is_empty() {
            if kind == 2 { "USB Drive".into() } else { "Local Disk".into() }
        } else {
            label
        };
        out.push(Drive { letter, label, removable: kind == 2, total, free: avail });
    }
    out
}

pub fn is_admin() -> bool {
    unsafe { IsUserAnAdmin() != 0 }
}

/// Starts this exe again with admin rights (Windows asks the user). Ok(()) means it started.
pub fn relaunch_as_admin() -> Result<(), String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let verb = wide("runas");
    let file = wide(&exe.display().to_string());
    let params = wide("--after-restart");
    let r = unsafe { ShellExecuteW(null_mut(), verb.as_ptr(), file.as_ptr(), params.as_ptr(), null(), 1) };
    if r as isize > 32 {
        Ok(())
    } else {
        Err("Admin restart was cancelled.".into())
    }
}
