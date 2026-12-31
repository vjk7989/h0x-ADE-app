#!/usr/bin/env python3
"""How much CPU the app uses, and how often it draws, in fixed scenarios.

    scripts/bench.py [--bin target/release/h0x-ade] [--seconds 20] [--sample]

Runs the app on its own temporary home and core session, so nothing of yours
is touched; prints the artifact folder and keeps it after cleanup. Requires h0x-core
on PATH and the Python running this script. Every scenario set use only Python
fixture programs. The window must stay
visible while it runs (hidden windows aren't drawn, which flatters the
numbers). Per scenario: CPU % of the app, the core and its holder
(averaged over the run, 100 = one core), and draws per second (window
renders, terminal renders, terminal grid paints). --sample also takes a
macOS `sample` profile per scenario into the bench folder.

`--set many --count N` (1 to 100) starts N stand-in agents, one per tab, and
measures three mixes: all idle, a tenth busy, all busy. It adds resident
memory per program, the app's threads, the time until all N show and the time
until the app knows of one that says "blocked". It stops below FLOOR_MB free.
The last line says which mixes were measured; the exit code is 1 unless all were.
"""

import argparse
import ctypes
from ctypes import wintypes
import json
import os
import shutil
import signal
import subprocess
import sys
import time
import tempfile
import traceback

ROOT = None
SESSION = None
HERE = os.path.dirname(os.path.abspath(__file__))

SETTLE_S = 3  # before each measurement
CALL_S = 40  # for any command: above the 35 s `h0x-ade` waits for its window
POLL_S = 0.05
START_LIMIT_S = 60  # for one stand-in to start, or all of them to show
BLOCKED_LIMIT_S = 30
MAX_COUNT = 100
FLOOR_MB = 4096
MEMORY = "resident (working set)" if sys.platform == "win32" else "resident (RSS)"

# Like an agent: a spinner line redrawn in place, text streaming below it.
AGENT = r"""
import sys, time, itertools
sys.stdout.write("\033]7501;state=working:app=pi\033\\")
words = "the quick brown fox reads the diff and writes a careful patch for the failing test".split()
spin = itertools.cycle("|/-\\")
n = 0
while True:
    n += 1
    line = " ".join(words[(n + i) % len(words)] for i in range(12))
    sys.stdout.write(f"\r\033[K{line} {n}\n\033[2m{next(spin)} working {n // 20}s\033[0m")
    sys.stdout.flush()
    time.sleep(0.05)
"""

# Like an agent's screen while it works: a screenful once, then its status line
# redrawn in place 10 times a second, and a new line now and then.
TUI = r"""
import sys, time, itertools
w = sys.stdout.write
w("\033]7501;state=working:app=pi\033\\")
for i in range(40):
    w(f"\033[3{i % 7 + 1}m{i:3}\033[0m the agent read the diff, ran the tests and wrote a careful patch\r\n")
spin = itertools.cycle("\u280b\u2819\u2839\u2838\u283c\u2834\u2826\u2827\u2807\u280f")
n = 0
while True:
    n += 1
    if n % 20 == 0:
        w(f"\r\033[2K{n:5} another line of output\r\n")
    w(f"\r\033[2K\033[36m{next(spin)}\033[0m working {n // 10}s  esc to interrupt")
    sys.stdout.flush()
    time.sleep(0.1)
"""

# Agents that only report: idle, or working without a word of output (the
# spinners are all that moves), or working with a title that animates
# (in front, or after a prefix).
REPORTS = r"""
import sys, time, itertools
state = sys.argv[1]
sys.stdout.write(f"\033]7501;state={'idle' if state == 'idle' else 'working'}:app=pi\033\\")
sys.stdout.flush()
spin = itertools.cycle("\u280b\u2819\u2839\u2838\u283c\u2834\u2826\u2827\u2807\u280f")
while True:
    if state == "title":
        sys.stdout.write(f"\033]2;{next(spin)} working\007")
        sys.stdout.flush()
    if state == "prefixed":  # omp's: the spinner after a prefix
        sys.stdout.write(f"\033]2;π {next(spin)} task\007")
        sys.stdout.flush()
    time.sleep(0.1)
"""

# One of many: the mix file says how many are busy (the first ones) and which one is blocked.
MANY = r"""
import os, sys, time
index, root = int(sys.argv[1]), sys.argv[2]
with open(f"{root}/pid-{index}", "w") as f:
    f.write(f"{os.getpid()}\n")
words = "the quick brown fox reads the diff and writes a careful patch for the failing test".split()
busy, blocked, last, n = 0, -1, None, 0
while True:
    try:
        with open(f"{root}/mix") as f:
            busy, blocked = map(int, f.read().split())
    except (OSError, ValueError):
        pass  # caught half written: the next look reads it whole
    if busy < 0:
        sys.exit()  # the run is over, also for one whose id was never read
    state = "blocked" if index == blocked else "working" if index < busy else "idle"
    if state != last:
        said = time.time()
        sys.stdout.write(f"\033]7501;state={state}:app=pi\033\\")
        sys.stdout.flush()
        if state == "blocked":
            with open(f"{root}/said-{index}", "w") as f:
                f.write(f"{said}\n")
        last = state
    if state == "working":
        n += 1
        line = " ".join(words[(n + i) % len(words)] for i in range(12))
        sys.stdout.write(f"\r\033[K{line} {n}\n\033[2mworking {n // 20}s\033[0m")
        sys.stdout.flush()
    time.sleep(0.05 if state == "working" else 0.5)
"""


