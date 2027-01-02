//! Processor, memory, disks, network traffic, graphics cards. Read only while something shows them.
use crate::counters::Counters;
use crate::gpu::Cards;
pub use crate::gpu::Gpu;
use crate::util::{process_path, text};
use smooth_core::flow::{Count, Flow};
use smooth_core::stats::{entries, Entry, Sample};
pub use smooth_core::stats::{By, Instance, Process};
use std::collections::{HashMap, HashSet};
use std::sync::LazyLock;
use std::time::{Duration, Instant};
use windows::core::*;
use windows::Win32::Foundation::*;
use windows::Win32::NetworkManagement::IpHelper::*;
use windows::Win32::NetworkManagement::Ndis::IfOperStatusNotPresent;
use windows::Win32::Storage::FileSystem::*;
use windows::Win32::System::Ioctl::*;
use windows::Win32::System::SystemInformation::*;
use windows::Win32::System::Threading::*;
use windows::Win32::System::IO::DeviceIoControl;

const AF_INET: u32 = 2;
const AF_INET6: u32 = 23;

#[derive(Clone, Debug, PartialEq, Default)]
pub struct Disk {
    pub letter: char,
    pub label: String,
    pub free: u64,
    pub total: u64,
    /// How much of the time the drive it is on was at work, 0–1.
    pub busy: f32,
}
impl Disk {
    /// As Explorer calls it.
    pub fn name(&self) -> String {
        let label = if self.label.is_empty() { smooth_core::i18n::tr("Disk") } else { &self.label };
        format!("{label} {}", smooth_core::i18n::together(format!("({}:)", self.letter)))
    }
}
#[derive(Clone, Debug, PartialEq, Default)]
pub struct Stats {
    /// 0–1.
    pub cpu: f32,
    /// Seconds since Windows was started.
    pub uptime: i64,
    pub mem_used: u64,
    pub mem_total: u64,
    pub disks: Vec<Disk>,
    /// Bytes per second.
    pub down: f64,
    pub up: f64,
    /// The name of the network adapter that was asked for, if it is there.
    pub adapter: String,
    /// The one that stands for all comes first.
    pub gpus: Vec<Gpu>,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NetProcess {
    pub pid: u32,
    pub name: String,
    pub exe: String,
    pub connections: u32,
    pub bytes_per_sec: u64,
}

/// What is wanted besides the load of the processor, the memory and the traffic.
#[derive(Clone, Debug, Default)]
pub struct Ask {
    pub disks: bool,
    pub disk_activity: bool,
    /// Which network adapter; empty for the one that leads to the internet.
    pub adapter: String,
    pub gpu: bool,
    /// The name of a graphics card; empty for the busiest.
    pub card: String,
    pub celsius: bool,
    /// The programs that take the most of something, and which processes have a window.
    pub top: Option<(By, HashSet<u32>)>,
    /// Active TCP-owning processes, polled only while the Network flyout is open.
    pub net_top: bool,
}

#[derive(Default)]
pub struct Sampler {
    cpu: (u64, u64),
    net: Flow,
    net_at: Option<Instant>,
    /// Idle time and clock of each drive, by its number.
    drives: HashMap<u32, (i64, i64)>,
    /// How long each process worked, and its path, for `top()`.
    per_process: HashMap<Instance, (u64, String)>,
    answer: Vec<u64>,
    process_total: u64,
    top_at: Option<Instant>,
    io_prev: HashMap<u32, (u64, Instant)>,
    cards: Cards,
    utility: Option<Utility>,
}

fn ft(t: FILETIME) -> u64 {
    (t.dwHighDateTime as u64) << 32 | t.dwLowDateTime as u64
}
fn cpu_times() -> (u64, u64) {
    let (mut i, mut k, mut u) = Default::default();
    unsafe {
        let _ = GetSystemTimes(Some(&mut i), Some(&mut k), Some(&mut u));
    }
    // Kernel time includes idle time.
    (ft(i), ft(k) + ft(u))
}

/// How much the processor got done, compared with its normal clock. That is what the Task Manager showed before Windows
/// 11 24H2, and with a clock above the normal one it is more than the time it was at work.
struct Utility {
    counters: Counters,
    was: (u64, u64),
}
static BY_UTILITY: LazyLock<bool> = LazyLock::new(|| crate::util::build() < 26100);
impl Utility {
    fn new() -> Option<Utility> {
        const PROCESSOR: GUID = GUID::from_u128(0xb4fc721a_0378_476f_89ba_a5a79f810b36);
        Some(Utility { counters: Counters::open(PROCESSOR, "_Total")?, was: (0, 0) })
    }
    fn load(&mut self) -> Option<f32> {
        let mut now = (0, 0);
        self.counters.read([26, 27], |_, [done, time]| now = (done, time))?;
        let was = std::mem::replace(&mut self.was, now);
        // The second one has only 32 bits, and starts over.
        let time = (now.1 as u32).wrapping_sub(was.1 as u32);
        (was.0 > 0 && time > 0).then(|| (now.0.saturating_sub(was.0) as f64 / time as f64 / 100.0).min(1.0) as f32)
    }
}

impl Sampler {
    pub fn sample(&mut self, ask: &Ask) -> Stats {
        let (idle, total) = cpu_times();
        let (di, dt) = (idle.saturating_sub(self.cpu.0), total.saturating_sub(self.cpu.1));
        let first = self.cpu.1 == 0;
        self.cpu = (idle, total);
        if *BY_UTILITY && self.utility.is_none() {
            self.utility = Utility::new();
        }
        let time = if first || dt == 0 { 0.0 } else { 1.0 - di as f32 / dt as f32 };
        let cpu = self.utility.as_mut().and_then(Utility::load).unwrap_or(time);
        let mut m = MEMORYSTATUSEX { dwLength: size_of::<MEMORYSTATUSEX>() as u32, ..Default::default() };
        unsafe {
            let _ = GlobalMemoryStatusEx(&mut m);
        }
        let (traffic, adapter) = traffic(&ask.adapter);
        let now = Instant::now();
        let secs = self.net_at.replace(now).map_or(0.0, |at| (now - at).as_secs_f64());
        let (down, up) = self.net.speed(traffic, secs);
        let mut list = if ask.disks { disks() } else { vec![] };
        if ask.disk_activity && !list.is_empty() {
            self.activity(&mut list);
        } else {
            self.drives.clear();
        }
        let gpus = if ask.gpu {
            self.cards.sample(ask.celsius, &ask.card)
        } else {
            self.cards.rest();
            vec![]
        };
        let uptime = unsafe { GetTickCount64() } as i64 / 1000;
        Stats { cpu, uptime, mem_used: m.ullTotalPhys - m.ullAvailPhys, mem_total: m.ullTotalPhys, disks: list, down, up, adapter, gpus }
    }
    /// Nobody looks any more: let go of what is held open.
    pub fn rest(&mut self) {
        self.cards.rest();
        self.utility = None;
        self.clear_top();
        self.clear_net_top();
    }

    /// Partitions of one drive share its activity, as in Task Manager.
    fn activity(&mut self, disks: &mut [Disk]) {
        let mut seen = std::collections::HashMap::new();
        for d in disks {
            let Some(n) = drive(d.letter) else { continue };
            let Some(now) = seen.get(&n).copied().or_else(|| drive_times(n)) else { continue };
            seen.insert(n, now);
            d.busy = self.drives.get(&n).map_or(0.0, |was| busy(*was, now));
        }
        self.drives = seen;
    }

    /// Drop cached per-process timings so reopening the widget starts fresh.
    pub fn clear_top(&mut self) {
        (self.per_process, self.answer) = Default::default();
        self.process_total = 0;
        self.top_at = None;
    }

    /// Drop cached per-process network I/O baselines when the Network flyout closes.
    pub fn clear_net_top(&mut self) {
        self.io_prev.clear();
    }

