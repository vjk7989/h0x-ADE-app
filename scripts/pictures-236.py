"""Sub-sessions in the really running app, with real pictures. CI only (Linux, a virtual X screen).

Usage: pictures-236.py <h0x-ade> <h0x-core> pictures|restart|memory; writes out/*.png and out/log.txt,
exits 1 on any FAIL.
The agents are stand-ins (STAND_IN): they print a few lines, report a state (OSC 7501) and wait.
"""
import json, os, pathlib, re, signal, subprocess, sys, time, traceback
from PIL import Image, ImageChops, ImageOps, ImageStat

APP, CORE = (str(pathlib.Path(p).resolve()) for p in sys.argv[1:3])
PART = sys.argv[3]
OUT = pathlib.Path("out").resolve()
OUT.mkdir(exist_ok=True)
LINES, FAILED = [], []
WIDE, NARROW, HIGH = 1540, 900, 950
SCENE_SECONDS = 120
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
if "count" in words:
    state("working")
    n = 0
    while True:
        n += 1
        print("%06d building module %03d of the website, no warnings so far, still going on" % (n, n % 997), flush=True)
        if n % 10 == 0:
            with open(words["count"], "w") as f:
                f.write(str(n))
        if select.select([sys.stdin], [], [], 0)[0]:
            os.read(sys.stdin.fileno(), 4096)
        time.sleep(0.1)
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

    def __init__(self, mode, name=None):
        self.mode = mode
        name = self.name = name or mode
        h = self.home = pathlib.Path(f"/tmp/p236-{name}")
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
        self.session = "p236" + name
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
        self.log = open(OUT / f"app-{name}.log", "wb")
        self.ids = {}
        self.launch()

    def launch(self):
        self.app = subprocess.Popen([APP], env=self.env, cwd=self.home / "work", stdin=subprocess.DEVNULL, stdout=self.log, stderr=self.log)
        self.window = None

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
        if differ >= 8:
            screen.save(OUT / f"screen-at-origin-{self.name}.png")
            shot.save(OUT / f"shot-at-origin-{self.name}.png")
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

    def find(self, phrase, box=None, scale=4, channel="L"):
        """The middle of the topmost `phrase`'s first word inside `box`, read off the picture (OCR), or None."""
        im = self.grab(self.home / "tmp/look.png")
        left, top, right, bottom = box or (0, 0, *im.size)
        left, top, right, bottom = max(0, int(left)), max(0, int(top)), min(im.width, int(right)), min(im.height, int(bottom))
        part = im.crop((left, top, right, bottom))
        part = part.convert("L") if channel == "L" else part.getchannel(channel)
        part = part.resize((part.width * scale, part.height * scale), Image.LANCZOS)
        if ImageStat.Stat(part).mean[0] < 128:
            part = ImageChops.invert(part)
        part.save(self.home / "tmp/ocr.png")
        tsv = subprocess.run(["tesseract", str(self.home / "tmp/ocr.png"), "stdout", "--psm", "11", "tsv"], capture_output=True, text=True, timeout=60).stdout
        lines = {}
        for row in tsv.splitlines()[1:]:
            f = row.split("\t")
            if len(f) == 12 and f[11].strip():
                lines.setdefault(tuple(f[1:5]), []).append((f[11].lower().strip(".,:;|\u2026"), *map(int, f[6:10])))
        want = phrase.lower().split()
        found = []
        for words in lines.values():
            for i in range(len(words) - len(want) + 1):
                if all(words[i + j][0].startswith(w) for j, w in enumerate(want)):
                    _, x, y, w, h = words[i]
                    found.append((top + (y + h / 2) / scale, left + (x + w / 2) / scale))
        return (min(found)[1], min(found)[0]) if found else None

    def hidden_number(self):
        """N of "N hidden" in the main pane's header, or None when nothing says so."""
        _, _, width, _ = self.geometry()
        # The small pill alone, read as one line: in a wider box tesseract loses it beside its border.
        pill = self.grab(self.home / "tmp/look.png").crop((width - 170, 58, width - 20, 72))
        said = []
        for scale, channel in ((6, "L"), (6, "R"), (4, "L"), (8, "G"), (4, "R"), (8, "L"), (5, "L"), (5, "R")):
            part = pill.convert("L") if channel == "L" else pill.getchannel(channel)
            part = part.resize((part.width * scale, part.height * scale), Image.LANCZOS)
            if ImageStat.Stat(part).mean[0] < 128:
                part = ImageChops.invert(part)
            ImageOps.expand(part, 40, 255).save(self.home / "tmp/ocr.png")
            out = subprocess.run(["tesseract", str(self.home / "tmp/ocr.png"), "stdout", "--psm", "7"], capture_output=True, text=True, timeout=60).stdout
            said.append(" ".join(out.split()))
            got = re.search(r"(\d+)\s*hidden", said[-1], re.I)
            if got:
                return int(got.group(1))
        note(self.mode, "header read without a number:", said)

    def agents_box(self):
        """The Agents list on the left, under its heading."""
        _, _, _, height = self.geometry()
        head = self.find("Agents", (0, 250, SIDE, height))
        return head and (0, head[1] + 10, SIDE, height)

    def row(self, *words):
        """A row of the Agents list, by the first word of its name (names are cut off); the first of `words` seen."""
        def look():
            box = self.agents_box()
            return box and next((at for at in (self.find(w, box) for w in words) if at), None)
        return until(f"row {words} in the left list", look, 25)

    # ---- the scene ----------------------------------------------------------

    def start(self):
        self.window = until("the window", self.find_window, 90)
        until("h0x-ade answers", lambda: self.ade("status", check=False), 60)
        time.sleep(4)
        note(self.mode, "window as the app opens it", self.geometry())
        for _ in range(4):
            if self.overlays():
                self.do("overlay.close")  # the welcome of a first start
                time.sleep(1)
        before = until("a first state", lambda: self.ade("ls", check=False), 30)
        self.do("space.new", folder=str(self.site), tab="Build the website", argv=["claude", "role=main"])
        new = until("the main session's pane", lambda: [
            (t, s["id"]) for s in (self.ade("ls") or {}).get("spaces", []) if s["id"] not in {o["id"] for o in before["spaces"]}
            for tab in s["tabs"] for t in [x["terminal"] for x in tab["terminals"]]])
        self.ids["main"] = new[0][0]
        for space in before["spaces"]:
            self.do("space.close", id=space["id"], confirmed=True)
        self.state("main", "working")

        def listed():
            world = self.ade("ls", check=False) or {}
            return any(t["terminal"] == self.ids["main"] and t["status"] == "working"
                       for s in world.get("spaces", []) for tab in s["tabs"] for t in tab["terminals"])

        def renamed():
            args = json.dumps({"terminal": self.ids["main"], "name": "Build the website"})
            return not (self.ade("do", "terminal.rename", args, check=False) or {}).get("error")

        until("the app lists the main session", listed, 30)
        # "Listed" comes before the app's own record of it is there: asked until it takes.
        until("the main session's name", renamed, 30)
        time.sleep(2)

    def child(self, key, agent, title, parent="main", folder=None, *words):
        """`h0x-core run --parent`, then waits until the app gave it a pane."""
        reply = self.core("run", "--bg", "--name", title.lower().replace(" ", "-"), "--label", f"h0x.name={title}",
                          "--parent", self.ids[parent], "--cwd", folder or self.site, agent, f"role={key}", *words)
        self.ids[key] = reply["address"]
        note(self.mode, "started", title, self.ids[key], "parent", self.ids[parent])
        until(f"a pane for {title}", lambda: self.ids[key] in self.panes(), 30)
        time.sleep(2)

    def focus(self, key="main"):
        self.do("pane.focus", terminal=self.ids[key])
        time.sleep(1)

    def speed_check(self):
        go = self.home / "tmp/speed-done"
        self.child("speed", "claude", "Speed check", "main", None, f"until={go}", f"core={CORE}", f"parent={self.ids['main']}")
        self.state("speed", "working")
        # A pane the person has used is never closed by itself: focused once, before it is done.
        self.focus("speed")
        go.write_text("1")
        self.state("speed", "done")
        time.sleep(3)
        self.focus()
        report = (self.core("get", self.ids["speed"]).get("last_report") or {}).get("text")
        if not report:
            fail(self.mode, "Speed check has no last report")
        note(self.mode, "last report:", report)

    def picture(self, name, park=True):
        if park:
            self.park()
        time.sleep(1.5)
        path = OUT / f"{name}-{self.mode}.png"
        im = self.grab(path)
        note(self.mode, "picture", path.name, im.size, self.layout())
        if all(lo == hi for lo, hi in im.getextrema()):
            fail(path.name, "is one flat colour")
        return im

    def layout(self):
        """Every session: its tab (numbered) and its columns x rows, from `h0x-ade ls` and `h0x-core get`."""
        panes, tabs, out = self.panes(), [], []
        for key, terminal in self.ids.items():
            record = self.core("get", terminal, check=False) or {}
            tab = panes.get(terminal, (None, None))[1]
            if tab and tab not in tabs:
                tabs.append(tab)
            out.append(f"{key}: tab {tabs.index(tab) + 1 if tab else 'none'} {record.get('cols')}x{record.get('rows')}")
        return "; ".join(out)

    def one_tab(self, *keys):
        panes = self.panes()
        tabs = [panes.get(self.ids.get(k), (None, None))[1] for k in keys]
        return None not in tabs and len(set(tabs)) == 1

    def left(self, name, im):
        part = im.crop((0, 0, SIDE, im.height))
        part.resize((part.width * 2, part.height * 2), Image.LANCZOS).save(OUT / f"{name}-{self.mode}.png")

    def scene(self, what, steps):
        note(self.mode, "==", what)
        try:
            signal.alarm(SCENE_SECONDS)
            try:
                steps()
            finally:
                signal.alarm(0)
        except (Exception, Late):
            fail(self.mode, what, traceback.format_exc()[-1500:])
            try:
                subprocess.run(["import", "-window", "root", str(OUT / f"failed-{what.split()[0]}-{self.mode}.png")], timeout=30)
            except Exception as e:
                note("no picture of the failure:", e)
        # Nothing of one scene (a menu, a dialog, a narrow window) stays for the next.
        try:
            for _ in range(3):
                if self.overlays():
                    self.do("overlay.close")
                    time.sleep(0.5)
        except Exception as e:
            note(self.mode, "could not close what is open:", e)

    def pictures(self):
        def default_window():
            self.child("dark", "claude", "Dark header")
            self.state("dark", "working")
            self.focus()
            try:
                self.picture("11-default-window")
                check(self.one_tab("main", "dark"), self.mode, "a split in the window as the app opens it;", self.layout())
            finally:
                # Only for this picture: 04 starts its own at the wide size.
                terminal = self.ids.pop("dark")
                self.core("kill", terminal)
                until("its pane is gone", lambda: terminal not in self.panes())

        def dark_header():
            made = self.core("worktree", "create", "--json", f"--folder={self.site}", "--", "dark-header")
            self.child("dark", "claude", "Dark header", folder=made["path"])
            self.state("dark", "working")
            self.focus()
            self.picture("04-one-sub-session")

        def others():
            self.child("contact", "codex", "Contact form")
            self.state("contact", "blocked")
            self.focus()
            self.picture("12-two-sub-sessions")
            self.speed_check()
            self.picture("13-three-sub-sessions")
            self.child("texts", "claude", "Form texts", "contact")
            self.state("texts", "working")
            reply = self.do("tab.new", name="Notes", folder=str(self.site), argv=["claude", "role=notes"])
            note(self.mode, "Notes:", reply)
            until("five sessions' panes and Notes", lambda: len(self.panes()) >= 6)
            time.sleep(3)
            main_tab = self.panes()[self.ids["main"]][1]
            self.do("tab.select", id=main_tab)
            self.focus()

        def split():
            self.focus()
            check(self.one_tab("main", "dark", "contact", "speed"), self.mode, "main and three sessions are panes of one tab;", self.layout())
            self.row("Form")
            self.left("01-split-left-list", self.picture("01-split"))

        def folded():
            _, y = self.row("Build", "website")  # the topmost of either is the main row
            icon = (24, y)  # the agent's icon folds its sessions
            self.click(*icon)
            try:
                self.left("02-folded-left-list", self.picture("02-folded"))
                box = self.agents_box()
                if not box or self.find("Speed", box):
                    fail(self.mode, "the main row did not fold")
            finally:
                self.click(*icon)

        def hover():
            x, y = self.row("Speed")
            self.move(x, y)
            time.sleep(2)
            self.picture("06-last-report", park=False)
            if not self.find("home page loads", (0, y - 150, 800, y + 150)):
                fail(self.mode, "no last report seen by the pointer")

        def menu_and_dialog():
            x, y = self.row("Dark")
            self.click(x, y, 3)
            item = until("the menu", lambda: self.find("session from here", (x - 250, y - 250, x + 350, y + 250)))
            self.picture("07-row-menu", park=False)
            self.click(*item)
            _, _, width, height = self.geometry()
            label = until("the dialog", lambda: self.find("Task", (width / 2 - 260, height / 2 - 270, width / 2 + 260, height / 2 + 270)))
            time.sleep(1)
            xdo("type", "--delay", "30", "Add the footer links to the home page.")
            self.click(label[0] + 80, label[1] - 37)  # the Name field, above the Task label
            xdo("type", "--delay", "30", "footer-links")
            time.sleep(1)
            self.picture("08-new-session-dialog", park=False)
            xdo("key", "Escape")

        def only_main():
            self.focus()
            pane = self.panes()[self.ids["main"]][0]
            self.do("team.only", pane=pane)
            try:
                # "4 hidden . 1 needs you . Show", in the main pane's header (defaults/mods/pane).
                time.sleep(2)
                number = self.hidden_number()
                check(number == 4, self.mode, "number of hidden sessions:", number, "(4 expected)")
                self.picture("03-only-main")
            finally:
                self.do("team.only", pane=pane)

        def settings_page():
            # The switches are under "New sessions" on the Look page (look() in defaults/frame/settings/main.js),
            # below the themes. This screen has no pointer device with a wheel: the scrollbar is dragged.
            self.do("app.settings", section="look")
            _, _, width, height = self.geometry()
            title = until("the Settings page", lambda: self.find("Settings", (0, 0, width, height * 0.45), 2))
            content = ((width - 878) / 2 + 190, 0, (width + 878) / 2, height)
            x, y = (width + 878) / 2 - 7, title[1] + 40  # the dialog is 880 wide, its scrollbar at the right edge
            self.move(x, y)
            xdo("mousedown", 1)
            try:
                for _ in range(18):
                    at = self.find("Close a session", content, 2)
                    if at and at[1] < height * 0.7:
                        break
                    y += 25
                    self.move(x, y)
                    time.sleep(0.4)
                else:
                    fail(self.mode, "the session switches were not found on the Settings page")
            finally:
                xdo("mouseup", 1)
            self.picture("09-settings", park=False)

        def narrow():
            self.focus()
            self.size(NARROW)
            try:
                self.picture("10-narrow")
            finally:
                self.size(WIDE)

        def five():
            for key, title in (("footer", "Footer links"), ("gallery", "Photo gallery")):
                self.child(key, "claude", title)
                self.state(key, "working")
            self.focus()
            self.picture("05-five-sub-sessions")

        self.scene("11 default window", default_window)
        self.size(WIDE)
        for what, steps in (("04 one sub-session", dark_header), ("setup of the other sessions", others), ("01 split", split),
                            ("02 folded", folded), ("06 last report", hover), ("07-08 menu and dialog", menu_and_dialog),
                            ("03 only main", only_main), ("09 settings", settings_page), ("10 narrow", narrow), ("05 five", five)):
            self.scene(what, steps)

    # ---- restart --------------------------------------------------------------

    def snapshot(self):
        """What a restart must keep: tabs in order with their panes' sessions, pane ids, and each session's program and size."""
        world = self.ade("ls", check=False) or {}
        tabs = [(s["id"], t["id"], t["name"], t["active"], t["settled"], [x["terminal"] for x in t["terminals"]])
                for s in world.get("spaces", []) for t in s["tabs"]]
        records = {}
        for key, terminal in self.ids.items():
            r = self.core("get", terminal, check=False) or {}
            records[key] = (r.get("pid"), r.get("cols"), r.get("rows"), (r.get("status") or {}).get("state"))
        return {"tabs": tabs, "panes": self.panes(), "sessions": records}

    def same(self, what, before, on_screen):
        """Tabs, panes, pids and states as before; sizes for the sessions on screen (the others' are logged)."""
        def kept(snap):
            return {**snap, "sessions": {k: v if k in on_screen else (v[0], v[3]) for k, v in snap.get("sessions", {}).items()}}

        now = {}

        def equal():
            now.update(self.snapshot())
            return kept(now) == kept(before)

        try:
            until(what, equal, 30)
        except RuntimeError:
            pass
        check(kept(now) == kept(before), self.name, what)
        for key in before:
            if now.get(key) != before[key]:
                note(self.name, key, "before", before[key])
                note(self.name, key, "now   ", now.get(key))

    def tab_bar_has_footer(self):
        _, _, width, _ = self.geometry()
        return bool(self.find("Footer", (SIDE, 0, width - 360, 45)))

    def only(self):
        self.do("team.only", pane=self.panes()[self.ids["main"]][0])
        time.sleep(3)

    def hidden_state(self, when):
        number, tab = self.hidden_number(), self.tab_bar_has_footer()
        check(number == 4, self.name, when, "number shown:", number, "(4 expected)")
        check(not tab, self.name, when, "the hidden session's tab is not in the tab bar")

    def stop_app(self, how):
        if how == "quit":
            self.ade("do", "app.quit", check=False)
        else:
            self.app.send_signal(signal.SIGKILL)
        try:
            code = self.app.wait(30)
        except subprocess.TimeoutExpired:
            fail(self.name, "the app did not end after", how)
            self.app.kill()
            code = self.app.wait()
        check(code == (0 if how == "quit" else -signal.SIGKILL), self.name, how, "ended the app, exit code", code)

    def reopen(self):
        self.launch()
        self.window = until("the window", self.find_window, 90)
        until("h0x-ade answers", lambda: self.ade("status", check=False), 60)
        time.sleep(6)
        note(self.name, "window as the app opens it again", self.geometry(), "open overlays", self.overlays())
        for _ in range(4):
            if self.overlays():
                self.do("overlay.close")
                time.sleep(1)
        self.size(WIDE)

    def restart(self, how):
        note(self.name, "== restart by", how)
        self.focus()
        time.sleep(3)
        shown = self.snapshot()
        note(self.name, "layout", self.layout())
        note(self.name, "tabs", shown["tabs"])
        note(self.name, "sessions (pid, cols, rows, state)", shown["sessions"])
        check(self.tab_bar_has_footer(), self.name, "the fourth session's tab is in the tab bar")
        self.picture(f"30-{how}-all-before")
        self.only()
        hidden = self.snapshot()
        self.hidden_state("before " + how)
        self.picture(f"31-{how}-hidden-before")
        self.stop_app(how)
        time.sleep(3)
        pids = {k: v[0] for k, v in hidden["sessions"].items()}
        check(all(p and pathlib.Path(f"/proc/{p}").exists() for p in pids.values()), self.name, "all programs run on without the app", pids)
        self.reopen()
        time.sleep(3)
        self.same("after " + how + ", hidden: same panes, tabs, places and pids, the main pane's size", hidden, {"main"})
        self.hidden_state("after " + how)
        self.picture(f"32-{how}-hidden-after")
        self.only()
        self.same("after " + how + ", all shown again: same panes, tabs, places and pids, the shown panes' sizes", shown,
                  {"main", "dark", "contact", "texts"})
        check(self.tab_bar_has_footer(), self.name, "after", how, "the fourth session's tab is back")
        self.picture(f"33-{how}-all-after")

    def restarts(self):
        self.size(WIDE)
        for key, agent, title in (("dark", "claude", "Dark header"), ("contact", "codex", "Contact form"),
                                  ("texts", "claude", "Form texts"), ("footer", "claude", "Footer links")):
            self.child(key, agent, title)
            self.state(key, "blocked" if key == "contact" else "working")
            self.focus()
        check(self.one_tab("main", "dark", "contact", "texts") and not self.one_tab("main", "footer"), self.name,
              "three sessions are panes by the main one, the fourth a tab;", self.layout())
        self.restart("quit")
        self.restart("sigkill")

    # ---- narrow windows --------------------------------------------------------

    def cols(self, key):
        return (self.core("get", self.ids[key], check=False) or {}).get("cols")

    def narrow_at(self, width):
        note(self.name, "== narrow", width)
        self.size(width)
        self.focus()
        time.sleep(2)
        alone = self.cols("main")
        note(self.name, "width", width, "main alone has", alone, "columns (minimum for a session pane: 50)")
        try:
            for count, (key, agent, title) in enumerate((("dark", "claude", "Dark header"), ("contact", "codex", "Contact form")), 1):
                self.child(key, agent, title)
                self.state(key, "blocked" if key == "contact" else "working")
                self.focus()
                time.sleep(2)
                tabs = [self.panes()[t][1] for t in self.ids.values()]
                check(len(set(tabs)) == len(tabs) == len(self.panes()), self.name, width, "session", count,
                      "opened as a tab, every tab has one pane (nothing to overlap);", self.layout())
                sizes = {k: self.cols(k) for k in self.ids}
                check(sizes["main"] == alone and all(c and c >= min(50, alone) for c in sizes.values()), self.name, width,
                      "the main pane kept its width and no pane is narrower than the window or the minimum of 50;", sizes)
            self.picture(f"20-narrow-{width}-main")
            self.do("tab.select", id=self.panes()[self.ids["dark"]][1])
            self.focus("dark")
            self.picture(f"21-narrow-{width}-session")
            self.do("tab.select", id=self.panes()[self.ids["main"]][1])
        finally:
            for key in ("dark", "contact"):
                terminal = self.ids.pop(key, None)
                if terminal:
                    self.core("kill", terminal)
                    until("its pane is gone", lambda: terminal not in self.panes())

    # ---- memory -------------------------------------------------------------

    def procs(self):
        """The app, and every h0x-core process of this run (server and holders)."""
        mark, core = f"H0X_CORE_SESSION={self.session}".encode(), []
        for proc in pathlib.Path("/proc").glob("[0-9]*"):
            try:
                if (proc / "comm").read_text().startswith("h0x-core") and mark in (proc / "environ").read_bytes().split(b"\0"):
                    core.append(int(proc.name))
            except OSError:
                pass
        return {"app": [self.app.pid], "core": core}

    def sample(self, label):
        now, out, ticks = time.time(), {}, {}
        for who, pids in self.procs().items():
            mb = 0.0
            for pid in pids:
                try:
                    status = pathlib.Path(f"/proc/{pid}/status").read_text()
                    mb += int(re.search(r"VmRSS:\s+(\d+)", status).group(1)) / 1024
                    f = pathlib.Path(f"/proc/{pid}/stat").read_text().rsplit(")", 1)[1].split()
                    ticks[pid] = (who, (int(f[11]) + int(f[12])) / os.sysconf("SC_CLK_TCK"))
                except (OSError, AttributeError):
                    pass
            out[who] = round(mb, 1)
        then, old = getattr(self, "last", (now, {}))
        for who in ("app", "core"):
            used = sum(t - old[p][1] for p, (w, t) in ticks.items() if w == who and p in old)
            out[who + "_cpu"] = round(100 * used / (now - then), 1) if now > then else None
        self.last = (now, ticks)
        counts = []
        for f in self.home.glob("tmp/count-*"):
            text = f.read_text()
            counts.append(int(text) if text else 0)
        out["lines"], out["least"] = sum(counts), min(counts, default=0)
        note("sample", label, f"app {out['app']} MB cpu {out['app_cpu']}%; core {out['core']} MB cpu {out['core_cpu']}% in "
             f"{len(self.procs()['core'])} processes; lines printed {out['lines']}")
        return out

    def series(self, label, start, seconds, every=30):
        got = {}
        for t in range(0, seconds + 1, every):
            time.sleep(max(0, start + t - time.time()))
            got[t] = self.sample(f"{label} t={t}s")
            if self.app.poll() is not None:
                raise RuntimeError(f"the app ended with {self.app.returncode}")
        return got

    def memory(self):
        def mean(rows, who):
            return sum(r[who] for r in rows) / len(rows)

        self.size(WIDE)
        time.sleep(60)
        a = list(self.series("(a) main only", time.time(), 60, 15).values())
        a = {who: round(mean(a, who), 1) for who in ("app", "core")}
        note("(a) average, only the main session:", a)
        for i in range(1, 7):
            self.child(f"s{i}", "claude", f"Build log {i}", "main", None, f"count={self.home}/tmp/count-{i}")
            self.focus()
        note("layout", self.layout())
        start = time.time()
        b = self.series("(b) six printing", start, 600)
        self.picture("40-memory-six-printing")
        for minute in range(1, 11):
            rows = [r for t, r in b.items() if (minute - 1) * 60 < t <= minute * 60]
            note(f"(b) minute {minute}: app {mean(rows, 'app'):.1f} MB (cpu {mean(rows, 'app_cpu'):.0f}%), "
                 f"core {mean(rows, 'core'):.1f} MB (cpu {mean(rows, 'core_cpu'):.0f}%), lines {rows[-1]['lines']}")
        grew = False
        for who in ("app", "core"):
            mid = mean([r for t, r in b.items() if 300 <= t <= 360], who)
            last = mean([r for t, r in b.items() if 540 < t <= 600], who)
            lines = b[600]["lines"] - b[330]["lines"]
            check(last <= 1.10 * mid, who, f"(b) no steady growth: minutes 5-6 {mid:.1f} MB, last minute {last:.1f} MB ({100 * (last / mid - 1):+.1f}%), "
                  f"{(last - mid) * 1048576 / max(1, lines):.0f} bytes per line printed in between")
            grew = grew or last > 1.10 * mid
        if grew:
            # Evidence only: does it level off once every session's 10,000 lines of scrollback are full?
            more = {}
            while time.time() - start < 1800 and (not more or more[max(more)]["least"] < 13000):
                t = int(time.time() - start) + 30
                time.sleep(30)
                more[t] = self.sample(f"(b, extended) t={t}s")
            for who in ("app", "core"):
                rows = [r[who] for t, r in more.items() if t > max(more) - 300]
                note(who, f"(b, extended) last 5 minutes: from {rows[0]} to {rows[-1]} MB; least lines per session {more[max(more)]['least']}")
        for i in range(1, 7):
            terminal = self.ids.pop(f"s{i}")
            self.core("kill", terminal)
        until("the six panes are gone", lambda: len(self.panes()) == 1, 60)
        for f in self.home.glob("tmp/count-*"):
            f.unlink()
        time.sleep(60)
        c = self.sample("(c) 60 s after closing the six")
        for who, limit in (("app", 60), ("core", 30)):
            check(c[who] - a[who] <= limit, who, f"(c) {c[who]} MB against (a) {a[who]} MB: {c[who] - a[who]:+.1f} MB (limit {limit})")

    def end(self):
        if self.app.poll() is None:
            note(self.mode, "PASS the app lives at the end")
        else:
            fail(self.mode, "the app ended early with", self.app.returncode)
        self.app.terminate()
        try:
            self.app.wait(15)
        except subprocess.TimeoutExpired:
            self.app.kill()
            self.app.wait()
        try:
            self.core("server", "stop", check=False)
        except Exception as e:
            note(self.mode, "server stop:", e)
        # What is left of this run (core, holders, stand-ins): told by its own session name, ended by pid.
        mark = f"H0X_CORE_SESSION={self.session}".encode()
        for proc in pathlib.Path("/proc").glob("[0-9]*"):
            try:
                if mark in (proc / "environ").read_bytes().split(b"\0"):
                    os.kill(int(proc.name), signal.SIGKILL)
                    note(self.mode, "ended pid", proc.name)
            except OSError:
                pass
        self.log.close()


