//! System tab: CPU, RAM, processes, GPU, network, disk health, sensors and a
//! speed test. Everything here is read-only.

use crate::sys::{self, wide};
use serde::{Deserialize, Serialize};
use std::{
    collections::HashMap,
    ffi::c_void,
    os::windows::process::CommandExt,
    process::Command,
    ptr::{null, null_mut},
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering},
        Arc, Mutex, OnceLock,
    },
    time::{Duration, Instant},
};
use windows_sys::Win32::{
    Foundation::{CloseHandle, FILETIME, INVALID_HANDLE_VALUE},
    NetworkManagement::IpHelper::{FreeMibTable, GetIfTable2, MIB_IF_TABLE2},
    Networking::WinHttp::*,
    System::{
        Diagnostics::ToolHelp::{CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS},
        Performance::{
            PdhAddEnglishCounterW, PdhCollectQueryData, PdhGetFormattedCounterArrayW, PdhGetFormattedCounterValue, PdhOpenQueryW,
            PDH_FMT_COUNTERVALUE, PDH_FMT_COUNTERVALUE_ITEM_W, PDH_FMT_DOUBLE, PDH_MORE_DATA,
        },
        ProcessStatus::{K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS},
        SystemInformation::{GetLogicalProcessorInformation, GetTickCount64, RelationProcessorCore, SYSTEM_LOGICAL_PROCESSOR_INFORMATION},
        Threading::{GetProcessTimes, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION},
    },
};
use winreg::{enums::HKEY_LOCAL_MACHINE, RegKey};

const NO_WINDOW: u32 = 0x0800_0000;

// ---------- fixed info ----------

#[derive(Serialize)]
pub struct Static {
    pub cpu_name: String,
    pub cores: u32,
    pub threads: u32,
    pub base_mhz: u32,
    pub ram_total: u64,
    pub os: String,
    pub pc_name: String,
}

pub fn static_info() -> Static {
    let hk = RegKey::predef(HKEY_LOCAL_MACHINE);
    let cpu = hk.open_subkey(r"HARDWARE\DESCRIPTION\System\CentralProcessor\0").ok();
    let cpu_name = cpu
        .as_ref()
        .and_then(|k| k.get_value::<String, _>("ProcessorNameString").ok())
        .map(|s| s.split_whitespace().collect::<Vec<_>>().join(" "))
        .unwrap_or_else(|| "Unknown CPU".into());
    let base_mhz = cpu.as_ref().and_then(|k| k.get_value::<u32, _>("~MHz").ok()).unwrap_or(0);

    let (mut cores, mut threads) = (0u32, 0u32);
    unsafe {
        let mut len = 0u32;
        GetLogicalProcessorInformation(null_mut(), &mut len);
        let n = len as usize / std::mem::size_of::<SYSTEM_LOGICAL_PROCESSOR_INFORMATION>();
        if n > 0 {
            let mut v: Vec<SYSTEM_LOGICAL_PROCESSOR_INFORMATION> = Vec::with_capacity(n);
            if GetLogicalProcessorInformation(v.as_mut_ptr(), &mut len) != 0 {
                v.set_len(len as usize / std::mem::size_of::<SYSTEM_LOGICAL_PROCESSOR_INFORMATION>());
                for e in &v {
                    if e.Relationship == RelationProcessorCore {
                        cores += 1;
                        threads += e.ProcessorMask.count_ones();
                    }
                }
            }
        }
    }
    if threads == 0 {
        threads = std::thread::available_parallelism().map(|n| n.get() as u32).unwrap_or(1);
    }

    let nt = hk.open_subkey(r"SOFTWARE\Microsoft\Windows NT\CurrentVersion").ok();
    let get = |n: &str| nt.as_ref().and_then(|k| k.get_value::<String, _>(n).ok()).unwrap_or_default();
    let build = get("CurrentBuild");
    let mut product = get("ProductName");
    if build.parse::<u32>().unwrap_or(0) >= 22000 {
        product = product.replace("Windows 10", "Windows 11");
    }
    let os = format!("{product} {} (build {build})", get("DisplayVersion")).replace("  ", " ");

    Static {
        cpu_name,
        cores,
        threads,
        base_mhz,
        ram_total: sys::mem_status().0,
        os,
        pc_name: std::env::var("COMPUTERNAME").unwrap_or_default(),
    }
}