    /// Top processes with active TCP sockets, ordered by I/O throughput delta then connection count.
    pub fn top_network_processes(&mut self, n: usize) -> Vec<NetProcess> {
        if n == 0 {
            return vec![];
        }

        let conns = tcp_connections_by_pid();
        let now = Instant::now();
        let mut next_prev = HashMap::with_capacity(conns.len());
        let mut grouped: HashMap<String, (NetProcess, (u64, u32))> = HashMap::new();

        for (pid, connections) in conns {
            let bytes_per_sec = if let Some(total_io) = process_io_total(pid) {
                let rate = self
                    .io_prev
                    .get(&pid)
                    .map_or(0, |&(prev_io, prev_at)| {
                        let dt = now.saturating_duration_since(prev_at).as_secs_f64();
                        if dt > 0.0 {
                            ((total_io.saturating_sub(prev_io)) as f64 / dt).round() as u64
                        } else {
                            0
                        }
                    });
                next_prev.insert(pid, (total_io, now));
                rate
            } else {
                0
            };

            let exe = process_path(pid).unwrap_or_default();
            let name = exe
                .rsplit(['\\', '/'])
                .next()
                .filter(|s| !s.is_empty())
                .map(str::to_string)
                .unwrap_or_else(|| {
                    if pid == 4 {
                        "System".into()
                    } else {
                        format!("PID {pid}")
                    }
                });
            let key = if exe.is_empty() {
                format!("pid:{pid}")
            } else {
                exe.to_lowercase()
            };

            let score = (bytes_per_sec, connections);
            grouped
                .entry(key)
                .and_modify(|(entry, best)| {
                    entry.connections = entry.connections.saturating_add(connections);
                    entry.bytes_per_sec = entry.bytes_per_sec.saturating_add(bytes_per_sec);
                    if score > *best {
                        entry.pid = pid;
                        *best = score;
                    }
                })
                .or_insert((
                    NetProcess {
                        pid,
                        name,
                        exe,
                        connections,
                        bytes_per_sec,
                    },
                    score,
                ));
        }

        self.io_prev = next_prev;
        let mut out: Vec<NetProcess> = grouped.into_values().map(|(p, _)| p).collect();
        out.sort_by(|a, b| {
            b.bytes_per_sec
                .cmp(&a.bytes_per_sec)
                .then_with(|| b.connections.cmp(&a.connections))
                .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
        });
        out.truncate(n);
        out
    }