def env():
    e = dict(os.environ)
    e.update(
        H0X_ADE_HOME=f"{ROOT}/home",
        H0X_CORE_SESSION=SESSION,  # Short name avoids macOS socket-path limits.
        XDG_STATE_HOME=f"{ROOT}/state",
        PYTHONIOENCODING="utf-8",
        H0X_ADE_NO_SOUND="1",
        H0X_ADE_BENCH=f"{ROOT}/frames.jsonl",
        WAYLAND_DISPLAY=e.get("WAYLAND_DISPLAY", ""),
    )
    for key in ("H0X_CORE_SOCKET", "H0X_TERMINAL_ID", "H0X_TERMINAL_SOCKET", "H0X_SCOPE"):
        e.pop(key, None)
    e["XDG_CONFIG_HOME"] = f"{ROOT}/config"
    return e


def do(bin, command, args=None):
    cmd = [bin, "do", command] + ([json.dumps(args)] if args else [])
    # A fresh window takes a moment to read its layout and refuses until then.
    for _ in range(50):
        out = subprocess.run(cmd, env=env(), capture_output=True, text=True, timeout=CALL_S)
        if out.returncode == 0 or "unavailable" not in out.stdout + out.stderr:
            break
        time.sleep(0.2)
    if out.returncode != 0:
        sys.exit(f"bench: {command} failed: {out.stdout}{out.stderr}")
    return json.loads(out.stdout or "{}")


def windows_process(pid):
    """Process CPU seconds and working set, using the same one-core CPU scale as ps."""
    kernel = ctypes.WinDLL("kernel32", use_last_error=True)
    kernel.OpenProcess.restype = wintypes.HANDLE
    kernel.OpenProcess.argtypes = [wintypes.DWORD, wintypes.BOOL, wintypes.DWORD]
    kernel.CloseHandle.argtypes = [wintypes.HANDLE]
    kernel.GetProcessTimes.argtypes = [wintypes.HANDLE] + [ctypes.POINTER(wintypes.FILETIME)] * 4

    class Memory(ctypes.Structure):
        _fields_ = [("cb", wintypes.DWORD), ("faults", wintypes.DWORD)] + [
            (name, ctypes.c_size_t) for name in (
                "peak", "working", "pool_peak", "pool", "nonpaged_peak", "nonpaged", "pagefile", "pagefile_peak")]

    memory = Memory()
    memory.cb = ctypes.sizeof(memory)
    psapi = ctypes.WinDLL("psapi", use_last_error=True)
    psapi.GetProcessMemoryInfo.argtypes = [wintypes.HANDLE, ctypes.POINTER(Memory), wintypes.DWORD]
    handle = kernel.OpenProcess(0x0400 | 0x0010, False, pid)
    if not handle:
        return None, None
    try:
        created, exited, system, user = (wintypes.FILETIME() for _ in range(4))
        cpu = None
        if kernel.GetProcessTimes(handle, ctypes.byref(created), ctypes.byref(exited), ctypes.byref(system), ctypes.byref(user)):
            ticks = lambda t: (t.dwHighDateTime << 32) + t.dwLowDateTime
            cpu = (ticks(system) + ticks(user)) / 1e7
        rss = memory.working / 1024**2 if psapi.GetProcessMemoryInfo(handle, ctypes.byref(memory), memory.cb) else None
        return cpu, rss
    finally:
        kernel.CloseHandle(handle)


