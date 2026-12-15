//! What gets cleaned: junk categories on disk, the Recycle Bin, and process working sets in RAM.

use crate::sys::{self, mem_status};
use serde::{Deserialize, Serialize};
use std::{
    fs,
    path::{Path, PathBuf},
    ptr::{null, null_mut},
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use windows_sys::Win32::{
    Foundation::CloseHandle,
    System::{
        ProcessStatus::{K32EmptyWorkingSet, K32EnumProcesses},
        Threading::{OpenProcess, PROCESS_QUERY_INFORMATION, PROCESS_SET_QUOTA},
    },
    UI::Shell::{SHEmptyRecycleBinW, SHQueryRecycleBinW, SHQUERYRBINFO},
};

pub struct Category {
    pub key: &'static str,
    pub name: &'static str,
    pub desc: &'static str,
    /// needs admin rights to clean fully
    pub admin: bool,
    pub default_on: bool,
}

pub const CATEGORIES: &[Category] = &[
    Category { key: "user", name: "User temp files", desc: "Leftovers apps write to your Temp folder", admin: false, default_on: true },
    Category { key: "windows", name: "Windows temp files", desc: "System Temp folder", admin: true, default_on: true },
    Category { key: "prefetch", name: "Prefetch", desc: "App launch traces, rebuilt by Windows", admin: true, default_on: true },
    Category { key: "browsers", name: "Browser cache", desc: "Chrome, Edge, Brave and Firefox cache", admin: false, default_on: true },
    Category { key: "thumbs", name: "Thumbnail cache", desc: "Explorer thumbnails, rebuilt when needed", admin: false, default_on: true },
    Category { key: "dumps", name: "Crash dumps & error reports", desc: "Crash files and Windows error reports", admin: false, default_on: true },
    Category { key: "update", name: "Windows Update cache", desc: "Update files already downloaded", admin: true, default_on: false },
    Category { key: "recycle", name: "Recycle Bin", desc: "Permanently deletes everything in it", admin: false, default_on: false },
];

/// One finished cleanup, kept in the history list.
#[derive(Serialize, Deserialize, Clone)]
#[serde(default)]
pub struct CleanResult {
    /// true = junk + RAM, false = RAM only
    pub full: bool,
    /// manual, schedule, smart, hotkey or tray
    pub trigger: String,
    pub at_ms: u64,
    pub freed_disk: u64,
    pub deleted: u64,
    pub skipped: u64,
    pub freed_ram: u64,
    pub processes: u32,
}

impl Default for CleanResult {
    fn default() -> Self {
        CleanResult { full: true, trigger: "manual".into(), at_ms: 0, freed_disk: 0, deleted: 0, skipped: 0, freed_ram: 0, processes: 0 }
    }
}

// ---------- exclusions ----------

/// Folder paths (skip it and everything inside) or name patterns like *.log.
pub struct Exclusions {
    prefixes: Vec<String>,
    patterns: Vec<String>,
}

impl Exclusions {
    pub fn new(entries: &[String]) -> Self {
        let mut prefixes = Vec::new();
        let mut patterns = Vec::new();
        for e in entries {
            let e = e.trim().to_lowercase();
            if e.is_empty() {
                continue;
            }
            if e.contains('\\') || e.contains('/') || e.contains(':') {
                prefixes.push(e.replace('/', "\\").trim_end_matches('\\').to_string());
            } else {
                patterns.push(e);
            }
        }
        Exclusions { prefixes, patterns }
    }

    pub fn skips(&self, path: &Path) -> bool {
        let p = path.to_string_lossy().to_lowercase();
        if self.prefixes.iter().any(|x| p == *x || p.starts_with(&format!("{x}\\"))) {
            return true;
        }
        let name = path.file_name().map(|n| n.to_string_lossy().to_lowercase()).unwrap_or_default();
        self.patterns.iter().any(|g| wildcard(g.as_bytes(), name.as_bytes()))
    }
}

/// `*` = any run of characters, `?` = one character.
fn wildcard(p: &[u8], s: &[u8]) -> bool {
    match (p.first(), s.first()) {
        (None, None) => true,
        (Some(b'*'), _) => wildcard(&p[1..], s) || (!s.is_empty() && wildcard(p, &s[1..])),
        (Some(b'?'), Some(_)) => wildcard(&p[1..], &s[1..]),
        (Some(a), Some(b)) if a == b => wildcard(&p[1..], &s[1..]),
        _ => false,
    }
}

// ---------- where each category lives ----------

enum Target {
    /// Empty this folder, keep the folder itself.
    Dir(PathBuf),
    /// Only files in this folder whose names start with the prefix.
    Files(PathBuf, &'static str),
}

fn env_dir(name: &str) -> Option<PathBuf> {
    std::env::var_os(name).map(PathBuf::from).filter(|p| p.is_absolute() && p.components().count() > 1)
}

fn windir() -> PathBuf {
    env_dir("SystemRoot").unwrap_or_else(|| PathBuf::from(r"C:\Windows"))
}

fn targets(key: &str) -> Vec<Target> {
    let local = env_dir("LOCALAPPDATA");
    let mut t = Vec::new();
    match key {
        "user" => {
            if let Some(temp) = env_dir("TEMP") {
                // Only ever empty a folder that really is a "Temp" folder.
                let is_temp = temp.components().count() > 2
                    && temp.file_name().is_some_and(|n| n.to_string_lossy().eq_ignore_ascii_case("temp"));
                let same_as_win = temp.to_string_lossy().eq_ignore_ascii_case(&windir().join("Temp").to_string_lossy());
                if is_temp && !same_as_win {
                    t.push(Target::Dir(temp));
                }
            }
        }
        "windows" => t.push(Target::Dir(windir().join("Temp"))),
        "prefetch" => t.push(Target::Dir(windir().join("Prefetch"))),
        "update" => t.push(Target::Dir(windir().join("SoftwareDistribution").join("Download"))),
        "browsers" => {
            if let Some(local) = &local {
                for base in [r"Google\Chrome\User Data", r"Microsoft\Edge\User Data", r"BraveSoftware\Brave-Browser\User Data"] {
                    let Ok(profiles) = fs::read_dir(local.join(base)) else { continue };
                    for p in profiles.flatten() {
                        let name = p.file_name().to_string_lossy().to_string();
                        if name == "Default" || name.starts_with("Profile ") {
                            for sub in ["Cache", "Code Cache", "GPUCache"] {
                                t.push(Target::Dir(p.path().join(sub)));
                            }
                        }
                    }
                }
                if let Ok(profiles) = fs::read_dir(local.join(r"Mozilla\Firefox\Profiles")) {
                    for p in profiles.flatten() {
                        t.push(Target::Dir(p.path().join("cache2")));
                    }
                }
            }
        }
        "thumbs" => {
            if let Some(local) = &local {
                let explorer = local.join(r"Microsoft\Windows\Explorer");
                t.push(Target::Files(explorer.clone(), "thumbcache_"));
                t.push(Target::Files(explorer, "iconcache_"));
            }
        }
        "dumps" => {
            if let Some(local) = &local {
                t.push(Target::Dir(local.join("CrashDumps")));
                t.push(Target::Dir(local.join(r"Microsoft\Windows\WER\ReportArchive")));
                t.push(Target::Dir(local.join(r"Microsoft\Windows\WER\ReportQueue")));
            }
            if let Some(pd) = env_dir("ProgramData") {
                t.push(Target::Dir(pd.join(r"Microsoft\Windows\WER\ReportArchive")));
                t.push(Target::Dir(pd.join(r"Microsoft\Windows\WER\ReportQueue")));
            }
            t.push(Target::Dir(windir().join("Minidump")));
        }
        _ => {}
    }
    t
}

// ---------- measuring and deleting ----------

#[derive(Default)]
struct Tally {
    bytes: u64,
    files: u64,
    skipped: u64,
}

fn measure_dir(dir: &Path, ex: &Exclusions, acc: &mut Tally) {
    let Ok(entries) = fs::read_dir(dir) else { return };
    for entry in entries.flatten() {
        let path = entry.path();
        if ex.skips(&path) {
            continue;
        }
        let Ok(meta) = fs::symlink_metadata(&path) else { continue };
        if meta.file_type().is_symlink() {
            continue;
        } else if meta.is_dir() {
            measure_dir(&path, ex, acc);
        } else {
            acc.bytes += meta.len();
            acc.files += 1;
        }
    }
}

/// Deletes everything it can inside `dir`, keeping `dir` itself.
/// Files in use or without permission are skipped. Links are removed, never followed.
fn purge_dir(dir: &Path, ex: &Exclusions, acc: &mut Tally) {
    let Ok(entries) = fs::read_dir(dir) else { return };
    for entry in entries.flatten() {
        let path = entry.path();
        if ex.skips(&path) {
            continue;
        }
        let Ok(meta) = fs::symlink_metadata(&path) else { continue };
        if meta.file_type().is_symlink() {
            let _ = fs::remove_file(&path).or_else(|_| fs::remove_dir(&path));
        } else if meta.is_dir() {
            purge_dir(&path, ex, acc);
            let _ = fs::remove_dir(&path); // only succeeds once empty
        } else if fs::remove_file(&path).is_ok() {
            acc.bytes += meta.len();
            acc.files += 1;
        } else {
            acc.skipped += 1;
        }
    }
}

fn prefixed_files(dir: &Path, prefix: &str, ex: &Exclusions) -> Vec<(PathBuf, u64)> {
    let Ok(entries) = fs::read_dir(dir) else { return Vec::new() };
    entries
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().to_lowercase().starts_with(prefix))
        .filter(|e| !ex.skips(&e.path()))
        .filter_map(|e| {
            let meta = fs::symlink_metadata(e.path()).ok()?;
            meta.is_file().then(|| (e.path(), meta.len()))
        })
        .collect()
}

fn recycle_bin() -> (u64, u64) {
    unsafe {
        let mut info: SHQUERYRBINFO = std::mem::zeroed();
        info.cbSize = std::mem::size_of::<SHQUERYRBINFO>() as u32;
        if SHQueryRecycleBinW(null(), &mut info) == 0 {
            (info.i64Size.max(0) as u64, info.i64NumItems.max(0) as u64)
        } else {
            (0, 0)
        }
    }
}

fn empty_recycle_bin() -> bool {
    // no confirmation, no progress window, no sound
    unsafe { SHEmptyRecycleBinW(null_mut(), null(), 0x1 | 0x2 | 0x4) == 0 }
}

fn measure_category(key: &str, ex: &Exclusions) -> (Tally, bool) {
    let mut acc = Tally::default();
    if key == "recycle" {
        let (bytes, files) = recycle_bin();
        return (Tally { bytes, files, skipped: 0 }, true);
    }
    let mut found = false;
    for t in targets(key) {
        match t {
            Target::Dir(d) => {
                if d.is_dir() {
                    found = true;
                    measure_dir(&d, ex, &mut acc);
                }
            }
            Target::Files(d, prefix) => {
                for (_, len) in prefixed_files(&d, prefix, ex) {
                    found = true;
                    acc.bytes += len;
                    acc.files += 1;
                }
            }
        }
    }
    (acc, found)
}

fn clean_category(key: &str, ex: &Exclusions, acc: &mut Tally) {
    if key == "recycle" {
        let (bytes, files) = recycle_bin();
        if files > 0 && empty_recycle_bin() {
            acc.bytes += bytes;
            acc.files += files;
        }
        return;
    }
    for t in targets(key) {
        match t {
            Target::Dir(d) => purge_dir(&d, ex, acc),
            Target::Files(d, prefix) => {
                for (path, len) in prefixed_files(&d, prefix, ex) {
                    if fs::remove_file(&path).is_ok() {
                        acc.bytes += len;
                        acc.files += 1;
                    } else {
                        acc.skipped += 1;
                    }
                }
            }
        }
    }
}

// ---------- RAM ----------

/// Asks Windows to trim the working set of every process we're allowed to open.
/// Returns (bytes of RAM that became available, processes trimmed).
fn trim_ram() -> (u64, u32) {
    let before = mem_status().1;
    let mut pids = vec![0u32; 2048];
    let mut needed = 0u32;
    unsafe {
        loop {
            let cb = (pids.len() * 4) as u32;
            if K32EnumProcesses(pids.as_mut_ptr(), cb, &mut needed) == 0 {
                return (0, 0);
            }
            if needed < cb {
                break;
            }
            pids.resize(pids.len() * 2, 0);
        }
    }
    let mut trimmed = 0;
    for &pid in &pids[..needed as usize / 4] {
        if pid == 0 {
            continue;
        }
        unsafe {
            let h = OpenProcess(PROCESS_QUERY_INFORMATION | PROCESS_SET_QUOTA, 0, pid);
            if !h.is_null() {
                if K32EmptyWorkingSet(h) != 0 {
                    trimmed += 1;
                }
                CloseHandle(h);
            }
        }
    }
    std::thread::sleep(Duration::from_millis(400));
    (mem_status().1.saturating_sub(before), trimmed)
}

// ---------- public API ----------

#[derive(Serialize)]
pub struct CategoryInfo {
    pub key: &'static str,
    pub name: &'static str,
    pub desc: &'static str,
    pub enabled: bool,
    pub needs_admin: bool,
    pub found: bool,
    pub bytes: u64,
    pub files: u64,
}

#[derive(Serialize)]
pub struct Scan {
    pub categories: Vec<CategoryInfo>,
    pub mem_total: u64,
    pub mem_avail: u64,
    pub drives: Vec<sys::Drive>,
    pub is_admin: bool,
}

pub fn scan(enabled: &[String], ex: &Exclusions) -> Scan {
    let admin = sys::is_admin();
    let categories = CATEGORIES
        .iter()
        .map(|c| {
            let (t, found) = measure_category(c.key, ex);
            CategoryInfo {
                key: c.key,
                name: c.name,
                desc: c.desc,
                enabled: enabled.iter().any(|k| k == c.key),
                needs_admin: c.admin && !admin,
                found,
                bytes: t.bytes,
                files: t.files,
            }
        })
        .collect();
    let (mem_total, mem_avail) = mem_status();
    Scan { categories, mem_total, mem_avail, drives: sys::drives(), is_admin: admin }
}

fn now_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0)
}

/// `enabled` = category keys to clean; empty with full = false means RAM only.
pub fn run(full: bool, enabled: &[String], ex: &Exclusions, trigger: &str) -> CleanResult {
    let mut acc = Tally::default();
    if full {
        for key in enabled {
            clean_category(key, ex, &mut acc);
        }
    }
    let (freed_ram, processes) = trim_ram();
    CleanResult {
        full,
        trigger: trigger.into(),
        at_ms: now_ms(),
        freed_disk: acc.bytes,
        deleted: acc.files,
        skipped: acc.skipped,
        freed_ram,
        processes,
    }
}
