// No console window in release builds.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod clean;
mod game;
mod hw;
mod net;
mod startup;
mod sys;
mod tweaks;

use clean::{CleanResult, Exclusions, CATEGORIES};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::PathBuf,
    sync::{Mutex, MutexGuard},
    time::{Duration, Instant},
};
use tauri::{
    menu::{Menu, MenuItem, PredefinedMenuItem},
    tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent},
    AppHandle, Emitter, Manager,
};
use tauri_plugin_global_shortcut::{GlobalShortcutExt, Shortcut, ShortcutState};
use winreg::{enums::HKEY_CURRENT_USER, RegKey};

const APP_NAME: &str = "SkyQuell";
/// Windows identity for notifications (shown as "SkyQuell" with our icon).
/// Kept from the old name so Windows keeps the notification settings.
const AUMID: &str = "com.pxtoo.cleaner";
const RUN_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
const RUN_VALUE: &str = "SkyQuell";
/// "Start with Windows" entry from before the rename.
const OLD_RUN_VALUE: &str = "PxtooCleaner";
const HISTORY_LEN: usize = 40;
const DEFAULT_HOTKEY: &str = "Ctrl+Alt+KeyC";
/// Smart RAM waits at least this long between two automatic RAM cleans.
const SMART_COOLDOWN: Duration = Duration::from_secs(120);

/// What survives a restart (%APPDATA%\PxtooCleaner\settings.json).
#[derive(Serialize, Deserialize, Clone)]
#[serde(default)]
struct Saved {
    interval_min: Option<u64>,
    notifications: bool,
    total_freed: u64,
    total_files: u64,
    cleans: u32,
    history: Vec<CleanResult>,
    categories: BTreeMap<String, bool>,
    smart_ram: Option<u8>,
    hotkey: Option<String>,
    exclusions: Vec<String>,
    /// Tweaks applied from this app (and not undone since).
    tweaks_applied: BTreeSet<String>,
    /// Game exe names that turn the booster on by themselves.
    games: Vec<String>,
    auto_boost: bool,
    /// Timer resolution to hold, in 100 ns units (5000 = 0.5 ms). None = Windows default.
    timer_units: Option<u32>,
    /// Remembered tweak picks: "tweaks" and "game" = what's ticked now in each list,
    /// "mine" = the set the My picks button brings back.
    picks: BTreeMap<String, Vec<String>>,
}

impl Default for Saved {
    fn default() -> Self {
        Saved {
            interval_min: None,
            notifications: true,
            total_freed: 0,
            total_files: 0,
            cleans: 0,
            history: Vec::new(),
            categories: BTreeMap::new(),
            smart_ram: None,
            hotkey: Some(DEFAULT_HOTKEY.into()),
            exclusions: Vec::new(),
            tweaks_applied: BTreeSet::new(),
            games: game::DEFAULT_GAMES.iter().map(|s| s.to_string()).collect(),
            auto_boost: true,
            timer_units: None,
            picks: BTreeMap::new(),
        }
    }
}

/// What the game booster changed, so it can be put back.
struct Boost {
    game: Option<String>,
    prev_plan: Option<String>,
    auto: bool,
}

impl Saved {
    fn enabled_keys(&self) -> Vec<String> {
        CATEGORIES
            .iter()
            .filter(|c| *self.categories.get(c.key).unwrap_or(&c.default_on))
            .map(|c| c.key.to_string())
            .collect()
    }
}

struct Inner {
    saved: Saved,
    next_at: Option<Instant>,
    busy: bool,
    last_smart: Option<Instant>,
    hotkey_error: Option<String>,
    tweaks_busy: bool,
    boost: Option<Boost>,
}

struct AppState(Mutex<Inner>);

fn lock(app: &AppHandle) -> MutexGuard<'_, Inner> {
    app.state::<AppState>().inner().0.lock().unwrap()
}

/// Everything the UI needs to draw itself.
#[derive(Serialize, Clone)]
struct Snapshot {
    interval_min: Option<u64>,
    remaining_secs: Option<u64>,
    notifications: bool,
    startup: bool,
    total_freed: u64,
    total_files: u64,
    cleans: u32,
    history: Vec<CleanResult>,
    busy: bool,
    smart_ram: Option<u8>,
    hotkey: Option<String>,
    hotkey_error: Option<String>,
    exclusions: Vec<String>,
    is_admin: bool,
    boost_on: bool,
    boost_game: Option<String>,
    auto_boost: bool,
    games: Vec<String>,
    timer_units: Option<u32>,
    timer_best: f32,
}