// ---------- GPU through the kernel graphics interface (what Task Manager uses) ----------

#[repr(C)]
struct AdapterInfo {
    h: u32,
    luid_low: u32,
    luid_high: i32,
    sources: u32,
    precise: i32,
}
#[repr(C)]
struct EnumAdapters2 {
    num: u32,
    adapters: *mut AdapterInfo,
}
#[repr(C)]
struct QueryInfo {
    h: u32,
    kind: u32,
    data: *mut c_void,
    size: u32,
}
#[repr(C)]
struct CloseAdapter {
    h: u32,
}
#[repr(C)]
#[derive(Default)]
struct PerfData {
    index: u32,
    mem_freq: u64,
    max_mem_freq: u64,
    max_mem_freq_oc: u64,
    mem_bandwidth: u64,
    pcie_bandwidth: u64,
    fan_rpm: u32,
    power: u32,
    temperature: u32, // tenths of a degree C
    power_override: u8,
}
#[repr(C)]
struct RegInfo {
    adapter: [u16; 260],
    bios: [u16; 260],
    dac: [u16; 260],
    chip: [u16; 260],
}
#[repr(C)]
#[derive(Default)]
struct SegmentSize {
    dedicated_video: u64,
    dedicated_system: u64,
    shared_system: u64,
}

#[link(name = "gdi32")]
extern "system" {
    fn D3DKMTEnumAdapters2(p: *mut EnumAdapters2) -> i32;
    fn D3DKMTQueryAdapterInfo(p: *const QueryInfo) -> i32;
    fn D3DKMTCloseAdapter(p: *const CloseAdapter) -> i32;
}

const QAI_SEGMENTSIZE: u32 = 3;
const QAI_REGISTRYINFO: u32 = 8;
const QAI_ADAPTERTYPE: u32 = 15;
const QAI_PERFDATA: u32 = 62;

unsafe fn query<T>(h: u32, kind: u32, out: &mut T) -> bool {
    let q = QueryInfo { h, kind, data: (out as *mut T).cast(), size: std::mem::size_of::<T>() as u32 };
    D3DKMTQueryAdapterInfo(&q) >= 0
}

struct GpuRaw {
    luid: (u32, i32),
    name: String,
    vram_total: u64,
    temp: Option<f32>,
    fan: Option<u32>,
}

fn gpus_raw() -> Vec<GpuRaw> {
    let mut out: Vec<GpuRaw> = Vec::new();
    unsafe {
        let mut e = EnumAdapters2 { num: 0, adapters: null_mut() };
        if D3DKMTEnumAdapters2(&mut e) < 0 || e.num == 0 {
            return out;
        }
        let mut list: Vec<AdapterInfo> = (0..e.num).map(|_| std::mem::zeroed()).collect();
        e.adapters = list.as_mut_ptr();
        if D3DKMTEnumAdapters2(&mut e) < 0 {
            return out;
        }
        for a in list.iter().take(e.num as usize) {
            let mut kind = 0u32;
            let software = query(a.h, QAI_ADAPTERTYPE, &mut kind) && kind & 0b100 != 0;
            let mut reg: RegInfo = std::mem::zeroed();
            let name = if query(a.h, QAI_REGISTRYINFO, &mut reg) {
                let end = reg.adapter.iter().position(|&c| c == 0).unwrap_or(0);
                String::from_utf16_lossy(&reg.adapter[..end])
            } else {
                String::new()
            };
            let mut seg = SegmentSize::default();
            query(a.h, QAI_SEGMENTSIZE, &mut seg);
            let mut perf = PerfData::default();
            let has_perf = query(a.h, QAI_PERFDATA, &mut perf);
            D3DKMTCloseAdapter(&CloseAdapter { h: a.h });
            let luid = (a.luid_low, a.luid_high);
            if software || name.is_empty() || name.contains("Basic Render") || out.iter().any(|g| g.luid == luid) {
                continue;
            }
            out.push(GpuRaw {
                luid,
                name,
                vram_total: seg.dedicated_video,
                temp: (has_perf && perf.temperature > 0).then(|| perf.temperature as f32 / 10.0),
                fan: (has_perf && perf.fan_rpm > 0).then_some(perf.fan_rpm),
            });
        }
    }
    out
}

