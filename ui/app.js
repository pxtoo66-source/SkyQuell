// Talks to the Rust side through Tauri's global API.
// When opened in a plain browser (for design previews) a small fake backend is used instead.
const T = window.__TAURI__ || fakeBackend();
const invoke = T.core.invoke;
const listen = T.event.listen;

const $ = (s) => document.querySelector(s);
const $$ = (s) => document.querySelectorAll(s);
const esc = (s) => String(s).replace(/[&<>"']/g, (c) => ({ "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;", "'": "&#39;" }[c]));

const CHIPS = [[null, "Off"], [10, "10 min"], [30, "30 min"], [60, "1 hour"], [1440, "24 hours"]];
const SMART = [[null, "Off"], [70, "70%"], [80, "80%"], [90, "90%"]];
const TRIGGERS = { manual: "", schedule: " · scheduled", smart: " · smart RAM", hotkey: " · hotkey", tray: " · tray", boost: " · game booster" };
const RING = 314.16;

let state = null;
let scanData = null;
let remaining = null;
let busyLocal = false;
const cpuHist = [];
const ramHist = [];

// ---------- formatting ----------
function bytes(n) {
  if (!n) return "0 KB";
  const u = ["B", "KB", "MB", "GB", "TB"];
  let i = 0;
  while (n >= 1024 && i < u.length - 1) { n /= 1024; i++; }
  return `${n.toFixed(n >= 100 || i < 2 ? 0 : 1)} ${u[i]}`;
}
function clock(s) {
  const h = Math.floor(s / 3600), m = Math.floor((s % 3600) / 60), sec = s % 60;
  const p = (x) => String(x).padStart(2, "0");
  return h ? `${h}:${p(m)}:${p(sec)}` : `${p(m)}:${p(sec)}`;
}
function ago(ms) {
  const s = Math.max(0, Math.round((Date.now() - ms) / 1000));
  if (s < 60) return "just now";
  if (s < 3600) return `${Math.floor(s / 60)} min ago`;
  if (s < 86400) return `${Math.floor(s / 3600)} h ago`;
  return new Date(ms).toLocaleDateString();
}
function every(m) {
  if (m % 1440 === 0) return m === 1440 ? "every 24 hours" : `every ${m / 1440} days`;
  if (m % 60 === 0) return m === 60 ? "every hour" : `every ${m / 60} hours`;
  return `every ${m} min`;
}
function prettyKey(h) {
  return h ? h.split("+").map((k) => k.replace(/^Key/, "").replace(/^Digit/, "")).join(" + ") : "Off";
}

const ICONS = {
  folder: '<path d="M3 7a2 2 0 0 1 2-2h4l2 2h8a2 2 0 0 1 2 2v8a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2z"/>',
  bolt: '<path d="M13 2 4 14h7l-1 8 9-12h-7z"/>',
  globe: '<circle cx="12" cy="12" r="9"/><path d="M3 12h18M12 3a14 14 0 0 1 0 18M12 3a14 14 0 0 0 0 18"/>',
  image: '<rect x="3" y="4" width="18" height="16" rx="2"/><circle cx="9" cy="10" r="2"/><path d="m21 16-5-5-9 9"/>',
  alert: '<path d="M10.3 3.9 1.8 18a2 2 0 0 0 1.7 3h17a2 2 0 0 0 1.7-3L13.7 3.9a2 2 0 0 0-3.4 0z"/><path d="M12 9v4M12 17h.01"/>',
  download: '<path d="M12 3v12M7 10l5 5 5-5M5 21h14"/>',
  trash: '<path d="M3 6h18M8 6V4h8v2M6 6l1 14h10l1-14"/>',
  disk: '<rect x="3" y="5" width="18" height="14" rx="2"/><path d="M7 15h.01M11 15h6"/>',
  usb: '<path d="M8 3h8v7H8zM6 10h12v8a3 3 0 0 1-3 3H9a3 3 0 0 1-3-3z"/>',
  app: '<rect x="3" y="3" width="7" height="7" rx="1.5"/><rect x="14" y="3" width="7" height="7" rx="1.5"/><rect x="3" y="14" width="7" height="7" rx="1.5"/><rect x="14" y="14" width="7" height="7" rx="1.5"/>',
};
const CAT_ICON = { user: "folder", windows: "folder", prefetch: "bolt", browsers: "globe", thumbs: "image", dumps: "alert", update: "download", recycle: "trash" };
const icon = (name) => `<svg viewBox="0 0 24 24" class="ico">${ICONS[name]}</svg>`;

// ---------- rendering ----------
const isBusy = () => busyLocal || (state && state.busy);

function chipRow(el, chips, cur, custom) {
  const known = chips.some(([v]) => v === cur);
  const html = chips.map(([v, label]) => `<button class="chip ${v === cur ? "active" : ""}" data-v="${v ?? ""}">${label}</button>`);
  if (custom) html.push(`<button class="chip ${known ? "" : "active"}" data-custom>${known ? "Custom" : `${cur} min`}</button>`);
  el.innerHTML = html.join("");
}

function setTag(el, on, onText = "On") {
  el.textContent = on ? onText : "Off";
  el.className = `tag ${on ? "on" : ""}`;
}

function renderTimer() {
  const on = state && state.interval_min != null && remaining != null;
  $("#countdown").textContent = on ? clock(remaining) : "--:--";
  $("#countdown").classList.toggle("off", !on);
  $("#countdownSub").textContent = on ? `Until next cleanup · ${every(state.interval_min)}` : "Pick how often to clean";
  const el = $("#status");
  if (isBusy()) { el.className = "pill on"; el.innerHTML = `<span class="dot"></span>Cleaning…`; }
  else if (on) { el.className = "pill on"; el.innerHTML = `<span class="dot"></span>Next cleanup in ${clock(remaining)}`; }
  else if (state && state.smart_ram) { el.className = "pill on"; el.innerHTML = `<span class="dot"></span>Smart RAM at ${state.smart_ram}%`; }
  else { el.className = "pill"; el.textContent = "Auto-clean is off"; }
}

function renderButtons() {
  const busy = isBusy();
  for (const id of ["#btnClean", "#btnRam", "#btnCleanSel"]) $(id).disabled = busy;
  $("#btnClean").textContent = busy ? "Cleaning…" : "Clean now";
  $("#btnCleanSel").textContent = busy ? "Cleaning…" : "Clean selected";
  document.body.classList.toggle("busy", busy);
}

function renderActivity() {
  const h = state.history;
  $("#totals").innerHTML = `
    <div class="stat"><b>${state.cleans}</b><span>cleanups</span></div>
    <div class="stat"><b>${bytes(state.total_freed)}</b><span>disk freed</span></div>
    <div class="stat"><b>${state.total_files.toLocaleString()}</b><span>files removed</span></div>`;
  $("#btnClearHistory").classList.toggle("hidden", !h.length);
  $("#activityList").innerHTML = h.length ? h.map((r) => `
    <div class="act">
      <b>${r.full ? "Junk + RAM" : "RAM only"}${TRIGGERS[r.trigger] ?? ""}</b>
      <span class="when">${ago(r.at_ms)}</span>
      <span class="what">${r.full ? `${bytes(r.freed_disk)} · ${r.deleted.toLocaleString()} files` +
        (r.skipped ? ` (${r.skipped} in use)` : "") + " · " : ""}${bytes(r.freed_ram)} RAM</span>
    </div>`).join("") : `<div class="empty">No cleanups yet</div>`;
}

function renderExclusions() {
  const ex = state.exclusions;
  $("#exCount").textContent = ex.length;
  $("#exList").innerHTML = ex.length ? ex.map((e) => `
    <div class="ex"><span title="${esc(e)}">${esc(e)}</span><button data-ex="${esc(e)}" title="Remove">✕</button></div>`).join("")
    : `<div class="empty">Nothing excluded</div>`;
}

function renderSettings() {
  $("#optStartup").checked = state.startup;
  $("#optNotify").checked = state.notifications;
  $("#optHotkey").checked = !!state.hotkey;
  const btn = $("#hotkeyBtn");
  if (!btn.classList.contains("recording")) btn.textContent = prettyKey(state.hotkey ?? lastHotkey);
  $("#hotkeySub").textContent = state.hotkey_error || "Clean now from anywhere · click the keys to change";
  $("#adminSlot").innerHTML = state.is_admin
    ? `<span class="tag on">Active</span>`
    : `<button class="btn slim" data-admin>Restart as admin</button>`;
  setTag($("#adminTag"), state.is_admin, "Active");
  $("#adminText").textContent = state.is_admin
    ? "Running as administrator, so every location can be cleaned fully."
    : "Windows temp files, Prefetch and the Update cache can only be fully cleaned with admin rights.";
  $("#adminCard").querySelector("[data-admin]").classList.toggle("hidden", state.is_admin);
}

function render() {
  if (!state) return;
  remaining = state.remaining_secs;
  chipRow($("#intervals"), CHIPS, state.interval_min, true);
  setTag($("#autoState"), state.interval_min != null);
  chipRow($("#smartChips"), SMART, state.smart_ram, false);
  setTag($("#smartState"), state.smart_ram != null, `≥ ${state.smart_ram}%`);
  $("#smartSub").textContent = state.smart_ram
    ? `Frees RAM by itself when usage goes above ${state.smart_ram}% (at most every 2 min).`
    : "Frees RAM by itself when usage goes above:";
  renderTimer();
  renderButtons();
  renderActivity();
  renderExclusions();
  renderSettings();
  renderGame();
}

function renderScan() {
  const s = scanData;
  if (!s) return;
  const used = s.mem_total - s.mem_avail;
  const pct = s.mem_total ? Math.round((used / s.mem_total) * 100) : 0;
  $("#memPct").textContent = `${pct}%`;
  $("#ringFg").style.strokeDashoffset = RING * (1 - pct / 100);

  const sel = s.categories.filter((c) => c.enabled);
  const total = sel.reduce((a, c) => a + c.bytes, 0);
  const files = sel.reduce((a, c) => a + c.files, 0);
  $("#junkTotal").textContent = bytes(total);
  $("#junkSub").textContent = `${files.toLocaleString()} junk files in ${sel.length} selected locations`;
  $("#selTotal").textContent = `${bytes(total)} selected · ${files.toLocaleString()} files`;

  $("#categories").innerHTML = s.categories.map((c) => `
    <div class="item ${c.enabled ? "" : "off"}">
      <div class="ii">${icon(CAT_ICON[c.key] || "folder")}</div>
      <div class="iname">${c.name}${c.needs_admin ? `<span class="badge">Needs admin</span>` : ""}</div>
      <div class="isize">${c.found ? bytes(c.bytes) : "—"}</div>
      <input type="checkbox" class="switch" data-cat="${c.key}" ${c.enabled ? "checked" : ""} />
      <div class="idesc">${c.desc}</div>
      <div class="ifiles">${c.found ? `${c.files.toLocaleString()} ${c.key === "recycle" ? "items" : "files"}` : "not found"}</div>
    </div>`).join("");

  $("#drives").innerHTML = s.drives.map((d) => {
    const usedPct = Math.round(((d.total - d.free) / d.total) * 100);
    return `
    <div class="drive">
      <div class="di">${icon(d.removable ? "usb" : "disk")}</div>
      <div class="dn">${d.letter}<span>${esc(d.label)}</span></div>
      <div class="dfree">${bytes(d.free)} free of ${bytes(d.total)}</div>
      <div class="bar-track"><i class="${usedPct >= 90 ? "full" : ""}" style="width:${usedPct}%"></i></div>
    </div>`;
  }).join("") || `<div class="empty">No drives found</div>`;
}

async function refreshScan() {
  try { scanData = await invoke("scan"); renderScan(); } catch (e) { toast(String(e)); }
}

function spark(hist, lineId, areaId) {
  const n = 60;
  const pts = hist.slice(-n);
  if (!pts.length) return;
  const x = (i) => (120 * (i + n - pts.length)) / (n - 1);
  const y = (v) => 38 - (v / 100) * 36;
  const line = pts.map((v, i) => `${i ? "L" : "M"}${x(i).toFixed(1)},${y(v).toFixed(1)}`).join(" ");
  $(lineId).setAttribute("d", line);
  $(areaId).setAttribute("d", `${line} L${x(pts.length - 1).toFixed(1)},40 L${x(0).toFixed(1)},40 Z`);
}

function onStats(s) {
  cpuHist.push(s.cpu); ramHist.push(s.mem);
  if (cpuHist.length > 60) { cpuHist.shift(); ramHist.shift(); }
  $("#cpuNow").textContent = `${Math.round(s.cpu)}%`;
  $("#ramNow").textContent = `${Math.round(s.mem)}%`;
  spark(cpuHist, "#cpuLine", "#cpuArea");
  spark(ramHist, "#ramLine", "#ramArea");
}

async function refreshStartup() {
  try {
    const items = await invoke("list_startup");
    const on = items.filter((i) => i.enabled).length;
    $("#suCount").textContent = `${items.length} apps · ${on} start with Windows`;
    $("#suNote").classList.toggle("hidden", state.is_admin || !items.some((i) => i.machine));
    $("#suList").innerHTML = items.map((i) => `
      <div class="item startup-item ${i.enabled ? "" : "off"}">
        <div class="ii">${icon("app")}</div>
        <div class="iname">${esc(i.name)}<span class="badge soft">${i.source}</span></div>
        <input type="checkbox" class="switch" data-su="${esc(i.id)}" ${i.enabled ? "checked" : ""} />
        <div class="idesc" title="${esc(i.command)}">${esc(i.command)}</div>
      </div>`).join("") || `<div class="empty">No startup apps found</div>`;
  } catch (e) { toast(String(e)); }
}

// ---------- tweaks ----------
let tw = null;          // { cats, tweaks, busy, is_admin }
let twCat = "perf";
const twSel = new Set();
const twStatus = {};    // id -> "run" | "ok" | "fail"
let twTotal = 0, twDone = 0;
const twName = (id) => id === "restore" ? "Restore point" : (tw?.tweaks.find((t) => t.id === id)?.name ?? id);

// Picks are remembered between runs: "tweaks" / "game" = what's ticked, "mine" = the My picks set.
let picksLoaded = false;
const picksSent = {};
const pickTimers = {};
function savePicks(key, set) {
  if (!picksLoaded) return;
  const ids = [...set].sort();
  const sig = ids.join(",");
  if (picksSent[key] === sig) return;
  picksSent[key] = sig;
  clearTimeout(pickTimers[key]);
  pickTimers[key] = setTimeout(() => invoke("set_picks", { key, ids }).catch(() => {}), 300);
}
function saveMine(set) {
  tw.picks.mine = [...set];
  savePicks("mine", set);
}

async function refreshTweaks() {
  try {
    tw = await invoke("list_tweaks");
    tw.picks = tw.picks || {};
    if (!picksLoaded) {
      for (const id of tw.picks.tweaks || []) twSel.add(id);
      for (const id of tw.picks.game || []) gtSel.add(id);
      for (const k of ["tweaks", "game", "mine"]) picksSent[k] = [...(tw.picks[k] || [])].sort().join(",");
      picksLoaded = true;
    }
    renderTweaks();
    renderGameTweaks();
  } catch (e) { toast(String(e)); }
}

function renderTweaks() {
  if (!tw) return;
  const cat = tw.cats.find((c) => c.key === twCat) || tw.cats[0];
  $("#twCats").innerHTML = tw.cats.map((c) => {
    const n = tw.tweaks.filter((t) => t.cat === c.key && twSel.has(t.id)).length;
    return `<button class="tw-cat ${c.key === cat.key ? "active" : ""}" data-twcat="${c.key}"><span>${c.name}</span><span class="n">${n || ""}</span></button>`;
  }).join("");
  $("#twTitle").textContent = cat.name;
  $("#twDesc").textContent = cat.desc;
  const items = tw.tweaks.filter((t) => t.cat === cat.key);
  $("#twAll").textContent = items.every((t) => twSel.has(t.id)) ? "Select none" : "Select all";
  const ST = { run: "Running…", ok: "Done", fail: "Failed" };
  $("#twList").innerHTML = items.map((t) => `
    <div class="item tw-item ${twSel.has(t.id) ? "sel" : ""}" data-tw="${t.id}">
      <div class="tick"></div>
      <div class="iname">${esc(t.name)}${t.warn ? `<span class="badge">Careful</span>` : ""}${t.applied ? `<span class="badge ok">Applied</span>` : ""}${t.undo ? "" : `<span class="badge soft">One-time</span>`}</div>
      <div class="st ${twStatus[t.id] || ""}">${ST[twStatus[t.id]] || ""}</div>
      <div class="idesc">${esc(t.desc)}</div>
    </div>`).join("");
  const n = twSel.size;
  $("#twSelTag").textContent = `${n} picked`;
  $("#twSelTag").className = `tag ${n ? "on" : ""}`;
  $("#twApply").disabled = tw.busy || !n;
  $("#twUndo").disabled = tw.busy || !n;
  $("#twApply").textContent = tw.busy ? "Running…" : n ? `Apply ${n}` : "Apply";
  $("#twNote").textContent = tw.is_admin
    ? "Running as admin, so tweaks apply without asking."
    : "Windows asks for admin permission once each time you run.";
  const mine = tw.picks?.mine || [];
  $("#twMine").disabled = tw.busy || !mine.length;
  $("#twMine").textContent = mine.length ? `My picks · ${mine.length}` : "My picks";
  $("#twSaveMine").disabled = tw.busy || !n;
  $("#twMineNote").textContent = mine.length
    ? "Ticks your saved set again. Save replaces it."
    : "Pick your tweaks, then Save. Applying saves them too.";
  savePicks("tweaks", twSel);
}

function twLog(text, cls = "") {
  for (const box of $$(".tw-log")) {
    box.querySelector(".empty")?.remove();
    const d = document.createElement("div");
    if (cls) d.className = cls;
    d.textContent = text;
    box.appendChild(d);
    box.scrollTop = box.scrollHeight;
  }
}
function twBar() {
  $$(".tw-bar").forEach((b) => (b.style.width = twTotal ? `${Math.round((twDone / twTotal) * 100)}%` : "0"));
  $$(".tw-prog").forEach((p) => (p.textContent = twTotal ? `${twDone} of ${twTotal}` : ""));
}

// Runs tweaks from either tab. `sel` = the picked ids, `restore` = make a restore point first.
async function runTweaks(undo, sel = twSel, restore = $("#twRestore").checked) {
  const ids = tw.tweaks.filter((t) => sel.has(t.id) && (!undo || t.undo)).map((t) => t.id);
  if (!ids.length) return toast(undo ? "None of the picked tweaks can be undone." : "Pick a tweak first.");
  if (!undo && sel === twSel) saveMine(sel);
  for (const k in twStatus) delete twStatus[k];
  twTotal = ids.length + (restore ? 1 : 0);
  twDone = 0;
  $$(".tw-log").forEach((b) => (b.innerHTML = ""));
  twLog(`${undo ? "Undoing" : "Applying"} ${ids.length} tweak${ids.length > 1 ? "s" : ""}…`, "h");
  twBar();
  tw.busy = true;
  renderTweaks();
  try {
    await invoke("run_tweaks", { ids, undo, restore });
  } catch (e) {
    tw.busy = false;
    renderTweaks();
    renderGameTweaks();
    twLog(String(e), "fail");
    toast(String(e));
  }
}

function onTweakLines(lines) {
  for (const l of lines) {
    const [tag, id, msg] = l.split("|");
    if (tag === "@@START") { twStatus[id] = "run"; twLog(`› ${twName(id)}`, "h"); }
    else if (tag === "@@OK") { twStatus[id] = "ok"; twDone++; twLog("  done", "ok"); }
    else if (tag === "@@FAIL") { twStatus[id] = "fail"; twDone++; twLog(`  failed: ${msg || "unknown error"}`, "fail"); }
    else if (tag === "@@SKIP") { twDone++; twLog(`  ${msg}`); }
    else if (tag !== "@@DONE") twLog(`  ${l}`);
  }
  twBar();
  renderTweaks();
  renderGameTweaks();
}

async function onTweaksDone(r) {
  const word = r.undo ? "undone" : "applied";
  const msg = r.failed.length
    ? `${r.ok.length} ${word}, ${r.failed.length} failed`
    : `${r.ok.length} ${word}. Some changes need a restart or sign-out.`;
  twLog(msg, r.failed.length ? "fail" : "ok");
  toast(msg);
  twDone = twTotal;
  twBar();
  await refreshTweaks();
  renderGameTweaks();
  if (r.ok.some((id) => id.startsWith("net.dns"))) refreshDnsCurrent();
}

$("#twCats").onclick = (e) => {
  const b = e.target.closest("[data-twcat]");
  if (!b) return;
  twCat = b.dataset.twcat;
  renderTweaks();
};
$("#twList").onclick = (e) => {
  const row = e.target.closest("[data-tw]");
  if (!row || !tw || tw.busy) return;
  const id = row.dataset.tw;
  twSel.has(id) ? twSel.delete(id) : twSel.add(id);
  renderTweaks();
};
$("#twAll").onclick = () => {
  if (!tw || tw.busy) return;
  const items = tw.tweaks.filter((t) => t.cat === twCat);
  const all = items.every((t) => twSel.has(t.id));
  items.forEach((t) => (all ? twSel.delete(t.id) : twSel.add(t.id)));
  renderTweaks();
};
$$("[data-preset]").forEach((b) => (b.onclick = () => {
  if (!tw || tw.busy) return;
  twSel.clear();
  const p = b.dataset.preset;
  if (p === "mine") (tw.picks.mine || []).forEach((id) => twSel.add(id));
  else if (p !== "clear") tw.tweaks.filter((t) => t.tags.includes(p)).forEach((t) => twSel.add(t.id));
  renderTweaks();
}));
$("#twSaveMine").onclick = () => {
  if (!tw || tw.busy || !twSel.size) return;
  saveMine(twSel);
  renderTweaks();
  toast(`Saved ${twSel.size} tweak${twSel.size > 1 ? "s" : ""} as My picks`);
};
// Applying asks first when a "Careful" tweak is picked.
let pendingApply = null;
function applyWithCheck(sel, restore) {
  const careful = tw.tweaks.filter((t) => sel.has(t.id) && t.warn);
  if (!careful.length) return runTweaks(false, sel, restore);
  pendingApply = () => runTweaks(false, sel, restore);
  $("#twConfirmList").innerHTML = careful.map((t) => `<div><b>${esc(t.name)}</b><span>${esc(t.desc)}</span></div>`).join("");
  openModal("#twConfirmModal");
}
$("#twApply").onclick = () => applyWithCheck(twSel, $("#twRestore").checked);
$("#twConfirmYes").onclick = () => { closeModals(); pendingApply?.(); pendingApply = null; };
$("#twUndo").onclick = () => runTweaks(true, twSel, $("#twRestore").checked);

// ---------- game ----------
const GAME_GROUPS = [
  ["Power & CPU", ["perf.plan", "perf.powersave", "lat.throttling", "perf.priority"]],
  ["Game & graphics", ["game.mode", "game.hags", "game.mmcss", "lat.mpo", "svc.gpudrivers", "game.hvci", "game.vmp"]],
  ["Timer & input", ["lat.globaltimer", "lat.dynamictick", "game.mouse", "game.sticky", "lat.inputbuffer", "lat.msi"]],
  ["Network & ping", ["net.tcp", "net.nagle", "net.adapter_latency", "net.adapter_power", "net.qos", "net.p2p", "net.flush"]],
  ["Memory", ["ram.standby", "ram.xbox"]],
];
const TIMER_CHIPS = [[null, "Default"], [10000, "1 ms"], [5000, "0.5 ms"]];
const REGIONS = [
  ["us-east-1", "US East (Virginia)"], ["us-east-2", "US Central (Ohio)"], ["us-west-2", "US West (Oregon)"],
  ["sa-east-1", "South America (São Paulo)"], ["eu-west-1", "Europe West (Ireland)"], ["eu-west-3", "Europe (Paris)"],
  ["eu-central-1", "Europe Central (Frankfurt)"], ["eu-north-1", "Europe North (Stockholm)"],
  ["me-south-1", "Middle East (Bahrain)"], ["me-central-1", "Middle East (UAE)"], ["af-south-1", "Africa (Cape Town)"],
  ["ap-south-1", "Asia (Mumbai)"], ["ap-southeast-1", "Asia (Singapore)"], ["ap-northeast-1", "Asia (Tokyo)"],
  ["ap-northeast-2", "Asia (Seoul)"], ["ap-southeast-2", "Oceania (Sydney)"],
];
const gtSel = new Set();
const dpcHist = [], isrHist = [], pingHist = [];
let routerIp = null, pinging = false, pingBusy = false, lastPing = null;

function tweakRow(t, sel) {
  const ST = { run: "Running…", ok: "Done", fail: "Failed" };
  return `
    <div class="item tw-item ${sel.has(t.id) ? "sel" : ""}" data-tw="${t.id}">
      <div class="tick"></div>
      <div class="iname">${esc(t.name)}${t.warn ? `<span class="badge">Careful</span>` : ""}${t.applied ? `<span class="badge ok">Applied</span>` : ""}${t.undo ? "" : `<span class="badge soft">One-time</span>`}</div>
      <div class="st ${twStatus[t.id] || ""}">${ST[twStatus[t.id]] || ""}</div>
      <div class="idesc">${esc(t.desc)}</div>
    </div>`;
}

function renderGameTweaks() {
  if (!tw) return;
  const byId = Object.fromEntries(tw.tweaks.map((t) => [t.id, t]));
  $("#gtList").innerHTML = GAME_GROUPS.map(([name, ids]) =>
    `<div class="gt-group">${name}</div>` + ids.filter((id) => byId[id]).map((id) => tweakRow(byId[id], gtSel)).join("")).join("");
  const n = gtSel.size;
  $("#gSelN").textContent = n || "";
  $("#gtSelTag").textContent = `${n} picked`;
  $("#gtSelTag").className = `tag ${n ? "on" : ""}`;
  $("#gtApply").disabled = tw.busy || !n;
  $("#gtUndo").disabled = tw.busy || !n;
  $("#gtApply").textContent = tw.busy ? "Running…" : n ? `Apply ${n}` : "Apply";
  savePicks("game", gtSel);
}

function renderGame() {
  if (!state) return;
  const on = state.boost_on;
  setTag($("#gBoostTag"), on, "Boost");
  setTag($("#gBoostState"), on, "On");
  $("#gBoostBig").textContent = on ? (state.boost_game ? `Boosting ${state.boost_game}` : "Boosting") : "Ready";
  $("#gBoostBtn").textContent = on ? "Stop boost" : "Boost now";
  $(".g-boost").classList.toggle("on", on);
  $("#gAuto").checked = state.auto_boost;
  chipRow($("#gTimerChips"), TIMER_CHIPS, state.timer_units ?? null, false);
  $("#gTimerNote").textContent = on
    ? "The booster is holding 0.5 ms right now. Your choice comes back when it stops."
    : `0.5 ms gives smoother frame pacing and lower input delay. It's held while SkyQuell runs. Best on this PC: ${state.timer_best.toFixed(2)} ms.`;
  $("#gGameCount").textContent = state.games.length;
  $("#gGames").innerHTML = state.games.length ? state.games.map((g) => `
    <div class="ex"><span>${esc(g)}</span><button data-game="${esc(g)}" title="Remove">✕</button></div>`).join("")
    : `<div class="empty">No games yet</div>`;
}

function sparkMax(hist, lineId, areaId, max) {
  const pts = hist.slice(-60), n = Math.max(pts.length, 20);
  if (!pts.length) return;
  const top = Math.max(max, ...pts.filter((v) => v != null));
  const x = (i) => (120 * (i + n - pts.length)) / (n - 1);
  const y = (v) => 38 - ((v ?? 0) / top) * 36;
  const line = pts.map((v, i) => `${i ? "L" : "M"}${x(i).toFixed(1)},${y(v).toFixed(1)}`).join(" ");
  $(lineId).setAttribute("d", line);
  $(areaId).setAttribute("d", `${line} L${x(pts.length - 1).toFixed(1)},40 L${x(0).toFixed(1)},40 Z`);
}

function onGameStats(s) {
  dpcHist.push(s.dpc); isrHist.push(s.isr);
  if (dpcHist.length > 60) { dpcHist.shift(); isrHist.shift(); }
  const t = `${s.timer.toFixed(2)} ms`;
  $("#gTimerNow").textContent = t;
  $("#gMiniTimer").textContent = t;
  $("#gDpc").textContent = `${s.dpc.toFixed(2)}%`;
  $("#gIsr").textContent = `${s.isr.toFixed(2)}%`;
  const worst = Math.max(...dpcHist.slice(-10)) + Math.max(...isrHist.slice(-10));
  const [label, cls] = worst < 1 ? ["Good", "good"] : worst < 3 ? ["OK", "meh"] : ["High", "bad"];
  $("#gLatTag").textContent = label;
  $("#gLatTag").className = `tag ${cls}`;
  $("#gMiniDpc").textContent = `${s.dpc.toFixed(1)}%`;
  $("#gMiniDpc").className = cls;
  $("#gLatNote").textContent = cls === "bad"
    ? "Drivers are using a lot of CPU time. Update GPU, network and audio drivers, or try MSI mode in Game tweaks."
    : "Time Windows spends in drivers. High numbers cause stutter even with good FPS.";
  sparkMax(dpcHist, "#dpcLine", "#dpcArea", 2);
  sparkMax(isrHist, "#isrLine", "#isrArea", 2);
}

// --- ping ---
function targetHost() {
  const v = $("#gTarget").value;
  if (v === "router") return routerIp;
  if (v === "custom") return $("#gCustom").value.trim() || null;
  if (v.startsWith("aws:")) return `dynamodb.${v.slice(4)}.amazonaws.com`;
  return v;
}
function fillTargets() {
  const opts = [
    ["router", `Your router${routerIp ? ` (${routerIp})` : ""}`], ["1.1.1.1", "Cloudflare 1.1.1.1"], ["8.8.8.8", "Google 8.8.8.8"],
    ...REGIONS.map(([r, n]) => [`aws:${r}`, `Server region: ${n}`]), ["custom", "Custom server…"]];
  const cur = $("#gTarget").value || "1.1.1.1";
  $("#gTarget").innerHTML = opts.map(([v, n]) => `<option value="${v}">${esc(n)}</option>`).join("");
  $("#gTarget").value = cur;
}
const msTxt = (v) => (v == null ? "–" : `${Math.round(v)} ms`);
const pingCls = (v) => (v == null ? "bad" : v < 50 ? "good" : v < 100 ? "meh" : "bad");
function pingStats(list) {
  const ok = list.filter((v) => v != null);
  const avg = ok.length ? ok.reduce((a, b) => a + b, 0) / ok.length : null;
  let jit = 0;
  for (let i = 1; i < ok.length; i++) jit += Math.abs(ok[i] - ok[i - 1]);
  return { avg, jitter: ok.length > 1 ? jit / (ok.length - 1) : null, loss: list.length ? ((list.length - ok.length) / list.length) * 100 : 0 };
}
function renderPing() {
  const s = pingStats(pingHist);
  $("#gPNow").textContent = msTxt(lastPing);
  $("#gPNow").className = pingCls(lastPing);
  $("#gPAvg").textContent = msTxt(s.avg);
  $("#gPJit").textContent = msTxt(s.jitter);
  $("#gPLoss").textContent = `${s.loss.toFixed(0)}%`;
  $("#gPLoss").className = s.loss > 0 ? "bad" : "good";
  $("#gMiniPing").textContent = msTxt(lastPing);
  sparkMax(pingHist, "#pingLine", "#pingArea", 40);
}
async function pingOnce() {
  if (!pinging || pingBusy) return;
  const host = targetHost();
  if (!host) { stopPing(); return toast("Type a server name or IP first."); }
  pingBusy = true;
  try {
    const r = await invoke("ping_host", { host });
    lastPing = r.ms;
    $("#gPingNote").textContent = r.method === "tcp"
      ? `${r.ip} ignores ping, so it's timed with a quick connection instead.`
      : `Pinging ${r.ip}`;
  } catch (e) { lastPing = null; $("#gPingNote").textContent = String(e); }
  pingHist.push(lastPing);
  if (pingHist.length > 60) pingHist.shift();
  pingBusy = false;
  renderPing();
}
function stopPing() { pinging = false; clearInterval(stopPing.t); $("#gPingBtn").textContent = "Start"; }
$("#gPingBtn").onclick = () => {
  if (pinging) return stopPing();
  pinging = true;
  pingHist.length = 0;
  lastPing = null;
  $("#gPingBtn").textContent = "Stop";
  pingOnce();
  stopPing.t = setInterval(pingOnce, 1000);
};
$("#gTarget").onchange = () => {
  $("#gCustom").classList.toggle("hidden", $("#gTarget").value !== "custom");
  pingHist.length = 0;
  renderPing();
};

async function pingMany(host, n) {
  const out = [];
  for (let i = 0; i < n; i++) {
    try { out.push((await invoke("ping_host", { host })).ms); } catch { out.push(null); }
    await new Promise((r) => setTimeout(r, 300));
  }
  return pingStats(out);
}
$("#gCheckBtn").onclick = async () => {
  const btn = $("#gCheckBtn");
  btn.disabled = true; btn.textContent = "Checking…";
  const server = targetHost();
  const parts = [["Your router", routerIp], ["Internet (Cloudflare)", "1.1.1.1"]];
  if (server && server !== routerIp && server !== "1.1.1.1") parts.push([`Server (${$("#gTarget").selectedOptions[0].text.replace("Server region: ", "")})`, server]);
  $("#gCheck").innerHTML = `<div class="empty">Testing for about 5 seconds…</div>`;
  const res = await Promise.all(parts.map(([, h]) => (h ? pingMany(h, 10) : Promise.resolve(null))));
  const row = ([name], s) => s
    ? `<div class="r"><b>${esc(name)}</b><b class="${pingCls(s.avg)}">${msTxt(s.avg)}</b><span class="${s.loss ? "bad" : ""}">${s.loss.toFixed(0)}% loss</span></div>`
    : `<div class="r"><b>${esc(name)}</b><b>–</b><span>not found</span></div>`;
  const [rt, net, srv] = res;
  let verdict = "Your connection looks good. If a game still lags, the problem is likely the game server.";
  if (rt && (rt.loss > 0 || rt.avg > 15)) verdict = "Your Wi-Fi or home network is the weak spot. Use a cable, or move closer to the router and restart it.";
  else if (net && (net.loss > 0 || net.avg > 60)) verdict = "The slowdown is past your router, at your internet provider. Pause downloads and streams on other devices; if it stays, contact your provider.";
  else if (srv && net && srv.avg != null && srv.avg > net.avg + 80) verdict = "Your line is fine, but this server is far from you. Pick a closer region or server in the game.";
  $("#gCheck").innerHTML = parts.map((p, i) => row(p, res[i])).join("") + `<div class="r verdict">${verdict}</div>`;
  btn.disabled = false; btn.textContent = "Check";
};

$("#gTraceBtn").onclick = async () => {
  const host = targetHost();
  if (!host) return toast("Pick or type a server first.");
  const btn = $("#gTraceBtn");
  btn.disabled = true; btn.textContent = "Tracing…";
  $("#gHops").innerHTML = "";
  try { await invoke("trace_route", { host }); } catch (e) { $("#gHops").innerHTML = `<div class="empty">${esc(String(e))}</div>`; }
  if (!$("#gHops").children.length) $("#gHops").innerHTML = `<div class="empty">No answer from the route</div>`;
  btn.disabled = false; btn.textContent = "Trace";
};
function onHop(h) {
  $("#gHops").insertAdjacentHTML("beforeend", `
    <div class="hop"><span class="n">${h.ttl}</span><span>${h.ip ? esc(h.ip) : '<span class="muted">no reply</span>'}${h.done ? ' <span class="badge ok">server</span>' : ""}</span>
    <span class="ms ${h.ms == null ? "" : pingCls(h.ms)}">${h.ms == null ? "*" : h.ms < 1 ? "<1 ms" : `${h.ms} ms`}</span></div>`);
  $("#gHops").scrollTop = $("#gHops").scrollHeight;
}

// --- DNS ---
async function refreshDnsCurrent() {
  try {
    const cur = await invoke("current_dns");
    $("#gDnsCur").textContent = cur.length ? `Using now: ${cur.join(", ")}` : "Couldn't read your current DNS";
  } catch { /* ignore */ }
}
$("#gDnsBtn").onclick = async () => {
  const btn = $("#gDnsBtn");
  btn.disabled = true; btn.textContent = "Testing…";
  $("#gDns").innerHTML = `<div class="empty">Asking each server for 8 popular sites, twice…</div>`;
  try {
    const list = await invoke("dns_test");
    const max = Math.max(...list.map((d) => d.ms ?? 0), 1);
    $("#gDns").innerHTML = list.map((d, i) => `
      <div class="dns ${i === 0 && d.ms != null ? "best" : ""}">
        <b>${esc(d.name)}${i === 0 && d.ms != null ? ' <span class="badge ok">fastest</span>' : ""}</b>
        <span class="ip">${esc(d.ip)}</span>
        <div class="bar-track"><i style="width:${d.ms == null ? 0 : Math.max(4, (d.ms / max) * 100)}%"></i></div>
        <span class="ms ${d.ms == null ? "bad" : ""}">${d.ms == null ? "no reply" : `${d.ms.toFixed(1)} ms`}</span>
        ${d.current ? '<span class="badge ok">in use</span>' : `<button class="btn slim" data-dns="${d.key}">Use</button>`}
      </div>`).join("");
  } catch (e) { $("#gDns").innerHTML = `<div class="empty">${esc(String(e))}</div>`; }
  btn.disabled = false; btn.textContent = "Run test";
};
$("#gDns").onclick = async (e) => {
  const b = e.target.closest("[data-dns]");
  if (!b) return;
  if (!tw) await refreshTweaks();
  runTweaks(false, new Set([`net.dns_${b.dataset.dns}`]), false);
  toast("Changing DNS… see the log in Game tweaks.");
};
$("#gDnsReset").onclick = async () => {
  if (!tw) await refreshTweaks();
  runTweaks(true, new Set(["net.dns_cf"]), false);
  toast("Putting DNS back to automatic…");
};

// --- booster, games, timer ---
async function loadRunning() {
  try {
    const apps = await invoke("running_apps");
    $("#gRunning").innerHTML = `<option value="">Or pick a running app…</option>` + apps.map((a) => `<option>${esc(a)}</option>`).join("");
  } catch { /* ignore */ }
}
async function addGame(name) {
  $("#gGameErr").textContent = "";
  try { await invoke("add_game", { name }); $("#gGameInput").value = ""; }
  catch (err) { $("#gGameErr").textContent = String(err); }
}
$("#gGameForm").onsubmit = (e) => { e.preventDefault(); addGame($("#gGameInput").value); };
$("#gRunning").onchange = (e) => { if (e.target.value) addGame(e.target.value); e.target.value = ""; };
$("#gRunRefresh").onclick = () => loadRunning();
$("#gGames").onclick = (e) => {
  const b = e.target.closest("[data-game]");
  if (b) invoke("remove_game", { name: b.dataset.game });
};
$("#gBoostBtn").onclick = async () => {
  $("#gBoostBtn").disabled = true;
  await invoke("set_boost", { on: !state.boost_on });
  $("#gBoostBtn").disabled = false;
};
$("#gAuto").onchange = (e) => invoke("set_auto_boost", { on: e.target.checked });
$("#gTimerChips").onclick = async (e) => {
  const b = e.target.closest(".chip");
  if (!b) return;
  try { await invoke("set_timer_res", { units: b.dataset.v === "" ? null : Number(b.dataset.v) }); }
  catch (err) { toast(String(err)); }
};
$("#gGlobalTimer").onclick = async () => {
  if (!tw) await refreshTweaks();
  runTweaks(false, new Set(["lat.globaltimer"]), false);
  toast("Applying the Windows 11 timer fix (restart needed)…");
};

// --- game tweaks list + navigation ---
$("#gtList").onclick = (e) => {
  const row = e.target.closest("[data-tw]");
  if (!row || !tw || tw.busy) return;
  const id = row.dataset.tw;
  gtSel.has(id) ? gtSel.delete(id) : gtSel.add(id);
  renderGameTweaks();
};
$("#gtAll").onclick = () => {
  if (!tw || tw.busy) return;
  gtSel.clear();
  const byId = Object.fromEntries(tw.tweaks.map((t) => [t.id, t]));
  GAME_GROUPS.flatMap(([, ids]) => ids).forEach((id) => { const t = byId[id]; if (t && !t.warn && t.undo) gtSel.add(id); });
  renderGameTweaks();
};
$("#gtApply").onclick = () => applyWithCheck(gtSel, $("#gtRestore").checked);
$("#gtUndo").onclick = () => runTweaks(true, gtSel, $("#gtRestore").checked);
$("#gNav").onclick = (e) => {
  const b = e.target.closest("[data-gpanel]");
  if (!b) return;
  $$("#gNav .tw-cat").forEach((x) => x.classList.toggle("active", x === b));
  $$(".g-panel").forEach((p) => p.classList.toggle("hidden", p.id !== `gp-${b.dataset.gpanel}`));
  if (b.dataset.gpanel === "gtweaks") renderGameTweaks();
};

async function openGame() {
  renderGame();
  await refreshTweaks();
  renderGameTweaks();
  loadRunning();
  refreshDnsCurrent();
  try { routerIp = await invoke("router_ip"); } catch { /* ignore */ }
  fillTargets();
}

// ---------- system ----------
let sysStatic = null, sysTimer = null, sysBusy = false, disksLoaded = false, speedRunning = false;
const downHist = [], upHist = [];

function sbytes(n, d = 1) {
  if (n == null) return "–";
  const u = ["B", "KB", "MB", "GB", "TB"];
  let i = 0;
  while (n >= 1024 && i < u.length - 1) { n /= 1024; i++; }
  return `${n.toFixed(n >= 100 || i < 2 ? 0 : d)} ${u[i]}`;
}
function rate(bps) {
  const mbit = (bps * 8) / 1e6;
  return mbit >= 1 ? `${mbit.toFixed(mbit < 10 ? 1 : 0)} Mbps` : `${Math.round((bps * 8) / 1e3)} Kbps`;
}
function uptime(s) {
  const d = Math.floor(s / 86400), h = Math.floor((s % 86400) / 3600), m = Math.floor((s % 3600) / 60);
  return d ? `${d}d ${h}h` : h ? `${h}h ${m}m` : `${m}m`;
}
const tempCls = (c, warm, hot) => (c == null ? "" : c < warm ? "good" : c < hot ? "meh" : "bad");
function setLevel(el, pct, labels = ["Light", "Busy", "Heavy"]) {
  const [t, c] = pct < 50 ? [labels[0], "good"] : pct < 85 ? [labels[1], "meh"] : [labels[2], "bad"];
  el.textContent = t;
  el.className = `tag ${c}`;
}

function procRows(list, key) {
  const max = Math.max(...list.map((p) => p[key]), key === "cpu" ? 1 : 1);
  return list.map((p) => `
    <div class="proc">
      <span class="pn">${esc(p.name)}${p.count > 1 ? `<small>×${p.count}</small>` : ""}</span>
      <span class="pv">${key === "ram" ? sbytes(p.ram) : `${p.cpu.toFixed(1)}%`}</span>
      <span class="pt"><i style="width:${Math.max(2, (p[key] / max) * 100)}%"></i></span>
    </div>`).join("") || `<div class="empty">Measuring…</div>`;
}

function drawNet() {
  const n = Math.max(downHist.length, 20);
  const top = Math.max(1, ...downHist, ...upHist);
  const x = (i, len) => (120 * (i + n - len)) / (n - 1);
  const path = (h) => h.map((v, i) => `${i ? "L" : "M"}${x(i, h.length).toFixed(1)},${(38 - (v / top) * 36).toFixed(1)}`).join(" ");
  if (!downHist.length) return;
  const d = path(downHist);
  $("#netLine").setAttribute("d", d);
  $("#netArea").setAttribute("d", `${d} L120,40 L${x(0, downHist.length).toFixed(1)},40 Z`);
  $("#upLine").setAttribute("d", path(upHist));
}

function renderLive(l) {
  // sidebar + CPU
  $("#sUptime").textContent = uptime(l.uptime_s);
  $("#sCpuUse").textContent = `${Math.round(l.cpu)}%`;
  $("#sCpuGhz").textContent = l.mhz ? `${(l.mhz / 1000).toFixed(2)} GHz` : "–";
  setLevel($("#sCpuTag"), l.cpu);
  $("#sCores").innerHTML = l.cores.map((c) => `<i title="${Math.round(c)}%"><b style="height:${Math.max(2, c)}%"></b></i>`).join("");
  $("#sBoard").textContent = l.board_temp == null ? "n/a" : `${Math.round(l.board_temp)}°C`;
  $("#sBoard").className = tempCls(l.board_temp, 70, 85);
  $("#sBoardLbl").textContent = l.board_temp == null ? "temp: not shared by PC" : "board sensor";

  // memory
  const ramPct = (l.ram_used / l.ram_total) * 100;
  $("#sRamUsed").textContent = sbytes(l.ram_used);
  $("#sRamOf").textContent = `of ${sbytes(l.ram_total)} · ${Math.round(ramPct)}%`;
  $("#sRamBar").style.width = `${ramPct}%`;
  $("#sRamFree").textContent = sbytes(l.ram_total - l.ram_used);
  $("#sProcs").textContent = l.procs;
  $("#sThreads").textContent = l.threads.toLocaleString();
  setLevel($("#sRamTag"), ramPct);
  $("#sProcN").textContent = l.procs;

  // GPUs
  $("#sGpus").innerHTML = l.gpus.length ? l.gpus.map((g) => `
    <div class="s-gpu">
      <div class="s-name">${esc(g.name)}</div>
      <div class="s-stats">
        <div class="stat"><b>${Math.round(g.usage)}%</b><span>in use</span></div>
        <div class="stat"><b>${g.vram_total ? `${sbytes(g.vram_used)}` : "–"}</b><span>${g.vram_total ? `of ${sbytes(g.vram_total)}` : "video memory"}</span></div>
        <div class="stat"><b class="${tempCls(g.temp, 75, 85)}">${g.temp == null ? "n/a" : `${Math.round(g.temp)}°C`}</b><span>temperature</span></div>
        <div class="stat"><b>${g.fan == null ? "–" : `${g.fan}`}</b><span>${g.fan == null ? "fan" : "fan rpm"}</span></div>
      </div>
    </div>`).join("") : `<div class="empty">No graphics card found</div>`;
  const hot = l.gpus.map((g) => g.temp).filter((t) => t != null);
  if (hot.length) {
    const t = Math.max(...hot);
    $("#sGpuTag").textContent = `${Math.round(t)}°C`;
    $("#sGpuTag").className = `tag ${tempCls(t, 75, 85)}`;
  } else $("#sGpuTag").textContent = `${l.gpus.length} found`;

  // network
  const link = l.net_link_mbps ? (l.net_link_mbps >= 1000 ? `${(l.net_link_mbps / 1000).toFixed(1)} Gbps link` : `${l.net_link_mbps} Mbps link`) : "Offline";
  $("#sLink").textContent = link;
  $("#sLink2").textContent = link;
  $("#sAdapter").textContent = l.net_adapter || "No network adapter connected";
  for (const [a, b] of [["#sDown", "#sDown2"], ["#sUp", "#sUp2"]]) {
    const v = a === "#sDown" ? l.net_down : l.net_up;
    $(a).textContent = rate(v);
    $(b).textContent = rate(v);
  }
  $("#sRx").textContent = sbytes(l.net_rx_total);
  $("#sTx").textContent = sbytes(l.net_tx_total);
  downHist.push(l.net_down); upHist.push(l.net_up);
  if (downHist.length > 60) { downHist.shift(); upHist.shift(); }
  drawNet();

  // processes
  $("#sProcTag").textContent = `${l.procs} running`;
  $("#sCpuTag2").textContent = `${Math.round(l.cpu)}% total`;
  $("#sTopRam").innerHTML = procRows(l.top_ram, "ram");
  $("#sTopCpu").innerHTML = procRows(l.top_cpu, "cpu");
}

async function sysTick() {
  if (sysBusy) return;
  sysBusy = true;
  try { renderLive(await invoke("system_live")); } catch { /* ignore */ }
  sysBusy = false;
}

async function loadDisks() {
  const btn = $("#sDiskBtn");
  btn.disabled = true; btn.textContent = "Reading…";
  try {
    const list = (await invoke("disk_health")).sort((a, b) => (a.letters || "~").localeCompare(b.letters || "~"));
    disksLoaded = true;
    $("#sDiskN").textContent = list.length;
    const noTemps = list.every((d) => d.temp == null && d.hours == null);
    $("#sDiskAdmin").innerHTML = noTemps && state && !state.is_admin
      ? `<button id="sDiskAdminBtn" class="link accent">Restart as admin for temperature &amp; wear →</button>` : "";
    $("#sDiskAdminBtn")?.addEventListener("click", () => invoke("restart_as_admin").catch((e) => toast(String(e))));
    $("#sDisks").innerHTML = list.map((d) => {
      const h = (d.health || "Unknown");
      const cls = h === "Healthy" ? "" : h === "Warning" ? "warn" : h === "Unhealthy" ? "bad" : "";
      const badge = h === "Healthy" ? "badge ok" : h === "Unhealthy" ? "badge bad" : "badge";
      const kind = [d.bus === "NVMe" ? "NVMe" : null, d.media && d.media !== "Unspecified" ? d.media : null, d.bus && d.bus !== "NVMe" ? d.bus : null].filter(Boolean).join(" · ");
      const life = d.wear == null ? "–" : `${Math.max(0, 100 - d.wear)}%`;
      const errs = d.readErr == null && d.writeErr == null ? "–" : `${(d.readErr ?? 0) + (d.writeErr ?? 0)}`;
      return `
      <div class="disk ${cls}">
        <div class="disk-head"><b>${esc(d.name || `Disk ${d.id}`)}</b><span class="${badge}">${esc(h)}</span></div>
        <div class="sub muted small">${esc(d.letters || "No drive letter")} · ${sbytes(d.size)}${kind ? ` · ${esc(kind)}` : ""}</div>
        <div class="s-stats">
          <div class="stat"><b class="${tempCls(d.temp, 50, 65)}">${d.temp == null || d.temp === 0 ? "n/a" : `${d.temp}°C`}</b><span>temp${d.tempMax ? ` (max ${d.tempMax}°)` : ""}</span></div>
          <div class="stat"><b>${life}</b><span>life left</span></div>
          <div class="stat"><b>${d.hours == null ? "–" : Math.round(d.hours).toLocaleString()}</b><span>hours on</span></div>
          <div class="stat"><b class="${errs !== "–" && errs !== "0" ? "bad" : ""}">${errs}</b><span>errors</span></div>
        </div>
        ${d.status && d.status !== "OK" ? `<div class="muted small s-foot">Status: ${esc(d.status)}</div>` : ""}
      </div>`;
    }).join("") || `<div class="empty">No disks found</div>`;
  } catch (e) {
    $("#sDisks").innerHTML = `<div class="empty">${esc(String(e))}</div>`;
  }
  btn.disabled = false; btn.textContent = "Refresh";
}

async function runSpeed() {
  if (speedRunning) return;
  speedRunning = true;
  const btn = $("#sSpeedBtn");
  btn.disabled = true; btn.textContent = "Testing…";
  ["#sSpDown", "#sSpUp", "#sSpPing", "#sSpJit"].forEach((id) => ($(id).textContent = "–"));
  $("#sSpeedBig").innerHTML = "–";
  try {
    const r = await invoke("speed_test");
    $("#sSpDown").textContent = `${r.down_mbps.toFixed(1)} Mbps`;
    $("#sSpUp").textContent = `${r.up_mbps.toFixed(1)} Mbps`;
    $("#sSpPing").textContent = msTxt(r.ping_ms);
    $("#sSpJit").textContent = msTxt(r.jitter_ms);
    $("#sSpeedBig").innerHTML = `${r.down_mbps.toFixed(0)}<small>Mbps down</small>`;
    $("#sSpeedPhase").textContent = `Upload ${r.up_mbps.toFixed(0)} Mbps · ping ${msTxt(r.ping_ms)} · done`;
  } catch (e) {
    $("#sSpeedPhase").textContent = String(e);
  }
  btn.disabled = false; btn.textContent = "Run again";
  speedRunning = false;
}
function onSpeed(p) {
  const names = { ping: "Measuring ping…", download: "Testing download…", upload: "Testing upload…" };
  $("#sSpeedPhase").textContent = names[p.phase] || "";
  if (p.phase === "ping") return;
  $("#sSpeedBig").innerHTML = `${p.mbps.toFixed(0)}<small>Mbps ${p.phase === "download" ? "down" : "up"}</small>`;
  $(p.phase === "download" ? "#sSpDown" : "#sSpUp").textContent = `${p.mbps.toFixed(1)} Mbps`;
}

$("#sSpeedBtn").onclick = runSpeed;
$("#sDiskBtn").onclick = loadDisks;
$("#sLossBtn").onclick = async () => {
  const btn = $("#sLossBtn");
  btn.disabled = true; btn.textContent = "Checking…";
  if (routerIp == null) { try { routerIp = await invoke("router_ip"); } catch { /* ignore */ } }
  const parts = [["Your router", routerIp], ["Internet (Cloudflare)", "1.1.1.1"]];
  $("#sLoss").innerHTML = `<div class="empty">Sending 20 pings…</div>`;
  const res = await Promise.all(parts.map(([, h]) => (h ? pingMany(h, 20) : Promise.resolve(null))));
  $("#sLoss").innerHTML = parts.map(([name], i) => {
    const s = res[i];
    return s ? `<div class="r"><b>${esc(name)}</b><b class="${pingCls(s.avg)}">${msTxt(s.avg)} · ±${msTxt(s.jitter)}</b><span class="${s.loss ? "bad" : "good"}">${s.loss.toFixed(0)}% loss</span></div>`
      : `<div class="r"><b>${esc(name)}</b><b>–</b><span>not found</span></div>`;
  }).join("") + (() => {
    const [rt, net] = res;
    const bad = (s) => s && (s.loss > 0 || (s.jitter ?? 0) > 15);
    const v = bad(rt) ? "Loss or jitter starts at your router: try a cable or move closer to Wi-Fi."
      : bad(net) ? "Your home network is fine; the loss or jitter comes from your internet provider."
      : "No packet loss and steady ping. Your connection is stable.";
    return `<div class="r verdict">${v}</div>`;
  })();
  btn.disabled = false; btn.textContent = "Check";
};
$("#sNav").onclick = (e) => {
  const b = e.target.closest("[data-spanel]");
  if (!b) return;
  $$("#sNav .tw-cat").forEach((x) => x.classList.toggle("active", x === b));
  $$(".s-panel").forEach((p) => p.classList.toggle("hidden", p.id !== `sp-${b.dataset.spanel}`));
  if (b.dataset.spanel === "disks" && !disksLoaded) loadDisks();
};

async function openSystem() {
  if (!sysStatic) {
    try {
      sysStatic = await invoke("system_static");
      $("#sCpuName").textContent = sysStatic.cpu_name;
      $("#sCpuName").title = sysStatic.cpu_name;
      $("#sCpuCores").textContent = `${sysStatic.cores} / ${sysStatic.threads}`;
      $("#sPcName").textContent = sysStatic.pc_name || "–";
      $("#sOs").textContent = sysStatic.os;
    } catch { /* ignore */ }
  }
  sysTick();
  clearInterval(sysTimer);
  sysTimer = setInterval(() => {
    if ($("#view-system").classList.contains("hidden")) { clearInterval(sysTimer); sysTimer = null; return; }
    sysTick();
  }, 2000);
}

function toast(msg) {
  const t = $("#toast");
  t.textContent = msg;
  t.classList.remove("hidden");
  clearTimeout(toast.t);
  toast.t = setTimeout(() => t.classList.add("hidden"), 4000);
}

// ---------- actions ----------
async function runClean(cmd) {
  busyLocal = true; renderButtons(); renderTimer();
  try {
    const r = await invoke(cmd);
    if (r) toast(!r.full ? `Freed ${bytes(r.freed_ram)} of RAM`
      : r.deleted === 0 ? `No junk left to delete · freed ${bytes(r.freed_ram)} of RAM`
      : `Freed ${bytes(r.freed_disk)} on disk (${r.deleted.toLocaleString()} files) and ${bytes(r.freed_ram)} of RAM`);
  } catch (e) { toast(String(e)); }
  busyLocal = false;
  state = await invoke("get_state"); render();
  refreshScan();
}

function openModal(id) { $(id).classList.remove("hidden"); }
function closeModals() { $$(".modal").forEach((m) => m.classList.add("hidden")); stopRecording(); }
function openCustom() {
  $("#customError").textContent = "";
  $("#customMinutes").value = state.interval_min ?? 15;
  openModal("#customModal");
  setTimeout(() => $("#customMinutes").select(), 30);
}

function showTab(name) {
  $$(".tab").forEach((t) => t.classList.toggle("active", t.dataset.tab === name));
  $$(".view").forEach((v) => v.classList.toggle("hidden", v.id !== `view-${name}`));
  if (name === "startup") refreshStartup();
  if (name === "tweaks") refreshTweaks();
  if (name === "game") openGame();
  if (name === "system") openSystem();
}

$$(".tab").forEach((t) => (t.onclick = () => showTab(t.dataset.tab)));
$("#btnClean").onclick = () => runClean("clean_now");
$("#btnCleanSel").onclick = () => runClean("clean_now");
$("#btnRam").onclick = () => runClean("clean_ram");
$("#btnTray").onclick = () => invoke("minimize_to_tray");
$("#btnSettings").onclick = () => openModal("#settingsModal");
$("#btnClearHistory").onclick = () => invoke("clear_history");
$("#btnSuRefresh").onclick = () => refreshStartup();
$$("[data-rescan]").forEach((b) => (b.onclick = () => refreshScan()));

document.addEventListener("click", async (e) => {
  if (e.target.closest("[data-admin]")) {
    try { await invoke("restart_as_admin"); } catch (err) { toast(String(err)); }
  }
});

$("#intervals").onclick = async (e) => {
  const b = e.target.closest(".chip");
  if (!b) return;
  if (b.hasAttribute("data-custom")) return openCustom();
  await invoke("set_interval", { minutes: b.dataset.v === "" ? null : Number(b.dataset.v) });
};
$("#smartChips").onclick = async (e) => {
  const b = e.target.closest(".chip");
  if (!b) return;
  try { await invoke("set_smart_ram", { threshold: b.dataset.v === "" ? null : Number(b.dataset.v) }); }
  catch (err) { toast(String(err)); }
};

$("#customForm").onsubmit = async (e) => {
  e.preventDefault();
  try {
    await invoke("set_interval", { minutes: Number($("#customMinutes").value) });
    closeModals();
  } catch (err) { $("#customError").textContent = String(err); }
};

// category switches (Recycle Bin asks first)
let pendingRecycle = null;
$("#categories").onchange = async (e) => {
  const sw = e.target.closest("[data-cat]");
  if (!sw) return;
  if (sw.dataset.cat === "recycle" && sw.checked) {
    sw.checked = false;
    pendingRecycle = sw;
    return openModal("#confirmModal");
  }
  await setCategory(sw.dataset.cat, sw.checked);
};
$("#confirmYes").onclick = async () => {
  closeModals();
  await setCategory("recycle", true);
};
async function setCategory(key, on) {
  try { await invoke("set_category", { key, on }); } catch (err) { toast(String(err)); }
  if (scanData) {
    const c = scanData.categories.find((x) => x.key === key);
    if (c) c.enabled = on;
    renderScan();
  }
}

// exclusions
$("#exForm").onsubmit = async (e) => {
  e.preventDefault();
  $("#exError").textContent = "";
  try {
    await invoke("add_exclusion", { entry: $("#exInput").value });
    $("#exInput").value = "";
    refreshScan();
  } catch (err) { $("#exError").textContent = String(err); }
};
$("#exList").onclick = async (e) => {
  const b = e.target.closest("[data-ex]");
  if (!b) return;
  await invoke("remove_exclusion", { entry: b.dataset.ex });
  refreshScan();
};

// startup apps
$("#suList").onchange = async (e) => {
  const sw = e.target.closest("[data-su]");
  if (!sw) return;
  try { await invoke("set_startup_item", { id: sw.dataset.su, on: sw.checked }); }
  catch (err) { sw.checked = !sw.checked; toast(String(err)); }
  refreshStartup();
};

// settings
$("#optNotify").onchange = (e) => invoke("set_notifications", { on: e.target.checked });
$("#optStartup").onchange = async (e) => {
  try { await invoke("set_startup", { on: e.target.checked }); }
  catch (err) { e.target.checked = !e.target.checked; toast(String(err)); }
};

// global hotkey: toggle + click-to-record
let lastHotkey = "Ctrl+Alt+KeyC";
let recording = false;
async function saveHotkey(h) {
  try {
    await invoke("set_hotkey", { hotkey: h });
    if (h) lastHotkey = h;
    $("#hotkeySub").textContent = "Clean now from anywhere · click the keys to change";
  } catch (err) {
    $("#hotkeySub").textContent = String(err);
    state = await invoke("get_state"); render();
  }
}
$("#optHotkey").onchange = (e) => saveHotkey(e.target.checked ? (state.hotkey || lastHotkey) : null);
$("#hotkeyBtn").onclick = () => {
  recording = true;
  $("#hotkeyBtn").classList.add("recording");
  $("#hotkeyBtn").textContent = "Press keys…";
};
function stopRecording() {
  if (!recording) return;
  recording = false;
  $("#hotkeyBtn").classList.remove("recording");
  if (state) $("#hotkeyBtn").textContent = prettyKey(state.hotkey ?? lastHotkey);
}
document.addEventListener("keydown", (e) => {
  if (recording) {
    e.preventDefault();
    e.stopPropagation();
    if (e.key === "Escape") return stopRecording();
    if (["Control", "Alt", "Shift", "Meta"].includes(e.key)) return;
    const mods = [e.ctrlKey && "Ctrl", e.altKey && "Alt", e.shiftKey && "Shift"].filter(Boolean);
    const fkey = /^F\d{1,2}$/.test(e.code);
    if (!mods.length && !fkey) { $("#hotkeyBtn").textContent = "Add Ctrl, Alt or Shift"; return; }
    const combo = [...mods, e.code].join("+");
    recording = false;
    $("#hotkeyBtn").classList.remove("recording");
    $("#hotkeyBtn").textContent = prettyKey(combo);
    saveHotkey(combo);
    return;
  }
  if (e.key === "Escape") closeModals();
}, true);

$$("[data-close]").forEach((b) => (b.onclick = closeModals));
$$(".modal").forEach((m) => m.addEventListener("mousedown", (e) => { if (e.target === m) closeModals(); }));
document.addEventListener("contextmenu", (e) => e.preventDefault());

listen("tick", (e) => { remaining = e.payload; renderTimer(); });
listen("stats", (e) => { onStats(e.payload); onGameStats(e.payload); });
listen("trace-hop", (e) => onHop(e.payload));
listen("speed-progress", (e) => onSpeed(e.payload));
listen("state", (e) => { state = e.payload; if (state.hotkey) lastHotkey = state.hotkey; render(); });
listen("cleaned", () => refreshScan());
listen("ask-custom", () => openCustom());
listen("tweak-log", (e) => onTweakLines(e.payload));
listen("tweak-done", (e) => onTweaksDone(e.payload));
setInterval(() => state && renderActivity(), 30000);
setInterval(() => !isBusy() && refreshScan(), 60000);

(async () => {
  state = await invoke("get_state");
  if (state.hotkey) lastHotkey = state.hotkey;
  render();
  refreshScan();
})();

// ---------- design preview only (plain browser, no Rust) ----------
function fakeBackend() {
  const s = { interval_min: 30, remaining_secs: 1712, notifications: true, startup: false,
    total_freed: 3.4e9, total_files: 5120, cleans: 12, busy: false, smart_ram: 80,
    hotkey: "Ctrl+Alt+KeyC", hotkey_error: null, exclusions: ["C:\\Users\\you\\AppData\\Local\\Temp\\keep", "*.log"], is_admin: false,
    history: [
      { full: true, trigger: "schedule", at_ms: Date.now() - 4 * 60e3, freed_disk: 412e6, deleted: 1204, skipped: 37, freed_ram: 880e6, processes: 142 },
      { full: false, trigger: "smart", at_ms: Date.now() - 35 * 60e3, freed_disk: 0, deleted: 0, skipped: 0, freed_ram: 720e6, processes: 140 },
      { full: false, trigger: "manual", at_ms: Date.now() - 95 * 60e3, freed_disk: 0, deleted: 0, skipped: 0, freed_ram: 640e6, processes: 139 },
    ] };
  const cat = (key, name, desc, enabled, bytes, files, needs_admin = false) => ({ key, name, desc, enabled, bytes, files, needs_admin, found: true });
  const scan = { mem_total: 17.18e9, mem_avail: 7.1e9, is_admin: false,
    drives: [{ letter: "C:", label: "Windows", removable: false, total: 512e9, free: 141e9 },
             { letter: "D:", label: "Games", removable: false, total: 1e12, free: 62e9 }],
    categories: [
      cat("user", "User temp files", "Leftovers apps write to your Temp folder", true, 2.3e9, 4812),
      cat("windows", "Windows temp files", "System Temp folder", true, 184e6, 233, true),
      cat("prefetch", "Prefetch", "App launch traces, rebuilt by Windows", true, 61e6, 412, true),
      cat("browsers", "Browser cache", "Chrome, Edge, Brave and Firefox cache", true, 940e6, 8120),
      cat("thumbs", "Thumbnail cache", "Explorer thumbnails, rebuilt when needed", true, 210e6, 14),
      cat("dumps", "Crash dumps & error reports", "Crash files and Windows error reports", true, 75e6, 31),
      cat("update", "Windows Update cache", "Update files already downloaded", false, 1.2e9, 96, true),
      cat("recycle", "Recycle Bin", "Permanently deletes everything in it", false, 3.1e9, 220) ] };
  const startup = [
    { id: "hkcu|Discord", name: "Discord", command: "C:\\Users\\you\\AppData\\Local\\Discord\\Update.exe --processStart Discord.exe", source: "Registry · you", enabled: true, machine: false },
    { id: "hkcu|Steam", name: "Steam", command: "\"C:\\Program Files (x86)\\Steam\\steam.exe\" -silent", source: "Registry · you", enabled: false, machine: false },
    { id: "hklm|SecurityHealth", name: "SecurityHealth", command: "%windir%\\system32\\SecurityHealthSystray.exe", source: "Registry · all users", enabled: true, machine: true } ];
  setInterval(() => listeners.stats?.({ payload: { cpu: 15 + Math.random() * 30, mem: 58 + Math.random() * 6 } }), 1000);
  const listeners = {};
  const tw = (id, cat, name, desc, o = {}) => ({ id, cat, name, desc, warn: false, undo: true, tags: [], applied: false, ...o });
  const tweaks = { busy: false, is_admin: false,
    cats: [["perf", "Performance", "Power plan, animations and system speed"], ["game", "Gaming", "Lower input lag and smoother games"],
      ["net", "Network", "Ping, DNS and connection fixes"], ["ram", "Memory", "Background services that hold RAM"],
      ["priv", "Privacy & debloat", "Telemetry, ads and preinstalled apps"], ["svc", "Updates", "How Windows Update behaves"],
      ["look", "Look & feel", "Theme, taskbar and Explorer"], ["tool", "Maintenance", "Repair and one-off system tools"],
      ["app", "Install apps", "Popular apps through winget"]].map(([key, name, desc]) => ({ key, name, desc })),
    tweaks: [
      tw("perf.plan", "perf", "Ultimate Performance power plan", "Maximum performance plan with no CPU throttling", { tags: ["safe", "game"], applied: true }),
      tw("perf.powersave", "perf", "Turn off power saving", "No USB suspend, PCIe link saving or CPU core parking", { tags: ["game"] }),
      tw("perf.hibernate", "perf", "Turn off hibernation", "Frees several GB on C:. Keep it on if Windows is on a hard drive"),
      tw("perf.visual", "perf", "Visual effects for performance", "Animations off, smooth fonts kept", { tags: ["safe", "lowend"] }),
      tw("perf.defender", "perf", "Lighter Defender scans", "Protection stays on; background scans use less CPU", { tags: ["safe"] }),
      tw("game.hvci", "game", "Turn off Memory Integrity", "Can add FPS on older CPUs but lowers security", { warn: true }),
      tw("net.flush", "net", "Flush DNS cache", "Fixes sites that don't load after a DNS change", { undo: false }) ] };
  return {
    core: { invoke: async (c) => ({ get_state: s, scan, list_startup: startup, list_tweaks: tweaks })[c] ?? null },
    event: { listen: (name, fn) => { listeners[name] = fn; } },
  };
}