def window_state(pid):
    """Windows observations only: visible does not imply unoccluded or presented."""
    if sys.platform != "win32":
        return {"visibility": "unavailable", "activity": "unavailable", "display_hz": None, "occlusion": "unavailable"}
    user = ctypes.WinDLL("user32")
    user.GetForegroundWindow.restype = wintypes.HWND
    user.GetWindow.argtypes = [wintypes.HWND, wintypes.UINT]
    user.GetWindow.restype = wintypes.HWND
    user.GetWindowThreadProcessId.argtypes = [wintypes.HWND, ctypes.POINTER(wintypes.DWORD)]
    for name in ("IsWindowVisible", "IsIconic"):
        getattr(user, name).argtypes = [wintypes.HWND]
    windows = []
    callback_type = ctypes.WINFUNCTYPE(wintypes.BOOL, wintypes.HWND, wintypes.LPARAM)
    def visit(hwnd, _):
        owner = wintypes.DWORD()
        user.GetWindowThreadProcessId(hwnd, ctypes.byref(owner))
        if owner.value == pid and not user.GetWindow(hwnd, 4):  # unowned top-level window
            windows.append(hwnd)
        return True
    user.EnumWindows(callback_type(visit), 0)
    if not windows:
        return {"visibility": "no-window", "activity": "unavailable", "display_hz": None, "occlusion": "unavailable"}
    hwnd = next((w for w in windows if user.IsWindowVisible(w)), windows[0])
    class Monitor(ctypes.Structure):
        _fields_ = [("cb", wintypes.DWORD), ("monitor", wintypes.RECT), ("work", wintypes.RECT),
                    ("flags", wintypes.DWORD), ("device", wintypes.WCHAR * 32)]
    user.MonitorFromWindow.argtypes = [wintypes.HWND, wintypes.DWORD]
    user.MonitorFromWindow.restype = wintypes.HANDLE
    user.GetMonitorInfoW.argtypes = [wintypes.HANDLE, ctypes.POINTER(Monitor)]
    monitor = Monitor()
    monitor.cb = ctypes.sizeof(monitor)
    gdi = ctypes.WinDLL("gdi32")
    gdi.CreateDCW.argtypes = [wintypes.LPCWSTR, wintypes.LPCWSTR, wintypes.LPCWSTR, wintypes.LPVOID]
    gdi.CreateDCW.restype = wintypes.HDC
    gdi.GetDeviceCaps.argtypes = [wintypes.HDC, ctypes.c_int]
    gdi.DeleteDC.argtypes = [wintypes.HDC]
    dc = gdi.CreateDCW("DISPLAY", monitor.device, None, None) if user.GetMonitorInfoW(user.MonitorFromWindow(hwnd, 2), ctypes.byref(monitor)) else None
    hz = gdi.GetDeviceCaps(dc, 116) if dc else 0
    if dc:
        gdi.DeleteDC(dc)
    return {"visibility": "minimized" if user.IsIconic(hwnd) else "visible" if user.IsWindowVisible(hwnd) else "hidden",
            "activity": "foreground" if user.GetForegroundWindow() == hwnd else "background",
            "display_hz": hz if hz > 1 else None, "occlusion": "unavailable"}


def stat_seconds(text, tick):
    """CPU seconds from Linux's /proc/<pid>/stat, whose name field may hold spaces."""
    fields = text.rpartition(")")[2].split()
    return (int(fields[11]) + int(fields[12])) / tick


def cpu_seconds(pid):
    """Total CPU time of a process so far ([[dd-]hh:]mm:ss[.ff])."""
    if sys.platform == "win32":
        return windows_process(pid)[0]
    if sys.platform.startswith("linux"):
        try:
            with open(f"/proc/{pid}/stat") as f:
                return stat_seconds(f.read(), os.sysconf("SC_CLK_TCK"))
        except OSError:
            return None
    out = subprocess.run(["ps", "-o", "time=", "-p", str(pid)], capture_output=True, text=True, timeout=CALL_S).stdout.strip()
    if not out:
        return None
    days, _, rest = out.rpartition("-")
    parts = [float(p) for p in rest.split(":")]
    secs = 0.0
    for p in parts:
        secs = secs * 60 + p
    return secs + (int(days) * 86400 if days else 0)


def rusage(pid):
    """macOS: instructions, cycles, energy (nJ) and idle wakeups so far.

    CPU % depends on which core ran us (Apple Silicon moves work between
    fast and slow cores); instructions and energy don't."""
    if sys.platform != "darwin":
        return None
    import ctypes
    lib = ctypes.CDLL("/usr/lib/libproc.dylib")
    buf = (ctypes.c_uint64 * 64)()  # rusage_info_v6: 16-byte uuid, then u64 fields
    if lib.proc_pid_rusage(int(pid), 6, ctypes.byref(buf)) != 0:
        return None
    f = lambda i: buf[2 + i]  # skip the uuid
    # CPU times are in mach time units (not ns on Apple Silicon).
    tb = (ctypes.c_uint32 * 2)()
    ctypes.CDLL("/usr/lib/libSystem.dylib").mach_timebase_info(ctypes.byref(tb))
    ns = lambda t: t * tb[0] // tb[1]
    return {"instructions": f(29), "cycles": f(30), "energy_nj": f(40), "wakeups": f(2) + f(3), "user_ns": ns(f(0)), "system_ns": ns(f(1))}


def rss_mb(pid):
    if sys.platform == "win32":
        rss = windows_process(pid)[1]
        return round(rss) if rss is not None else None
    out = subprocess.run(["ps", "-o", "rss=", "-p", str(pid)], capture_output=True, text=True, timeout=CALL_S).stdout.strip()
    return round(int(out) / 1024) if out else None


def threads(pid):
    if sys.platform == "win32":
        class Entry(ctypes.Structure):
            _fields_ = [("cb", wintypes.DWORD), ("usage", wintypes.DWORD), ("pid", wintypes.DWORD),
                        ("heap", ctypes.c_size_t), ("module", wintypes.DWORD), ("threads", wintypes.DWORD),
                        ("parent", wintypes.DWORD), ("priority", wintypes.LONG), ("flags", wintypes.DWORD),
                        ("exe", wintypes.WCHAR * 260)]
        kernel = ctypes.WinDLL("kernel32")
        kernel.CreateToolhelp32Snapshot.restype = wintypes.HANDLE
        kernel.CreateToolhelp32Snapshot.argtypes = [wintypes.DWORD, wintypes.DWORD]
        for name in ("Process32FirstW", "Process32NextW"):
            getattr(kernel, name).argtypes = [wintypes.HANDLE, ctypes.POINTER(Entry)]
        kernel.CloseHandle.argtypes = [wintypes.HANDLE]
        snapshot = kernel.CreateToolhelp32Snapshot(2, 0)
        entry = Entry()
        entry.cb = ctypes.sizeof(entry)
        more = kernel.Process32FirstW(snapshot, ctypes.byref(entry))
        while more and entry.pid != pid:
            more = kernel.Process32NextW(snapshot, ctypes.byref(entry))
        kernel.CloseHandle(snapshot)
        return entry.threads if more else None
    if sys.platform == "darwin":
        out = subprocess.run(["ps", "-M", "-p", str(pid)], capture_output=True, text=True, timeout=CALL_S).stdout.splitlines()
        return len(out) - 1 if len(out) > 1 else None
    with open(f"/proc/{pid}/status") as f:
        return next((int(line.split()[1]) for line in f if line.startswith("Threads:")), None)


