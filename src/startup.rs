//! Programs that start with Windows: listing them and turning them on/off
//! the same way Task Manager does (the StartupApproved registry keys).

use serde::Serialize;
use std::{
    path::PathBuf,
    time::{SystemTime, UNIX_EPOCH},
};
use winreg::{
    enums::{RegType::REG_BINARY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE},
    RegKey, RegValue, HKEY,
};

const APPROVED: &str = r"Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved";

#[derive(Serialize)]
pub struct Item {
    pub id: String,
    pub name: String,
    pub command: String,
    pub source: &'static str,
    pub enabled: bool,
    /// applies to every user, so changing it needs admin rights
    pub machine: bool,
}

struct Source {
    id: &'static str,
    label: &'static str,
    hive: HKEY,
    machine: bool,
    approved: &'static str,
    run_key: Option<&'static str>,
    folder: Option<PathBuf>,
}

fn sources() -> Vec<Source> {
    let user_folder = std::env::var_os("APPDATA")
        .map(|p| PathBuf::from(p).join(r"Microsoft\Windows\Start Menu\Programs\Startup"));
    let common_folder = std::env::var_os("ProgramData")
        .map(|p| PathBuf::from(p).join(r"Microsoft\Windows\Start Menu\Programs\StartUp"));
    vec![
        Source { id: "hkcu", label: "Registry · you", hive: HKEY_CURRENT_USER, machine: false, approved: "Run",
                 run_key: Some(r"Software\Microsoft\Windows\CurrentVersion\Run"), folder: None },
        Source { id: "hklm", label: "Registry · all users", hive: HKEY_LOCAL_MACHINE, machine: true, approved: "Run",
                 run_key: Some(r"Software\Microsoft\Windows\CurrentVersion\Run"), folder: None },
        Source { id: "hklm32", label: "Registry · all users", hive: HKEY_LOCAL_MACHINE, machine: true, approved: "Run32",
                 run_key: Some(r"Software\WOW6432Node\Microsoft\Windows\CurrentVersion\Run"), folder: None },
        Source { id: "ufolder", label: "Startup folder · you", hive: HKEY_CURRENT_USER, machine: false, approved: "StartupFolder",
                 run_key: None, folder: user_folder },
        Source { id: "cfolder", label: "Startup folder · all users", hive: HKEY_LOCAL_MACHINE, machine: true, approved: "StartupFolder",
                 run_key: None, folder: common_folder },
    ]
}

fn is_enabled(src: &Source, value_name: &str) -> bool {
    RegKey::predef(src.hive)
        .open_subkey(format!(r"{APPROVED}\{}", src.approved))
        .and_then(|k| k.get_raw_value(value_name))
        .map(|v| v.bytes.first().is_none_or(|b| b & 1 == 0)) // 02 = on, 03 = off
        .unwrap_or(true)
}

pub fn list() -> Vec<Item> {
    let mut out = Vec::new();
    for src in sources() {
        let mut entries: Vec<(String, String, String)> = Vec::new(); // (value name, display name, command)
        if let Some(run) = src.run_key {
            if let Ok(key) = RegKey::predef(src.hive).open_subkey(run) {
                for (name, value) in key.enum_values().flatten() {
                    if name.is_empty() {
                        continue;
                    }
                    entries.push((name.clone(), name, value.to_string()));
                }
            }
        }
        if let Some(folder) = &src.folder {
            if let Ok(files) = std::fs::read_dir(folder) {
                for f in files.flatten() {
                    let file = f.file_name().to_string_lossy().to_string();
                    if file.eq_ignore_ascii_case("desktop.ini") {
                        continue;
                    }
                    let display = f.path().file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or(file.clone());
                    entries.push((file, display, f.path().display().to_string()));
                }
            }
        }
        for (value_name, name, command) in entries {
            out.push(Item {
                id: format!("{}|{}", src.id, value_name),
                enabled: is_enabled(&src, &value_name),
                name,
                command,
                source: src.label,
                machine: src.machine,
            });
        }
    }
    out.sort_by_key(|i| i.name.to_lowercase());
    out
}

pub fn set_enabled(id: &str, on: bool) -> Result<(), String> {
    let (src_id, value_name) = id.split_once('|').ok_or("Unknown startup item.")?;
    let src = sources().into_iter().find(|s| s.id == src_id).ok_or("Unknown startup item.")?;
    let mut data = vec![if on { 2u8 } else { 3u8 }, 0, 0, 0];
    let stamp = if on {
        0u64
    } else {
        // when it was turned off, as a Windows FILETIME (like Task Manager writes)
        SystemTime::now().duration_since(UNIX_EPOCH).map(|d| (d.as_secs() + 11_644_473_600) * 10_000_000).unwrap_or(0)
    };
    data.extend_from_slice(&stamp.to_le_bytes());
    let result = RegKey::predef(src.hive)
        .create_subkey(format!(r"{APPROVED}\{}", src.approved))
        .and_then(|(key, _)| key.set_raw_value(value_name, &RegValue { bytes: data.into(), vtype: REG_BINARY }));
    result.map_err(|e| {
        if e.kind() == std::io::ErrorKind::PermissionDenied {
            "This app starts for all users, so changing it needs admin rights. Use \"Restart as admin\" in Settings.".to_string()
        } else {
            format!("Couldn't change it: {e}")
        }
    })
}
