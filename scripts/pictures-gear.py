"""Real pictures of sessions in the app, for Settings > 0x Modes. CI only (Linux, a virtual X screen).

Usage: pictures-gear.py <h0x-ade> <h0x-core>; writes out/*.png and out/log.txt, exits 1 on any FAIL.
The agents are stand-ins (STAND_IN): they print a few lines, report a state (OSC 7501) and wait.
"""
import json, os, pathlib, signal, subprocess, sys, time, traceback
from PIL import Image, ImageChops, ImageStat

APP, CORE = (str(pathlib.Path(p).resolve()) for p in sys.argv[1:3])
OUT = pathlib.Path("out").resolve()
OUT.mkdir(exist_ok=True)
LINES, FAILED = [], []
WIDE, NARROW, HIGH = 1540, 900, 950
SCENE_SECONDS = 60
SIDE = 268  # the sidebar's width in defaults/layouts/main.json (scale factor 1)

STAND_IN = r'''#!/usr/bin/python3
import os, select, subprocess, sys, time
words = dict(a.split("=", 1) for a in sys.argv[1:] if "=" in a and not a.startswith("-"))
role = words.get("role")
if not role:
    print("0.0.0 (stand-in)")
    sys.exit(0)
app = "codex" if os.path.basename(sys.argv[0]) == "codex" else "claude-code"
def state(s):
    sys.stdout.write("\033]7501;state=%s:app=%s\033\\" % (s, app))
    sys.stdout.flush()
TEXT = {
    "main": ["Plan for the website:", "  1. a dark header", "  2. a contact form", "  3. a speed check", "Waiting for the sessions."],
    "dark": ["Reading style.css", "Changing the header colours."],
    "contact": ["Adding the form to contact.html", "", "Which address should the messages go to?"],
    "speed": ["Measuring how long the home page takes to load."],
    "texts": ["Writing the labels of the form."],
    "footer": ["Listing the links for the footer."],
    "gallery": ["Sorting the photos for the gallery."],
    "notes": ["Ready. Ask me about the project."],
}
os.system("stty -echo")
print("\n".join(TEXT[role]), flush=True)
state({"contact": "blocked:kind=question", "notes": "idle"}.get(role, "working"))
signal_file = words.get("until")
while True:
    # What h0x-core types here (notes, reports) is read and dropped.
    if select.select([sys.stdin], [], [], 0.3)[0]:
        os.read(sys.stdin.fileno(), 4096)
    if signal_file and os.path.exists(signal_file):
        signal_file = None
        report = "The home page loads in 1.2 s. Two images should be smaller."
        sent = subprocess.run([words["core"], "send", words["parent"], report], capture_output=True, text=True, timeout=60)
        print("Report sent." if sent.returncode == 0 else "send failed: " + sent.stderr.strip(), flush=True)
        state("done")
'''


def note(*words):
    line = " ".join(str(w) for w in words)
    print(line, flush=True)
    LINES.append(line)
    (OUT / "log.txt").write_text("\n".join(LINES) + "\n")


def fail(*words):
    FAILED.append(1)
    note("FAIL", *words)


def check(ok, *words):
    if ok:
        note("PASS", *words)
    else:
        fail(*words)


class Late(BaseException):
    """A scene's time is up (not an Exception: nothing on the way may swallow it)."""


def late(*_):
    raise Late(f"the scene took more than {SCENE_SECONDS} s")


signal.signal(signal.SIGALRM, late)


def xdo(*args):
    return subprocess.run(["xdotool", *map(str, args)], capture_output=True, text=True, timeout=20).stdout


def until(what, test, seconds=20):
    end = time.time() + seconds
    while True:
        value = test()
        if value:
            return value
        if time.time() > end:
            raise RuntimeError("timed out: " + what)
        time.sleep(0.3)


