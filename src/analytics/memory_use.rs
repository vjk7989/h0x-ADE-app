//! Memory of the app, its core and the programs in this computer's terminals: numbers only.

use serde_json::{Value, json};
use std::collections::{BTreeMap, HashSet};
use std::time::Duration;

/// Sent once an hour, and sooner when it grew by this much since.
const GREW_MB: u64 = 1024;

pub fn worth_sending(sent: Option<(Duration, u64)>, total_mb: u64) -> bool {
    sent.is_none_or(|(ago, mb)| ago >= Duration::from_secs(3600) || total_mb >= mb + GREW_MB)
}

/// A terminal by its first process, its agent's kind and what it is doing (`events::doing`).
pub type Root = (u32, Option<&'static str>, &'static str);

/// `roots`: this computer's running terminals. `all`: every (process, parent).
/// Each process counts once; `unread` is how many had no readable size.
pub fn used(app: u32, core: Option<u32>, holders: &[u32], roots: &[Root], all: &[(u32, u32)], mb: &dyn Fn(u32) -> Option<u64>) -> Value {
    let mut children: BTreeMap<u32, Vec<u32>> = BTreeMap::new();
    for &(pid, parent) in all {
        children.entry(parent).or_default().push(pid);
    }
    let mut seen: HashSet<u32> = [Some(app), core].into_iter().flatten().chain(roots.iter().map(|r| r.0)).collect();
    let holders: Vec<u32> = holders.iter().copied().filter(|h| seen.insert(*h)).collect();
    let mut unread = 0;
    let mut size = |pid: u32| mb(pid).unwrap_or_else(|| { unread += 1; 0 });
    let app_mb = size(app);
    let core_mb = core.map(&mut size);
    let holders_mb: u64 = holders.iter().map(|h| size(*h)).sum();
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
    let mut states = BTreeMap::<&str, u64>::new();
    let mut counted = HashSet::new();
    let roots: Vec<_> = roots.iter().filter(|r| counted.insert(r.0) && r.0 != app && Some(r.0) != core).collect();
    let trees: Vec<_> = roots.iter().map(|r| (r, below(r.0))).collect();
    let helpers_mb: u64 = [Some(app), core].into_iter().flatten().chain(holders).map(|p| below(p).0).sum();
    for ((pid, agent, doing), (sum, biggest, count)) in trees {
        let own = size(*pid);
        terminals_mb += own + sum;
        largest_mb = largest_mb.max(own).max(biggest);
        programs += 1 + count;
        *agents.entry(agent.unwrap_or("none")).or_default() += own + sum;
        *states.entry(doing).or_default() += own + sum;
    }
    json!({
        "mb": app_mb,
        "core_mb": core_mb,
        "holders_mb": holders_mb,
        "helpers_mb": helpers_mb,
        "terminals_mb": terminals_mb,
        "terminals_mb_by_agent": agents,
        "terminals_mb_by_state": states,
        "largest_program_mb": largest_mb,
        "terminals": roots.len(),
        "programs": programs,
        "unread": unread,
        "total_mb": app_mb + core_mb.unwrap_or(0) + holders_mb + helpers_mb + terminals_mb,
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
    // The parent's number stays after it ended and may be another process's by now: that one is younger.
    let born: BTreeMap<u32, u64> = all.iter().filter_map(|&(pid, _)| Some((pid, started(pid)?))).collect();
    for (pid, parent) in &mut all {
        if let (Some(own), Some(above)) = (born.get(pid), born.get(parent))
            && own < above
        {
            *parent = 0;
        }
    }
    all
}

#[cfg(windows)]
fn started(pid: u32) -> Option<u64> {
    use windows_sys::Win32::Foundation::{CloseHandle, FILETIME};
    use windows_sys::Win32::System::Threading::{GetProcessTimes, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION};
    unsafe {
        let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if process.is_null() {
            return None;
        }
        let mut t: [FILETIME; 4] = std::mem::zeroed();
        let [born, ended, kernel, user] = &mut t;
        let read = GetProcessTimes(process, born, ended, kernel, user);
        CloseHandle(process);
        (read != 0).then(|| (u64::from(t[0].dwHighDateTime) << 32) | u64::from(t[0].dwLowDateTime))
    }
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

#[cfg(test)]
mod tests {
    use super::*;

    /// A different bit for each process, so a sum names the ones in it.
    fn bit(pid: u32) -> Option<u64> {
        Some(1 << pid)
    }

    #[test]
    fn a_measurement_is_sent_first_then_hourly_or_after_growing_by_1024_mb() {
        let (soon, hour) = (Duration::from_millis(3_599_999), Duration::from_secs(3600));
        assert!(worth_sending(None, 0));
        assert!(!worth_sending(Some((soon, 500)), 1523));
        assert!(worth_sending(Some((Duration::ZERO, 500)), 1524));
        assert!(!worth_sending(Some((soon, 5000)), 0), "less memory is no reason to send early");
        assert!(worth_sending(Some((hour, 500)), 500));
    }

    #[test]
    fn each_process_counts_once_and_a_terminal_below_the_core_is_no_helper() {
        // App 1 has core 2 and helper 3; the core's holder 4 has terminals 5 and 9; 8 is someone else's.
        let all = [(1, 100), (2, 1), (3, 1), (4, 2), (5, 4), (6, 5), (7, 6), (9, 4), (10, 9), (8, 100)];
        let used = used(1, Some(2), &[4], &[(5, Some("claude"), "idle"), (9, None, "shell")], &all, &bit);
        assert_eq!(used, json!({
            "mb": 2,
            "core_mb": 4,
            "holders_mb": 16,
            "helpers_mb": 8,
            "terminals_mb": 32 + 64 + 128 + 512 + 1024,
            "terminals_mb_by_agent": { "claude": 32 + 64 + 128, "none": 512 + 1024 },
            "terminals_mb_by_state": { "idle": 32 + 64 + 128, "shell": 512 + 1024 },
            "largest_program_mb": 1024,
            "terminals": 2,
            "programs": 5,
            "unread": 0,
            "total_mb": 2 + 4 + 24 + 1760,
        }));
    }

    #[test]
    fn an_unreadable_size_is_zero_and_counted_and_a_missing_core_is_null() {
        let mb = |pid| if [1, 5].contains(&pid) { None } else { bit(pid) };
        let some = used(1, None, &[], &[(5, None, "shell")], &[(3, 1), (5, 100), (6, 5)], &mb);
        assert_eq!((&some["mb"], &some["core_mb"], &some["unread"]), (&json!(0), &Value::Null, &json!(2)));
        assert_eq!((&some["helpers_mb"], &some["terminals_mb"], &some["total_mb"]), (&json!(8), &json!(64), &json!(72)));

        let empty = used(1, None, &[], &[], &[], &bit);
        assert_eq!((&empty["total_mb"], &empty["terminals"], &empty["terminals_mb_by_agent"]), (&json!(2), &json!(0), &json!({})));
    }

    #[test]
    fn loops_repeated_and_nested_terminals_and_pid_zero_count_nothing_twice() {
        // 1 -> 3 -> 1, 5 -> 6 -> 5, 5 -> 5, and the app below terminal 7, which is below terminal 5.
        let all = [(0, 0), (0, 1), (0, 5), (2, 1), (3, 1), (3, 1), (1, 3), (5, 5), (6, 5), (5, 6), (7, 6), (1, 7)];
        let roots = [(5, Some("claude"), "idle"), (7, Some("codex"), "working"), (5, Some("codex"), "working"), (1, None, "shell"), (2, None, "shell")];
        let used = used(1, Some(2), &[2, 2], &roots, &all, &bit);
        assert_eq!((&used["mb"], &used["core_mb"], &used["helpers_mb"]), (&json!(2), &json!(4), &json!(8)));
        assert_eq!(used["terminals_mb_by_agent"], json!({ "claude": 32 + 64, "codex": 128 }));
        assert_eq!((&used["terminals"], &used["programs"], &used["unread"]), (&json!(2), &json!(3), &json!(0)));
        assert_eq!(used["total_mb"], 2 + 4 + 8 + 32 + 64 + 128);
    }

    #[test]
    fn a_holder_outside_the_core_counts_and_its_terminal_stays_a_terminal() {
        // After a core restart the holder 4 is below nothing of ours; 7 is its own helper.
        let used = used(1, Some(2), &[4], &[(5, None, "shell")], &[(2, 1), (4, 100), (5, 4), (7, 4)], &bit);
        assert_eq!((&used["holders_mb"], &used["helpers_mb"], &used["terminals_mb"]), (&json!(16), &json!(128), &json!(32)));
        assert_eq!(used["total_mb"], 2 + 4 + 16 + 128 + 32);
    }

    #[test]
    fn this_system_lists_the_test_and_its_child_and_reads_sizes_in_mb() {
        let me = std::process::id();
        // Waits for its input to end.
        let mut child = std::process::Command::new("sort")
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::null())
            .spawn()
            .unwrap();
        let all = processes();
        drop(child.stdin.take());
        child.wait().unwrap();
        assert!(all.contains(&(child.id(), me)), "the child with its parent");
        let parents: Vec<u32> = all.iter().filter(|p| p.0 == me).map(|p| p.1).collect();
        assert_eq!(parents.len(), 1);
        #[cfg(unix)]
        assert_eq!(parents[0], std::os::unix::process::parent_id());

        let held = std::hint::black_box(vec![1u8; 32 << 20]);
        let size = mb(me).unwrap();
        assert!((32..1_000_000).contains(&size), "{size} MB with {} bytes held", held.len());
        assert_eq!(mb(u32::MAX), None);
    }
}