    /// The hungriest programs, with the processes that work for them. `windows`: which have a window.
    pub fn top(&mut self, n: usize, by: By, windows: &HashSet<u32>) -> Vec<Process> {
        let now = Instant::now();
        // When the widget was closed (e.g. with no stats island on the bar), old deltas are stale.
        if self.top_at.is_some_and(|t| now.saturating_duration_since(t) > Duration::from_secs(5)) {
            self.clear_top();
        }
        let (_, total) = cpu_times();
        let dt = total.saturating_sub(self.process_total).max(1);
        let mut seen = HashMap::with_capacity(self.per_process.len());
        let mut samples = vec![];
        // The first one is nobody: what the processor does while it does nothing.
        for e in self.processes().into_iter().filter(|e| e.id.pid != 0) {
            let old = self.per_process.remove(&e.id);
            let cpu = old.as_ref().map_or(0.0, |o| e.used.saturating_sub(o.0) as f32 / dt as f32);
            // The path stays the same. Those of Windows itself keep it to themselves.
            let exe = old.map(|o| o.1).or_else(|| process_path(e.id.pid)).filter(|p| !p.is_empty()).unwrap_or(e.name);
            seen.insert(e.id, (e.used, exe.clone()));
            samples.push(Sample { id: e.id, parent: e.parent, exe, cpu, memory: e.memory });
        }
        self.per_process = seen;
        self.process_total = total;
        self.top_at = Some(now);
        let gpu = |all: &[Instance]| self.cards.program(&all.iter().map(|i| i.pid).collect::<Vec<_>>());
        smooth_core::stats::top(&samples, windows, n, by, gpu)
    }
    /// All of them at once, also those that cannot be opened: a third of them on a normal computer.
    fn processes(&mut self) -> Vec<Entry> {
        const PROCESSES: i32 = 5;
        windows_core::link!("ntdll.dll" "system" fn NtQuerySystemInformation(what: i32, out: *mut u64, len: u32, needed: *mut u32) -> NTSTATUS);
        for _ in 0..4 {
            let (mut n, len) = (0, self.answer.len() * 8);
            match unsafe { NtQuerySystemInformation(PROCESSES, self.answer.as_mut_ptr(), len as u32, &mut n) } {
                STATUS_SUCCESS if n as usize <= len => {
                    let b = unsafe { std::slice::from_raw_parts(self.answer.as_ptr() as *const u8, n as usize) };
                    return entries(b, b.as_ptr() as usize);
                }
                // Some more may have started until the next try.
                STATUS_INFO_LENGTH_MISMATCH => self.answer.resize(n as usize / 8 + 8192, 0),
                _ => break,
            }
        }
        vec![]
    }
}

fn process_io_total(pid: u32) -> Option<u64> {
    unsafe {
        let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let mut io = IO_COUNTERS::default();
        let ok = GetProcessIoCounters(h, &mut io).is_ok();
        let _ = CloseHandle(h);
        ok.then(|| {
            io.ReadTransferCount
                .saturating_add(io.WriteTransferCount)
                .saturating_add(io.OtherTransferCount)
        })
    }
}

fn collect_tcp_table<Table, Row>(
    af: u32,
    counts: &mut HashMap<u32, u32>,
    parse: unsafe fn(&Table, usize) -> Option<&[Row]>,
    row_pid: fn(&Row) -> u32,
) {
    let mut size = 0u32;
    let first = unsafe { GetExtendedTcpTable(None, &mut size, false, af, TCP_TABLE_OWNER_PID_ALL, 0) };
    if first != ERROR_INSUFFICIENT_BUFFER.0 || size == 0 {
        return;
    }

    let mut buf = vec![0u64; (size as usize).div_ceil(8) + 16];
    for _ in 0..3 {
        let mut cap = (buf.len() * 8) as u32;
        let err = unsafe {
            GetExtendedTcpTable(
                Some(buf.as_mut_ptr().cast()),
                &mut cap,
                false,
                af,
                TCP_TABLE_OWNER_PID_ALL,
                0,
            )
        };
        if err == NO_ERROR.0 {
            let table = unsafe { &*(buf.as_ptr() as *const Table) };
            if let Some(rows) = unsafe { parse(table, buf.len() * 8) } {
                for row in rows {
                    let pid = row_pid(row);
                    if pid != 0 {
                        *counts.entry(pid).or_insert(0) += 1;
                    }
                }
            }
            return;
        }
        if err == ERROR_INSUFFICIENT_BUFFER.0 && cap > 0 {
            buf.resize((cap as usize).div_ceil(8) + 16, 0);
        } else {
            return;
        }
    }
}

fn tcp_connections_by_pid() -> HashMap<u32, u32> {
    unsafe fn parse_v4(table: &MIB_TCPTABLE_OWNER_PID, buf_bytes: usize) -> Option<&[MIB_TCPROW_OWNER_PID]> {
        let count = table.dwNumEntries as usize;
        let hdr = std::mem::offset_of!(MIB_TCPTABLE_OWNER_PID, table);
        let needed = hdr.checked_add(count.checked_mul(size_of::<MIB_TCPROW_OWNER_PID>())?)?;
        (needed <= buf_bytes).then(|| std::slice::from_raw_parts(table.table.as_ptr(), count))
    }
    unsafe fn parse_v6(table: &MIB_TCP6TABLE_OWNER_PID, buf_bytes: usize) -> Option<&[MIB_TCP6ROW_OWNER_PID]> {
        let count = table.dwNumEntries as usize;
        let hdr = std::mem::offset_of!(MIB_TCP6TABLE_OWNER_PID, table);
        let needed = hdr.checked_add(count.checked_mul(size_of::<MIB_TCP6ROW_OWNER_PID>())?)?;
        (needed <= buf_bytes).then(|| std::slice::from_raw_parts(table.table.as_ptr(), count))
    }

    let mut counts = HashMap::new();
    collect_tcp_table::<MIB_TCPTABLE_OWNER_PID, MIB_TCPROW_OWNER_PID>(
        AF_INET,
        &mut counts,
        parse_v4,
        |r| r.dwOwningPid,
    );
    collect_tcp_table::<MIB_TCP6TABLE_OWNER_PID, MIB_TCP6ROW_OWNER_PID>(
        AF_INET6,
        &mut counts,
        parse_v6,
        |r| r.dwOwningPid,
    );
    counts
}

/// See [`smooth_core::stats::may_end`].
pub fn may_end(p: &Process) -> bool {
    let (windows, own) = (crate::util::explorer(), std::env::current_exe().unwrap_or_default());
    smooth_core::stats::may_end(p, windows.trim_end_matches("explorer.exe"), &own.to_string_lossy())
}
/// End a program and all that works for it. The list it comes from may be old by now. `false` if something is left.
pub fn end(p: &Process) -> bool {
    may_end(p) && p.all.iter().filter(|i| !end_one(i)).count() == 0
}
fn end_one(i: &Instance) -> bool {
    if crate::wins::is_shell(i.pid) || i.pid == std::process::id() {
        return false;
    }
    unsafe {
        let p = match OpenProcess(PROCESS_TERMINATE | PROCESS_QUERY_LIMITED_INFORMATION, false, i.pid) {
            Ok(p) => p,
            // Helpers often leave with their app.
            Err(e) => return e.code() == ERROR_INVALID_PARAMETER.to_hresult(),
        };
        let (mut started, mut b, mut c, mut d) = Default::default();
        // Windows stops without one of those, whoever they belong to.
        let mut critical = BOOL(1);
        let known = GetProcessTimes(p, &mut started, &mut b, &mut c, &mut d).is_ok() && IsProcessCritical(p, &mut critical).is_ok();
        let gone = known && ft(started) != i.started;
        let done = gone || known && !critical.as_bool() && TerminateProcess(p, 1).is_ok();
        let _ = CloseHandle(p);
        done
    }
}

/// What one adapter has counted, and its name if it was asked for. All together would count twice: what goes through a
/// virtual one goes through a real one too.
fn traffic(adapter: &str) -> (Option<Count>, String) {
    let mut row = MIB_IF_ROW2::default();
    unsafe {
        let known = if adapter.is_empty() {
            GetBestInterface(u32::from_le_bytes([1, 1, 1, 1]), &mut row.InterfaceIndex) == 0
        } else {
            u128::from_str_radix(&adapter.replace('-', ""), 16).is_ok_and(|id| ConvertInterfaceGuidToLuid(&GUID::from_u128(id), &mut row.InterfaceLuid).is_ok())
        };
        if !known || GetIfEntry2(&mut row).is_err() || row.OperStatus == IfOperStatusNotPresent {
            return Default::default();
        }
    }
    let name = if adapter.is_empty() { String::new() } else { text(&row.Alias) };
    (Some(Count { adapter: row.InterfaceIndex, down: row.InOctets, up: row.OutOctets }), name)
}

#[derive(Clone, Debug, PartialEq)]
pub struct Adapter {
    pub id: String,
    pub name: String,
}
/// The network adapters there are to choose from, by name.
pub fn adapters() -> Vec<Adapter> {
    let mut table = std::ptr::null_mut();
    let mut all = vec![];
    unsafe {
        if GetIfTable2(&mut table).is_err() || table.is_null() {
            return all;
        }
        for row in std::slice::from_raw_parts((&raw const (*table).Table).cast::<MIB_IF_ROW2>(), (*table).NumEntries as usize) {
            let name = text(&row.Alias);
            // Filters repeat what the adapter below them counts. Windows marks the names of those it hides with a star.
            let filter = row.InterfaceAndOperStatusFlags._bitfield & 2 != 0;
            let real = !matches!(row.Type, IF_TYPE_SOFTWARE_LOOPBACK | IF_TYPE_TUNNEL) && row.OperStatus != IfOperStatusNotPresent;
            if real && !filter && !name.is_empty() && !name.contains('*') {
                all.push(Adapter { id: format!("{:?}", row.InterfaceGuid), name });
            }
        }
        FreeMibTable(table.cast());
    }
    all.sort_by_key(|a| a.name.to_lowercase());
    all
}

/// The part of the time between two readings of (idle time, clock) that was not idle.
fn busy(was: (i64, i64), now: (i64, i64)) -> f32 {
    let (idle, time) = (now.0 - was.0, now.1 - was.1);
    if time <= 0 {
        return 0.0;
    }
    (1.0 - idle as f64 / time as f64).clamp(0.0, 1.0) as f32
}
/// Ask a drive something that needs no rights and does not wake it up.
pub(crate) fn ask<T: Default>(path: &str, code: u32) -> Option<T> {
    ask_with::<(), T>(path, code, None)
}
pub(crate) fn ask_with<Q, T: Default>(path: &str, code: u32, question: Option<&Q>) -> Option<T> {
    unsafe {
        let h = CreateFileW(&HSTRING::from(path), 0, FILE_SHARE_READ | FILE_SHARE_WRITE, None, OPEN_EXISTING, Default::default(), None).ok()?;
        let (mut out, mut n) = (T::default(), 0u32);
        let done =
            DeviceIoControl(h, code, question.map(|q| q as *const Q as _), question.map_or(0, |_| size_of::<Q>() as u32), Some(&mut out as *mut T as _), size_of::<T>() as u32, Some(&mut n), None);
        let _ = CloseHandle(h);
        done.ok().map(|_| out)
    }
}
const IOCTL_VOLUME_GET_VOLUME_DISK_EXTENTS: u32 = 0x0056_0000;

/// The number of the drive a letter is on. Falls back to the first disk extent for dynamic volumes.
pub(crate) fn drive(letter: char) -> Option<u32> {
    let path = format!(r"\\.\{letter}:");
    if let Some(d) = ask::<STORAGE_DEVICE_NUMBER>(&path, IOCTL_STORAGE_GET_DEVICE_NUMBER) {
        return Some(d.DeviceNumber);
    }
    unsafe {
        let h = CreateFileW(&HSTRING::from(path.as_str()), 0, FILE_SHARE_READ | FILE_SHARE_WRITE, None, OPEN_EXISTING, Default::default(), None).ok()?;
        let mut buf = [0u8; 512];
        let mut n = 0u32;
        let done = DeviceIoControl(
            h,
            IOCTL_VOLUME_GET_VOLUME_DISK_EXTENTS,
            None,
            0,
            Some(buf.as_mut_ptr().cast()),
            buf.len() as u32,
            Some(&mut n),
            None,
        );
        let _ = CloseHandle(h);
        if done.is_ok() && n >= 16 {
            let count = u32::from_le_bytes([buf[0], buf[1], buf[2], buf[3]]);
            if count >= 1 {
                return Some(u32::from_le_bytes([buf[8], buf[9], buf[10], buf[11]]));
            }
        }
    }
    None
}
fn drive_times(n: u32) -> Option<(i64, i64)> {
    ask::<DISK_PERFORMANCE>(&format!(r"\\.\PhysicalDrive{n}"), IOCTL_DISK_PERFORMANCE).map(|p| (p.IdleTime, p.QueryTime))
}

/// What Windows calls a disk that stays where it is.
pub(crate) const FIXED: u32 = 3;
/// All letters in use, and what Windows takes each for.
pub(crate) fn letters() -> Vec<(char, u32)> {
    let mask = unsafe { GetLogicalDrives() };
    let letters = (0..26u32).filter(|i| mask & (1 << i) != 0).map(|i| (b'A' + i as u8) as char);
    letters.map(|l| (l, unsafe { GetDriveTypeW(&HSTRING::from(format!("{l}:\\"))) })).collect()
}
/// The letters of the disks that are built in, or behave like it.
pub(crate) fn fixed() -> Vec<char> {
    letters().into_iter().filter(|l| l.1 == FIXED).map(|l| l.0).collect()
}
pub fn disks() -> Vec<Disk> {
    fixed().into_iter().filter_map(disk).collect()
}
pub(crate) fn disk(letter: char) -> Option<Disk> {
    unsafe {
        let root = HSTRING::from(format!("{letter}:\\"));
        let (mut free, mut total) = (0u64, 0u64);
        GetDiskFreeSpaceExW(&root, Some(&mut free), Some(&mut total), None).ok()?;
        let mut b = [0u16; 64];
        let _ = GetVolumeInformationW(&root, Some(&mut b), None, None, None, None);
        (total > 0).then(|| Disk { letter, label: crate::util::text(&b), free, total, busy: 0.0 })
    }
}

const PROTECTED_RAM_PROCESSES: &[&str] = &[
    "system",
    "registry",
    "smss.exe",
    "csrss.exe",
    "wininit.exe",
    "services.exe",
    "lsass.exe",
    "winlogon.exe",
    "dwm.exe",
    "explorer.exe",
    "svchost.exe",
    "audiodg.exe",
    "fontdrvhost.exe",
    "sihost.exe",
    "vespera.engine.exe",
    "vespera.shell.exe",
    "vespera.exe",
];

pub fn is_protected_process(exe_name: &str) -> bool {
    let base = exe_name
        .trim()
        .rsplit(['\\', '/'])
        .next()
        .unwrap_or(exe_name);
    PROTECTED_RAM_PROCESSES
        .iter()
        .any(|p| p.eq_ignore_ascii_case(base))
}

pub fn available_ram_bytes() -> u64 {
    available_physical_bytes()
}

pub fn should_auto_clean_ram(avail_bytes: u64, threshold_gb: f32) -> bool {
    if !threshold_gb.is_finite() || threshold_gb <= 0.0 {
        return false;
    }
    let threshold_bytes = (threshold_gb as f64 * 1024.0 * 1024.0 * 1024.0) as u64;
    avail_bytes < threshold_bytes
}

fn available_physical_bytes() -> u64 {
    let mut ms = MEMORYSTATUSEX {
        dwLength: std::mem::size_of::<MEMORYSTATUSEX>() as u32,
        ..Default::default()
    };
    if unsafe { GlobalMemoryStatusEx(&mut ms) }.is_ok() {
        ms.ullAvailPhys
    } else {
        0
    }
}

/// Safely trims unused working sets of non-critical user apps and attempts a
/// standby memory cache purge when privileges allow. Returns `(bytes_freed, trimmed_count)`.
pub fn clean_ram() -> (u64, u32) {
    use windows::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W,
        TH32CS_SNAPPROCESS,
    };
    use windows::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};

    type EmptyWorkingSetFn = unsafe extern "system" fn(HANDLE) -> i32;
    type NtSetSystemInfoFn = unsafe extern "system" fn(u32, *mut core::ffi::c_void, u32) -> i32;

    let before = available_physical_bytes();
    let self_pid = std::process::id();
    let mut trimmed = 0u32;

    unsafe {
        let empty_ws: Option<EmptyWorkingSetFn> = GetModuleHandleW(w!("kernel32.dll"))
            .ok()
            .and_then(|h| GetProcAddress(h, s!("K32EmptyWorkingSet")))
            .map(|f| std::mem::transmute(f));

        if let Some(empty_ws_fn) = empty_ws {
            if let Ok(snap) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) {
                let mut pe = PROCESSENTRY32W {
                    dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32,
                    ..Default::default()
                };
                if Process32FirstW(snap, &mut pe).is_ok() {
                    loop {
                        let pid = pe.th32ProcessID;
                        if pid != 0 && pid != 4 && pid != self_pid {
                            let end = pe
                                .szExeFile
                                .iter()
                                .position(|&c| c == 0)
                                .unwrap_or(pe.szExeFile.len());
                            let name = String::from_utf16_lossy(&pe.szExeFile[..end]);
                            if !is_protected_process(&name) {
                                if let Ok(h) = OpenProcess(
                                    PROCESS_SET_QUOTA | PROCESS_QUERY_LIMITED_INFORMATION,
                                    false,
                                    pid,
                                ) {
                                    if empty_ws_fn(h) != 0 {
                                        trimmed = trimmed.saturating_add(1);
                                    }
                                    let _ = CloseHandle(h);
                                }
                            }
                        }
                        if Process32NextW(snap, &mut pe).is_err() {
                            break;
                        }
                    }
                }
                let _ = CloseHandle(snap);
            }
        }

        // Safely attempt standby list purge (requires elevation; harmless no-op otherwise).
        if let Some(nt_set) = GetModuleHandleW(w!("ntdll.dll"))
            .ok()
            .and_then(|h| GetProcAddress(h, s!("NtSetSystemInformation")))
            .map(|f| std::mem::transmute::<_, NtSetSystemInfoFn>(f))
        {
            const SYSTEM_MEMORY_LIST_INFORMATION: u32 = 80;
            for mut cmd in [5u32, 4u32] {
                let _ = nt_set(
                    SYSTEM_MEMORY_LIST_INFORMATION,
                    (&mut cmd as *mut u32).cast(),
                    std::mem::size_of::<u32>() as u32,
                );
            }
        }
    }

    let after = available_physical_bytes();
    (after.saturating_sub(before), trimmed)
}