def vm_stat_mb(text):
    """macOS available memory: the pages it can hand out without swapping."""
    size = int(text.split("page size of ")[1].split()[0])
    pages = dict(line.split(":", 1) for line in text.splitlines()[1:] if ":" in line)
    free = sum(int(pages[f"Pages {kind}"].strip(" .")) for kind in ("free", "inactive", "speculative", "purgeable"))
    return free * size // 1024**2


def free_mb():
    """Windows: free commit. macOS and Linux: available memory."""
    if sys.platform == "win32":
        class Status(ctypes.Structure):
            _fields_ = [("cb", wintypes.DWORD), ("load", wintypes.DWORD)] + [
                (name, ctypes.c_uint64) for name in (
                    "physical", "physical_free", "commit", "commit_free", "virtual", "virtual_free", "extended")]
        status = Status()
        status.cb = ctypes.sizeof(status)
        if not ctypes.WinDLL("kernel32").GlobalMemoryStatusEx(ctypes.byref(status)):
            raise ctypes.WinError()
        return status.commit_free // 1024**2
    if sys.platform == "darwin":
        return vm_stat_mb(subprocess.run(["vm_stat"], capture_output=True, text=True, check=True, timeout=CALL_S).stdout)
    with open("/proc/meminfo") as f:
        return next(int(line.split()[1]) for line in f if line.startswith("MemAvailable:")) // 1024


def check_memory(running):
    free = free_mb()
    if free < FLOOR_MB:
        sys.exit(f"bench: stopped: {free} MB free, below the {FLOOR_MB} MB floor; {running} stand-ins were running")


def windows_start(pid, end_if=None):
    """A running process's creation time; with end_if, ends it through the same handle if that still matches."""
    kernel = ctypes.WinDLL("kernel32")
    kernel.OpenProcess.restype = wintypes.HANDLE
    kernel.OpenProcess.argtypes = [wintypes.DWORD, wintypes.BOOL, wintypes.DWORD]
    kernel.CloseHandle.argtypes = [wintypes.HANDLE]
    kernel.GetExitCodeProcess.argtypes = [wintypes.HANDLE, ctypes.POINTER(wintypes.DWORD)]
    kernel.GetProcessTimes.argtypes = [wintypes.HANDLE] + [ctypes.POINTER(wintypes.FILETIME)] * 4
    kernel.TerminateProcess.argtypes = [wintypes.HANDLE, wintypes.UINT]
    handle = kernel.OpenProcess(0x1000 | (0 if end_if is None else 0x0001), False, pid)
    if not handle:
        return None
    try:
        code = wintypes.DWORD()
        times = [wintypes.FILETIME() for _ in range(4)]
        if not kernel.GetExitCodeProcess(handle, ctypes.byref(code)) or code.value != 259:  # STILL_ACTIVE
            return None
        if not kernel.GetProcessTimes(handle, *map(ctypes.byref, times)):
            return None
        started = (times[0].dwHighDateTime << 32) + times[0].dwLowDateTime
        if started == end_if:
            kernel.TerminateProcess(handle, 1)
        return started
    finally:
        kernel.CloseHandle(handle)


def process_start(pid):
    """What tells this process from a later one with the same id; None if there is none."""
    if sys.platform == "win32":
        return windows_start(pid)
    out = subprocess.run(["ps", "-o", "lstart=", "-p", str(pid)], capture_output=True, text=True, timeout=CALL_S).stdout.strip()
    return out or None


def still_ours(own):
    """Of the processes we started (pid: start), those still running under their id."""
    return [pid for pid, started in own.items() if started is not None and process_start(pid) == started]


def end_own(own):
    for pid in still_ours(own):
        if sys.platform == "win32":
            windows_start(pid, end_if=own[pid])
        else:
            try:
                os.kill(pid, signal.SIGKILL)
            except ProcessLookupError:
                pass


def core_pids():
    out = subprocess.run(["h0x-core", "server", "status", "--json"], env=env(), capture_output=True, text=True, timeout=CALL_S).stdout
    s = json.loads(out or "{}")
    holders = [h["pid"] for h in s.get("holders", [])]
    return s.get("pid"), holders


def end_terminals():
    """Every terminal of the bench's core: they outlive `server stop` (their
    holder keeps them), and runs piling up end in too many open files."""
    out = subprocess.run(["h0x-core", "ls", "--json"], env=env(), capture_output=True, text=True, timeout=CALL_S).stdout
    for t in json.loads(out or "{}").get("terminals", []):
        subprocess.run(["h0x-core", "kill", t["address"]], env=env(), capture_output=True, timeout=CALL_S)