def one(mode, name, steps):
    run = None
    try:
        run = Run(mode, name)
        run.start()
        steps(run)
    except (Exception, Late):
        fail(name, "the run stopped:", traceback.format_exc()[-1500:])
        subprocess.run(["import", "-window", "root", str(OUT / f"failed-{name}.png")], timeout=30)
    finally:
        if run:
            run.end()


def narrow_windows(run):
    for width in (NARROW, 620):
        run.scene(f"narrow {width}", lambda: run.narrow_at(width))


if PART == "restart":
    one("light", "restart", Run.restarts)
elif PART == "screen":
    for mode in ("light", "dark"):
        one(mode, "screen-" + mode, lambda run: run.size(WIDE))
elif PART == "memory":
    one("dark", "memory", Run.memory)
else:
    for mode in ("light", "dark"):
        one(mode, mode, Run.pictures)
        one(mode, "narrow-" + mode, narrow_windows)
NAMES = ["01-split", "01-split-left-list", "02-folded", "02-folded-left-list", "03-only-main", "04-one-sub-session",
         "05-five-sub-sessions", "06-last-report", "07-row-menu", "08-new-session-dialog", "09-settings", "10-narrow", "11-default-window",
         "12-two-sub-sessions", "13-three-sub-sessions", "20-narrow-900-main", "21-narrow-900-session", "20-narrow-620-main",
         "21-narrow-620-session"]
for name in NAMES if PART == "pictures" else []:
    light, dark = (OUT / f"{name}-{m}.png" for m in ("light", "dark"))
    if not (light.exists() and dark.exists()):
        fail("missing:", name, [p.name for p in (light, dark) if not p.exists()])
        continue
    a, b = (ImageStat.Stat(Image.open(p).convert("L")).mean[0] for p in (light, dark))
    if a - b < 40:
        fail(name, f"light and dark do not differ (mean {a:.0f} and {b:.0f})")
note("failed checks:", len(FAILED))
sys.exit(1 if FAILED else 0)