fn free_bytes_on_c() -> u64 {
    let mut free = 0u64;
    if unsafe { GetDiskFreeSpaceExW(w!("C:\\"), Some(&mut free), None, None) }.is_ok() {
        free
    } else {
        0
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DiskCleanPreview {
    pub temp_bytes: u64,
    pub temp_files: u32,
    pub cache_bytes: u64,
    pub cache_files: u32,
    pub recycle_items: u64,
    pub recycle_bytes: u64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SmartHealth {
    #[default]
    Unknown,
    Healthy,
    Warning,
    Critical,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct DriveSmart {
    pub letter: char,
    pub physical_drive: Option<u32>,
    pub model: String,
    pub health: SmartHealth,
    pub temperature_c: Option<i32>,
    pub wear_pct: Option<u8>,
    pub power_on_hours: Option<u64>,
    pub source: &'static str,
}

fn is_reparse_point_meta(meta: &std::fs::Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;
    const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;
    meta.file_type().is_symlink() || (meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT) != 0
}

fn disk_clean_dirs() -> (Vec<std::path::PathBuf>, Vec<std::path::PathBuf>) {
    let mut temp_dirs = vec![std::env::temp_dir()];
    let mut cache_dirs = Vec::new();
    if let Some(local) = std::env::var_os("LOCALAPPDATA") {
        let base = std::path::PathBuf::from(local);
        let alt_temp = base.join("Temp");
        if std::fs::canonicalize(&alt_temp).ok() != std::fs::canonicalize(&temp_dirs[0]).ok() {
            temp_dirs.push(alt_temp);
        }
        cache_dirs.push(base.join("CrashDumps"));
        cache_dirs.push(base.join("Microsoft").join("Windows").join("INetCache"));
        // Intentionally preserve D3DSCache so games do not hit shader-recompilation stutter.
    }
    (temp_dirs, cache_dirs)
}

fn scan_dir_older_than(dir: &std::path::Path, min_age: Duration) -> (u64, u32) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return (0, 0);
    };
    let now = std::time::SystemTime::now();
    let mut bytes = 0u64;
    let mut count = 0u32;
    for entry in entries.flatten() {
        let path = entry.path();
        let Ok(meta) = std::fs::symlink_metadata(&path) else {
            continue;
        };
        if is_reparse_point_meta(&meta) {
            continue;
        }
        let ft = meta.file_type();
        if ft.is_dir() {
            let (b, c) = scan_dir_older_than(&path, min_age);
            bytes = bytes.saturating_add(b);
            count = count.saturating_add(c);
        } else if ft.is_file() {
            let old_enough = if min_age.is_zero() {
                true
            } else {
                meta.modified()
                    .ok()
                    .and_then(|m| now.duration_since(m).ok())
                    .is_some_and(|age| age >= min_age)
            };
            if old_enough {
                bytes = bytes.saturating_add(meta.len());
                count = count.saturating_add(1);
            }
        }
    }
    (bytes, count)
}

fn clean_dir_older_than(dir: &std::path::Path, min_age: Duration) -> (u64, u32) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return (0, 0);
    };
    let now = std::time::SystemTime::now();
    let mut freed = 0u64;
    let mut count = 0u32;
    for entry in entries.flatten() {
        let path = entry.path();
        let Ok(meta) = std::fs::symlink_metadata(&path) else {
            continue;
        };
        if is_reparse_point_meta(&meta) {
            continue;
        }
        let ft = meta.file_type();
        if ft.is_dir() {
            let (b, c) = clean_dir_older_than(&path, min_age);
            freed = freed.saturating_add(b);
            count = count.saturating_add(c);
            let _ = std::fs::remove_dir(&path);
        } else if ft.is_file() {
            let old_enough = if min_age.is_zero() {
                true
            } else {
                meta.modified()
                    .ok()
                    .and_then(|m| now.duration_since(m).ok())
                    .is_some_and(|age| age >= min_age)
            };
            if !old_enough {
                continue;
            }
            let len = meta.len();
            if std::fs::remove_file(&path).is_ok() {
                freed = freed.saturating_add(len);
                count = count.saturating_add(1);
            }
        }
    }
    (freed, count)
}