/// Reads "luid_0xHHHHHHHH_0xLLLLLLLL" from a GPU counter instance name.
fn parse_luid(inst: &str) -> Option<(u32, i32)> {
    let rest = &inst[inst.find("luid_0x")? + 7..];
    let high = u32::from_str_radix(rest.get(..8)?, 16).ok()?;
    let rest = rest.get(8..)?.strip_prefix("_0x")?;
    let low = u32::from_str_radix(rest.get(..8)?, 16).ok()?;
    Some((low, high as i32))
}

// ---------- live data ----------

#[derive(Serialize, Clone)]
pub struct Proc {
    pub name: String,
    pub count: u32,
    pub ram: u64,
    pub cpu: f32,
}

#[derive(Serialize)]
pub struct GpuLive {
    pub name: String,
    pub usage: f32,
    pub vram_used: u64,
    pub vram_total: u64,
    pub temp: Option<f32>,
    pub fan: Option<u32>,
}

#[derive(Serialize)]
pub struct Live {
    pub cpu: f32,
    pub cores: Vec<f32>,
    pub mhz: f32,
    pub uptime_s: u64,
    pub ram_used: u64,
    pub ram_total: u64,
    pub procs: u32,
    pub threads: u32,
    pub top_ram: Vec<Proc>,
    pub top_cpu: Vec<Proc>,
    pub gpus: Vec<GpuLive>,
    pub net_down: f64,
    pub net_up: f64,
    pub net_rx_total: u64,
    pub net_tx_total: u64,
    pub net_link_mbps: u64,
    pub net_adapter: String,
    pub board_temp: Option<f32>,
}

struct Mon {
    query: isize,
    cores: isize,
    perf: isize,
    gpu_engine: isize,
    gpu_mem: isize,
    thermal: isize,
    base_mhz: f32,
    prev_cpu: HashMap<u32, u64>,
    prev_net: Option<(u64, u64, Instant)>,
    prev_at: Instant,
}
unsafe impl Send for Mon {}

fn add(query: isize, path: &str) -> isize {
    let mut c = 0isize;
    let p = wide(path);
    unsafe { PdhAddEnglishCounterW(query, p.as_ptr(), 0, &mut c) };
    c
}

fn read_one(c: isize) -> f64 {
    if c == 0 {
        return 0.0;
    }
    unsafe {
        let mut v: PDH_FMT_COUNTERVALUE = std::mem::zeroed();
        if PdhGetFormattedCounterValue(c, PDH_FMT_DOUBLE, null_mut(), &mut v) == 0 && v.CStatus <= 1 {
            v.Anonymous.doubleValue
        } else {
            0.0
        }
    }
}

