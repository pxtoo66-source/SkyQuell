//! Windows tweaks (performance, gaming, network, privacy...).
//! The actual changes live in tweaks.ps1, which runs elevated in a hidden PowerShell.

use crate::sys::{is_admin, wide};
use serde::Serialize;
use std::{
    io::{Read, Seek, SeekFrom},
    os::windows::process::CommandExt,
    path::{Path, PathBuf},
    process::Command,
    time::Duration,
};
use windows_sys::Win32::{
    Foundation::CloseHandle,
    System::Threading::WaitForSingleObject,
    UI::Shell::{ShellExecuteExW, SEE_MASK_NOASYNC, SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW},
};

const SCRIPT: &str = include_str!("tweaks.ps1");
const NO_WINDOW: u32 = 0x0800_0000;

#[derive(Serialize, Clone, Copy)]
pub struct Cat {
    pub key: &'static str,
    pub name: &'static str,
    pub desc: &'static str,
}

#[derive(Serialize, Clone, Copy)]
pub struct Tweak {
    pub id: &'static str,
    pub cat: &'static str,
    pub name: &'static str,
    pub desc: &'static str,
    /// Has a side effect people should think about first.
    pub warn: bool,
    /// Can be reverted with Undo.
    pub undo: bool,
    /// Preset tags: safe, game, lowend.
    pub tags: &'static [&'static str],
}

pub const CATS: &[Cat] = &[
    Cat { key: "perf", name: "Performance", desc: "Power plan, animations and system speed" },
    Cat { key: "game", name: "Gaming", desc: "Lower input lag and smoother games" },
    Cat { key: "lat", name: "Latency", desc: "Timer, input and interrupt tweaks from gaming tools" },
    Cat { key: "net", name: "Network", desc: "Ping, DNS and connection fixes" },
    Cat { key: "ram", name: "Memory", desc: "Background services that hold RAM" },
    Cat { key: "priv", name: "Privacy & debloat", desc: "Telemetry, ads and preinstalled apps" },
    Cat { key: "svc", name: "Updates", desc: "How Windows Update behaves" },
    Cat { key: "look", name: "Look & feel", desc: "Theme, taskbar and Explorer" },
    Cat { key: "tool", name: "Maintenance", desc: "Repair and one-off system tools" },
    Cat { key: "app", name: "Install apps", desc: "Popular apps through winget" },
];

macro_rules! t {
    ($id:literal, $cat:literal, $name:literal, $desc:literal, warn=$w:literal, undo=$u:literal, [$($tag:literal),*]) => {
        Tweak { id: $id, cat: $cat, name: $name, desc: $desc, warn: $w, undo: $u, tags: &[$($tag),*] }
    };
}

