//! Game booster pieces: timer resolution, power plan, process priority,
//! running-game detection and a DPC / interrupt latency monitor.

use crate::sys::wide;
use std::{os::windows::process::CommandExt, process::Command};
use windows_sys::Win32::{
    Foundation::{CloseHandle, INVALID_HANDLE_VALUE},
    System::{
        Diagnostics::ToolHelp::{CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS},
        Performance::{PdhAddEnglishCounterW, PdhCollectQueryData, PdhGetFormattedCounterValue, PdhOpenQueryW, PDH_FMT_COUNTERVALUE, PDH_FMT_DOUBLE},
        Threading::{OpenProcess, SetPriorityClass, HIGH_PRIORITY_CLASS, PROCESS_SET_INFORMATION},
    },
};

const NO_WINDOW: u32 = 0x0800_0000;

#[link(name = "ntdll")]
extern "system" {
    fn NtSetTimerResolution(desired: u32, set: u8, current: *mut u32) -> i32;
    fn NtQueryTimerResolution(min: *mut u32, max: *mut u32, current: *mut u32) -> i32;
}

/// Popular games, matched by process name (lower case).
pub const DEFAULT_GAMES: &[&str] = &[
    "cs2.exe", "valorant-win64-shipping.exe", "fortniteclient-win64-shipping.exe", "r5apex.exe",
    "r5apex_dx12.exe", "cod.exe", "gta5.exe", "gta5_enhanced.exe", "rocketleague.exe", "overwatch.exe",
    "league of legends.exe", "dota2.exe", "robloxplayerbeta.exe", "rainbowsix.exe", "tslgame.exe",
    "eldenring.exe", "cyberpunk2077.exe", "rustclient.exe", "destiny2.exe", "marvel-win64-shipping.exe",
    "fc25.exe", "fc26.exe", "minecraft.windows.exe",
];

// ---------- timer resolution ----------

/// (current, best possible) timer resolution in milliseconds.
pub fn timer_now() -> (f32, f32) {
    let (mut min, mut max, mut cur) = (0u32, 0u32, 0u32);
    unsafe { NtQueryTimerResolution(&mut min, &mut max, &mut cur) };
    // "max" is the finest resolution (smallest number), in 100 ns units.
    (cur as f32 / 10_000.0, max as f32 / 10_000.0)
}

/// Holds a timer request for as long as this app runs. `None` releases it.
pub fn set_timer(units_100ns: Option<u32>) {
    use std::sync::atomic::{AtomicU32, Ordering};
    static HELD: AtomicU32 = AtomicU32::new(0);
    let mut cur = 0u32;
    let held = HELD.swap(0, Ordering::SeqCst);
    unsafe {
        if held != 0 {
            NtSetTimerResolution(held, 0, &mut cur);
        }
        if let Some(u) = units_100ns {
            NtSetTimerResolution(u, 1, &mut cur);
            HELD.store(u, Ordering::SeqCst);
        }
    }
}

// ---------- power plan ----------

fn powercfg(args: &[&str]) -> String {
    Command::new("powercfg")
        .args(args)
        .creation_flags(NO_WINDOW)
        .output()
        .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
        .unwrap_or_default()
}

fn find_guid(s: &str) -> Option<String> {
    s.split(|c: char| !(c.is_ascii_hexdigit() || c == '-'))
        .find(|w| w.len() == 36 && w.matches('-').count() == 4)
        .map(str::to_string)
}

pub fn active_plan() -> Option<String> {
    find_guid(&powercfg(&["/getactivescheme"]))
}

/// Switches to Ultimate Performance if it exists, else High performance.
pub fn set_fast_plan() {
    let list = powercfg(&["/list"]);
    let ultimate = list.lines().find(|l| l.contains("Ultimate Performance")).and_then(find_guid);
    match ultimate {
        Some(g) => { powercfg(&["/setactive", &g]); }
        None => { powercfg(&["/setactive", "SCHEME_MIN"]); }
    }
}

pub fn set_plan(guid: &str) {
    powercfg(&["/setactive", guid]);
}

// ---------- processes ----------

/// Running processes as (pid, lower-case exe name).
pub fn processes() -> Vec<(u32, String)> {
    let mut out = Vec::new();
    unsafe {
        let snap = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if snap == INVALID_HANDLE_VALUE {
            return out;
        }
        let mut e: PROCESSENTRY32W = std::mem::zeroed();
        e.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
        if Process32FirstW(snap, &mut e) != 0 {
            loop {
                let len = e.szExeFile.iter().position(|&c| c == 0).unwrap_or(0);
                out.push((e.th32ProcessID, String::from_utf16_lossy(&e.szExeFile[..len]).to_lowercase()));
                if Process32NextW(snap, &mut e) == 0 {
                    break;
                }
            }
        }
        CloseHandle(snap);
    }
    out
}

/// First running game from `games`: (pid, exe).
pub fn running_game(games: &[String]) -> Option<(u32, String)> {
    processes().into_iter().find(|(_, n)| games.iter().any(|g| g.eq_ignore_ascii_case(n)))
}

/// Gives a process High priority. Anti-cheat may refuse; that's fine.
pub fn boost_priority(pid: u32) -> bool {
    unsafe {
        let h = OpenProcess(PROCESS_SET_INFORMATION, 0, pid);
        if h.is_null() {
            return false;
        }
        let ok = SetPriorityClass(h, HIGH_PRIORITY_CLASS) != 0;
        CloseHandle(h);
        ok
    }
}

// ---------- DPC / interrupt time ----------

pub struct LatencyMon {
    query: isize,
    dpc: isize,
    isr: isize,
}

impl LatencyMon {
    pub fn new() -> Option<Self> {
        unsafe {
            let mut query = 0isize;
            if PdhOpenQueryW(std::ptr::null(), 0, &mut query) != 0 {
                return None;
            }
            let (mut dpc, mut isr) = (0isize, 0isize);
            let p1 = wide(r"\Processor(_Total)\% DPC Time");
            let p2 = wide(r"\Processor(_Total)\% Interrupt Time");
            if PdhAddEnglishCounterW(query, p1.as_ptr(), 0, &mut dpc) != 0 || PdhAddEnglishCounterW(query, p2.as_ptr(), 0, &mut isr) != 0 {
                return None;
            }
            PdhCollectQueryData(query);
            Some(LatencyMon { query, dpc, isr })
        }
    }

    /// (% DPC time, % interrupt time) since the last call.
    pub fn sample(&mut self) -> (f32, f32) {
        unsafe {
            PdhCollectQueryData(self.query);
            let read = |c: isize| {
                let mut v: PDH_FMT_COUNTERVALUE = std::mem::zeroed();
                if PdhGetFormattedCounterValue(c, PDH_FMT_DOUBLE, std::ptr::null_mut(), &mut v) == 0 {
                    v.Anonymous.doubleValue as f32
                } else {
                    0.0
                }
            };
            (read(self.dpc), read(self.isr))
        }
    }
}

// The query handle is only used from the timer thread.
unsafe impl Send for LatencyMon {}