fn query_recycle_bin() -> (u64, u64) {
    use windows::Win32::UI::Shell::{SHQueryRecycleBinW, SHQUERYRBINFO};
    crate::util::for_dialogs();
    let mut info = SHQUERYRBINFO {
        cbSize: std::mem::size_of::<SHQUERYRBINFO>() as u32,
        ..Default::default()
    };
    if unsafe { SHQueryRecycleBinW(PCWSTR::null(), &mut info) }.is_ok() {
        (info.i64NumItems.max(0) as u64, info.i64Size.max(0) as u64)
    } else {
        (0, 0)
    }
}

/// Read-only preview of stale Temp, Cache (>5 min old), and Recycle Bin sizes.
pub fn preview_disk_clean() -> DiskCleanPreview {
    let min_age = Duration::from_secs(300);
    let (temp_dirs, cache_dirs) = disk_clean_dirs();
    let mut out = DiskCleanPreview::default();

    for dir in temp_dirs {
        if dir.is_dir() {
            let (b, c) = scan_dir_older_than(&dir, min_age);
            out.temp_bytes = out.temp_bytes.saturating_add(b);
            out.temp_files = out.temp_files.saturating_add(c);
        }
    }
    for dir in cache_dirs {
        if dir.is_dir() {
            let (b, c) = scan_dir_older_than(&dir, min_age);
            out.cache_bytes = out.cache_bytes.saturating_add(b);
            out.cache_files = out.cache_files.saturating_add(c);
        }
    }
    let (recycle_items, recycle_bytes) = query_recycle_bin();
    out.recycle_items = recycle_items;
    out.recycle_bytes = recycle_bytes;
    out
}

fn clean_temp_and_cache_dirs() -> (u64, u32) {
    let min_age = Duration::from_secs(300);
    let (temp_dirs, cache_dirs) = disk_clean_dirs();
    let mut removed_bytes = 0u64;
    let mut removed_count = 0u32;
    for dir in temp_dirs.into_iter().chain(cache_dirs) {
        if dir.is_dir() {
            let (b, c) = clean_dir_older_than(&dir, min_age);
            removed_bytes = removed_bytes.saturating_add(b);
            removed_count = removed_count.saturating_add(c);
        }
    }
    (removed_bytes, removed_count)
}

/// Cleans stale Temp/Cache (>5 min old) and silently empties the Recycle Bin after user confirmation inside Vespera.
pub fn clean_disk_confirmed() -> (u64, u32) {
    use windows::Win32::UI::Shell::{
        SHEmptyRecycleBinW, SHERB_NOCONFIRMATION, SHERB_NOPROGRESSUI, SHERB_NOSOUND,
    };

    let before = free_bytes_on_c();
    let (recycle_items, recycle_bytes) = query_recycle_bin();
    let (mut removed_bytes, mut removed_count) = clean_temp_and_cache_dirs();

    if recycle_items > 0 || recycle_bytes > 0 {
        crate::util::for_dialogs();
        let flags = SHERB_NOCONFIRMATION | SHERB_NOPROGRESSUI | SHERB_NOSOUND;
        if unsafe { SHEmptyRecycleBinW(None, PCWSTR::null(), flags) }.is_ok() {
            removed_bytes = removed_bytes.saturating_add(recycle_bytes);
            removed_count = removed_count.saturating_add(recycle_items.min(u32::MAX as u64) as u32);
        }
    }

    let after = free_bytes_on_c();
    (removed_bytes.max(after.saturating_sub(before)), removed_count)
}

/// Safely removes stale temporary/cache files (>5 min old, skipping locked/in-use files)
/// and empties the Recycle Bin. Returns `(bytes_freed, items_removed)`.
pub fn clean_disk() -> (u64, u32) {
    let before = free_bytes_on_c();
    let (removed_bytes, removed_count) = clean_temp_and_cache_dirs();
    crate::util::empty_recycle_bin();
    let after = free_bytes_on_c();
    (removed_bytes.max(after.saturating_sub(before)), removed_count)
}

fn read_cstr_at(buf: &[u8], offset: u32) -> String {
    let idx = offset as usize;
    if offset == 0 || idx >= buf.len() {
        return String::new();
    }
    let slice = &buf[idx..];
    let end = slice.iter().position(|&b| b == 0).unwrap_or(slice.len());
    String::from_utf8_lossy(&slice[..end]).trim().to_string()
}

fn probe_ioctl_device_model(h: HANDLE) -> String {
    let q = STORAGE_PROPERTY_QUERY {
        PropertyId: StorageDeviceProperty,
        QueryType: PropertyStandardQuery,
        ..Default::default()
    };
    let mut buf = vec![0u8; 1024];
    let mut n = 0u32;
    let ok = unsafe {
        DeviceIoControl(
            h,
            IOCTL_STORAGE_QUERY_PROPERTY,
            Some(&q as *const _ as _),
            size_of::<STORAGE_PROPERTY_QUERY>() as u32,
            Some(buf.as_mut_ptr().cast()),
            buf.len() as u32,
            Some(&mut n),
            None,
        )
    };
    if ok.is_err() || (n as usize) < size_of::<STORAGE_DEVICE_DESCRIPTOR>() {
        return String::new();
    }
    let valid = &buf[..(n as usize).min(buf.len())];
    let desc = unsafe { &*(valid.as_ptr() as *const STORAGE_DEVICE_DESCRIPTOR) };
    let vendor = read_cstr_at(valid, desc.VendorIdOffset);
    let product = read_cstr_at(valid, desc.ProductIdOffset);
    match (vendor.is_empty(), product.is_empty()) {
        (true, true) => String::new(),
        (true, false) => product,
        (false, true) => vendor,
        (false, false) if product.to_ascii_lowercase().starts_with(&vendor.to_ascii_lowercase()) => {
            product
        }
        (false, false) => format!("{vendor} {product}"),
    }
}

fn probe_ioctl_temperature(h: HANDLE) -> (Option<i32>, SmartHealth) {
    let q = STORAGE_PROPERTY_QUERY {
        PropertyId: StorageDeviceTemperatureProperty,
        QueryType: PropertyStandardQuery,
        ..Default::default()
    };
    let mut buf = [0u64; 64];
    let mut n = 0u32;
    let ok = unsafe {
        DeviceIoControl(
            h,
            IOCTL_STORAGE_QUERY_PROPERTY,
            Some(&q as *const _ as _),
            size_of::<STORAGE_PROPERTY_QUERY>() as u32,
            Some(buf.as_mut_ptr().cast()),
            size_of_val(&buf) as u32,
            Some(&mut n),
            None,
        )
    };
    if ok.is_err() || (n as usize) < size_of::<STORAGE_TEMPERATURE_DATA_DESCRIPTOR>() {
        return (None, SmartHealth::Unknown);
    }
    let desc = unsafe { &*(buf.as_ptr() as *const STORAGE_TEMPERATURE_DATA_DESCRIPTOR) };
    if desc.InfoCount == 0 {
        return (None, SmartHealth::Unknown);
    }
    let raw_temp = desc.TemperatureInfo[0].Temperature as i32;
    let temp = (1..=120).contains(&raw_temp).then_some(raw_temp);
    let health = if let Some(t) = temp {
        let crit = desc.CriticalTemperature as i32;
        let warn = desc.WarningTemperature as i32;
        if crit > 0 && t >= crit {
            SmartHealth::Critical
        } else if warn > 0 && t >= warn {
            SmartHealth::Warning
        } else {
            SmartHealth::Unknown
        }
    } else {
        SmartHealth::Unknown
    };
    (temp, health)
}