pub const TWEAKS: &[Tweak] = &[
    // Performance
    t!("perf.plan", "perf", "Ultimate Performance power plan", "Maximum performance plan with no CPU throttling", warn=false, undo=true, ["safe","game"]),
    t!("perf.powersave", "perf", "Turn off power saving", "No USB suspend, PCIe link saving or CPU core parking", warn=false, undo=true, ["game"]),
    t!("perf.hibernate", "perf", "Turn off hibernation", "Frees several GB on C:. Keep it on if Windows is on a hard drive", warn=false, undo=true, []),
    t!("perf.visual", "perf", "Visual effects for performance", "Animations off, smooth fonts kept", warn=false, undo=true, ["safe","lowend"]),
    t!("perf.transparency", "perf", "Turn off transparency", "Less GPU work from the blur effect", warn=false, undo=true, ["lowend"]),
    t!("perf.shutdown", "perf", "Faster shutdown, no startup delay", "Shorter wait for stuck apps, startup apps open at once", warn=false, undo=true, ["safe","lowend"]),
    t!("perf.priority", "perf", "Priority boost for the app in front", "Small effect; results differ from PC to PC", warn=false, undo=true, []),
    t!("perf.lastaccess", "perf", "Stop last-access disk writes", "NTFS stops writing a timestamp every time a file is read", warn=false, undo=true, ["safe","lowend"]),
    t!("perf.defender", "perf", "Lighter Defender scans", "Protection stays on; background scans use less CPU", warn=false, undo=true, ["safe","lowend"]),
    // Gaming
    t!("game.mode", "game", "Game Mode on, Game Bar recording off", "Game Mode on, no background capture, fullscreen optimisations off", warn=false, undo=true, ["safe","game"]),
    t!("game.hags", "game", "Hardware-accelerated GPU scheduling", "Lower latency on supported GPUs (needs a restart)", warn=false, undo=true, ["game"]),
    t!("game.mmcss", "game", "Game CPU / GPU priority", "Gives games a higher scheduling priority; small effect on most PCs", warn=false, undo=true, ["game"]),
    t!("game.mouse", "game", "Turn off mouse acceleration", "1:1 mouse movement (Enhance pointer precision off)", warn=false, undo=true, ["safe","game"]),
    t!("game.sticky", "game", "No Sticky Keys popups", "No popup when you tap Shift five times in a game", warn=false, undo=true, ["safe","game"]),
    t!("game.hvci", "game", "Turn off Memory Integrity", "Can add FPS on older CPUs but lowers security. Updates may turn it back on", warn=true, undo=true, []),
    t!("game.vmp", "game", "Turn off Virtual Machine Platform", "Breaks WSL2, Android apps and some emulators", warn=true, undo=true, []),
    // Network
    t!("net.tcp", "net", "TCP tuning", "Autotuning normal, RSS on, ECN, timestamps and heuristics off", warn=false, undo=true, ["safe","game"]),
    t!("net.nagle", "net", "Turn off Nagle (lower ping)", "Helps some online games that don't set it themselves", warn=false, undo=true, ["game"]),
    t!("net.dns_cf", "net", "DNS: Cloudflare 1.1.1.1", "Fast, private DNS on connected adapters", warn=false, undo=true, []),
    t!("net.dns_google", "net", "DNS: Google 8.8.8.8", "Alternative to Cloudflare. Pick only one", warn=false, undo=true, []),
    t!("net.dns_quad9", "net", "DNS: Quad9 9.9.9.9", "Private DNS that also blocks known malware sites", warn=false, undo=true, []),
    t!("net.dns_opendns", "net", "DNS: OpenDNS", "Cisco's public DNS", warn=false, undo=true, []),
    t!("net.dns_adguard", "net", "DNS: AdGuard", "Blocks ads and trackers for the whole PC", warn=false, undo=true, []),
    t!("net.adapter_latency", "net", "Network card low-latency mode", "Interrupt moderation, Green / energy-saving Ethernet and flow control off", warn=false, undo=true, ["game"]),
    // Latency
    t!("lat.globaltimer", "lat", "Allow a system-wide timer", "Windows 11: lets a 0.5 ms timer from the Game tab apply to games too (restart)", warn=false, undo=true, ["game"]),
    t!("lat.throttling", "lat", "Turn off power throttling", "Windows stops slowing down apps it thinks are in the background", warn=false, undo=true, ["game"]),
    t!("lat.mpo", "lat", "Turn off Multiplane Overlay", "Fixes flicker and stutter on some NVIDIA / AMD setups (restart)", warn=false, undo=true, []),
    t!("lat.dynamictick", "lat", "Turn off dynamic tick", "Steadier timer at the cost of a little power. If BitLocker is on, keep your recovery key handy", warn=true, undo=true, []),
    t!("lat.inputbuffer", "lat", "Smaller mouse / keyboard buffer", "Input reaches games a bit sooner. Undo if clicks or keys get missed", warn=true, undo=true, []),
    t!("lat.msi", "lat", "MSI mode for GPU and network card", "Message-signalled interrupts for lower DPC latency. Many cards use it already (restart)", warn=true, undo=true, []),
    t!("net.adapter_power", "net", "Network adapter never sleeps", "Stops random lag spikes from power saving", warn=false, undo=true, ["game"]),
    t!("net.qos", "net", "Remove QoS bandwidth reserve", "Lets apps use all of your bandwidth", warn=false, undo=true, []),
    t!("net.p2p", "net", "Stop sharing updates with other PCs", "Turns off Delivery Optimization uploads", warn=false, undo=true, ["safe","lowend"]),
    t!("net.flush", "net", "Flush DNS cache", "Fixes sites that don't load after a DNS change", warn=false, undo=false, []),
    t!("net.reset", "net", "Reset network stack", "Winsock and IP reset plus DNS flush. Restart afterwards", warn=true, undo=false, []),
    // Memory
    t!("ram.standby", "ram", "Purge standby memory now", "Releases cached memory instantly. The effect is temporary", warn=false, undo=false, ["lowend"]),
    t!("ram.sysmain", "ram", "Turn off SysMain and Prefetch", "Less cache, but apps can open slower. Only if SysMain spikes your disk", warn=false, undo=true, []),
    t!("ram.search", "ram", "Turn off Search indexing", "Saves RAM and disk activity; file search gets slower", warn=false, undo=true, ["lowend"]),
    t!("ram.svchost", "ram", "Merge service processes", "Fewer svchost processes on PCs with 12 GB RAM or less (restart)", warn=false, undo=true, ["lowend"]),
    t!("ram.browser", "ram", "Browser memory saver", "Edge and Chrome put idle tabs to sleep after 5 minutes", warn=false, undo=true, ["lowend"]),
    t!("ram.spooler", "ram", "Turn off Print Spooler", "Only if you never print. Printing stops working", warn=true, undo=true, []),
    t!("ram.bt", "ram", "Turn off Bluetooth and touch keyboard", "Only if you use neither", warn=true, undo=true, []),
    t!("ram.cdp", "ram", "Turn off Connected Devices", "Stops cross-device and nearby sharing in the background", warn=false, undo=true, []),
    t!("ram.geo", "ram", "Turn off location service", "Apps can no longer read your location", warn=false, undo=true, []),
    t!("ram.xbox", "ram", "Turn off Xbox services", "Breaks the Xbox app and Game Pass", warn=true, undo=true, []),
    // Privacy
    t!("priv.telemetry", "priv", "Turn off telemetry", "Data collection policy, DiagTrack service and tracking tasks", warn=false, undo=true, ["safe","lowend"]),
    t!("priv.ads", "priv", "No ads, tips or auto-installed apps", "No promoted apps, suggestions or lock-screen ads", warn=false, undo=true, ["safe","lowend"]),
    t!("priv.bing", "priv", "No Bing results in Start search", "Start search stays on your PC and gets faster", warn=false, undo=true, ["safe","lowend"]),
    t!("priv.highlights", "priv", "No search highlights", "No banners or web content in the search box", warn=false, undo=true, ["safe"]),
    t!("priv.copilot", "priv", "Turn off Copilot, Widgets and News", "Removes the AI and news panels (frees RAM too)", warn=false, undo=true, ["lowend"]),
    t!("priv.bgapps", "priv", "Stop background apps", "Store apps stop running after you close them", warn=false, undo=true, ["lowend"]),
    t!("priv.activity", "priv", "Turn off Activity History and Recall", "No timeline upload and no AI analysis of your screen", warn=false, undo=true, ["safe"]),
    t!("priv.wer", "priv", "Turn off error reporting", "No crash reports sent to Microsoft", warn=false, undo=true, ["lowend"]),
    t!("priv.edge", "priv", "Edge: no startup boost or background mode", "Edge stops preloading and running when closed", warn=false, undo=true, ["lowend"]),
    t!("priv.bloat", "priv", "Remove preinstalled apps", "News, Weather, Solitaire, Teams, Skype, Clipchamp and more", warn=true, undo=false, []),
    t!("priv.onedrive", "priv", "Uninstall OneDrive", "Removes the OneDrive app. Your files stay on disk", warn=true, undo=true, []),
    t!("priv.smb1", "priv", "Turn off SMBv1", "Closes an old, insecure file-sharing protocol", warn=false, undo=true, ["safe"]),
    t!("priv.remote", "priv", "Turn off Remote Assistance", "No incoming remote-help connections", warn=false, undo=true, []),
    // Updates
    t!("svc.unneeded", "svc", "Turn off unused services", "Maps, Fax, Retail demo, Phone, Parental controls, NFC, WMP sharing", warn=false, undo=true, ["lowend"]),
    t!("svc.autoreboot", "svc", "No forced restart after updates", "Windows won't reboot while you're signed in", warn=false, undo=true, ["safe"]),
    t!("svc.gpudrivers", "svc", "Keep my GPU driver", "Windows Update stops replacing your NVIDIA / AMD driver", warn=false, undo=true, ["game"]),
    // Look
    t!("look.dark", "look", "Dark mode", "Dark theme for apps and Windows", warn=false, undo=true, []),
    t!("look.accent", "look", "Lavender accent color", "SkyQuell lavender on Start, taskbar, title bars and borders", warn=false, undo=true, []),
    t!("look.files", "look", "Show file extensions and hidden files", "See .exe, .bat, .png and hidden items", warn=false, undo=true, []),
    t!("look.explorer", "look", "Explorer opens This PC, compact view", "A denser, cleaner file manager", warn=false, undo=true, []),
    t!("look.menu", "look", "Classic right-click menu", "Full menu without \"Show more options\" (Windows 11)", warn=false, undo=true, []),
    t!("look.taskbar", "look", "Clean taskbar", "Left aligned, no Widgets, Chat or Task View, search icon only", warn=false, undo=true, []),
    t!("look.desktop", "look", "Classic desktop icons", "This PC, your user folder and Control Panel", warn=false, undo=true, []),
    t!("look.cleartype", "look", "Sharper fonts", "ClearType text rendering", warn=false, undo=true, []),
    // Maintenance
    t!("tool.restore", "tool", "Create a restore point", "A safety snapshot you can roll back to", warn=false, undo=false, []),
    t!("tool.reserved", "tool", "Turn off reserved storage", "Gives back about 7 GB. Keep some space free for updates", warn=false, undo=true, []),
    t!("tool.dism", "tool", "Component store cleanup", "Shrinks the WinSxS folder. Takes several minutes", warn=false, undo=false, []),
    t!("tool.repair", "tool", "Repair Windows (DISM + SFC)", "Finds and repairs broken system files. Takes a while", warn=false, undo=false, []),
    t!("tool.trim", "tool", "Optimize drives", "TRIM for SSDs, defrag for hard drives, picked automatically", warn=false, undo=false, []),
    t!("tool.explorer", "tool", "Restart Explorer", "Applies taskbar and theme changes right away", warn=false, undo=false, []),
    t!("tool.sysinfo", "tool", "Show system info", "CPU, GPU, RAM and disks, shown in the log", warn=false, undo=false, []),
    // Apps
    t!("app.brave", "app", "Brave", "winget: Brave.Brave", warn=false, undo=true, []),
    t!("app.firefox", "app", "Firefox", "winget: Mozilla.Firefox", warn=false, undo=true, []),
    t!("app.chrome", "app", "Google Chrome", "winget: Google.Chrome", warn=false, undo=true, []),
    t!("app.7zip", "app", "7-Zip", "winget: 7zip.7zip", warn=false, undo=true, []),
    t!("app.vlc", "app", "VLC media player", "winget: VideoLAN.VLC", warn=false, undo=true, []),
    t!("app.npp", "app", "Notepad++", "winget: Notepad++.Notepad++", warn=false, undo=true, []),
    t!("app.vscode", "app", "Visual Studio Code", "winget: Microsoft.VisualStudioCode", warn=false, undo=true, []),
    t!("app.git", "app", "Git", "winget: Git.Git", warn=false, undo=true, []),
    t!("app.powertoys", "app", "PowerToys", "winget: Microsoft.PowerToys", warn=false, undo=true, []),
    t!("app.everything", "app", "Everything (instant search)", "winget: voidtools.Everything", warn=false, undo=true, []),
    t!("app.sharex", "app", "ShareX", "winget: ShareX.ShareX", warn=false, undo=true, []),
    t!("app.steam", "app", "Steam", "winget: Valve.Steam", warn=false, undo=true, []),
    t!("app.epic", "app", "Epic Games Launcher", "winget: EpicGames.EpicGamesLauncher", warn=false, undo=true, []),
    t!("app.discord", "app", "Discord", "winget: Discord.Discord", warn=false, undo=true, []),
    t!("app.hwinfo", "app", "HWiNFO", "winget: REALiX.HWiNFO", warn=false, undo=true, []),
    t!("app.afterburner", "app", "MSI Afterburner", "winget: Guru3D.Afterburner", warn=false, undo=true, []),
];