def frames_since(offset):
    with open(f"{ROOT}/frames.jsonl") as f:
        lines = f.readlines()[offset:]
    rows = [json.loads(l) for l in lines if l.strip()]
    n = max(len(rows), 1)
    totals = {k: sum(r.get(k, 0) for r in rows) for k in ("window", "terminal", "grid", "rows", "window_ms", "frame_ms", "scripts", "script_ms", "materialize", "materialize_ms")}
    result = {k: round(v / n, 1) for k, v in totals.items()}
    result["render_to_paint_ms"] = round(totals["frame_ms"] / totals["window"], 3) if totals["window"] else None
    return result


def frame_lines():
    try:
        with open(f"{ROOT}/frames.jsonl") as f:
            return sum(1 for _ in f)
    except FileNotFoundError:
        return 0


ONLY = None  # --only: measure this scenario alone (the others are still set up)


def wait(seconds, watch):
    until = time.monotonic() + seconds
    while (left := until - time.monotonic()) > 0:
        watch()
        time.sleep(min(left, 1))


def own_core(own):
    """Notes the bench session's core and holders as ours, once each."""
    core, holders = core_pids()
    for pid in [core, *holders]:
        if pid and pid not in own:
            own[pid] = process_start(pid)


def attempt(what, step, left):
    """A step of the teardown: its failure is named, and the later steps still run."""
    try:
        step()
    except Exception as e:
        left.append(f"{what} failed: {e}")


def leftovers(own, count):
    """What may still run: ours by id, and stand-ins whose id was written but never noted."""
    left = [f"process {pid} still runs" for pid in still_ours(own)]
    for i in range(count):
        pid = whole_line(f"{ROOT}/pid-{i}")
        if pid and int(pid) not in own and process_start(int(pid)) is not None:
            left.append(f"stand-in {i} (pid {pid}) may still run")
    return left


def measure(name, app, seconds, sample, standins=(), watch=lambda: None):
    if ONLY and name != ONLY:
        return {"scenario": name, "skipped": True}
    core, holders = core_pids()
    procs = {"app": [app], "core": [core] if core else [], "holder": holders}
    wait(SETTLE_S, watch)  # let the scenario settle
    every = [p for ps in procs.values() for p in ps]
    if standins:  # not in the totals of HyperOx's own programs below
        procs["standin"] = list(standins)
    # Timed apart: reading a hundred processes takes a while itself.
    cpu_start = time.monotonic()
    before = {k: [cpu_seconds(p) for p in ps] for k, ps in procs.items()}
    ru_before = [rusage(p) for p in every]
    row = {"scenario": name, "window_start": window_state(app)}
    start, offset = time.monotonic(), frame_lines()
    wait(seconds, watch)
    took = time.monotonic() - start
    cpu_took = time.monotonic() - cpu_start
    after = {k: [cpu_seconds(p) for p in ps] for k, ps in procs.items()}
    ru_after = [rusage(p) for p in every]
    row["window_end"] = window_state(app)
    for k in procs:
        row[k + "_cpu"] = round(100 * (sum(t or 0 for t in after[k]) - sum(t or 0 for t in before[k])) / cpu_took, 1)
    if all(ru_before) and all(ru_after):
        d = lambda key: sum(a[key] - b[key] for a, b in zip(ru_after, ru_before)) / took
        row["minstr"] = round(d("instructions") / 1e6, 1)  # million instructions/s, all three
        row["mw"] = round(d("energy_nj") / 1e6, 1)  # mJ/s = mW
        row["wakeups"] = round(d("wakeups"), 1)
        # The app alone: time in its own code, and in the kernel on its behalf
        # (the GPU driver, the window server), which a `sample` profile doesn't show.
        app_ru = (ru_before[0], ru_after[0])
        row["app_user_ms"] = round((app_ru[1]["user_ns"] - app_ru[0]["user_ns"]) / took / 1e6, 1)
        row["app_system_ms"] = round((app_ru[1]["system_ns"] - app_ru[0]["system_ns"]) / took / 1e6, 1)
    row.update(frames_since(offset))
    mb = {k: [rss_mb(p) for p in ps] for k, ps in procs.items()}
    for k in procs:
        row[k + "_mb"] = sum(m or 0 for m in mb[k])
    row["app_threads"] = threads(app)
    if standins:  # a total that misses a process must not pass for a whole one
        row["unread"] = [k for k, ps in procs.items()
                         if not ps or None in before[k] + after[k] + mb[k] or any(process_start(p) is None for p in ps)]
    if sys.platform == "darwin":  # CPU per thread (ps -M), to see which thread costs
        out = subprocess.run(["ps", "-M", "-p", str(app)], capture_output=True, text=True, timeout=CALL_S).stdout
        with open(f"{ROOT}/threads-{name}.txt", "w") as f:
            f.write(out)
    if sample and shutil.which("sample"):
        subprocess.run(["sample", str(app), "8", "-file", f"{ROOT}/sample-{name}.txt"], capture_output=True, timeout=CALL_S)
    if "minstr" in row:
        print(f"{name:16} {row['minstr']:7.1f} Minstr/s {row['mw']:6.1f} mW {row['wakeups']:6.1f} wakeups/s  (app+core+holder)  "
              f"app: user {row['app_user_ms']} ms/s, kernel {row['app_system_ms']} ms/s", flush=True)
    print(f"{name:16} window {row['window_end']} render-to-paint elapsed {row['render_to_paint_ms']} ms/draw", flush=True)
    print(f"{name:16} app {row['app_cpu']:5.1f}%  core {row['core_cpu']:5.1f}%  holder {row['holder_cpu']:5.1f}%  "
          f"draws/s window {row['window']:5.1f} terminal {row['terminal']:5.1f} grid {row['grid']:5.1f} rows {row['rows']:6.1f}  "
          f"render {row['window_ms']:5.1f} frame {row['frame_ms']:5.1f} ms/s  "
          f"mods: js {row['scripts']:4.1f}/s {row['script_ms']:5.1f} ms/s, native {row['materialize']:4.1f}/s {row['materialize_ms']:5.1f} ms/s  "
          f"{row['app_mb']} MB",
          flush=True)
    return row