class Run:
    """One app with its own home, core session and project, in one appearance."""

    def __init__(self, mode):
        self.mode = mode
        h = self.home = pathlib.Path(f"/tmp/pgear-{mode}")
        for name in ("app", "config", "state", "data", "cache", "tmp", "run", "bin", "work", "website"):
            (h / name).mkdir(parents=True, exist_ok=True)
        os.chmod(h / "run", 0o700)
        for name in ("claude", "codex"):
            (h / "bin" / name).write_text(STAND_IN)
            os.chmod(h / "bin" / name, 0o755)
        path = f"{h}/bin:{pathlib.Path(CORE).parent}:/usr/bin:/bin:/usr/sbin:/sbin"
        for rc in (".profile", ".bashrc"):
            (h / rc).write_text(f"export PATH='{path}'\n")
        keep = {k: os.environ[k] for k in ("DISPLAY", "XAUTHORITY", "DBUS_SESSION_BUS_ADDRESS", "USER", "LOGNAME") if k in os.environ}
        dead = "http://127.0.0.1:9"
        self.session = "pgear" + mode
        self.env = dict(keep, HOME=str(h), PATH=path, SHELL="/bin/bash", LANG="C.UTF-8", TMPDIR=f"{h}/tmp",
                        XDG_CONFIG_HOME=f"{h}/config", XDG_STATE_HOME=f"{h}/state", XDG_DATA_HOME=f"{h}/data",
                        XDG_CACHE_HOME=f"{h}/cache", XDG_RUNTIME_DIR=f"{h}/run", H0X_ADE_HOME=f"{h}/app",
                        H0X_CORE_SESSION=self.session, H0X_CORE_DIRS=str(pathlib.Path(CORE).parent),
                        H0X_ADE_NO_SOUND="1", H0X_E2E="1", GPUI_X11_SCALE_FACTOR="1",
                        http_proxy=dead, https_proxy=dead, HTTP_PROXY=dead, HTTPS_PROXY=dead)
        (h / "app/settings.json").write_text(json.dumps({
            "appearance": mode, "check_updates": False, "share_analytics": False,
            "consent": {"version": "beta-1", "at": 1700000000}}))
        (h / "app/signin-done").write_text("1\n")
        self.site = h / "website"
        (self.site / "index.html").write_text("<h1>Website</h1>\n")
        for args in (["init", "-q", "-b", "main"], ["add", "."],
                     ["-c", "user.name=demo", "-c", "user.email=demo@example.invalid", "commit", "-qm", "first page"]):
            subprocess.run(["git", "-C", str(self.site), *args], env=self.env, check=True, timeout=30)
        self.log = open(OUT / f"app-{mode}.log", "wb")
        self.app = subprocess.Popen([APP], env=self.env, cwd=h / "work", stdin=subprocess.DEVNULL, stdout=self.log, stderr=self.log)
        self.window = None
        self.ids = {}

    # ---- the app's and the core's own commands -----------------------------

    def call(self, *args, check=True):
        r = subprocess.run(list(map(str, args)), env=self.env, cwd=self.site, capture_output=True, text=True, timeout=90)
        if r.returncode and check:
            raise RuntimeError(f"{' '.join(map(str, args[1:]))}: {r.returncode} {r.stdout[-600:]} {r.stderr[-600:]}")
        try:
            return json.loads(r.stdout)
        except ValueError:
            return None

    def core(self, *args, **kw):
        return self.call(CORE, *args, **kw)

    def ade(self, *args, **kw):
        return self.call(APP, *args, **kw)

    def do(self, command, **args):
        return self.ade("do", command, *([json.dumps(args)] if args else []))

    def panes(self):
        """terminal -> (pane, tab, space), as `h0x-ade ls` says."""
        world = self.ade("ls", check=False) or {}
        return {t["terminal"]: (t["pane"], tab["id"], s["id"])
                for s in world.get("spaces", []) for tab in s["tabs"] for t in tab["terminals"]}

    def overlays(self):
        return (self.ade("status", check=False) or {}).get("overlays", [])

    def state(self, who, want):
        until(f"{who} is {want}", lambda: ((self.core("get", self.ids[who], check=False) or {}).get("status") or {}).get("state") == want)

    # ---- the window ---------------------------------------------------------

    def find_window(self):
        """The app's window by its name (never the root), of the app's pid where the window says one."""
        for i in xdo("search", "--onlyvisible", "--name", "Hyper-0x ADE").split():
            if xdo("getwindowpid", i).strip() in ("", str(self.app.pid)):
                return i

    def geometry(self):
        g = dict(l.split("=") for l in xdo("getwindowgeometry", "--shell", self.window).split() if "=" in l)
        return tuple(int(g[k]) for k in ("X", "Y", "WIDTH", "HEIGHT"))

    def size(self, width):
        xdo("windowsize", self.window, width, HIGH)
        xdo("windowmove", self.window, 20, 20)
        xdo("windowactivate", self.window)

        def resized():
            return self.geometry()[2:] == (width, HIGH) and self.grab(self.home / "tmp/size.png").size == (width, HIGH)

        try:
            until("the new size", resized, 15)
        except RuntimeError:
            pass
        time.sleep(1.5)
        shot = self.grab(self.home / "tmp/size.png")
        check(self.geometry()[2:] == (width, HIGH) == shot.size, self.mode, "window", width, "asked; geometry", self.geometry(), "shot", shot.size)
        self.origin(shot)

    def origin(self, shot):
        """Pointer positions are right only if the geometry's corner is the picture's corner."""
        left, top, width, height = self.geometry()
        path = self.home / "tmp/screen.png"
        subprocess.run(["import", "-window", "root", "-crop", f"{width}x{height}+{left}+{top}", "+repage", str(path)], check=True, timeout=30)
        screen = Image.open(path).convert("RGB")
        differ = ImageStat.Stat(ImageChops.difference(screen, shot.crop((0, 0, *screen.size))).convert("L")).mean[0]
        check(differ < 8, self.mode, f"window origin {left},{top} (screen against shot differs by {differ:.1f})")

    def move(self, x, y):
        left, top, _, _ = self.geometry()
        xdo("mousemove", int(left + x), int(top + y))

    def click(self, x, y, button=1):
        self.move(x, y)
        time.sleep(0.4)
        xdo("click", button)
        time.sleep(1)

    def park(self):
        """The pointer onto the terminal area, where nothing has a tooltip."""
        _, _, width, height = self.geometry()
        self.move(SIDE + (width - SIDE) * 0.3, height * 0.6)

    def grab(self, path):
        path.unlink(missing_ok=True)
        r = subprocess.run([APP, "shot", str(path)], env=self.env, capture_output=True, text=True, timeout=60)
        if r.returncode or not path.exists():
            note(self.mode, "h0x-ade shot failed, the screen is grabbed instead:", r.stderr.strip()[-300:])
            left, top, width, height = self.geometry()
            subprocess.run(["import", "-window", "root", "-crop", f"{width}x{height}+{left}+{top}", "+repage", str(path)], check=True, timeout=30)
        return Image.open(path).convert("RGB")