#[derive(Serialize, Clone)]
struct Stats {
    cpu: f32,
    mem: f32,
    /// % of CPU time spent in DPCs and interrupts (driver latency).
    dpc: f32,
    isr: f32,
    /// Current Windows timer resolution in ms.
    timer: f32,
}

// ---------- settings file ----------

fn settings_path() -> PathBuf {
    let base = std::env::var_os("APPDATA").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
    base.join("PxtooCleaner").join("settings.json")
}

fn load_saved() -> Saved {
    std::fs::read_to_string(settings_path())
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default()
}

fn store(saved: &Saved) {
    let path = settings_path();
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    if let Ok(json) = serde_json::to_string_pretty(saved) {
        let _ = std::fs::write(path, json);
    }
}

// ---------- Run with Windows ----------

fn startup_enabled() -> bool {
    RegKey::predef(HKEY_CURRENT_USER)
        .open_subkey(RUN_KEY)
        .and_then(|k| k.get_value::<String, _>(RUN_VALUE))
        .is_ok()
}

fn set_startup_reg(on: bool) -> std::io::Result<()> {
    let (key, _) = RegKey::predef(HKEY_CURRENT_USER).create_subkey(RUN_KEY)?;
    if on {
        let exe = std::env::current_exe()?;
        key.set_value(RUN_VALUE, &format!("\"{}\" --minimized", exe.display()))
    } else {
        match key.delete_value(RUN_VALUE) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            r => r,
        }
    }
}

// ---------- notifications ----------

/// Tells Windows our app's name and icon so toasts show "SkyQuell"
/// instead of borrowing another app's identity (it was showing "Windows PowerShell").
fn register_notifications() {
    let icon = settings_path().with_file_name("icon.png");
    if let Some(dir) = icon.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let _ = std::fs::write(&icon, include_bytes!("../icons/icon.png"));
    if let Ok((key, _)) = RegKey::predef(HKEY_CURRENT_USER).create_subkey(format!(r"Software\Classes\AppUserModelId\{AUMID}")) {
        let _ = key.set_value("DisplayName", &APP_NAME);
        let _ = key.set_value("IconUri", &icon.display().to_string());
    }
}

/// Moves "Start with Windows" from the old Pxtoo Cleaner entry to SkyQuell,
/// pointing at this exe.
fn migrate_autostart() {
    let Ok(key) = RegKey::predef(HKEY_CURRENT_USER).open_subkey_with_flags(RUN_KEY, winreg::enums::KEY_READ | winreg::enums::KEY_WRITE) else {
        return;
    };
    if key.get_value::<String, _>(OLD_RUN_VALUE).is_ok() {
        let _ = key.delete_value(OLD_RUN_VALUE);
        if let Ok(exe) = std::env::current_exe() {
            let _ = key.set_value(RUN_VALUE, &format!("\"{}\" --minimized", exe.display()));
        }
    }
}

fn notify(body: &str) {
    let _ = tauri_winrt_notification::Toast::new(AUMID).title(APP_NAME).text1(body).show();
}

// ---------- shared helpers ----------

fn snapshot(inner: &Inner) -> Snapshot {
    Snapshot {
        interval_min: inner.saved.interval_min,
        remaining_secs: inner.next_at.map(|t| t.saturating_duration_since(Instant::now()).as_secs()),
        notifications: inner.saved.notifications,
        startup: startup_enabled(),
        total_freed: inner.saved.total_freed,
        total_files: inner.saved.total_files,
        cleans: inner.saved.cleans,
        history: inner.saved.history.clone(),
        busy: inner.busy,
        smart_ram: inner.saved.smart_ram,
        hotkey: inner.saved.hotkey.clone(),
        hotkey_error: inner.hotkey_error.clone(),
        exclusions: inner.saved.exclusions.clone(),
        is_admin: sys::is_admin(),
        boost_on: inner.boost.is_some(),
        boost_game: inner.boost.as_ref().and_then(|b| b.game.clone()),
        auto_boost: inner.saved.auto_boost,
        games: inner.saved.games.clone(),
        timer_units: inner.saved.timer_units,
        timer_best: game::timer_now().1,
    }
}