fn read_array(c: isize) -> Vec<(String, f64)> {
    if c == 0 {
        return Vec::new();
    }
    unsafe {
        let (mut size, mut count) = (0u32, 0u32);
        if PdhGetFormattedCounterArrayW(c, PDH_FMT_DOUBLE, &mut size, &mut count, null_mut()) != PDH_MORE_DATA || size == 0 {
            return Vec::new();
        }
        let mut buf = vec![0u64; (size as usize).div_ceil(8)];
        let items = buf.as_mut_ptr() as *mut PDH_FMT_COUNTERVALUE_ITEM_W;
        if PdhGetFormattedCounterArrayW(c, PDH_FMT_DOUBLE, &mut size, &mut count, items) != 0 {
            return Vec::new();
        }
        (0..count as usize)
            .map(|i| {
                let it = &*items.add(i);
                let mut n = 0;
                while *it.szName.add(n) != 0 {
                    n += 1;
                }
                let name = String::from_utf16_lossy(std::slice::from_raw_parts(it.szName, n));
                let v = if it.FmtValue.CStatus <= 1 { it.FmtValue.Anonymous.doubleValue } else { 0.0 };
                (name, v)
            })
            .collect()
    }
}

impl Mon {
    fn new() -> Self {
        let mut query = 0isize;
        unsafe { PdhOpenQueryW(null(), 0, &mut query) };
        let m = Mon {
            query,
            cores: add(query, r"\Processor(*)\% Processor Time"),
            perf: add(query, r"\Processor Information(_Total)\% Processor Performance"),
            gpu_engine: add(query, r"\GPU Engine(*)\Utilization Percentage"),
            gpu_mem: add(query, r"\GPU Adapter Memory(*)\Dedicated Usage"),
            thermal: add(query, r"\Thermal Zone Information(*)\Temperature"),
            base_mhz: static_info().base_mhz as f32,
            prev_cpu: HashMap::new(),
            prev_net: None,
            prev_at: Instant::now(),
        };
        unsafe { PdhCollectQueryData(query) };
        m
    }

    fn sample(&mut self) -> Live {
        unsafe { PdhCollectQueryData(self.query) };

        // CPU per core
        let mut cores: Vec<(usize, f32)> = Vec::new();
        let mut cpu = 0.0;
        for (n, v) in read_array(self.cores) {
            let v = v.clamp(0.0, 100.0) as f32;
            if n == "_Total" {
                cpu = v;
            } else if let Ok(i) = n.parse::<usize>() {
                cores.push((i, v));
            }
        }
        cores.sort_by_key(|c| c.0);
        let perf = read_one(self.perf) as f32;
        let mhz = if perf > 0.0 { self.base_mhz * perf / 100.0 } else { self.base_mhz };

        // Processes, grouped by name
        let now = Instant::now();
        let elapsed_100ns = now.duration_since(self.prev_at).as_nanos() as f64 / 100.0;
        self.prev_at = now;
        let threads_total = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(1) as f64;
        let mut groups: HashMap<String, Proc> = HashMap::new();
        let mut next_cpu = HashMap::new();
        let (mut procs, mut threads) = (0u32, 0u32);
        unsafe {
            let snap = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
            if snap != INVALID_HANDLE_VALUE {
                let mut e: PROCESSENTRY32W = std::mem::zeroed();
                e.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
                if Process32FirstW(snap, &mut e) != 0 {
                    loop {
                        procs += 1;
                        threads += e.cntThreads;
                        let len = e.szExeFile.iter().position(|&c| c == 0).unwrap_or(0);
                        let name = String::from_utf16_lossy(&e.szExeFile[..len]);
                        let (mut ram, mut cpu_pct) = (0u64, 0f32);
                        let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, e.th32ProcessID);
                        if !h.is_null() {
                            let mut pm: PROCESS_MEMORY_COUNTERS = std::mem::zeroed();
                            pm.cb = std::mem::size_of::<PROCESS_MEMORY_COUNTERS>() as u32;
                            if K32GetProcessMemoryInfo(h, &mut pm, pm.cb) != 0 {
                                ram = pm.WorkingSetSize as u64;
                            }
                            let (mut c, mut x, mut k, mut u): (FILETIME, FILETIME, FILETIME, FILETIME) = std::mem::zeroed();
                            if GetProcessTimes(h, &mut c, &mut x, &mut k, &mut u) != 0 {
                                let ft = |f: FILETIME| ((f.dwHighDateTime as u64) << 32) | f.dwLowDateTime as u64;
                                let t = ft(k) + ft(u);
                                if let Some(&p) = self.prev_cpu.get(&e.th32ProcessID) {
                                    if elapsed_100ns > 0.0 {
                                        cpu_pct = ((t.saturating_sub(p)) as f64 / elapsed_100ns / threads_total * 100.0) as f32;
                                    }
                                }
                                next_cpu.insert(e.th32ProcessID, t);
                            }
                            CloseHandle(h);
                        }
                        if e.th32ProcessID != 0 {
                            let g = groups.entry(name.to_lowercase()).or_insert(Proc { name: name.clone(), count: 0, ram: 0, cpu: 0.0 });
                            g.count += 1;
                            g.ram += ram;
                            g.cpu += cpu_pct;
                        }
                        if Process32NextW(snap, &mut e) == 0 {
                            break;
                        }
                    }
                }
                CloseHandle(snap);
            }
        }
        self.prev_cpu = next_cpu;
        let mut all: Vec<Proc> = groups.into_values().collect();
        all.sort_by(|a, b| b.ram.cmp(&a.ram));
        let top_ram: Vec<Proc> = all.iter().take(8).cloned().collect();
        all.sort_by(|a, b| b.cpu.total_cmp(&a.cpu));
        let top_cpu: Vec<Proc> = all.iter().filter(|p| p.name != "System Idle Process").take(8).cloned().collect();

