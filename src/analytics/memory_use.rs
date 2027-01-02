//! Memory of the app, its core and the programs in this computer's terminals: numbers only.

use serde_json::{Value, json};
use std::collections::{BTreeMap, HashSet};
use std::time::Duration;

/// Sent once an hour, and sooner when it grew by this much since.
const GREW_MB: u64 = 1024;

pub fn worth_sending(sent: Option<(Duration, u64)>, total_mb: u64) -> bool {
    sent.is_none_or(|(ago, mb)| ago >= Duration::from_secs(3600) || total_mb >= mb + GREW_MB)
}

/// `roots`: the first process of each terminal and its agent's kind. `all`: every (process, parent).
/// Each process counts once; `unread` is how many had no readable size.
pub fn used(app: u32, core: Option<u32>, roots: &[(u32, Option<&'static str>)], all: &[(u32, u32)], mb: &dyn Fn(u32) -> Option<u64>) -> Value {
    let mut children: BTreeMap<u32, Vec<u32>> = BTreeMap::new();
    for &(pid, parent) in all {
        children.entry(parent).or_default().push(pid);
    }
    let mut seen: HashSet<u32> = [Some(app), core].into_iter().flatten().chain(roots.iter().map(|r| r.0)).collect();
    let mut unread = 0;
    let mut size = |pid: u32| mb(pid).unwrap_or_else(|| { unread += 1; 0 });
    let app_mb = size(app);
    let core_mb = core.map(&mut size);
    let mut below = |root: u32| {
        let (mut sum, mut biggest, mut count, mut open) = (0, 0, 0u64, vec![root]);
        while let Some(pid) = open.pop() {
            for &child in children.get(&pid).into_iter().flatten().filter(|c| **c != 0) {
                if seen.insert(child) {
                    let mb = size(child);
                    (sum, biggest, count) = (sum + mb, biggest.max(mb), count + 1);
                    open.push(child);
                }
            }
        }
        (sum, biggest, count)
    };
    let (mut terminals_mb, mut largest_mb, mut programs, mut agents) = (0, 0, 0, BTreeMap::<&str, u64>::new());
    let mut counted = HashSet::new();
    let roots: Vec<_> = roots.iter().filter(|r| counted.insert(r.0) && r.0 != app && Some(r.0) != core).collect();
    let trees: Vec<_> = roots.iter().map(|r| (r, below(r.0))).collect();
    let helpers_mb = below(app).0 + core.map_or(0, |c| below(c).0);
    for ((pid, agent), (sum, biggest, count)) in trees {
        let own = size(*pid);
        terminals_mb += own + sum;
        largest_mb = largest_mb.max(own).max(biggest);
        programs += 1 + count;
        *agents.entry(agent.unwrap_or("none")).or_default() += own + sum;
    }
    json!({
        "mb": app_mb,
        "core_mb": core_mb,
        "helpers_mb": helpers_mb,
        "terminals_mb": terminals_mb,
        "terminals_mb_by_agent": agents,
        "largest_program_mb": largest_mb,
        "terminals": roots.len(),
        "programs": programs,
        "unread": unread,
        "total_mb": app_mb + core_mb.unwrap_or(0) + helpers_mb + terminals_mb,
    })
}

#[cfg(target_os = "linux")]
pub fn processes() -> Vec<(u32, u32)> {
    let Ok(dir) = std::fs::read_dir("/proc") else { return Vec::new() };
    dir.flatten()
        .filter_map(|e| {
            let pid = e.file_name().to_str()?.parse().ok()?;
            let stat = std::fs::read_to_string(e.path().join("stat")).ok()?;
            // The name before it may hold spaces and brackets.
            let parent = stat.rsplit_once(')')?.1.split_whitespace().nth(1)?.parse().ok()?;
            Some((pid, parent))
        })
        .collect()
}

#[cfg(target_os = "linux")]
pub fn mb(pid: u32) -> Option<u64> {
    let statm = std::fs::read_to_string(format!("/proc/{pid}/statm")).ok()?;
    let pages: u64 = statm.split_whitespace().nth(1)?.parse().ok()?;
    let page = u64::try_from(unsafe { libc::sysconf(libc::_SC_PAGESIZE) }).ok()?;
    Some(pages * page / 1_048_576)
}

#[cfg(target_os = "macos")]
pub fn processes() -> Vec<(u32, u32)> {
    let n = unsafe { libc::proc_listallpids(std::ptr::null_mut(), 0) };
    let mut pids = vec![0i32; n.max(0) as usize + 64];
    let size = (pids.len() * std::mem::size_of::<i32>()) as libc::c_int;
    let got = unsafe { libc::proc_listallpids(pids.as_mut_ptr().cast(), size) };
    pids.truncate(got.max(0) as usize);
    pids.into_iter()
        .filter_map(|pid| {
            let mut info: libc::proc_bsdinfo = unsafe { std::mem::zeroed() };
            let size = std::mem::size_of::<libc::proc_bsdinfo>() as libc::c_int;
            let got = unsafe { libc::proc_pidinfo(pid, libc::PROC_PIDTBSDINFO, 0, (&raw mut info).cast(), size) };
            (got == size).then(|| Some((u32::try_from(pid).ok()?, info.pbi_ppid))).flatten()
        })
        .collect()
}

/// The footprint, as Activity Monitor and the "out of application memory" window count it.
#[cfg(target_os = "macos")]
pub fn mb(pid: u32) -> Option<u64> {
    let mut usage: libc::rusage_info_v0 = unsafe { std::mem::zeroed() };
    let read = unsafe { libc::proc_pid_rusage(i32::try_from(pid).ok()?, libc::RUSAGE_INFO_V0, (&raw mut usage).cast()) };
    (read == 0).then_some(usage.ri_phys_footprint / 1_048_576)
}

#[cfg(windows)]
pub fn processes() -> Vec<(u32, u32)> {
    use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::System::Diagnostics::ToolHelp::*;
    let mut all = Vec::new();
    unsafe {
        let snap = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if snap == INVALID_HANDLE_VALUE {
            return all;
        }
        let mut entry: PROCESSENTRY32W = std::mem::zeroed();
        entry.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
        let mut more = Process32FirstW(snap, &mut entry);
        while more != 0 {
            all.push((entry.th32ProcessID, entry.th32ParentProcessID));
            more = Process32NextW(snap, &mut entry);
        }
        CloseHandle(snap);
    }
    all
}

/// Private memory, also what is paged out.
#[cfg(windows)]
pub fn mb(pid: u32) -> Option<u64> {
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::System::ProcessStatus::*;
    use windows_sys::Win32::System::Threading::{OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION};
    unsafe {
        let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if process.is_null() {
            return None;
        }
        let mut counters: PROCESS_MEMORY_COUNTERS_EX = std::mem::zeroed();
        let size = std::mem::size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32;
        let read = K32GetProcessMemoryInfo(process, (&raw mut counters).cast(), size);
        CloseHandle(process);
        (read != 0).then_some(counters.PrivateUsage as u64 / 1_048_576)
    }
}