fn merge_health(a: SmartHealth, b: SmartHealth) -> SmartHealth {
    use SmartHealth::*;
    match (a, b) {
        (Critical, _) | (_, Critical) => Critical,
        (Warning, _) | (_, Warning) => Warning,
        (Healthy, _) | (_, Healthy) => Healthy,
        _ => Unknown,
    }
}

#[derive(Debug, Default, PartialEq, Eq)]
struct AtaSmartAttrs {
    temperature_c: Option<i32>,
    power_on_hours: Option<u64>,
    wear_pct: Option<u8>,
    warn_bad_sectors: bool,
}

/// Parses the 512-byte ATA SMART `VendorSpecific` table from `IOCTL_STORAGE_PREDICT_FAILURE`.
/// Layout: 2-byte version header followed by 30 x 12-byte attribute records:
/// `[id, flags_lo, flags_hi, current, worst, raw[0..6], reserved]`.
fn parse_ata_smart_vendor_specific(vendor: &[u8; 512]) -> AtaSmartAttrs {
    let mut out = AtaSmartAttrs::default();
    let mut temp_c2 = None;
    let mut temp_be = None;

    for idx in 0..30 {
        let off = 2 + idx * 12;
        let rec = &vendor[off..off + 12];
        let id = rec[0];
        if id == 0 {
            continue;
        }
        let current = rec[3];
        let raw = &rec[5..11];
        match id {
            0xC2 => {
                let t = raw[0] as i32;
                if (1..=120).contains(&t) {
                    temp_c2 = Some(t);
                }
            }
            0xBE => {
                let t = raw[0] as i32;
                if (1..=120).contains(&t) {
                    temp_be = Some(t);
                }
            }
            0x09 => {
                let hours = u32::from_le_bytes([raw[0], raw[1], raw[2], raw[3]]) as u64;
                out.power_on_hours = Some(hours);
            }
            0x05 | 0xC5 | 0xC6 => {
                if u16::from_le_bytes([raw[0], raw[1]]) > 0 {
                    out.warn_bad_sectors = true;
                }
            }
            0xB1 | 0xE7 | 0xE9
                if out.wear_pct.is_none() && (1..=100).contains(&current) => {
                    out.wear_pct = Some(100 - current);
                }
            _ => {}
        }
    }

    out.temperature_c = temp_c2.or(temp_be);
    out
}

fn probe_physical_drive_ioctl(drive_num: u32) -> DriveSmart {
    let path = format!(r"\\.\PhysicalDrive{drive_num}");
    let mut smart = DriveSmart {
        physical_drive: Some(drive_num),
        source: "unavailable",
        ..Default::default()
    };

    if let Ok(h) = unsafe {
        CreateFileW(
            &HSTRING::from(path.as_str()),
            0,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            None,
            OPEN_EXISTING,
            Default::default(),
            None,
        )
    } {
        smart.model = probe_ioctl_device_model(h);
        let (temp, temp_health) = probe_ioctl_temperature(h);
        smart.temperature_c = temp;
        smart.health = temp_health;
        let _ = unsafe { CloseHandle(h) };
    }

    if let Some(pf) = ask::<STORAGE_PREDICT_FAILURE>(&path, IOCTL_STORAGE_PREDICT_FAILURE) {
        let ata = parse_ata_smart_vendor_specific(&pf.VendorSpecific);
        if smart.temperature_c.is_none() {
            smart.temperature_c = ata.temperature_c;
        }
        if smart.power_on_hours.is_none() {
            smart.power_on_hours = ata.power_on_hours;
        }
        if smart.wear_pct.is_none() {
            smart.wear_pct = ata.wear_pct;
        }
        let pred = if pf.PredictFailure != 0 {
            SmartHealth::Critical
        } else if ata.warn_bad_sectors {
            SmartHealth::Warning
        } else {
            SmartHealth::Healthy
        };
        smart.health = merge_health(smart.health, pred);
        smart.source = "ioctl";
    } else if smart.temperature_c.is_some() || smart.health != SmartHealth::Unknown {
        smart.source = "ioctl";
    }

    smart
}

#[derive(Debug, PartialEq)]
struct WmiDiskSmart {
    device_id: u32,
    model: String,
    health: SmartHealth,
    temperature_c: Option<i32>,
    wear_pct: Option<u8>,
    power_on_hours: Option<u64>,
}

fn parse_wmi_health(raw: &str) -> SmartHealth {
    let low = raw.trim().to_ascii_lowercase();
    if low == "healthy" || low == "ok" {
        SmartHealth::Healthy
    } else if low == "warning" || low == "degraded" || low == "stressed" {
        SmartHealth::Warning
    } else if low == "unhealthy" || low == "critical" || low == "error" || low == "pred fail" {
        SmartHealth::Critical
    } else {
        SmartHealth::Unknown
    }
}

fn parse_wmi_smart_line(line: &str) -> Option<WmiDiskSmart> {
    let rest = line.trim().strip_prefix("DISK|")?;
    let mut parts = rest.split('|');
    let device_id: u32 = parts.next()?.trim().parse().ok()?;
    let model = parts.next().unwrap_or("").trim().to_string();
    let health = parse_wmi_health(parts.next().unwrap_or(""));
    let temperature_c = parts
        .next()
        .and_then(|s| s.trim().parse::<i32>().ok())
        .filter(|t| (1..=120).contains(t));
    let wear_pct = parts
        .next()
        .and_then(|s| s.trim().parse::<u16>().ok())
        .map(|w| w.min(100) as u8);
    let power_on_hours = parts.next().and_then(|s| s.trim().parse::<u64>().ok());

    Some(WmiDiskSmart {
        device_id,
        model,
        health,
        temperature_c,
        wear_pct,
        power_on_hours,
    })
}

fn parse_wmi_map_line(line: &str) -> Option<(char, u32)> {
    let rest = line.trim().strip_prefix("MAP|")?;
    let mut parts = rest.split('|');
    let letter = parts.next()?.trim().chars().next()?.to_ascii_uppercase();
    if !letter.is_ascii_alphabetic() {
        return None;
    }
    let idx: u32 = parts.next()?.trim().parse().ok()?;
    Some((letter, idx))
}