        // GPUs
        let mut usage: HashMap<(u32, i32), HashMap<String, f64>> = HashMap::new();
        for (n, v) in read_array(self.gpu_engine) {
            if let (Some(l), Some(i)) = (parse_luid(&n), n.find("engtype_")) {
                *usage.entry(l).or_default().entry(n[i + 8..].to_string()).or_default() += v;
            }
        }
        let mut vram: HashMap<(u32, i32), u64> = HashMap::new();
        for (n, v) in read_array(self.gpu_mem) {
            if let Some(l) = parse_luid(&n) {
                *vram.entry(l).or_default() += v as u64;
            }
        }
        let gpus = gpus_raw()
            .into_iter()
            .map(|g| GpuLive {
                usage: usage.get(&g.luid).map(|m| m.values().cloned().fold(0.0, f64::max)).unwrap_or(0.0).clamp(0.0, 100.0) as f32,
                vram_used: vram.get(&g.luid).copied().unwrap_or(0),
                name: g.name,
                vram_total: g.vram_total,
                temp: g.temp,
                fan: g.fan,
            })
            .collect();

        // Network (physical adapters that are up)
        let (mut rx, mut tx, mut link, mut adapter, mut best_rx) = (0u64, 0u64, 0u64, String::new(), 0u64);
        unsafe {
            let mut t: *mut MIB_IF_TABLE2 = null_mut();
            if GetIfTable2(&mut t) == 0 && !t.is_null() {
                let rows = std::slice::from_raw_parts((*t).Table.as_ptr(), (*t).NumEntries as usize);
                for r in rows {
                    let hardware = r.InterfaceAndOperStatusFlags._bitfield & 1 != 0;
                    if hardware && r.OperStatus == 1 && r.Type != 24 {
                        rx += r.InOctets;
                        tx += r.OutOctets;
                        if r.InOctets >= best_rx {
                            best_rx = r.InOctets;
                            link = r.ReceiveLinkSpeed / 1_000_000;
                            let end = r.Description.iter().position(|&c| c == 0).unwrap_or(0);
                            adapter = String::from_utf16_lossy(&r.Description[..end]);
                        }
                    }
                }
                FreeMibTable(t.cast());
            }
        }
        let (net_down, net_up) = match self.prev_net {
            Some((prx, ptx, at)) => {
                let s = now.duration_since(at).as_secs_f64().max(0.001);
                (rx.saturating_sub(prx) as f64 / s, tx.saturating_sub(ptx) as f64 / s)
            }
            None => (0.0, 0.0),
        };
        self.prev_net = Some((rx, tx, now));