fn emit_state(app: &AppHandle) {
    let snap = snapshot(&lock(app));
    let _ = app.emit("state", snap);
}

/// Change saved settings, write them to disk and tell the UI.
fn update(app: &AppHandle, f: impl FnOnce(&mut Inner)) {
    {
        let mut g = lock(app);
        f(&mut g);
        store(&g.saved);
    }
    emit_state(app);
}

fn show_window(app: &AppHandle) {
    if let Some(w) = app.get_webview_window("main") {
        let _ = w.show();
        let _ = w.unminimize();
        let _ = w.set_focus();
    }
}

fn human(bytes: u64) -> String {
    let b = bytes as f64;
    if b >= 1024f64.powi(3) {
        format!("{:.1} GB", b / 1024f64.powi(3))
    } else if b >= 1024f64.powi(2) {
        format!("{:.1} MB", b / 1024f64.powi(2))
    } else {
        format!("{:.0} KB", b / 1024.0)
    }
}

/// Runs one cleanup. Returns None if one is already running.
fn do_clean(app: &AppHandle, full: bool, trigger: &str) -> Option<CleanResult> {
    let (keys, exclusions) = {
        let mut g = lock(app);
        if g.busy {
            return None;
        }
        g.busy = true;
        (g.saved.enabled_keys(), g.saved.exclusions.clone())
    };
    emit_state(app);

    let result = clean::run(full, &keys, &Exclusions::new(&exclusions), trigger);

    let should_notify = {
        let mut g = lock(app);
        g.busy = false;
        g.saved.cleans += 1;
        g.saved.total_freed += result.freed_disk;
        g.saved.total_files += result.deleted;
        g.saved.history.insert(0, result.clone());
        g.saved.history.truncate(HISTORY_LEN);
        store(&g.saved);
        g.saved.notifications && !matches!(trigger, "smart" | "boost")
    };

    if should_notify {
        let body = if !full {
            format!("RAM cleaned. Freed {}.", human(result.freed_ram))
        } else if result.deleted == 0 {
            format!("No junk left to delete. Freed {} of RAM.", human(result.freed_ram))
        } else {
            format!(
                "Freed {} on disk ({} files) and {} of RAM.",
                human(result.freed_disk),
                result.deleted,
                human(result.freed_ram)
            )
        };
        notify(&body);
    }

    let _ = app.emit("cleaned", result.clone());
    emit_state(app);
    Some(result)
}

fn clean_in_background(app: &AppHandle, full: bool, trigger: &'static str) {
    let app = app.clone();
    std::thread::spawn(move || do_clean(&app, full, trigger));
}

fn apply_interval(app: &AppHandle, minutes: Option<u64>) {
    update(app, |g| {
        g.saved.interval_min = minutes;
        g.next_at = minutes.map(|m| Instant::now() + Duration::from_secs(m * 60));
    });
}

/// Registers the global hotkey (or none). Returns a message if Windows refuses it.
fn register_hotkey(app: &AppHandle, hotkey: Option<&str>) -> Result<(), String> {
    let gs = app.global_shortcut();
    let _ = gs.unregister_all();
    if let Some(h) = hotkey {
        let sc: Shortcut = h.parse().map_err(|e| format!("That key combination isn't supported ({e})."))?;
        gs.register(sc).map_err(|_| "That shortcut is already used by another app. Try a different one.".to_string())?;
    }
    Ok(())
}

// ---------- commands called from the UI ----------

#[tauri::command]
fn get_state(app: AppHandle) -> Snapshot {
    snapshot(&lock(&app))
}

