"""Real pictures of the sign-in screen while it waits for the browser. CI only (Windows).

Usage: pictures-signin.py <h0x-ade> <h0x-core>; writes out/*.png and out/log.txt, exits 1 on any FAIL.
The browser opens and nothing is typed into it. The sign-in link is never printed.
"""
import ctypes, json, os, pathlib, subprocess, sys, tempfile, time, traceback
from ctypes import wintypes
from PIL import ImageGrab
from rapidocr_onnxruntime import RapidOCR
import numpy

APP, CORE = (str(pathlib.Path(p).resolve()) for p in sys.argv[1:3])
OUT = pathlib.Path("out").resolve()
OUT.mkdir(exist_ok=True)
LINES, FAILED = [], []
NORMAL, SMALL = (842, 684), (620, 460)
LINK = "https://www.pavii.tech/login/?client=hyperox-desktop&port="

U = ctypes.windll.user32
U.SetProcessDpiAwarenessContext(ctypes.c_void_p(-4))
U.SetWindowPos.argtypes = [wintypes.HWND, wintypes.HWND, ctypes.c_int, ctypes.c_int, ctypes.c_int, ctypes.c_int, wintypes.UINT]
OCR = RapidOCR()


def note(*words):
    line = " ".join(str(w) for w in words)
    print(line, flush=True)
    LINES.append(line)
    (OUT / "log.txt").write_text("\n".join(LINES) + "\n", encoding="utf-8")


def check(ok, *words):
    if not ok:
        FAILED.append(1)
    note("PASS" if ok else "FAIL", *words)


def until(what, test, seconds=30):
    end = time.time() + seconds
    while True:
        value = test()
        if value:
            return value
        if time.time() > end:
            raise RuntimeError("timed out: " + what)
        time.sleep(0.5)


def clipboard():
    r = subprocess.run(["powershell", "-NoProfile", "-Command", "Get-Clipboard -Raw"], capture_output=True, text=True, timeout=30)
    return r.stdout.strip()


def set_clipboard(text):
    subprocess.run(["powershell", "-NoProfile", "-Command", f"Set-Clipboard -Value '{text}'"], check=True, timeout=30)


KEYS = {"enter": 0x0D, "shift": 0x10, "space": 0x20, "tab": 0x09}


def press(*names):
    for n in names:
        U.keybd_event(KEYS[n], 0, 0, 0)
    time.sleep(0.05)
    for n in reversed(names):
        U.keybd_event(KEYS[n], 0, 2, 0)
    time.sleep(0.6)