        let board_temp = read_array(self.thermal)
            .into_iter()
            .map(|(_, k)| k - 273.15)
            // Below room temperature means the PC reports a placeholder, not a real sensor.
            .filter(|c| *c >= 20.0 && *c < 150.0)
            .fold(None, |m: Option<f64>, c| Some(m.map_or(c, |m| m.max(c))))
            .map(|c| c as f32);

        let (ram_total, avail) = sys::mem_status();
        Live {
            cpu,
            cores: cores.into_iter().map(|c| c.1).collect(),
            mhz,
            uptime_s: unsafe { GetTickCount64() } / 1000,
            ram_used: ram_total - avail,
            ram_total,
            procs,
            threads,
            top_ram,
            top_cpu,
            gpus,
            net_down,
            net_up,
            net_rx_total: rx,
            net_tx_total: tx,
            net_link_mbps: link,
            net_adapter: adapter,
            board_temp,
        }
    }
}

pub fn live() -> Live {
    static MON: OnceLock<Mutex<Mon>> = OnceLock::new();
    let m = MON.get_or_init(|| Mutex::new(Mon::new()));
    m.lock().unwrap_or_else(|e| e.into_inner()).sample()
}

// ---------- disk health ----------

#[derive(Serialize, Deserialize)]
pub struct Disk {
    pub id: Option<i64>,
    pub name: Option<String>,
    pub media: Option<String>,
    pub bus: Option<String>,
    pub size: Option<u64>,
    pub health: Option<String>,
    pub status: Option<String>,
    pub letters: Option<String>,
    pub temp: Option<f64>,
    #[serde(rename = "tempMax")]
    pub temp_max: Option<f64>,
    pub wear: Option<f64>,
    pub hours: Option<f64>,
    #[serde(rename = "readErr")]
    pub read_err: Option<f64>,
    #[serde(rename = "writeErr")]
    pub write_err: Option<f64>,
}

const DISK_SCRIPT: &str = r#"
$ErrorActionPreference = 'SilentlyContinue'
[Console]::OutputEncoding = [Text.Encoding]::UTF8
$out = foreach ($d in Get-PhysicalDisk | Sort-Object { [int]$_.DeviceId }) {
  $r = $d | Get-StorageReliabilityCounter
  $letters = (Get-Partition -DiskNumber $d.DeviceId | Where-Object DriveLetter | ForEach-Object { "$($_.DriveLetter):" }) -join ' '
  [pscustomobject]@{
    id = [int]$d.DeviceId; name = "$($d.FriendlyName)".Trim(); media = "$($d.MediaType)"; bus = "$($d.BusType)"
    size = [uint64]$d.Size; health = "$($d.HealthStatus)"; status = ($d.OperationalStatus -join ', '); letters = $letters
    temp = $r.Temperature; tempMax = $r.TemperatureMax; wear = $r.Wear; hours = $r.PowerOnHours
    readErr = $r.ReadErrorsTotal; writeErr = $r.WriteErrorsTotal
  }
}
ConvertTo-Json -InputObject @($out) -Compress
"#;

pub fn disks() -> Result<Vec<Disk>, String> {
    let enc: String = {
        let bytes: Vec<u8> = DISK_SCRIPT.encode_utf16().flat_map(|u| u.to_le_bytes()).collect();
        base64(&bytes)
    };
    let out = Command::new("powershell")
        .args(["-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass", "-EncodedCommand", &enc])
        .creation_flags(NO_WINDOW)
        .output()
        .map_err(|e| format!("Couldn't read disks: {e}"))?;
    let text = String::from_utf8_lossy(&out.stdout);
    let text = text.trim().trim_start_matches('\u{feff}');
    if text.is_empty() {
        return Err("Windows didn't return any disks.".into());
    }
    serde_json::from_str(text).map_err(|e| format!("Couldn't read disk details: {e}"))
}