pub fn known(id: &str) -> bool {
    TWEAKS.iter().any(|t| t.id == id)
}

/// Runs the script for `ids` and waits. Must already be elevated.
/// The script file goes in %SystemRoot%\Temp, where other users can't change it.
pub fn run_elevated_worker(log: &Path, ids: &str, undo: bool, restore: bool) -> i32 {
    let ids: Vec<&str> = ids.split(',').filter(|i| known(i)).collect();
    let dir = std::env::var_os("SystemRoot").map(PathBuf::from).unwrap_or_else(|| "C:\\Windows".into()).join("Temp");
    let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
    let script = dir.join(format!("pxtoo-tweaks-{}-{nanos}.ps1", std::process::id()));
    // BOM so Windows PowerShell 5.1 reads the file as UTF-8.
    if std::fs::write(&script, format!("\u{FEFF}{SCRIPT}")).is_err() {
        let _ = std::fs::write(log, "@@FAIL|run|Couldn't write the tweak script\r\n@@DONE\r\n");
        return 1;
    }
    let mut cmd = Command::new("powershell.exe");
    cmd.args(["-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass", "-WindowStyle", "Hidden", "-File"])
        .arg(&script)
        .arg("-Ids")
        .arg(ids.join(","))
        .arg("-LogFile")
        .arg(log);
    if undo {
        cmd.arg("-Undo");
    }
    if restore {
        cmd.arg("-Restore");
    }
    let code = cmd.creation_flags(NO_WINDOW).status().map(|s| s.code().unwrap_or(1)).unwrap_or(1);
    let _ = std::fs::remove_file(&script);
    code
}