class Run:
    def __init__(self, mode):
        self.mode = mode
        h = pathlib.Path(tempfile.mkdtemp(prefix=f"psign-{mode}-"))
        for name in ("app", "config", "state", "data", "work"):
            (h / name).mkdir()
        self.home = h
        self.env = dict(os.environ, H0X_ADE_HOME=str(h / "app"), H0X_CORE_SESSION="psign" + mode,
                        H0X_CORE_DIRS=str(pathlib.Path(CORE).parent), XDG_CONFIG_HOME=str(h / "config"),
                        XDG_STATE_HOME=str(h / "state"), XDG_DATA_HOME=str(h / "data"), H0X_ADE_NO_SOUND="1")
        # No consent and no signin-done: the first screen with its box.
        (h / "app/settings.json").write_text(json.dumps({"appearance": mode, "check_updates": False, "share_analytics": False}))
        self.app = subprocess.Popen([APP], env=self.env, cwd=h / "work", stdin=subprocess.DEVNULL,
                                    stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        self.window = None

    def find_window(self):
        """The largest visible window of the app's process."""
        found = []

        @ctypes.WINFUNCTYPE(wintypes.BOOL, wintypes.HWND, wintypes.LPARAM)
        def see(hwnd, _):
            pid = wintypes.DWORD()
            U.GetWindowThreadProcessId(hwnd, ctypes.byref(pid))
            if pid.value == self.app.pid and U.IsWindowVisible(hwnd):
                r = wintypes.RECT()
                U.GetClientRect(hwnd, ctypes.byref(r))
                if r.right > 300:
                    found.append((r.right * r.bottom, hwnd))
            return True

        U.EnumWindows(see, 0)
        self.window = max(found)[1] if found else None
        return self.window

    def client(self):
        r, p = wintypes.RECT(), wintypes.POINT(0, 0)
        U.GetClientRect(self.window, ctypes.byref(r))
        U.ClientToScreen(self.window, ctypes.byref(p))
        return p.x, p.y, r.right, r.bottom

    def front(self):
        # Above the browser. An Alt tap lets a background process take the foreground.
        U.SetWindowPos(self.window, wintypes.HWND(-1), 0, 0, 0, 0, 0x0001 | 0x0002 | 0x0040)
        U.keybd_event(0x12, 0, 0, 0)
        U.SetForegroundWindow(self.window)
        U.keybd_event(0x12, 0, 2, 0)
        time.sleep(0.5)

    def size(self, want):
        outer = wintypes.RECT()
        U.GetWindowRect(self.window, ctypes.byref(outer))
        _, _, cw, ch = self.client()
        frame_w, frame_h = outer.right - outer.left - cw, outer.bottom - outer.top - ch
        U.SetWindowPos(self.window, wintypes.HWND(-1), 40, 20, want[0] + frame_w, want[1] + frame_h, 0x0040)
        time.sleep(2)
        self.front()
        note(self.mode, "asked", want, "client is", self.client()[2:])

    def image(self):
        x, y, w, h = self.client()
        U.SetCursorPos(x + w + 30, y + h // 2)
        time.sleep(1)
        return ImageGrab.grab(bbox=(x, y, x + w, y + h), all_screens=True).convert("RGB")

    def shot(self, name):
        self.front()
        self.image().save(OUT / f"{self.mode}-{name}.png")
        note(self.mode, "picture", name)

    def both(self, name):
        self.size(NORMAL)
        self.shot(name)
        self.size(SMALL)
        self.shot(name + "-small")
        self.size(NORMAL)

    def find(self, text):
        """The centre of the line that reads `text` (spaces and case apart)."""
        squash = lambda s: "".join(s.split()).lower()
        result, _ = OCR(numpy.array(self.image()))
        for box, seen, _score in result or []:
            if squash(text) in squash(seen):
                return sum(p[0] for p in box) / 4, sum(p[1] for p in box) / 4

    def click(self, text):
        self.front()
        at = until(f"the words {text!r}", lambda: self.find(text))
        x, y, _, _ = self.client()
        U.SetCursorPos(int(x + at[0]), int(y + at[1]))
        time.sleep(0.3)
        U.mouse_event(2, 0, 0, 0, 0)
        U.mouse_event(4, 0, 0, 0, 0)
        time.sleep(1.5)

    def ade(self, *args):
        r = subprocess.run([APP, *args], env=self.env, capture_output=True, text=True, timeout=90)
        note(self.mode, "h0x-ade", args[0], args[1] if len(args) > 1 else "", "exit", r.returncode)

    def copied_link(self, where):
        link = clipboard()
        check(link.startswith(LINK) and "&state=" in link, self.mode, where, "clipboard holds a sign-in link:", bool(link))


def scene(mode):
    run = Run(mode)
    try:
        until("the window", run.find_window, 90)
        time.sleep(4)
        run.front()
        note(mode, "the window opened at", run.client()[2:])
        run.both("1-idle")
        # Focus starts on Sign in: back over the two links to the box, tick it, forward again.
        for _ in range(3):
            press("shift", "tab")
        press("space")
        for _ in range(3):
            press("tab")
        run.shot("1b-ticked")
        press("enter")
        time.sleep(8)
        run.both("2-waiting")
        set_clipboard("nothing")
        run.click("Copy link")
        run.copied_link("first screen")
        run.both("3-copied")
        run.click("Skip sign-in")
        time.sleep(8)
        until("the main window", run.find_window, 60)
        run.front()
        note(mode, "main window opened at", run.client()[2:])
        run.both("4-after-skip")
        run.ade("do", "app.settings", json.dumps({"section": "profile"}))
        time.sleep(4)
        run.size(NORMAL)
        run.shot("5-profile")
        run.click("Sign in with your browser")
        time.sleep(8)
        run.both("6-profile-waiting")
        set_clipboard("nothing")
        run.click("Copy link")
        run.copied_link("Settings > Profile")
        run.both("7-profile-copied")
    except Exception:
        check(False, mode, traceback.format_exc())
        x = ImageGrab.grab(all_screens=True)
        x.save(OUT / f"{mode}-failed-screen.png")
    finally:
        run.app.terminate()
        subprocess.run([CORE, "kill-server"], env=run.env, capture_output=True, timeout=60)


for mode in ("light", "dark"):
    scene(mode)
sys.exit(1 if FAILED else 0)