fn query_wmi_smart_fallback() -> (HashMap<u32, WmiDiskSmart>, HashMap<char, u32>) {
    use std::io::Read;
    use std::os::windows::process::CommandExt;
    use std::process::{Command, Stdio};

    const SCRIPT: &str = "$ErrorActionPreference='SilentlyContinue'; \
Get-PhysicalDisk | ForEach-Object { \
$id=\"$($_.DeviceId)\"; $n=\"$($_.FriendlyName)\".Replace('|',' '); $hs=\"$($_.HealthStatus)\"; \
$c = $_ | Get-StorageReliabilityCounter; \
$t = if($c -and $null -ne $c.Temperature){$c.Temperature}else{''}; \
$w = if($c -and $null -ne $c.Wear){$c.Wear}else{''}; \
$h = if($c -and $null -ne $c.PowerOnHours){$c.PowerOnHours}else{''}; \
Write-Output \"DISK|$id|$n|$hs|$t|$w|$h\" \
}; \
Get-CimInstance Win32_LogicalDiskToPartition | ForEach-Object { \
if($_.Antecedent.DeviceID -match 'Disk #(\\d+)' -and $_.Dependent.DeviceID -match '^([A-Za-z]):'){ \
Write-Output \"MAP|$($Matches[0].Substring(0,1).ToUpper())|$([regex]::Match($_.Antecedent.DeviceID,'Disk #(\\d+)').Groups[1].Value)\" \
} \
}";

    let ps = crate::util::system(r"WindowsPowerShell\v1.0\powershell.exe");
    let mut cmd = Command::new(ps);
    cmd.args(["-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass", "-Command", SCRIPT])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW.0);

    let Ok(mut child) = cmd.spawn() else {
        return (HashMap::new(), HashMap::new());
    };
    let out_pipe = child.stdout.take();
    let reader = std::thread::spawn(move || {
        let mut buf = Vec::new();
        if let Some(p) = out_pipe {
            let _ = p.take(256 * 1024).read_to_end(&mut buf);
        }
        String::from_utf8_lossy(&buf).into_owned()
    });

    let deadline = Instant::now() + Duration::from_secs(6);
    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) => {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    break;
                }
                std::thread::sleep(Duration::from_millis(25));
            }
            Err(_) => break,
        }
    }

    let text = reader.join().unwrap_or_default();
    let mut map = HashMap::new();
    let mut letter_map = HashMap::new();
    for line in text.lines() {
        if let Some(parsed) = parse_wmi_smart_line(line) {
            map.insert(parsed.device_id, parsed);
        } else if let Some((letter, idx)) = parse_wmi_map_line(line) {
            letter_map.entry(letter).or_insert(idx);
        }
    }
    (map, letter_map)
}

