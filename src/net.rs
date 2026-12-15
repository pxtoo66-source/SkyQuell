//! Ping, route trace and DNS speed test. No admin needed.

use serde::Serialize;
use std::{
    net::{Ipv4Addr, SocketAddr, TcpStream, ToSocketAddrs, UdpSocket},
    time::{Duration, Instant},
};
use windows_sys::Win32::NetworkManagement::IpHelper::{
    GetBestRoute, GetNetworkParams, IcmpCloseHandle, IcmpCreateFile, IcmpSendEcho, FIXED_INFO_W2KSP1, ICMP_ECHO_REPLY,
    IP_ADDR_STRING, IP_OPTION_INFORMATION, IP_SUCCESS, IP_TTL_EXPIRED_TRANSIT, MIB_IPFORWARDROW,
};

pub fn resolve(host: &str) -> Option<Ipv4Addr> {
    if let Ok(ip) = host.parse::<Ipv4Addr>() {
        return Some(ip);
    }
    (host, 0).to_socket_addrs().ok()?.find_map(|a| match a {
        SocketAddr::V4(v) => Some(*v.ip()),
        _ => None,
    })
}

/// One ICMP echo with an optional TTL. Returns (reply address, status, round trip ms).
fn echo(ip: Ipv4Addr, ttl: Option<u8>, timeout_ms: u32) -> Option<(Ipv4Addr, u32, u32)> {
    unsafe {
        let h = IcmpCreateFile();
        if h.is_null() || h as isize == -1 {
            return None;
        }
        let data = *b"pxtoo-ping-32-bytes-of-payload!!";
        let mut opts: IP_OPTION_INFORMATION = std::mem::zeroed();
        opts.Ttl = ttl.unwrap_or(128);
        let mut buf = vec![0u8; std::mem::size_of::<ICMP_ECHO_REPLY>() + data.len() + 64];
        let n = IcmpSendEcho(
            h,
            u32::from_ne_bytes(ip.octets()),
            data.as_ptr().cast(),
            data.len() as u16,
            &opts,
            buf.as_mut_ptr().cast(),
            buf.len() as u32,
            timeout_ms,
        );
        let out = if n > 0 {
            let r = &*(buf.as_ptr() as *const ICMP_ECHO_REPLY);
            Some((Ipv4Addr::from(r.Address.to_ne_bytes()), r.Status, r.RoundTripTime))
        } else {
            None
        };
        IcmpCloseHandle(h);
        out
    }
}

#[derive(Serialize)]
pub struct Ping {
    pub ip: String,
    pub ms: Option<f32>,
    /// "icmp" or "tcp" (servers that ignore ping are timed with a TCP connect instead).
    pub method: &'static str,
}

pub fn ping(host: &str) -> Result<Ping, String> {
    let ip = resolve(host).ok_or_else(|| format!("Couldn't find {host}. Check the name or your connection."))?;
    if let Some((_, IP_SUCCESS, rtt)) = echo(ip, None, 1000) {
        return Ok(Ping { ip: ip.to_string(), ms: Some(rtt.max(1) as f32), method: "icmp" });
    }
    let t = Instant::now();
    let ms = TcpStream::connect_timeout(&SocketAddr::from((ip, 443)), Duration::from_millis(1500))
        .ok()
        .map(|_| t.elapsed().as_secs_f32() * 1000.0);
    Ok(Ping { ip: ip.to_string(), ms, method: if ms.is_some() { "tcp" } else { "icmp" } })
}

/// Your router (the next hop toward the internet).
pub fn gateway() -> Option<Ipv4Addr> {
    unsafe {
        let mut row: MIB_IPFORWARDROW = std::mem::zeroed();
        let dest = u32::from_ne_bytes([1, 1, 1, 1]);
        if GetBestRoute(dest, 0, &mut row) == 0 && row.dwForwardNextHop != 0 {
            Some(Ipv4Addr::from(row.dwForwardNextHop.to_ne_bytes()))
        } else {
            None
        }
    }
}

#[derive(Serialize, Clone)]
pub struct Hop {
    pub ttl: u8,
    pub ip: Option<String>,
    pub ms: Option<u32>,
    pub done: bool,
}

/// Traces the route one hop at a time, calling `on_hop` as each answers.
pub fn trace(host: &str, mut on_hop: impl FnMut(Hop)) -> Result<(), String> {
    let ip = resolve(host).ok_or_else(|| format!("Couldn't find {host}."))?;
    for ttl in 1..=30u8 {
        let mut best: Option<(Ipv4Addr, u32, u32)> = None;
        for _ in 0..2 {
            if let Some(r) = echo(ip, Some(ttl), 1000) {
                if r.1 == IP_SUCCESS || r.1 == IP_TTL_EXPIRED_TRANSIT {
                    if best.is_none_or(|b| r.2 < b.2) {
                        best = Some(r);
                    }
                }
            }
        }
        let done = best.is_some_and(|b| b.1 == IP_SUCCESS);
        on_hop(Hop { ttl, ip: best.map(|b| b.0.to_string()), ms: best.map(|b| b.2), done });
        if done {
            break;
        }
    }
    Ok(())
}