/// Starts the work: in this process if we're admin, otherwise through a UAC prompt.
/// Returns a function that tells whether it has finished.
pub fn start(log: PathBuf, ids: Vec<String>, undo: bool, restore: bool) -> Result<Box<dyn FnMut() -> bool + Send>, String> {
    let ids = ids.join(",");
    if is_admin() {
        let h = std::thread::spawn(move || run_elevated_worker(&log, &ids, undo, restore));
        return Ok(Box::new(move || h.is_finished()));
    }
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let params = format!(
        "--tweak-worker \"{}\" \"{}\" {} {}",
        log.display(),
        ids,
        if undo { 1 } else { 0 },
        if restore { 1 } else { 0 }
    );
    let verb = wide("runas");
    let file = wide(&exe.display().to_string());
    let params_w = wide(&params);
    let mut info: SHELLEXECUTEINFOW = unsafe { std::mem::zeroed() };
    info.cbSize = std::mem::size_of::<SHELLEXECUTEINFOW>() as u32;
    info.fMask = SEE_MASK_NOCLOSEPROCESS | SEE_MASK_NOASYNC;
    info.lpVerb = verb.as_ptr();
    info.lpFile = file.as_ptr();
    info.lpParameters = params_w.as_ptr();
    info.nShow = 0;
    if unsafe { ShellExecuteExW(&mut info) } == 0 || info.hProcess.is_null() {
        return Err("Windows didn't give admin permission, so nothing was changed.".into());
    }
    let handle = info.hProcess as usize; // raw handle, moved into the closure
    Ok(Box::new(move || {
        let h = handle as *mut core::ffi::c_void;
        if unsafe { WaitForSingleObject(h, 0) } == 0 {
            unsafe { CloseHandle(h) };
            true
        } else {
            false
        }
    }))
}

/// Reads the log from `pos`, returning new complete lines.
pub fn read_new(log: &Path, pos: &mut u64) -> Vec<String> {
    let mut out = Vec::new();
    if let Ok(mut f) = std::fs::File::open(log) {
        if f.seek(SeekFrom::Start(*pos)).is_ok() {
            let mut buf = Vec::new();
            if f.read_to_end(&mut buf).is_ok() {
                if let Some(end) = buf.iter().rposition(|&b| b == b'\n') {
                    let chunk = String::from_utf8_lossy(&buf[..=end]);
                    out.extend(chunk.lines().map(|l| l.trim_end().to_string()).filter(|l| !l.is_empty()));
                    *pos += end as u64 + 1;
                }
            }
        }
    }
    out
}

pub const POLL: Duration = Duration::from_millis(300);