def count_arg(text):
    try:
        count = int(text)
    except ValueError:
        count = 0
    if not 1 <= count <= MAX_COUNT:
        raise argparse.ArgumentTypeError(f"must be a whole number from 1 to {MAX_COUNT}, not {text!r}")
    return count


def mixes(count):
    """Each mix's name and how many of the stand-ins are busy in it."""
    return [("all-idle", 0), ("tenth-busy", (count + 9) // 10), ("all-busy", count)]


def problems(row):
    """Why a mix's numbers can't be taken for N stand-ins doing what it says."""
    n, found = row["standins"], []
    if row["standins_running"] != n:
        found.append(f"only {row['standins_running']} of {n} stand-ins ran to the end")
    if row["shown"] != n:
        found.append(f"the app showed {row['shown']} of {n}")
    if row["working_shown"] != row["busy"]:
        found.append(f"the app showed {row['working_shown']} working, not {row['busy']}")
    if row["unread"]:
        found.append("no full reading for " + ", ".join(row["unread"]))
    if row["blocked_s"] is None:
        found.append('"blocked" never reached the app')
    hidden = {row[k]["visibility"] for k in ("window_start", "window_end")} - {"visible", "unavailable"}
    if hidden:
        found.append("the window was " + ", ".join(sorted(hidden)))
    return found


def verdict(rows, count, left=()):
    """The run's last line, and whether all of it succeeded."""
    by_name = {r["scenario"]: r for r in rows}
    bad = []
    for name, _ in mixes(count):
        if name not in by_name:
            bad.append(f"{name} (not measured)")
        elif by_name[name]["problems"]:
            bad.append(f"{name} ({'; '.join(by_name[name]['problems'])})")
    text = "bench: NOT all three mixes measured: " + ", ".join(bad) if bad else "bench: all three mixes measured"
    if left:
        text += " | cleanup: " + "; ".join(left)
    return text, not bad and not left


def summary(row):
    groups = ("app", "core", "holder", "standin")
    memory = " ".join(f"{g} {row[g + '_mb']}" for g in groups)
    cpu = " ".join(f"{g} {row[g + '_cpu']}" for g in groups)
    notice = "not seen" if row["blocked_s"] is None else f"{row['blocked_s']} s"
    text = (f"{row['scenario']}: {row['standins_running']} of {row['standins']} stand-ins, {row['busy']} busy | "
            f"MB {MEMORY}: {memory} | CPU %: {cpu} | app threads {row['app_threads']} | blocked to app {notice}")
    return text + (" | NOT VALID: " + "; ".join(row["problems"]) if row["problems"] else "")


def states(bin):
    """The state of every terminal the app lists that has one."""
    out = subprocess.run([bin, "ls"], env=env(), capture_output=True, text=True, encoding="utf-8", timeout=CALL_S)
    if out.returncode:
        return []
    return [term["status"] for space in json.loads(out.stdout)["spaces"]
            for tab in space["tabs"] for term in tab["terminals"] if term["status"]]


def poll(probe, limit, watch):
    """The first true answer of probe, or None after limit seconds."""
    deadline = time.monotonic() + limit
    while time.monotonic() < deadline:
        watch()
        if found := probe():
            return found
        time.sleep(POLL_S)
    return None


def whole_line(path):
    """A stand-in's one-line file, once it is all there."""
    try:
        with open(path) as f:
            text = f.read()
    except OSError:
        return None
    return text.strip() if text.endswith("\n") else None


def write_mix(busy, blocked=-1):
    with open(f"{ROOT}/mix", "w") as f:
        f.write(f"{busy} {blocked}")


def blocked_delay(bin, busy, index, watch):
    """Seconds from stand-in `index` saying "blocked" until `h0x-ade ls` shows it."""
    said = f"{ROOT}/said-{index}"
    if os.path.exists(said):
        os.remove(said)
    # One still shown from before would be taken for this one.
    if not poll(lambda: "blocked" not in states(bin), BLOCKED_LIMIT_S, watch):
        return None
    write_mix(busy, index)
    seen = poll(lambda: time.time() if "blocked" in states(bin) else None, BLOCKED_LIMIT_S, watch)
    at = whole_line(said)
    write_mix(busy)
    return round(seen - float(at), 3) if seen and at else None


def many(bin, app, a, own, rows):
    standins = []
    watch = lambda: check_memory(len(standins))
    write_mix(0)
    with open(f"{ROOT}/many.py", "w") as f:
        f.write(MANY)
    # A venv's python.exe on Windows only launches the real one; start that.
    python = getattr(sys, "_base_executable", None) or sys.executable
    start = time.monotonic()
    for i in range(a.count):
        watch()
        argv = [python, "-u", f"{ROOT}/many.py", str(i), ROOT]
        if i:
            do(bin, "tab.new", {"name": f"s{i}", "argv": argv})
        else:
            do(bin, "space.new", {"name": "bench", "folder": ROOT, "argv": argv})
        pid = poll(lambda: whole_line(f"{ROOT}/pid-{i}"), START_LIMIT_S, watch)
        if not pid:
            sys.exit(f"bench: stand-in {i} didn't start")
        standins.append(int(pid))
        own[standins[-1]] = process_start(standins[-1])
        if not i:
            own_core(own)
    if not poll(lambda: len(states(bin)) >= a.count, START_LIMIT_S, watch):
        sys.exit(f"bench: not all {a.count} stand-ins showed in {START_LIMIT_S} s")
    attach = round(time.monotonic() - start, 1)
    rows.append({"scenario": "start", "standins": a.count, "attach_s": attach})
    print(f"all {a.count} stand-ins show after {attach} s", flush=True)
    do(bin, "tab.select", {"index": 1})  # the first one, busy in two mixes, is on screen
    for name, busy in mixes(a.count):
        write_mix(busy)
        row = measure(name, app, a.seconds, a.sample, standins, watch)
        if row.get("skipped"):
            continue
        shown = states(bin)
        row.update(standins=a.count, busy=busy, memory=MEMORY, run=SESSION,
                   shown=len(shown), working_shown=shown.count("working"),
                   standins_running=len(still_ours({p: own[p] for p in standins})),
                   blocked_s=blocked_delay(bin, busy, a.count - 1, watch))
        row["problems"] = problems(row)
        rows.append(row)
        print(summary(row), flush=True)


def main():
    ap = argparse.ArgumentParser(description=__doc__)
    ap.add_argument("--bin", default=os.path.join(HERE, "..", "target", "release", "h0x-ade.exe" if sys.platform == "win32" else "h0x-ade"))
    ap.add_argument("--seconds", type=int, default=20)
    ap.add_argument("--sample", action="store_true")
    ap.add_argument("--zoom", type=float, default=1.0)
    ap.add_argument("--set", choices=["all", "spinners", "titles", "many"], default="all",
                    help="spinners: many spaces of idle agents, one agent working on screen; "
                    "titles: eight agents whose titles spin after a prefix; many: --count stand-ins")
    ap.add_argument("--count", type=count_arg, help=f"with --set many: how many stand-ins, 1 to {MAX_COUNT}")
    ap.add_argument("--only", help="measure only this scenario, e.g. spinners+stream")
    a = ap.parse_args()
    if a.seconds <= 0:
        ap.error("--seconds must be positive")
    if (a.set == "many") != (a.count is not None):
        ap.error("--set many and --count go together")
    global ONLY, ROOT, SESSION
    ONLY = a.only
    if a.set == "many":
        try:
            check_memory(0)
        except SystemExit as e:
            sys.exit(f"{e}\n{verdict([], a.count)[0]}")
    bin = os.path.abspath(a.bin)

    ROOT = tempfile.mkdtemp(prefix="h0x-ade-bench-", dir=None if sys.platform == "win32" else "/var/tmp")
    SESSION = "hb" + os.path.basename(ROOT)[-6:]
    print(f"bench: {ROOT}", flush=True)
    with open(f"{ROOT}/run.json", "w") as f:
        json.dump(dict(vars(a), bin=bin, python=sys.executable, platform=sys.platform, session=SESSION), f, indent=1)
    os.makedirs(f"{ROOT}/home")
    with open(f"{ROOT}/home/shared.json", "w") as f:
        json.dump({"frame.welcomed": True, "layout": "main"}, f)
    with open(f"{ROOT}/home/settings.json", "w") as f:
        json.dump({"zoom": a.zoom}, f)
    with open(f"{ROOT}/agent.py", "w") as f:
        f.write(AGENT)
    with open(f"{ROOT}/reports.py", "w") as f:
        f.write(REPORTS)
    with open(f"{ROOT}/tui.py", "w") as f:
        f.write(TUI)
    agent = [sys.executable, "-u", f"{ROOT}/agent.py"]
    tui = [sys.executable, "-u", f"{ROOT}/tui.py"]
    reports = lambda state: [sys.executable, "-u", f"{ROOT}/reports.py", state]

    log = open(f"{ROOT}/app.log", "w")
    app = awake = None
    rows = []
    own = {}  # pid: start, of what outlives the app
    try:
        core = subprocess.run(["h0x-core", "server", "start"], env=env(), capture_output=True, text=True, timeout=CALL_S)
        if core.returncode:
            sys.exit(f"bench: core startup failed: {core.stdout}{core.stderr}")
        if a.set == "many":
            own_core(own)
            check_memory(0)
        app = subprocess.Popen([bin], env=env(), stdin=subprocess.DEVNULL, stdout=log, stderr=log)
        print(f"app pid: {app.pid}", flush=True)
        if shutil.which("caffeinate"):  # the display must stay on, or nothing is drawn
            awake = subprocess.Popen(["caffeinate", "-d", "-w", str(app.pid)])
        deadline = time.monotonic() + 20
        while time.monotonic() < deadline:
            try:
                if subprocess.run([bin, "status"], env=env(), capture_output=True, timeout=2).returncode == 0:
                    break
            except subprocess.TimeoutExpired:
                pass
            time.sleep(0.2)
        else:
            sys.exit("bench: the app didn't come up; see " + ROOT + "/app.log")

        if a.set == "many":
            many(bin, app.pid, a, own, rows)
        elif a.set == "spinners":
            for i in range(10):
                do(bin, "space.new", {"name": f"idle{i}", "folder": ROOT, "argv": reports("idle")})
                do(bin, "tab.new", {"argv": reports("idle")})
            do(bin, "space.new", {"name": "bench", "folder": ROOT, "argv": reports("idle")})
            rows.append(measure("all-idle", app.pid, a.seconds, a.sample))
            do(bin, "tab.new", {"name": "quiet", "argv": reports("quiet")})
            rows.append(measure("spinners", app.pid, a.seconds, a.sample))
            do(bin, "tab.new", {"name": "tui", "argv": tui})
            rows.append(measure("spinners+tui", app.pid, a.seconds, a.sample))
            do(bin, "tab.new", {"name": "stream", "argv": agent})
            rows.append(measure("spinners+stream", app.pid, a.seconds, a.sample))
            do(bin, "tab.new", {"name": "title", "argv": reports("title")})
            rows.append(measure("spinners+title", app.pid, a.seconds, a.sample))
            return
        elif a.set == "titles":
            do(bin, "space.new", {"name": "bench", "folder": ROOT, "argv": reports("prefixed")})
            for i in range(7):
                do(bin, "tab.new", {"name": f"title{i}", "argv": reports("prefixed")})
            rows.append(measure("eight-prefixed-titles", app.pid, a.seconds, a.sample))
            return
        else:
            do(bin, "space.new", {"name": "bench", "folder": ROOT})
            rows.append(measure("idle-shell", app.pid, a.seconds, a.sample))
            for layout in ("terminals", "win98", "main"):
                do(bin, "layout.switch", {"name": layout})
                rows.append(measure(f"idle-{layout}", app.pid, a.seconds, a.sample))
            do(bin, "tab.new", {"name": "agent", "argv": agent})
            rows.append(measure("agent", app.pid, a.seconds, a.sample))
            do(bin, "tab.new", {"name": "tui", "argv": tui})
            rows.append(measure("tui", app.pid, a.seconds, a.sample))
            do(bin, "tab.new", {"name": "four", "argv": agent})
            do(bin, "pane.split", {"direction": "right", "argv": tui})
            do(bin, "pane.split", {"direction": "down", "argv": agent})
            do(bin, "pane.split", {"direction": "down"})
            rows.append(measure("four-panes", app.pid, a.seconds, a.sample))
            # Busy terminals elsewhere, an idle shell on screen.
            do(bin, "tab.select", {"index": 1})
            rows.append(measure("idle-busy-bg", app.pid, a.seconds, a.sample))
            # Ten agents streaming (seven more), one of them on screen.
            for i in range(7):
                do(bin, "tab.new", {"name": f"ten{i}", "argv": agent})
            rows.append(measure("ten-agents", app.pid, a.seconds, a.sample))
    except (Exception, KeyboardInterrupt, SystemExit) as e:
        if a.set != "many":
            raise
        # Said here, so that the verdict stays the last line.
        if isinstance(e, SystemExit):
            print(e, flush=True)
        else:
            traceback.print_exc()
    finally:
        left = []
        if a.set == "many":
            write_mix(-1)
            attempt("noting the core", lambda: own_core(own), left)
        with open(f"{ROOT}/results.json", "w") as f:
            json.dump(rows, f, indent=1)
        if app and app.poll() is None:
            app.terminate()
            try:
                app.wait(timeout=10)
            except subprocess.TimeoutExpired:
                app.kill()
                attempt("ending the app", lambda: app.wait(timeout=10), left)
        log.close()
        if awake:
            awake.terminate()
            attempt("ending caffeinate", lambda: awake.wait(timeout=10), left)
        attempt("ending the terminals", end_terminals, left)
        attempt("stopping the core", lambda: subprocess.run(
            ["h0x-core", "server", "stop"], env=env(), capture_output=True, timeout=CALL_S, check=True), left)
        attempt("ending our processes", lambda: end_own(own), left)
        print(f"results: {ROOT}/results.json", flush=True)
        if a.set == "many":
            time.sleep(1)  # what was just ended needs a moment to be gone
            attempt("looking for leftovers", lambda: left.extend(leftovers(own, a.count)), left)
            text, ok = verdict(rows, a.count, left)
            print(text, flush=True)
            if not ok:
                sys.exit(1)
        else:
            for line in left:
                print(f"bench: {line}", flush=True)


if __name__ == "__main__":
    main()