// ---------- DNS speed test ----------

pub const DNS_SERVERS: &[(&str, &str, &str)] = &[
    ("cf", "Cloudflare", "1.1.1.1"),
    ("google", "Google", "8.8.8.8"),
    ("quad9", "Quad9", "9.9.9.9"),
    ("opendns", "OpenDNS", "208.67.222.222"),
    ("adguard", "AdGuard", "94.140.14.14"),
];
const DOMAINS: &[&str] = &[
    "google.com", "youtube.com", "discord.com", "steampowered.com", "riotgames.com", "epicgames.com", "twitch.tv", "ea.com",
];

/// The DNS servers Windows is using right now.
pub fn current_dns() -> Vec<String> {
    let mut out = Vec::new();
    unsafe {
        let mut len = 0u32;
        GetNetworkParams(std::ptr::null_mut(), &mut len);
        if len == 0 {
            return out;
        }
        let mut buf = vec![0u64; (len as usize).div_ceil(8)];
        let info = buf.as_mut_ptr() as *mut FIXED_INFO_W2KSP1;
        if GetNetworkParams(info, &mut len) != 0 {
            return out;
        }
        let mut node: *const IP_ADDR_STRING = &(*info).DnsServerList;
        while !node.is_null() {
            let s = &(*node).IpAddress.String;
            let end = s.iter().position(|&c| c == 0).unwrap_or(s.len());
            let ip: String = s[..end].iter().map(|&c| c as u8 as char).collect();
            if !ip.is_empty() && !out.contains(&ip) {
                out.push(ip);
            }
            node = (*node).Next;
        }
    }
    out
}

fn query(server: Ipv4Addr, domain: &str) -> Option<f32> {
    let sock = UdpSocket::bind("0.0.0.0:0").ok()?;
    sock.set_read_timeout(Some(Duration::from_millis(1000))).ok()?;
    let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.subsec_nanos()).unwrap_or(7);
    let id = (nanos as u16) ^ ((nanos >> 16) as u16) ^ (domain.len() as u16).wrapping_mul(7919);
    let mut pkt = vec![(id >> 8) as u8, id as u8, 0x01, 0x00, 0, 1, 0, 0, 0, 0, 0, 0];
    for label in domain.split('.') {
        pkt.push(label.len() as u8);
        pkt.extend_from_slice(label.as_bytes());
    }
    pkt.extend_from_slice(&[0, 0, 1, 0, 1]);
    let t = Instant::now();
    sock.send_to(&pkt, (server, 53)).ok()?;
    let mut buf = [0u8; 512];
    loop {
        let (n, _) = sock.recv_from(&mut buf).ok()?;
        if n >= 12 && buf[0] == pkt[0] && buf[1] == pkt[1] {
            return Some(t.elapsed().as_secs_f32() * 1000.0);
        }
    }
}

#[derive(Serialize)]
pub struct DnsResult {
    pub key: String,
    pub name: String,
    pub ip: String,
    /// Average reply time, None if it never answered.
    pub ms: Option<f32>,
    pub failed: u32,
    /// Windows is using this server right now.
    pub current: bool,
}

pub fn dns_benchmark() -> Vec<DnsResult> {
    let mut list: Vec<(String, String, String)> =
        DNS_SERVERS.iter().map(|(k, n, ip)| (k.to_string(), n.to_string(), ip.to_string())).collect();
    // Add the main DNS Windows uses, unless it's one of the servers above.
    let cur = current_dns();
    if let Some(primary) = cur.first() {
        if !list.iter().any(|l| &l.2 == primary) {
            list.insert(0, ("current".into(), "Your current DNS".into(), primary.clone()));
        }
    }
    let primary = cur.first().cloned().unwrap_or_default();
    let handles: Vec<_> = list
        .into_iter()
        .map(|(key, name, ip)| {
            let current = ip == primary;
            std::thread::spawn(move || {
                let addr: Ipv4Addr = ip.parse().unwrap_or(Ipv4Addr::UNSPECIFIED);
                let mut times = Vec::new();
                let mut failed = 0;
                for _round in 0..2 {
                    for d in DOMAINS {
                        match query(addr, d) {
                            Some(ms) => times.push(ms),
                            None => failed += 1,
                        }
                    }
                }
                let ms = if times.is_empty() { None } else { Some(times.iter().sum::<f32>() / times.len() as f32) };
                DnsResult { key, name, ip, ms, failed, current }
            })
        })
        .collect();
    let mut out: Vec<DnsResult> = handles.into_iter().filter_map(|h| h.join().ok()).collect();
    out.sort_by(|a, b| a.ms.unwrap_or(f32::MAX).total_cmp(&b.ms.unwrap_or(f32::MAX)));
    out
}