fn base64(data: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut s = String::with_capacity(data.len().div_ceil(3) * 4);
    for c in data.chunks(3) {
        let n = (c[0] as u32) << 16 | (*c.get(1).unwrap_or(&0) as u32) << 8 | *c.get(2).unwrap_or(&0) as u32;
        s.push(T[(n >> 18) as usize & 63] as char);
        s.push(T[(n >> 12) as usize & 63] as char);
        s.push(if c.len() > 1 { T[(n >> 6) as usize & 63] as char } else { '=' });
        s.push(if c.len() > 2 { T[n as usize & 63] as char } else { '=' });
    }
    s
}

// ---------- internet speed test (Cloudflare's public speed test) ----------

const HOST: &str = "speed.cloudflare.com";
const PHASE_TIME: Duration = Duration::from_secs(8);
/// Stop a phase early after this much data so fast lines don't use gigabytes.
const PHASE_CAP: u64 = 400 * 1024 * 1024;

struct H(*mut c_void);
impl Drop for H {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { WinHttpCloseHandle(self.0) };
        }
    }
}

fn open_request(verb: &str, path: &str) -> Option<(H, H, H)> {
    unsafe {
        let agent = wide("SkyQuell");
        let s = H(WinHttpOpen(agent.as_ptr(), WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY, null(), null(), 0));
        if s.0.is_null() {
            return None;
        }
        WinHttpSetTimeouts(s.0, 5000, 5000, 10000, 10000);
        let host = wide(HOST);
        let c = H(WinHttpConnect(s.0, host.as_ptr(), 443, 0));
        if c.0.is_null() {
            return None;
        }
        let (v, p) = (wide(verb), wide(path));
        let r = H(WinHttpOpenRequest(c.0, v.as_ptr(), p.as_ptr(), null(), null(), null(), WINHTTP_FLAG_SECURE | WINHTTP_FLAG_REFRESH));
        if r.0.is_null() {
            return None;
        }
        Some((s, c, r))
    }
}

fn download_worker(count: Arc<AtomicU64>, stop: Arc<AtomicBool>) {
    let mut buf = vec![0u8; 256 * 1024];
    while !stop.load(Ordering::Relaxed) {
        let Some((_s, _c, r)) = open_request("GET", "/__down?bytes=50000000") else { return };
        unsafe {
            if WinHttpSendRequest(r.0, null(), 0, null(), 0, 0, 0) == 0 || WinHttpReceiveResponse(r.0, null_mut()) == 0 {
                return;
            }
            loop {
                if stop.load(Ordering::Relaxed) {
                    return;
                }
                let mut n = 0u32;
                if WinHttpReadData(r.0, buf.as_mut_ptr().cast(), buf.len() as u32, &mut n) == 0 || n == 0 {
                    break;
                }
                count.fetch_add(n as u64, Ordering::Relaxed);
            }
        }
    }
}

fn upload_worker(count: Arc<AtomicU64>, stop: Arc<AtomicBool>) {
    const SIZE: u32 = 25_000_000;
    // Random-looking bytes so nothing along the way can compress them.
    let mut x: u32 = 0x9E37_79B9;
    let chunk: Vec<u8> = (0..64 * 1024)
        .map(|_| {
            x ^= x << 13;
            x ^= x >> 17;
            x ^= x << 5;
            x as u8
        })
        .collect();
    while !stop.load(Ordering::Relaxed) {
        let Some((_s, _c, r)) = open_request("POST", "/__up") else { return };
        unsafe {
            let hdr = wide("Content-Type: application/octet-stream");
            if WinHttpSendRequest(r.0, hdr.as_ptr(), u32::MAX, null(), 0, SIZE, 0) == 0 {
                return;
            }
            let mut sent = 0u32;
            while sent < SIZE {
                if stop.load(Ordering::Relaxed) {
                    return;
                }
                let n = (SIZE - sent).min(chunk.len() as u32);
                let mut w = 0u32;
                if WinHttpWriteData(r.0, chunk.as_ptr().cast(), n, &mut w) == 0 {
                    return;
                }
                sent += w;
                count.fetch_add(w as u64, Ordering::Relaxed);
            }
            WinHttpReceiveResponse(r.0, null_mut());
        }
    }
}