def scene(mode):
    run = Run(mode)
    try:
        run.window = until("the window", run.find_window, 60)
        run.size(1200)
        for on in (False, True):
            path = run.home / "app/settings.json"
            settings = json.loads(path.read_text())
            settings["voice"] = {**settings.get("voice", {}), "enabled": on}
            path.write_text(json.dumps(settings))
            run.do("app.settings", section="modes")
            time.sleep(3)
            left, top, width, height = run.geometry()
            run.move(width - 5, height - 5)
            time.sleep(1)
            run.grab(OUT / f"{mode}-{'on' if on else 'off'}.png")
            note("PASS", mode, "voice on" if on else "voice off")
        gear = os.environ.get("GEAR")
        if gear:
            run.move(*map(int, gear.split(",")))
            time.sleep(2)
            run.grab(OUT / f"{mode}-hover.png")
            run.click(*map(int, gear.split(",")))
            time.sleep(1)
            run.grab(OUT / f"{mode}-clicked.png")
    finally:
        run.app.terminate()
        run.call(CORE, "kill-server", check=False)


for mode in ("light", "dark"):
    signal.alarm(150)
    try:
        scene(mode)
    except BaseException:
        fail(mode, traceback.format_exc())
    finally:
        signal.alarm(0)
sys.exit(1 if FAILED else 0)