/// On-demand SMART health & temperature query for fixed disks (0 MB idle RAM).
pub fn query_drive_smart(disks: &[Disk]) -> Vec<DriveSmart> {
    if disks.is_empty() {
        return Vec::new();
    }

    let mut per_disk_drive: Vec<(char, Option<u32>)> = Vec::with_capacity(disks.len());
    let mut by_drive: HashMap<u32, DriveSmart> = HashMap::new();

    for d in disks {
        let num = drive(d.letter);
        per_disk_drive.push((d.letter, num));
        if let Some(n) = num {
            by_drive
                .entry(n)
                .or_insert_with(|| probe_physical_drive_ioctl(n));
        }
    }

    let needs_wmi = per_disk_drive.iter().any(|(_, n)| n.is_none())
        || by_drive
            .values()
            .any(|s| s.temperature_c.is_none() || s.health == SmartHealth::Unknown);
    if needs_wmi {
        let (wmi, letter_map) = query_wmi_smart_fallback();
        for (letter, num) in &mut per_disk_drive {
            if num.is_none() {
                if let Some(&mapped) = letter_map.get(&letter.to_ascii_uppercase()) {
                    *num = Some(mapped);
                    by_drive
                        .entry(mapped)
                        .or_insert_with(|| probe_physical_drive_ioctl(mapped));
                }
            }
        }
        for (drive_num, smart) in &mut by_drive {
            if let Some(w) = wmi.get(drive_num) {
                let mut used_wmi = false;
                if smart.model.is_empty() && !w.model.is_empty() {
                    smart.model = w.model.clone();
                }
                if smart.temperature_c.is_none() && w.temperature_c.is_some() {
                    smart.temperature_c = w.temperature_c;
                    used_wmi = true;
                }
                if smart.wear_pct.is_none() && w.wear_pct.is_some() {
                    smart.wear_pct = w.wear_pct;
                    used_wmi = true;
                }
                if smart.power_on_hours.is_none() && w.power_on_hours.is_some() {
                    smart.power_on_hours = w.power_on_hours;
                    used_wmi = true;
                }
                if w.health != SmartHealth::Unknown {
                    let prev = smart.health;
                    smart.health = merge_health(smart.health, w.health);
                    if prev == SmartHealth::Unknown && smart.health != SmartHealth::Unknown {
                        used_wmi = true;
                    }
                }
                if smart.source == "unavailable" && used_wmi {
                    smart.source = "wmi";
                }
            }
        }
    }

    per_disk_drive
        .into_iter()
        .map(|(letter, num)| {
            let mut entry = num
                .and_then(|n| by_drive.get(&n).cloned())
                .unwrap_or_else(|| DriveSmart {
                    source: "unavailable",
                    ..Default::default()
                });
            entry.letter = letter;
            entry.physical_drive = num;
            entry
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn activity_is_the_time_not_idle() {
        assert_eq!(busy((0, 0), (75, 100)), 0.25);
        assert_eq!(busy((50, 100), (50, 200)), 1.0);
        // The two clocks are not read at the very same moment.
        assert_eq!(busy((0, 0), (101, 100)), 0.0);
        assert_eq!(busy((10, 100), (10, 100)), 0.0);
        // After a drive was taken out and another has its number.
        assert_eq!(busy((500, 900), (1, 2)), 0.0);
    }
    #[test]
    fn every_adapter_to_choose_can_be_measured() {
        for a in adapters() {
            let (count, name) = traffic(&a.id);
            assert!(count.is_some() && name == a.name, "{}", a.id);
        }
        for gone in ["no adapter", "00000000-0000-0000-0000-000000000001"] {
            assert_eq!(traffic(gone), (None, String::new()), "never another one instead");
        }
    }
    #[test]
    fn this_process_is_found_with_what_it_uses() {
        let mut s = Sampler::default();
        s.top(1, By::Cpu, &HashSet::new());
        // Windows counts in steps of up to 16 ms, so over a shorter time the sum would say anything.
        std::thread::sleep(std::time::Duration::from_millis(300));
        let me = std::process::id();
        let all = s.top(usize::MAX, By::Memory, &[me].into());
        let own = all.iter().find(|p| p.all.iter().any(|i| i.pid == me)).unwrap();
        assert!(own.window && own.memory > 100_000 && own.exe.starts_with(&std::env::current_exe().unwrap().to_string_lossy()[..3]), "{own:?}");
        assert!(all.iter().map(|p| p.cpu).sum::<f32>() < 1.5);
        s.clear_top();
        assert!(s.per_process.is_empty() && s.answer.is_empty() && s.process_total == 0 && s.top_at.is_none());
    }
    #[test]
    fn only_the_very_same_process_is_ended() {
        use std::os::windows::io::AsRawHandle;
        let mut child = std::process::Command::new(crate::util::system("ping.exe")).args(["-n", "30", "127.0.0.1"]).stdout(std::process::Stdio::null()).spawn().unwrap();
        let (mut a, mut b, mut c, mut d) = Default::default();
        unsafe { GetProcessTimes(HANDLE(child.as_raw_handle()), &mut a, &mut b, &mut c, &mut d) }.unwrap();
        let i = Instance { pid: child.id(), started: ft(a) };
        assert!(end_one(&Instance { started: i.started + 1, ..i }), "one that is gone counts as ended");
        assert!(child.try_wait().unwrap().is_none(), "but nobody else is");
        assert!(end_one(&i));
        assert!(!child.wait().unwrap().success());
        let me = Process { exe: std::env::current_exe().unwrap().to_string_lossy().into(), window: true, all: vec![i], ..Default::default() };
        assert!(!may_end(&me) && !end(&me));
    }
    #[test]
    #[ignore = "measures this computer"]
    fn what_a_list_costs() {
        let mut s = Sampler::default();
        for _ in 0..5 {
            let t = Instant::now();
            let v = s.top(8, By::Memory, &HashSet::new());
            println!("{:?} for {} processes: {:?}", t.elapsed(), s.per_process.len(), v.iter().map(|p| (p.memory >> 20, p.all.len())).collect::<Vec<_>>());
            std::thread::sleep(Duration::from_millis(500));
        }
    }
    #[test]
    #[ignore = "measures this computer"]
    fn utility_goes_with_the_time() {
        let mut s = Sampler { utility: Utility::new(), ..Default::default() };
        for _ in 0..6 {
            let was = s.cpu;
            let t = Instant::now();
            let v = s.sample(&Ask::default()).cpu;
            println!("{v} of {}, {:?}", 1.0 - (s.cpu.0 - was.0) as f32 / (s.cpu.1 - was.1) as f32, t.elapsed());
            std::thread::sleep(Duration::from_millis(700));
        }
    }
    #[test]
    fn sample_skips_disks_and_clears_drive_history_when_unused() {
        let mut s = Sampler::default();
        s.drives.insert(0, (10, 20));
        let out = s.sample(&Ask::default());
        assert!(out.disks.is_empty());
        assert!(s.drives.is_empty());
    }
    #[test]
    fn protected_process_filter_guards_os_and_vespera() {
        for critical in ["csrss.exe", "LSASS.EXE", "dwm.exe", "explorer.exe", "svchost.exe", "Vespera.Engine.exe", "vespera.shell.exe", "vespera.exe"] {
            assert!(is_protected_process(critical), "{critical} must be protected");
        }
        for user_app in ["chrome.exe", "brave.exe", "code.exe", "discord.exe"] {
            assert!(!is_protected_process(user_app), "{user_app} should be eligible");
        }
    }
    #[test]
    fn clean_dir_older_than_skips_fresh_files_and_deletes_old_ones() {
        let base = std::env::temp_dir().join(format!("vespera-disk-clean-test-{}", std::process::id()));
        let sub = base.join("nested");
        let _ = std::fs::create_dir_all(&sub);
        let f = sub.join("stale.tmp");
        std::fs::write(&f, vec![0u8; 4096]).unwrap();

        let (b_skip, c_skip) = clean_dir_older_than(&base, Duration::from_secs(3600));
        assert_eq!((b_skip, c_skip), (0, 0));
        assert!(f.exists());

        let (b_del, c_del) = clean_dir_older_than(&base, Duration::ZERO);
        assert_eq!(c_del, 1);
        assert_eq!(b_del, 4096);
        assert!(!f.exists());
        assert!(!sub.exists());

        let _ = std::fs::remove_dir_all(&base);
    }
    #[test]
    fn top_network_processes_and_clear_net_top_work_cleanly() {
        let _listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let mut s = Sampler::default();
        assert!(s.top_network_processes(0).is_empty());

        let first = s.top_network_processes(32);
        assert!(!first.is_empty());
        assert!(first.iter().all(|p| !p.name.is_empty() && p.connections >= 1));
        assert!(!s.io_prev.is_empty());

        std::thread::sleep(Duration::from_millis(50));
        let second = s.top_network_processes(4);
        assert!(second.len() <= 4);

        s.clear_net_top();
        assert!(s.io_prev.is_empty());

        let _ = s.top_network_processes(4);
        s.rest();
        assert!(s.io_prev.is_empty());
    }
    #[test]
    fn preview_disk_clean_and_age_filter_never_delete_files() {
        let base = std::env::temp_dir().join(format!("vespera-preview-test-{}", std::process::id()));
        let sub = base.join("nested");
        let _ = std::fs::create_dir_all(&sub);
        let f = sub.join("stale.tmp");
        std::fs::write(&f, vec![1u8; 2048]).unwrap();

        assert_eq!(scan_dir_older_than(&base, Duration::from_secs(3600)), (0, 0));
        assert_eq!(scan_dir_older_than(&base, Duration::ZERO), (2048, 1));
        assert!(f.exists(), "preview scan must be strictly read-only");

        let preview = preview_disk_clean();
        assert!(preview.temp_files < u32::MAX && preview.cache_files < u32::MAX);

        let _ = std::fs::remove_dir_all(&base);
    }
    #[test]
    fn islc_auto_clean_threshold_predicate_boundaries() {
        const GB: u64 = 1024 * 1024 * 1024;
        assert!(!should_auto_clean_ram(2 * GB, 0.0));
        assert!(!should_auto_clean_ram(2 * GB, -1.0));
        assert!(!should_auto_clean_ram(2 * GB, f32::NAN));
        assert!(should_auto_clean_ram(2 * GB - 1, 2.0));
        assert!(!should_auto_clean_ram(2 * GB, 2.0));
        assert!(!should_auto_clean_ram(2 * GB + 1024, 2.0));
        assert!(available_ram_bytes() > 0);
    }
    #[test]
    fn parse_wmi_smart_line_and_query_drive_smart_handle_all_cases() {
        let parsed = parse_wmi_smart_line("DISK|0|Samsung SSD 840 EVO 120GB|Healthy|34|12|14500").unwrap();
        assert_eq!(parsed.device_id, 0);
        assert_eq!(parsed.model, "Samsung SSD 840 EVO 120GB");
        assert_eq!(parsed.health, SmartHealth::Healthy);
        assert_eq!(parsed.temperature_c, Some(34));
        assert_eq!(parsed.wear_pct, Some(12));
        assert_eq!(parsed.power_on_hours, Some(14500));

        let partial = parse_wmi_smart_line("DISK|1|WD5000A|Warning|0||").unwrap();
        assert_eq!(partial.health, SmartHealth::Warning);
        assert_eq!(partial.temperature_c, None);
        assert!(parse_wmi_smart_line("noise").is_none());

        assert!(query_drive_smart(&[]).is_empty());
        let fixed_disks = disks();
        let smart = query_drive_smart(&fixed_disks);
        assert_eq!(smart.len(), fixed_disks.len());
        for (d, s) in fixed_disks.iter().zip(&smart) {
            assert_eq!(s.letter, d.letter);
            assert!(matches!(s.source, "ioctl" | "wmi" | "unavailable"));
        }
    }
    #[test]
    fn parse_ata_smart_vendor_specific_extracts_temp_hours_wear_and_warnings() {
        let mut ssd = [0u8; 512];
        // Version header
        ssd[0] = 0x10;
        // Slot 0: 0x09 Power-On Hours = 20134
        let hours: [u8; 4] = 20134u32.to_le_bytes();
        ssd[2] = 0x09;
        ssd[2 + 3] = 95;
        ssd[2 + 5..2 + 9].copy_from_slice(&hours);
        // Slot 1: 0xBE Airflow Temp = 31 C
        let s1 = 2 + 12;
        ssd[s1] = 0xBE;
        ssd[s1 + 3] = 69;
        ssd[s1 + 5] = 31;
        // Slot 2: 0xB1 Wear Leveling Count (current = 94 => 6% wear)
        let s2 = 2 + 24;
        ssd[s2] = 0xB1;
        ssd[s2 + 3] = 94;

        let parsed_ssd = parse_ata_smart_vendor_specific(&ssd);
        assert_eq!(parsed_ssd.temperature_c, Some(31));
        assert_eq!(parsed_ssd.power_on_hours, Some(20134));
        assert_eq!(parsed_ssd.wear_pct, Some(6));
        assert!(!parsed_ssd.warn_bad_sectors);

        let mut hdd = [0u8; 512];
        // Slot 0: 0xBE = 35 C, Slot 1: 0xC2 = 27 C (0xC2 preferred over 0xBE)
        hdd[2] = 0xBE;
        hdd[2 + 5] = 35;
        let h1 = 2 + 12;
        hdd[h1] = 0xC2;
        hdd[h1 + 5] = 27;
        // Slot 2: 0x05 Reallocated Sectors = 3 => warning
        let h2 = 2 + 24;
        hdd[h2] = 0x05;
        hdd[h2 + 5] = 3;
        // Slot 3: 0x09 Power-On Hours = 6196
        let h3 = 2 + 36;
        hdd[h3] = 0x09;
        hdd[h3 + 5..h3 + 9].copy_from_slice(&6196u32.to_le_bytes());

        let parsed_hdd = parse_ata_smart_vendor_specific(&hdd);
        assert_eq!(parsed_hdd.temperature_c, Some(27));
        assert_eq!(parsed_hdd.power_on_hours, Some(6196));
        assert_eq!(parsed_hdd.wear_pct, None);
        assert!(parsed_hdd.warn_bad_sectors);
    }

    #[test]
    fn parses_wmi_logical_disk_map_line() {
        assert_eq!(parse_wmi_map_line("MAP|D|1"), Some(('D', 1)));
        assert_eq!(parse_wmi_map_line("MAP|c|0\r\n"), Some(('C', 0)));
        assert_eq!(parse_wmi_map_line("DISK|1|WD5000A|Healthy|||"), None);
        assert_eq!(parse_wmi_map_line("MAP||1"), None);
    }
}