/// Runs workers for one phase, reporting Mbps as it goes. Returns the final Mbps.
fn phase(workers: usize, f: fn(Arc<AtomicU64>, Arc<AtomicBool>), mut report: impl FnMut(f64)) -> f64 {
    let count = Arc::new(AtomicU64::new(0));
    let stop = Arc::new(AtomicBool::new(false));
    let handles: Vec<_> = (0..workers)
        .map(|_| {
            let (c, s) = (count.clone(), stop.clone());
            std::thread::spawn(move || f(c, s))
        })
        .collect();
    let start = Instant::now();
    // The first second warms up the connections and isn't counted.
    let mut base: Option<(u64, Instant)> = None;
    let mut mbps = 0.0;
    while start.elapsed() < PHASE_TIME && count.load(Ordering::Relaxed) < PHASE_CAP {
        std::thread::sleep(Duration::from_millis(250));
        let now_bytes = count.load(Ordering::Relaxed);
        if base.is_none() && start.elapsed() >= Duration::from_secs(1) {
            base = Some((now_bytes, Instant::now()));
        }
        if let Some((b, t)) = base {
            let s = t.elapsed().as_secs_f64();
            if s > 0.2 {
                mbps = (now_bytes - b) as f64 * 8.0 / s / 1_000_000.0;
                report(mbps);
            }
        }
        if handles.iter().all(|h| h.is_finished()) {
            break;
        }
    }
    stop.store(true, Ordering::Relaxed);
    for h in handles {
        let _ = h.join();
    }
    if base.is_none() {
        // Very short test: measure over the whole time.
        let s = start.elapsed().as_secs_f64().max(0.1);
        mbps = count.load(Ordering::Relaxed) as f64 * 8.0 / s / 1_000_000.0;
    }
    mbps
}

#[derive(Serialize, Clone)]
pub struct SpeedProgress {
    pub phase: &'static str,
    pub mbps: f64,
}

#[derive(Serialize)]
pub struct SpeedResult {
    pub ping_ms: Option<f32>,
    pub jitter_ms: Option<f32>,
    pub down_mbps: f64,
    pub up_mbps: f64,
}

pub fn speed_test(mut progress: impl FnMut(SpeedProgress)) -> Result<SpeedResult, String> {
    progress(SpeedProgress { phase: "ping", mbps: 0.0 });
    let mut pings = Vec::new();
    for _ in 0..6 {
        if let Ok(p) = crate::net::ping(HOST) {
            if let Some(ms) = p.ms {
                pings.push(ms);
            }
        }
    }
    if pings.is_empty() && open_request("GET", "/__down?bytes=0").is_none() {
        return Err("Couldn't reach the speed test server. Check your connection.".into());
    }
    let ping_ms = (!pings.is_empty()).then(|| pings.iter().sum::<f32>() / pings.len() as f32);
    let jitter_ms = (pings.len() > 1)
        .then(|| pings.windows(2).map(|w| (w[1] - w[0]).abs()).sum::<f32>() / (pings.len() - 1) as f32);

    let down = phase(6, download_worker, |m| progress(SpeedProgress { phase: "download", mbps: m }));
    let up = phase(4, upload_worker, |m| progress(SpeedProgress { phase: "upload", mbps: m }));
    if down <= 0.0 && up <= 0.0 {
        return Err("The speed test server didn't answer. Try again in a moment.".into());
    }
    Ok(SpeedResult { ping_ms, jitter_ms, down_mbps: down, up_mbps: up })
}