#[tauri::command]
async fn scan(app: AppHandle) -> Result<clean::Scan, String> {
    let (keys, exclusions) = {
        let g = lock(&app);
        (g.saved.enabled_keys(), g.saved.exclusions.clone())
    };
    tauri::async_runtime::spawn_blocking(move || clean::scan(&keys, &Exclusions::new(&exclusions)))
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn clean_now(app: AppHandle) -> Result<Option<CleanResult>, String> {
    tauri::async_runtime::spawn_blocking(move || do_clean(&app, true, "manual")).await.map_err(|e| e.to_string())
}

#[tauri::command]
async fn clean_ram(app: AppHandle) -> Result<Option<CleanResult>, String> {
    tauri::async_runtime::spawn_blocking(move || do_clean(&app, false, "manual")).await.map_err(|e| e.to_string())
}

#[tauri::command]
fn set_interval(app: AppHandle, minutes: Option<u64>) -> Result<(), String> {
    if let Some(m) = minutes {
        if !(1..=10_080).contains(&m) {
            return Err("Pick between 1 and 10080 minutes (7 days).".into());
        }
    }
    apply_interval(&app, minutes);
    Ok(())
}

#[tauri::command]
fn set_notifications(app: AppHandle, on: bool) {
    update(&app, |g| g.saved.notifications = on);
}

#[tauri::command]
fn set_startup(app: AppHandle, on: bool) -> Result<(), String> {
    set_startup_reg(on).map_err(|e| format!("Couldn't change startup setting: {e}"))?;
    emit_state(&app);
    Ok(())
}

#[tauri::command]
fn set_category(app: AppHandle, key: String, on: bool) -> Result<(), String> {
    if !CATEGORIES.iter().any(|c| c.key == key) {
        return Err("Unknown category.".into());
    }
    update(&app, |g| {
        g.saved.categories.insert(key, on);
    });
    Ok(())
}

#[tauri::command]
fn set_smart_ram(app: AppHandle, threshold: Option<u8>) -> Result<(), String> {
    if let Some(t) = threshold {
        if !(50..=98).contains(&t) {
            return Err("Pick a level between 50% and 98%.".into());
        }
    }
    update(&app, |g| {
        g.saved.smart_ram = threshold;
        g.last_smart = None;
    });
    Ok(())
}

#[tauri::command]
fn set_hotkey(app: AppHandle, hotkey: Option<String>) -> Result<(), String> {
    let res = register_hotkey(&app, hotkey.as_deref());
    let old = lock(&app).saved.hotkey.clone();
    match res {
        Ok(()) => {
            update(&app, |g| {
                g.saved.hotkey = hotkey;
                g.hotkey_error = None;
            });
            Ok(())
        }
        Err(e) => {
            let _ = register_hotkey(&app, old.as_deref()); // put the previous one back
            Err(e)
        }
    }
}

#[tauri::command]
fn add_exclusion(app: AppHandle, entry: String) -> Result<(), String> {
    let entry = entry.trim().trim_matches('"').to_string();
    if entry.is_empty() {
        return Err("Type a folder path or a pattern like *.log".into());
    }
    let mut dup = false;
    update(&app, |g| {
        dup = g.saved.exclusions.iter().any(|e| e.eq_ignore_ascii_case(&entry));
        if !dup {
            g.saved.exclusions.push(entry);
        }
    });
    if dup { Err("That's already in the list.".into()) } else { Ok(()) }
}

#[tauri::command]
fn remove_exclusion(app: AppHandle, entry: String) {
    update(&app, |g| g.saved.exclusions.retain(|e| *e != entry));
}

#[tauri::command]
async fn list_startup() -> Result<Vec<startup::Item>, String> {
    tauri::async_runtime::spawn_blocking(startup::list).await.map_err(|e| e.to_string())
}

#[tauri::command]
fn set_startup_item(id: String, on: bool) -> Result<(), String> {
    startup::set_enabled(&id, on)
}

#[tauri::command]
fn restart_as_admin(app: AppHandle) -> Result<(), String> {
    sys::relaunch_as_admin()?;
    app.exit(0);
    Ok(())
}

#[tauri::command]
fn clear_history(app: AppHandle) {
    update(&app, |g| g.saved.history.clear());
}

#[tauri::command]
fn minimize_to_tray(app: AppHandle) {
    if let Some(w) = app.get_webview_window("main") {
        let _ = w.hide();
    }
}


// ---------- tweaks ----------

#[derive(Serialize)]
struct TweakView {
    #[serde(flatten)]
    tweak: tweaks::Tweak,
    applied: bool,
}

#[derive(Serialize)]
struct TweakList {
    cats: &'static [tweaks::Cat],
    tweaks: Vec<TweakView>,
    busy: bool,
    is_admin: bool,
    picks: BTreeMap<String, Vec<String>>,
}

#[derive(Serialize, Clone)]
struct TweakDone {
    undo: bool,
    ok: Vec<String>,
    failed: Vec<String>,
}

#[tauri::command]
fn list_tweaks(app: AppHandle) -> TweakList {
    let g = lock(&app);
    TweakList {
        cats: tweaks::CATS,
        tweaks: tweaks::TWEAKS
            .iter()
            .map(|t| TweakView { tweak: *t, applied: g.saved.tweaks_applied.contains(t.id) })
            .collect(),
        busy: g.tweaks_busy,
        is_admin: sys::is_admin(),
        picks: g.saved.picks.clone(),
    }
}

/// Remembers a list of ticked tweaks. `key` is "tweaks", "game" or "mine".
#[tauri::command]
fn set_picks(app: AppHandle, key: String, ids: Vec<String>) -> Result<(), String> {
    if !matches!(key.as_str(), "tweaks" | "game" | "mine") {
        return Err("Unknown list".into());
    }
    let ids: Vec<String> = ids.into_iter().filter(|i| tweaks::known(i)).collect();
    update(&app, |g| {
        g.saved.picks.insert(key, ids);
    });
    Ok(())
}

#[tauri::command]
fn run_tweaks(app: AppHandle, ids: Vec<String>, undo: bool, restore: bool) -> Result<(), String> {
    let ids: Vec<String> = ids.into_iter().filter(|i| tweaks::known(i)).collect();
    if ids.is_empty() && !restore {
        return Err("Pick at least one tweak first.".into());
    }
    {
        let mut g = lock(&app);
        if g.tweaks_busy {
            return Err("Tweaks are already running.".into());
        }
        g.tweaks_busy = true;
    }
    let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
    let log = std::env::temp_dir().join(format!("pxtoo-tweaks-{nanos}.log"));
    let _ = std::fs::write(&log, "");
    let mut done = match tweaks::start(log.clone(), ids, undo, restore) {
        Ok(d) => d,
        Err(e) => {
            lock(&app).tweaks_busy = false;
            let _ = std::fs::remove_file(&log);
            return Err(e);
        }
    };
    std::thread::spawn(move || {
        let (mut pos, mut ok, mut failed) = (0u64, Vec::new(), Vec::new());
        loop {
            let finished = done();
            let lines = tweaks::read_new(&log, &mut pos);
            for l in &lines {
                let mut parts = l.splitn(3, '|');
                match (parts.next(), parts.next()) {
                    (Some("@@OK"), Some(id)) => ok.push(id.to_string()),
                    (Some("@@FAIL"), Some(id)) => failed.push(id.to_string()),
                    _ => {}
                }
            }
            if !lines.is_empty() {
                let _ = app.emit("tweak-log", lines);
            }
            if finished {
                break;
            }
            std::thread::sleep(tweaks::POLL);
        }
        let _ = std::fs::remove_file(&log);
        {
            let mut g = lock(&app);
            g.tweaks_busy = false;
            for id in &ok {
                let undoable = tweaks::TWEAKS.iter().any(|t| t.id == id && t.undo);
                if undo {
                    g.saved.tweaks_applied.remove(id);
                } else if undoable {
                    g.saved.tweaks_applied.insert(id.clone());
                }
            }
            store(&g.saved);
        }
        let _ = app.emit("tweak-done", TweakDone { undo, ok, failed });
    });
    Ok(())
}

// ---------- game booster ----------

const BOOST_TIMER: u32 = 5_000; // 0.5 ms

fn boost_on(app: &AppHandle, found: Option<(u32, String)>, auto: bool) {
    {
        let g = lock(app);
        if g.boost.is_some() {
            return;
        }
    }
    let prev_plan = game::active_plan();
    game::set_fast_plan();
    game::set_timer(Some(BOOST_TIMER));
    let name = found.as_ref().map(|(_, n)| n.clone());
    if let Some((pid, _)) = &found {
        game::boost_priority(*pid);
    }
    let notify_on = {
        let mut g = lock(app);
        g.boost = Some(Boost { game: name.clone(), prev_plan, auto });
        g.saved.notifications
    };
    clean_in_background(app, false, "boost");
    if notify_on {
        notify(&match &name {
            Some(n) => format!("Game Booster on for {n}: fast power plan, 0.5 ms timer, RAM freed."),
            None => "Game Booster on: fast power plan, 0.5 ms timer, RAM freed.".into(),
        });
    }
    emit_state(app);
}

fn boost_off(app: &AppHandle) {
    let (boost, timer, notify_on) = {
        let mut g = lock(app);
        (g.boost.take(), g.saved.timer_units, g.saved.notifications)
    };
    let Some(b) = boost else { return };
    if let Some(p) = &b.prev_plan {
        game::set_plan(p);
    }
    game::set_timer(timer);
    if notify_on && b.auto {
        notify("Game closed. Booster off, settings put back.");
    }
    emit_state(app);
}

#[tauri::command]
async fn set_boost(app: AppHandle, on: bool) {
    let _ = tauri::async_runtime::spawn_blocking(move || {
        if on {
            let games = lock(&app).saved.games.clone();
            boost_on(&app, game::running_game(&games), false);
        } else {
            boost_off(&app);
        }
    })
    .await;
}

#[tauri::command]
fn set_auto_boost(app: AppHandle, on: bool) {
    update(&app, |g| g.saved.auto_boost = on);
}

#[tauri::command]
fn add_game(app: AppHandle, name: String) -> Result<(), String> {
    let mut n = name.trim().trim_matches('"').to_lowercase();
    if let Some(i) = n.rfind(['\\', '/']) {
        n = n[i + 1..].to_string();
    }
    if n.is_empty() {
        return Err("Type the game's exe name, like cs2.exe".into());
    }
    if !n.ends_with(".exe") {
        n.push_str(".exe");
    }
    let mut dup = false;
    update(&app, |g| {
        dup = g.saved.games.contains(&n);
        if !dup {
            g.saved.games.insert(0, n);
        }
    });
    if dup { Err("That game is already in the list.".into()) } else { Ok(()) }
}

#[tauri::command]
fn remove_game(app: AppHandle, name: String) {
    update(&app, |g| g.saved.games.retain(|x| *x != name));
}

/// Exe names of running apps that have a window-ish name, for picking a game.
#[tauri::command]
async fn running_apps() -> Vec<String> {
    tauri::async_runtime::spawn_blocking(|| {
        let skip = ["svchost.exe", "conhost.exe", "explorer.exe", "system", "registry", "smss.exe", "csrss.exe",
            "wininit.exe", "services.exe", "lsass.exe", "winlogon.exe", "dwm.exe", "fontdrvhost.exe", "msedgewebview2.exe",
            "runtimebroker.exe", "sihost.exe", "taskhostw.exe", "searchhost.exe", "startmenuexperiencehost.exe",
            "textinputhost.exe", "ctfmon.exe", "dllhost.exe", "wmiprvse.exe", "audiodg.exe", "spoolsv.exe",
            "skyquell.exe", "pxtoo-cleaner.exe", "[system process]", "memory compression", "securityhealthservice.exe", "smartscreen.exe"];
        let mut v: Vec<String> = game::processes().into_iter().map(|(_, n)| n).filter(|n| !skip.contains(&n.as_str())).collect();
        v.sort();
        v.dedup();
        v
    })
    .await
    .unwrap_or_default()
}

#[tauri::command]
fn set_timer_res(app: AppHandle, units: Option<u32>) -> Result<(), String> {
    if let Some(u) = units {
        if !(5_000..=156_250).contains(&u) {
            return Err("Pick 0.5 ms, 1 ms or Default.".into());
        }
    }
    let boosted = lock(&app).boost.is_some();
    if !boosted {
        game::set_timer(units);
    }
    update(&app, |g| g.saved.timer_units = units);
    Ok(())
}

// ---------- ping / route / DNS ----------

#[tauri::command]
async fn ping_host(host: String) -> Result<net::Ping, String> {
    tauri::async_runtime::spawn_blocking(move || net::ping(&host)).await.map_err(|e| e.to_string())?
}

#[tauri::command]
fn router_ip() -> Option<String> {
    net::gateway().map(|g| g.to_string())
}

#[tauri::command]
async fn trace_route(app: AppHandle, host: String) -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(move || {
        net::trace(&host, |hop| {
            let _ = app.emit("trace-hop", hop);
        })
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
async fn dns_test() -> Result<Vec<net::DnsResult>, String> {
    tauri::async_runtime::spawn_blocking(net::dns_benchmark).await.map_err(|e| e.to_string())
}

#[tauri::command]
fn current_dns() -> Vec<String> {
    net::current_dns()
}

// ---------- system tab ----------

#[tauri::command]
async fn system_static() -> Result<hw::Static, String> {
    tauri::async_runtime::spawn_blocking(hw::static_info).await.map_err(|e| e.to_string())
}

#[tauri::command]
async fn system_live() -> Result<hw::Live, String> {
    tauri::async_runtime::spawn_blocking(hw::live).await.map_err(|e| e.to_string())
}

#[tauri::command]
async fn disk_health() -> Result<Vec<hw::Disk>, String> {
    tauri::async_runtime::spawn_blocking(hw::disks).await.map_err(|e| e.to_string())?
}

#[tauri::command]
async fn speed_test(app: AppHandle) -> Result<hw::SpeedResult, String> {
    tauri::async_runtime::spawn_blocking(move || {
        hw::speed_test(|p| {
            let _ = app.emit("speed-progress", p);
        })
    })
    .await
    .map_err(|e| e.to_string())?
}

// ---------- tray + timer ----------

fn build_tray(app: &AppHandle) -> tauri::Result<()> {
    let item = |id: &str, text: &str| MenuItem::with_id(app, id, text, true, None::<&str>);
    let show = item("show", "Show Window")?;
    let clean = item("clean", "Clean Now")?;
    let ram = item("ram", "Clean RAM")?;
    let m10 = item("m10", "Every 10 Minutes")?;
    let m30 = item("m30", "Every 30 Minutes")?;
    let m60 = item("m60", "Every 1 Hour")?;
    let custom = item("custom", "Custom Minutes...")?;
    let off = item("off", "Stop Auto-clean")?;
    let quit = item("quit", "Quit")?;
    let sep1 = PredefinedMenuItem::separator(app)?;
    let sep2 = PredefinedMenuItem::separator(app)?;
    let menu = Menu::with_items(app, &[&show, &clean, &ram, &sep1, &m10, &m30, &m60, &custom, &off, &sep2, &quit])?;

    let mut tray = TrayIconBuilder::with_id("tray")
        .tooltip(APP_NAME)
        .menu(&menu)
        .show_menu_on_left_click(false)
        .on_menu_event(|app, event| match event.id().as_ref() {
            "show" => show_window(app),
            "clean" => clean_in_background(app, true, "tray"),
            "ram" => clean_in_background(app, false, "tray"),
            "m10" => apply_interval(app, Some(10)),
            "m30" => apply_interval(app, Some(30)),
            "m60" => apply_interval(app, Some(60)),
            "custom" => {
                show_window(app);
                let _ = app.emit("ask-custom", ());
            }
            "off" => apply_interval(app, None),
            "quit" => {
                boost_off(app);
                app.exit(0)
            }
            _ => {}
        })
        .on_tray_icon_event(|tray, event| {
            if let TrayIconEvent::Click { button: MouseButton::Left, button_state: MouseButtonState::Up, .. } = event {
                show_window(tray.app_handle());
            }
        });
    if let Some(icon) = app.default_window_icon() {
        tray = tray.icon(icon.clone());
    }
    tray.build(app)?;
    Ok(())
}

/// Once a second: live stats, the auto-clean countdown and the smart RAM check.
fn start_timer(app: AppHandle) {
    std::thread::spawn(move || {
        let mut cpu = sys::CpuSampler::default();
        cpu.sample();
        let mut lat = game::LatencyMon::new();
        let mut tick: u64 = 0;
        loop {
            std::thread::sleep(Duration::from_secs(1));
            tick += 1;
            let (dpc, isr) = lat.as_mut().map(|l| l.sample()).unwrap_or((0.0, 0.0));
            let stats = Stats { cpu: cpu.sample(), mem: sys::mem_pct(), dpc, isr, timer: game::timer_now().0 };
            // Every 3 s: turn the booster on when a listed game starts, off when it closes.
            if tick % 3 == 0 {
                let (auto, games, boost_auto, boosted) = {
                    let g = lock(&app);
                    (g.saved.auto_boost, g.saved.games.clone(), g.boost.as_ref().map(|b| b.auto), g.boost.is_some())
                };
                if auto && !boosted {
                    if let Some(found) = game::running_game(&games) {
                        boost_on(&app, Some(found), true);
                    }
                } else if boost_auto == Some(true) && game::running_game(&games).is_none() {
                    boost_off(&app);
                }
            }
            let (scheduled, smart, remaining) = {
                let mut g = lock(&app);
                let now = Instant::now();
                let mut scheduled = false;
                if let (Some(m), Some(t)) = (g.saved.interval_min, g.next_at) {
                    if now >= t {
                        g.next_at = Some(now + Duration::from_secs(m * 60));
                        scheduled = !g.busy;
                    }
                }
                let mut smart = false;
                if let Some(th) = g.saved.smart_ram {
                    let cooled = g.last_smart.is_none_or(|t| now.duration_since(t) >= SMART_COOLDOWN);
                    if stats.mem >= th as f32 && cooled && !g.busy && !scheduled {
                        g.last_smart = Some(now);
                        smart = true;
                    }
                }
                (scheduled, smart, g.next_at.map(|t| t.saturating_duration_since(now).as_secs()))
            };
            let _ = app.emit("tick", remaining);
            let _ = app.emit("stats", stats);
            if scheduled {
                do_clean(&app, true, "schedule");
            } else if smart {
                do_clean(&app, false, "smart");
            }
        }
    });
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    // Elevated helper started by run_tweaks: do the work and exit, no window.
    if args.get(1).map(String::as_str) == Some("--tweak-worker") && args.len() >= 6 {
        let code = tweaks::run_elevated_worker(std::path::Path::new(&args[2]), &args[3], args[4] == "1", args[5] == "1");
        std::process::exit(code);
    }
    let start_hidden = args.iter().any(|a| a == "--minimized");
    // After "Restart as admin" the old copy may still be closing, so don't hand over to it.
    let after_restart = args.iter().any(|a| a == "--after-restart");
    let saved = load_saved();
    let next_at = saved.interval_min.map(|m| Instant::now() + Duration::from_secs(m * 60));

    let mut builder = tauri::Builder::default();
    if !after_restart {
        // Opening the app again brings the running window forward instead of starting a second copy.
        builder = builder.plugin(tauri_plugin_single_instance::init(|app, _args, _cwd| show_window(app)));
    }
    builder
        .plugin(tauri_plugin_opener::init())
        .plugin(
            tauri_plugin_global_shortcut::Builder::new()
                .with_handler(|app, _shortcut, event| {
                    if event.state() == ShortcutState::Pressed {
                        clean_in_background(app, true, "hotkey");
                    }
                })
                .build(),
        )
        .manage(AppState(Mutex::new(Inner {
            saved,
            next_at,
            busy: false,
            last_smart: None,
            hotkey_error: None,
            tweaks_busy: false,
            boost: None,
        })))
        .setup(move |app| {
            let handle = app.handle();
            register_notifications();
            migrate_autostart();
            let timer = lock(handle).saved.timer_units;
            game::set_timer(timer);
            build_tray(handle)?;
            let hotkey = lock(handle).saved.hotkey.clone();
            if let Err(e) = register_hotkey(handle, hotkey.as_deref()) {
                lock(handle).hotkey_error = Some(e);
            }
            if !start_hidden {
                show_window(handle);
            }
            start_timer(handle.clone());
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            get_state,
            scan,
            clean_now,
            clean_ram,
            set_interval,
            set_notifications,
            set_startup,
            set_category,
            set_smart_ram,
            set_hotkey,
            add_exclusion,
            remove_exclusion,
            list_startup,
            set_startup_item,
            restart_as_admin,
            clear_history,
            minimize_to_tray,
            list_tweaks,
            set_picks,
            run_tweaks,
            set_boost,
            set_auto_boost,
            add_game,
            remove_game,
            running_apps,
            set_timer_res,
            ping_host,
            router_ip,
            trace_route,
            dns_test,
            current_dns,
            system_static,
            system_live,
            disk_health,
            speed_test
        ])
        .build(tauri::generate_context!())
        .expect("error while running SkyQuell")
        .run(|app, event| {
            // Put the power plan back if the app closes while boosting.
            if let tauri::RunEvent::Exit = event {
                boost_off(app);
            }
        });
}
