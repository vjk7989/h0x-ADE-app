"""Distribution architecture guards, without downloads or release builds.

Run: uv run --no-project python -m unittest discover -s scripts -p test_distribution.py
"""

import fnmatch
import hashlib
import os
import re
import shutil
import tarfile
from pathlib import Path
import subprocess
import tempfile
import unittest


ROOT = Path(__file__).resolve().parent.parent


class DistributionTests(unittest.TestCase):
    def setUp(self):
        self.work = tempfile.TemporaryDirectory(prefix="h0x-ade-distribution-")
        self.addCleanup(self.work.cleanup)
        self.bin = Path(self.work.name)
        self.stub("uname", 'case "$1" in -s) echo "$TEST_OS";; -m) echo "$TEST_ARCH";; esac')
        self.stub("curl", 'echo "unexpected download" >&2; exit 97')
        self.stub("cargo", 'echo "unexpected build" >&2; exit 97')
        self.stub("sysctl", 'exit 1')

    def stub(self, name, body):
        path = self.bin / name
        path.write_text("#!/bin/sh\n" + body + "\n")
        path.chmod(0o755)

    def run_installer(self, command, env, **options):
        """Every run of a script goes through here: a Mac one must have a stand-in
        for /Applications in the temp folder, or it could change the real one."""
        if env.get("TEST_OS") == "Darwin":
            folder = env.get("H0X_ADE_APPLICATIONS_DIR")
            if not folder or self.bin.resolve() not in Path(folder).resolve().parents:
                raise RuntimeError("a Mac test must set H0X_ADE_APPLICATIONS_DIR to a folder in its temp folder")
        return subprocess.run(command, env=env, capture_output=True, text=True, check=False, **{"cwd": ROOT, **options})

    def run_script(self, script, os_name, arch, *args, **extra):
        env = dict(os.environ, PATH=f"{self.bin}:{os.environ['PATH']}", TEST_OS=os_name, TEST_ARCH=arch,
                   H0X_ADE_APPLICATIONS_DIR=str(self.bin / "Applications"), **extra)
        return self.run_installer([str(ROOT / script), *args], env)

    def test_intel_mac_installer_stops_before_download(self):
        for arch in ("x86_64", "amd64"):
            with self.subTest(arch=arch):
                result = self.run_script("distribution/install.sh", "Darwin", arch)
                self.assertEqual(result.returncode, 1)
                self.assertIn("Intel Macs aren't supported; see https://app.hyper0x.org/docs/", result.stderr)
                self.assertNotIn("unexpected download", result.stderr)

    def test_windows_shells_are_pointed_at_the_powershell_installer(self):
        for os_name in ("MINGW64_NT-10.0-26300", "MSYS_NT-10.0-26300", "CYGWIN_NT-10.0-26300"):
            with self.subTest(os_name=os_name):
                result = self.run_script("distribution/install.sh", os_name, "x86_64")
                self.assertEqual(result.returncode, 1)
                self.assertIn("/latest/download/install.ps1 | iex", result.stderr)
                self.assertNotIn("unexpected download", result.stderr)

    def test_unknown_os_installer_names_it(self):
        result = self.run_script("distribution/install.sh", "FreeBSD", "x86_64")
        self.assertEqual(result.returncode, 1)
        self.assertIn("no build for FreeBSD", result.stderr)
        self.assertNotIn("unexpected download", result.stderr)

    def test_rosetta_mac_installer_uses_arm64(self):
        for key in ("hw.optional.arm64", "sysctl.proc_translated"):
            with self.subTest(key=key):
                self.stub("sysctl", f'[ "$2" = "{key}" ] && echo 1')
                self.stub("curl", '''while [ "$#" -gt 0 ]; do
  if [ "$1" = -o ]; then
    printf '%s' '{"version":"test","macos-aarch64":{"url":"test","sha256":"test"}}' > "$2"
    exit 0
  fi
  shift
done
exit 97''')
                result = self.run_script("distribution/install.sh", "Darwin", "x86_64", H0X_ADE_RELEASES_URL="https://releases.example")
                self.assertEqual(result.returncode, 1)
                self.assertIn("Installing Hyper-0x ADE test for macos-aarch64", result.stdout)
                self.assertIn("download is damaged", result.stderr)
                self.assertNotIn("Intel Macs", result.stderr)

    def test_installer_refuses_a_download_off_github_and_needs_https(self):
        for url in ("https://evil.example/h0x-ade-linux-x86_64.tar.gz", "http://github.com/x/h0x-ade-linux-x86_64.tar.gz"):
            with self.subTest(url=url):
                manifest = Path(self.work.name) / "latest.json"
                manifest.write_text('{"version":"1.0.0","core_min":"0.1.13","targets":{"linux-x86_64":{"url":"%s","sha256":"x"}}}' % url)
                log = Path(self.work.name) / "urls"
                log.unlink(missing_ok=True)
                self.stub("curl", f'''url=; out=; prev=
for a; do
  if [ "$prev" = -o ]; then out=$a; else case $a in -*) ;; *) url=$a ;; esac; fi
  prev=$a
done
echo "$url" >> "{log}"
case $url in */latest.json) cp "{manifest}" "$out"; exit 0 ;; esac
exit 22''')
                result = self.run_script("distribution/install.sh", "Linux", "x86_64")
                self.assertEqual(result.returncode, 1)
                self.assertIn("refusing to download", result.stderr)
                self.assertEqual(len(log.read_text().splitlines()), 1, "only the manifest was fetched")

    APP_URL = "https://github.com/hyper-0x/h0x-ADE-Releases/releases/download/v1.0.0/h0x-ade-linux-x86_64.tar.gz"

    def release_install(self, url=APP_URL, core_min="0.1.13", core=None, core_status=1, **extra):
        """Runs install.sh on Linux against the real release sites (stubbed curl).

        `core`: None (no h0x-core yet; the core installer writes one), "present"
        (an h0x-core in ~/.local/bin already) or "not-executable". The h0x-core
        answers `update --from … --check` with `core_status`. Returns the result,
        the fetched URLs, every curl command line, the core installer's
        `H0X_CORE_VERSION|H0X_CORE_INSTALL_DIR|H0X_CORE_RELEASES_URL` (or None if
        it never ran), the h0x-core calls, whether tar ran, and the home."""
        if shutil.which("h0x-core"):
            self.skipTest("an h0x-core on this machine's PATH")
        work = Path(self.work.name)
        home = work / "home"
        shutil.rmtree(home, ignore_errors=True)
        bin_dir = home / ".local/bin"
        source = work / "source/h0x-ade"
        source.mkdir(parents=True, exist_ok=True)
        (source / "h0x-ade").write_text("app")
        archive = work / "release.tar.gz"
        with tarfile.open(archive, "w:gz") as tar:
            tar.add(source, arcname="h0x-ade")
        sha = hashlib.sha256(archive.read_bytes()).hexdigest()
        pin = "" if core_min is None else ',"core_min":"%s"' % core_min
        manifest = work / "latest.json"
        manifest.write_text('{"version":"1.0.0"%s,"targets":{"linux-x86_64":{"url":"%s","sha256":"%s"}}}' % (pin, url, sha), encoding="utf-8")
        calls = work / "core-calls"
        core_stub = f'#!/bin/sh\necho "$*" >> "{calls}"\nexit {core_status}\n'
        core_env = work / "core-env"
        core_installer = work / "core-installer.sh"
        core_installer.write_text(f'''printf '%s|%s|%s\\n' "${{H0X_CORE_VERSION-unset}}" "${{H0X_CORE_INSTALL_DIR-unset}}" "${{H0X_CORE_RELEASES_URL-unset}}" > "{core_env}"
mkdir -p "$H0X_CORE_INSTALL_DIR"
printf '%s' '{core_stub}' > "$H0X_CORE_INSTALL_DIR/h0x-core"
chmod 755 "$H0X_CORE_INSTALL_DIR/h0x-core"
''')
        if core is not None:
            bin_dir.mkdir(parents=True)
            (bin_dir / "h0x-core").write_text(core_stub)
            (bin_dir / "h0x-core").chmod(0o644 if core == "not-executable" else 0o755)
        for name in ("urls", "args", "tar-calls"):
            (work / name).unlink(missing_ok=True)
        for name in (calls, core_env):
            name.unlink(missing_ok=True)
        url_log, arg_log, tar_log = work / "urls", work / "args", work / "tar-calls"
        self.stub("curl", f'''url=; out=; prev=
for a; do
  if [ "$prev" = -o ]; then out=$a; else case $a in -*) ;; *) url=$a ;; esac; fi
  prev=$a
done
echo "$url" >> "{url_log}"
echo "$*" >> "{arg_log}"
case $url in
  */latest/download/latest.json) cp "{manifest}" "$out" ;;
  *.minisig) echo signature > "$out" ;;
  */install.sh) cp "{core_installer}" "$out" ;;
  *h0x-ade-linux-x86_64.tar.gz*) cp "{archive}" "$out" ;;
  *) exit 22 ;;
esac''')
        self.stub("tar", f'echo "$*" >> "{tar_log}"; echo "unexpected unpack" >&2; exit 97')
        env = {k: v for k, v in os.environ.items() if k not in ("H0X_ADE_RELEASES_URL", "H0X_CORE_RELEASES_URL", "H0X_CORE_VERSION", "H0X_CORE_INSTALL_DIR")}
        env.update(PATH=f"{self.bin}:{os.environ['PATH']}", TEST_OS="Linux", TEST_ARCH="x86_64",
                   HOME=str(home), XDG_DATA_HOME=str(home / ".local/share"), **extra)
        result = self.run_installer([str(ROOT / "distribution/install.sh")], env)
        read = lambda p: p.read_text().splitlines() if p.exists() else []
        ran_core_installer = core_env.read_text().strip() if core_env.exists() else None
        return result, read(url_log), read(arg_log), ran_core_installer, read(calls), tar_log.exists(), home

    def assert_nothing_installed(self, home):
        self.assertFalse((home / ".local/share/h0x-ade").exists(), "the app was unpacked")
        self.assertFalse((home / ".local/bin/h0x-ade").exists(), "the app was linked")

    def test_every_default_address_is_the_public_releases_repo(self):
        # One stale copy sends that installer, updater or CI job to a repo that gets no releases.
        app, core, runtime = (f"hyper-0x/h0x-ADE-{part}Releases" for part in ("", "Core-", "Runtime-"))
        for path, expected in {
            "distribution/install.sh": {app, core},
            "distribution/install.ps1": {app, core},
            ".github/workflows/ci.yml": {core},
            ".github/workflows/release.yml": {app, core},
            "src/update.rs": {app, core, runtime},
            "src/setup.rs": {app},
            "README.md": {app},
        }.items():
            with self.subTest(path=path):
                # Text mode reads CRLF checkouts too. The Rust tests parse other addresses.
                text = (ROOT / path).read_text(encoding="utf-8").split("#[cfg(test)]\nmod tests {")[0]
                repos = re.findall(r"github\.com/([^/\s]+/[^/\s]+)/releases\b", text)
                self.assertEqual({r for r in repos if "h0x-ade" in r.lower()}, expected)

    def test_windows_uninstall_removes_everything_an_update_keeps_beside_the_install(self):
        source = (ROOT / "src/update.rs").read_text(encoding="utf-8").split("#[cfg(test)]\nmod tests {")[0]
        names = set(re.findall(r'\bbeside\(&?root, "([^"]+)"\)', source))
        self.assertEqual(len(re.findall(r"(?<!fn )\bbeside\(", source)), len(re.findall(r'\bbeside\(&?root, "', source)),
                         "a call this test cannot read")
        self.assertLessEqual({".previous", ".new", ".new.json", ".download"}, names)
        self.assertIn('name.push(format!(".failed-{n}"))', source)
        names |= {".failed-1", ".failed-12"}
        iss = (ROOT / "distribution/windows/h0x-ade.iss").read_text(encoding="utf-8")
        section = iss.split("[UninstallDelete]\n")[1].split("\n[")[0]
        entries = re.findall(r'^Type: (\w+); Name: "\{app\}([^"]*)"$', section, re.M)
        self.assertEqual(len(entries), len([l for l in section.splitlines() if l and not l.startswith(";")]))
        # These two may hold files of the person's: code takes ours out, one by one (next test).
        by_code = {".previous", ".failed-1", ".failed-12"}
        for name in sorted(by_code):
            with self.subTest(name=name):
                self.assertFalse([p for _, p in entries if fnmatch.fnmatchcase(name, p)])
        for name in sorted(names - by_code):
            with self.subTest(name=name):
                kinds = {kind for kind, pattern in entries if fnmatch.fnmatchcase(name, pattern)}
                self.assertTrue(kinds & ({"files", "filesandordirs"} if name.endswith(".json") else {"filesandordirs"}))
        # Nothing of the person's: not a folder that only starts with the same name.
        for name in ("", "-notes", ".backup", ".old", "-core", ".your-files", ".your-files-2"):
            with self.subTest(name=name):
                self.assertFalse([p for _, p in entries if fnmatch.fnmatchcase(name, p)])

    def pascal(self, name):
        """The body of a function or procedure of the Windows installer, without its comments."""
        iss = (ROOT / "distribution/windows/h0x-ade.iss").read_text(encoding="utf-8")
        body = re.search(rf"^(?:function|procedure) {name}\b.*?^end;$", iss, re.M | re.S).group(0)
        return re.sub(r"^\s*//.*\n", "", body, flags=re.M)

    def test_windows_uninstall_takes_only_our_files_out_of_kept_versions(self):
        iss = (ROOT / "distribution/windows/h0x-ade.iss").read_text(encoding="utf-8")
        self.assertNotIn("DelTree", iss)
        ours = re.findall(r'^Source: "\{#SourceDir\}\\([^"]+)"; DestDir: "\{app\}";', iss, re.M)
        remove = self.pascal("RemoveOurFiles")
        # One list; a name we stop shipping stays in it.
        installed = self.pascal("InstalledName")
        listed = re.search(r"'\|([^']+)\|'\) > 0\)", installed).group(1).split("|")
        self.assertLessEqual({name.lower() for name in ours}, set(listed))
        self.assertIn("or UninstallerName(Name) or SetupTempName(Name);", installed)
        self.assertEqual(remove.count("DeleteFile("), 1)
        self.assertIn("if (Found.Attributes and $10 = 0) and InstalledName(Found.Name) then DeleteFile(Dir + '\\' + Found.Name);", remove)
        name = self.pascal("UninstallerName")
        self.assertIn("(Length(Name) = 12) and (Copy(Name, 1, 5) = 'unins') and AllDigits(Copy(Name, 6, 3))", name)
        self.assertIn("((Ext = '.exe') or (Ext = '.dat') or (Ext = '.msg'))", name)
        temp = self.pascal("SetupTempName")
        self.assertIn("(Length(Name) = 12) and (Copy(Name, 1, 3) = 'is-') and (ExtractFileExt(Name) = '.tmp')", temp)
        self.assertIn("Pos(Name[I], '0123456789ABCDEFGHIJKLMNOPQRSTUV') = 0", temp)
        # Upper case only: the name is compared as it is on disk.
        self.assertNotIn("Lowercase", temp)
        # A link is left alone before anything is deleted; the folder goes last, and only when empty.
        self.assertLess(remove.index("if Found.Attributes and $400 <> 0 then Exit;"), remove.index("DeleteFile("))
        self.assertRegex(remove, r"RemoveDir\(Dir\);\nend;$")
        self.assertEqual(iss.count("RemoveDir("), 1)
        leftovers = self.pascal("RemoveUpdateLeftovers")
        self.assertIn("RemoveOurFiles(ExpandConstant('{app}.previous'));", leftovers)
        self.assertIn("FindFirst(ExpandConstant('{app}.failed-*'), Found)", leftovers)
        self.assertIn("RemoveOurFiles(ExtractFilePath(ExpandConstant('{app}')) + Found.Name);", leftovers)
        self.assertNotIn("Delete", leftovers)
        step = self.pascal("CurUninstallStepChanged")
        self.assertLess(step.index("if CurUninstallStep <> usPostUninstall then Exit;"), step.index("RemoveUpdateLeftovers;"))

    def test_windows_setup_installs_every_file_of_the_core_package(self):
        iss = (ROOT / "distribution/windows/h0x-ade.iss").read_text(encoding="utf-8")
        sources = re.findall(r'^Source: "\{#CoreDir\}\\([^"]+)"; DestDir: "\{localappdata\}\\Programs\\h0x-core(?:\\([^"]+))?"; Flags: ([^;]+); Check: (\w+)$', iss, re.M)
        self.assertEqual(len(sources), iss.count('Source: "{#CoreDir}'), "a line this test cannot read")

        def target(path):
            for source, folder, flags, check in sources:
                parent, _, name = source.rpartition("\\")
                rest = path[len(parent) + 1:] if parent else path
                if path.startswith(parent) and fnmatch.fnmatchcase(rest, name) and ("\\" not in rest or "recursesubdirs" in flags):
                    return (folder + "\\" if folder else "") + rest, check
            return None

        # The h0x-core Windows package; the release's smoke test compares the real one, file by file.
        for path in ("h0x-core.exe", "conpty\\conpty.dll", "conpty\\x64\\OpenConsole.exe", "THIRD-PARTY-NOTICES\\h0x-core.txt",
                     "THIRD-PARTY-NOTICES\\Microsoft.Windows.Console.ConPTY-LICENSE.txt",
                     "THIRD-PARTY-NOTICES\\Microsoft.Windows.Console.ConPTY-NOTICE.md"):
            with self.subTest(path=path):
                self.assertEqual(target(path), (path, "InstallCore"))
        self.assertEqual(target("LICENSE"), ("THIRD-PARTY-NOTICES\\LICENSE", "InstallCore"))
        self.assertEqual(target("h0x-core-tools\\h0x-wt.exe"), ("h0x-core-tools\\h0x-wt.exe", "InstallTools"))
        self.assertIsNone(target("new-file.exe"))
        # A core an earlier Setup installed without its tools gets them; both answers are fixed before the first copy.
        setup = self.pascal("InitializeSetup")
        self.assertIn("NewTools := NewCore or (FileExists(CoreDirPath + '\\h0x-core.exe') and not FileExists(CoreDirPath + '\\h0x-core-tools\\h0x-wt.exe'));", setup)
        self.assertLess(setup.index("NewCore :="), setup.index("NewTools :="))
        self.assertIn("Result := NewTools;", self.pascal("InstallTools"))
        # The uninstall takes them out again.
        script = (ROOT / "distribution/install.ps1").read_text(encoding="utf-8")
        self.assertRegex(script, r'foreach \(\$name in [^)]*"h0x-core-tools\\h0x-wt\.exe"\) \{ Remove-Ours')

    def test_the_powershell_install_goes_where_setup_put_the_app(self):
        script = (ROOT / "distribution/install.ps1").read_text(encoding="utf-8")
        start = script.index("\nif ($Uninstall) {\n")
        install = script[:start] + script[script.index("\n}\n", start) + 3:]
        install = install[:install.index('Write-Host "Installing Hyper-0x ADE')]
        self.assertTrue("InstallLocation" in install, "a second copy goes beside the one Setup installed")
        at = install.rindex("\n", 0, install.index("InstallLocation"))
        self.assertRegex(install[at:], r"(?m)^\s*(?:if \([^\n]*\) \{ )?\$dir = ")

    def test_windows_setup_refuses_a_folder_with_other_files_in_silent_mode_too(self):
        refused = self.pascal("FolderRefused")
        # Ours already, new, or empty: accepted. Any other entry: refused, naming the folder.
        self.assertIn("if FileExists(Dir + '\\h0x-ade.exe') then Exit;", refused)
        self.assertIn("if not FindFirst(Dir + '\\*', Found) then Exit;", refused)
        # A folder that holds only what is ours is repaired, with or without h0x-ade.exe.
        self.assertIn("or not (InstalledName(Found.Name) or (Name = 'desktop.ini') or (Name = 'thumbs.db'))) then", refused)
        self.assertRegex(refused, r"if \(Name <> '\.'\) and \(Name <> '\.\.'\) and \(\(Found\.Attributes and \$10 <> 0\)[^;]+then\s+Result := '[^']+' \+ Dir \+ '[^']+';")
        self.assertEqual(refused.count("Exit"), 2)
        page = self.pascal("NextButtonClick")
        self.assertIn("Result := (CurPageID <> wpSelectDir) or (FolderRefused = '');", page)
        # Silent mode shows no page, and a box must not wait for a click there.
        self.assertIn("Result := FolderRefused;", self.pascal("PrepareToInstall"))
        iss = (ROOT / "distribution/windows/h0x-ade.iss").read_text(encoding="utf-8")
        self.assertEqual(re.findall(r"(?<!Suppressible)MsgBox\(", iss), [])

    def test_installer_refuses_look_alike_github_hosts(self):
        for host in ("github.com.evil.com", "evil.com/github.com", "user@github.com@evil.com",
                     "github.com@evil.com", "GITHUB.COM", "xn--github-9ya.com", "gіthub.com",
                     "github.com:8443", "objects.githubusercontent.com.evil.com",
                     "evil-githubusercontent.com"):
            for scheme in ("https://", "http://"):
                url = f"{scheme}{host}/hyper-0x/h0x-ADE-Releases/releases/download/v1.0.0/h0x-ade-linux-x86_64.tar.gz"
                with self.subTest(url=url):
                    result, urls, _, core_env, _, unpacked, home = self.release_install(url=url)
                    self.assertEqual(result.returncode, 1, result.stderr)
                    self.assertIn("refusing to download", result.stderr)
                    self.assertEqual(len(urls), 1, f"only the manifest was fetched: {urls}")
                    self.assertIsNone(core_env, "no core installer ran")
                    self.assertFalse(unpacked)
                    self.assertNotIn("h0x-core", os.listdir(home / ".local/bin") if (home / ".local/bin").exists() else [])
        # Plain http to a real GitHub host is refused too.
        for url in (self.APP_URL.replace("https://", "http://"),
                    "http://objects.githubusercontent.com/x/h0x-ade-linux-x86_64.tar.gz",
                    "github.com/hyper-0x/h0x-ADE-Releases/releases/download/v1.0.0/h0x-ade-linux-x86_64.tar.gz",
                    "//github.com/hyper-0x/h0x-ADE-Releases/releases/download/v1.0.0/h0x-ade-linux-x86_64.tar.gz"):
            with self.subTest(url=url):
                result, urls, *_ = self.release_install(url=url)
                self.assertEqual(result.returncode, 1, result.stderr)
                self.assertIn("refusing to download", result.stderr)
                self.assertEqual(len(urls), 1, urls)

    def test_installer_checks_the_app_signature_with_the_pinned_core_before_unpacking(self):
        # A query (a signed mirror URL) is not part of the file name or the signature's URL.
        url = self.APP_URL + "?x=1"
        result, urls, args, core_env, calls, unpacked, home = self.release_install(url=url, core_status=1)
        self.assertEqual(result.returncode, 1, result.stdout + result.stderr)
        self.assertIn("not signed by the Hyper-0x release key", result.stderr)
        # The pinned core, never "latest", from a downloaded file (not piped).
        self.assertIn("https://github.com/hyper-0x/h0x-ADE-Core-Releases/releases/download/v0.1.13/install.sh", urls)
        self.assertFalse([u for u in urls if "/latest/" in u and not u.endswith("/latest/download/latest.json")], urls)
        # It runs with the version and the folder, and without a releases site: one set
        # here would switch off the core installer's own signature check.
        bin_dir = home / ".local/bin"
        self.assertEqual(core_env, f"0.1.13|{bin_dir}|unset")
        self.assertIn(self.APP_URL + ".minisig", urls)
        self.assertEqual(len(calls), 1, calls)
        self.assertRegex(calls[0], r"^update --from .*/h0x-ade-linux-x86_64\.tar\.gz --check$")
        # https only, on redirects too.
        for line in args:
            with self.subTest(curl=line):
                self.assertIn("--proto =https ", line)
                self.assertIn("--proto-redir =https ", line)
        self.assertFalse(unpacked, "unpacked before the signature was checked")
        self.assert_nothing_installed(home)

    def test_installer_stops_before_unpacking_when_the_core_cannot_check(self):
        # A core older than 0.1.9 has no `update --check` (exit 2); one that is there but
        # won't run; either way nothing from the download is unpacked or installed.
        for core, status in (("present", 2), ("present", 1), ("not-executable", 0)):
            with self.subTest(core=core, status=status):
                result, urls, _, core_env, _, unpacked, home = self.release_install(core=core, core_status=status)
                self.assertEqual(result.returncode, 1, result.stdout + result.stderr)
                self.assertIn("h0x-core", result.stderr, "the failure says why")
                self.assertIsNone(core_env, "a core that is there is left alone")
                self.assertFalse([u for u in urls if "h0x-ade-core" in u.lower()], urls)
                self.assertFalse(unpacked)
                self.assert_nothing_installed(home)

    def test_installer_refuses_a_missing_or_unsafe_core_pin(self):
        for pin in (None, "", "latest", "../x", "0.1.13/../../x", "v0.1.13", "0.1.13?x=1", "0.1.13#x"):
            with self.subTest(core_min=pin):
                result, urls, _, core_env, calls, unpacked, home = self.release_install(core_min=pin)
                self.assertEqual(result.returncode, 1, result.stdout + result.stderr)
                self.assertIn("needs h0x-core", result.stderr)
                self.assertFalse([u for u in urls if "h0x-ade-core" in u.lower()], f"fetched a core installer: {urls}")
                self.assertIsNone(core_env)
                self.assertEqual(calls, [])
                self.assertFalse(unpacked)
                self.assert_nothing_installed(home)

    def test_installer_warns_loudly_when_a_releases_site_switches_off_signature_checks(self):
        # Set in a shell profile and forgotten, either one turns a check off: the installer must say so.
        for var, value in (("H0X_ADE_RELEASES_URL", "https://releases.example"),
                           ("H0X_CORE_RELEASES_URL", "http://127.0.0.1:9/core")):
            with self.subTest(var=var):
                url = (value + "/download/v1.0.0/h0x-ade-linux-x86_64.tar.gz") if var == "H0X_ADE_RELEASES_URL" else self.APP_URL
                result, *_ = self.release_install(url=url, core_status=0, **{var: value})
                self.assertIn(var, result.stderr, "the warning names the variable")
                self.assertIn("signature", result.stderr.lower(), "the warning says what is not checked")

    def download_url(self, url, releases="https://releases.example", installed=False):
        """The URL install.sh downloads the app from, for a manifest giving `url`."""
        home = Path(self.work.name) / "home"
        data = home / ".local/share"
        shutil.rmtree(data / "h0x-ade", ignore_errors=True)
        (data / "h0x-ade" if installed else data).mkdir(parents=True, exist_ok=True)
        log = Path(self.work.name) / "urls"
        log.unlink(missing_ok=True)
        manifest = Path(self.work.name) / "latest.json"
        manifest.write_text('{"version":"1.0.0","targets":{"linux-x86_64":{"url":"%s","sha256":"x"}}}' % url)
        self.stub("curl", f'''out=; url=; prev=
for a; do
  if [ "$prev" = -o ]; then out=$a; else case $a in -*) ;; *) url=$a ;; esac; fi
  prev=$a
done
echo "$url" >> "{log}"
case $url in */latest.json) cp "{manifest}" "$out"; exit 0 ;; esac
exit 22''')
        env = dict(os.environ, PATH=f"{self.bin}:{os.environ['PATH']}", TEST_OS="Linux", TEST_ARCH="x86_64",
                   HOME=str(home), XDG_DATA_HOME=str(data), H0X_ADE_RELEASES_URL=releases)
        result = self.run_installer([str(ROOT / "distribution/install.sh")], env)
        self.assertIn("download failed", result.stderr)
        return log.read_text().splitlines()[-1]

    def test_installer_downloads_the_manifest_url_as_given(self):
        r = "https://releases.example"
        tarball = f"{r}/download/v1.0.0/h0x-ade-linux-x86_64.tar.gz"
        self.assertEqual(self.download_url(tarball), tarball)
        self.assertEqual(self.download_url(tarball, installed=True), tarball)
        # A mirror's query (a signed URL) or fragment, or another host: exactly as given.
        for url in (f"{tarball}?sig=a%2Fb&exp=1", f"{tarball}#x",
                    "https://mirror.example/download/v1.0.0/h0x-ade-linux-x86_64.tar.gz",
                    "https://releases.example.evil/download/v1.0.0/h0x-ade-linux-x86_64.tar.gz"):
            with self.subTest(url=url):
                self.assertEqual(self.download_url(url), url)
        # A test server elsewhere: its URLs too.
        local = "http://127.0.0.1:8000/e2e"
        self.assertEqual(self.download_url(f"{local}/download/v1.0.0/a.tar.gz", releases=local), f"{local}/download/v1.0.0/a.tar.gz")

    # The installer only replaces an app with this identifier.
    PREVIOUS_APP = b"<key>CFBundleIdentifier</key><string>tech.pavii.h0xade</string> previous installed app"

    def mac_installer(self, signature, status, verify_status=0):
        home = self.bin / "home"
        (home / ".local/bin").mkdir(parents=True)
        (home / ".local/bin/h0x-core").touch()
        source = self.bin / "source/HyperOx.app/Contents"
        source.mkdir(parents=True)
        plist = b"signed release plist must stay unchanged"
        (source / "Info.plist").write_bytes(plist)
        archive = self.bin / "release.tar.gz"
        with tarfile.open(archive, "w:gz") as tar:
            tar.add(source.parent, arcname="HyperOx.app")
        sha = hashlib.sha256(archive.read_bytes()).hexdigest()
        manifest = self.bin / "manifest.json"
        manifest.write_text('{"version":"1.0.0","targets":{"macos-aarch64":{"url":"release","sha256":"%s"}}}' % sha)
        self.stub("curl", f'''url=; out=; prev=
for a; do
  if [ "$prev" = -o ]; then out=$a; else case $a in -*) ;; *) url=$a ;; esac; fi
  prev=$a
done
case $url in */latest.json) cp "{manifest}" "$out" ;; release) cp "{archive}" "$out" ;; *) exit 97 ;; esac''')
        installed = home / "Applications/HyperOx.app/Contents/Info.plist"
        installed.parent.mkdir(parents=True)
        installed.write_bytes(self.PREVIOUS_APP)
        fixture = self.bin / "signature.txt"
        fixture.write_text(signature)
        log = self.bin / "codesign.log"
        self.stub("codesign", f'''echo "$*" >> "{log}"
case "$1" in
  -dvv) cat "{fixture}" >&2; exit {status} ;;
  --verify) exit {verify_status} ;;
  --force) exit 0 ;;
  *) exit 97 ;;
esac''')
        plist_log = self.bin / "plist.log"
        self.stub("PlistBuddy", f'''echo "$*" >> "{plist_log}"
printf 'dev PATH added' >> "$3"''')
        # Remap only the system tools in a scratch copy; production uses absolute paths.
        script = (ROOT / "distribution/install.sh").read_text()
        self.assertNotIn("\n    codesign ", script)
        script = script.replace("/usr/bin/codesign", str(self.bin / "codesign"))
        script = script.replace("/usr/libexec/PlistBuddy", str(self.bin / "PlistBuddy"))
        installer = self.bin / "install.sh"
        installer.write_text(script)
        env = dict(os.environ, PATH=f"{self.bin}:{os.environ['PATH']}", TEST_OS="Darwin",
                   TEST_ARCH="arm64", HOME=str(home), H0X_ADE_RELEASES_URL="https://releases.example",
                   H0X_ADE_APPLICATIONS_DIR=str(self.bin / "Applications"))
        result = self.run_installer(["sh", str(installer)], env)
        return result, installed.read_bytes(), log.read_text().splitlines(), plist_log.exists(), plist

    def test_mac_installer_preserves_certificate_signed_bundle(self):
        fixture = (ROOT / "scripts/fixtures/codesign/developer-id.txt").read_text()
        result, installed, calls, edited, plist = self.mac_installer(fixture, 0)
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertEqual(installed, plist)
        self.assertFalse(edited)
        self.assertEqual(len(calls), 2)
        self.assertTrue(calls[0].startswith("-dvv "))
        self.assertTrue(calls[1].startswith("--verify --deep --strict "))

    def test_mac_installer_prepares_adhoc_bundle(self):
        self.check_dev_installer("adhoc", 0)

    def test_mac_installer_prepares_unsigned_bundle(self):
        self.check_dev_installer("unsigned", 1)

    def check_dev_installer(self, fixture_name, status):
        fixture = (ROOT / f"scripts/fixtures/codesign/{fixture_name}.txt").read_text()
        result, installed, calls, edited, plist = self.mac_installer(fixture, status)
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertEqual(installed, plist + b"dev PATH added")
        self.assertTrue(edited)
        self.assertEqual(len(calls), 2)
        self.assertTrue(calls[1].startswith("--force --sign - "))

    def test_mac_installer_unknown_signature_leaves_installed_app_untouched(self):
        result, installed, calls, edited, _ = self.mac_installer("codesign: internal error", 1)
        self.assertEqual(result.returncode, 1)
        self.assertIn("cannot determine app signature: codesign: internal error", result.stderr)
        self.assertEqual(installed, self.PREVIOUS_APP)
        self.assertFalse(edited)
        self.assertEqual(len(calls), 1)
        self.assertTrue(calls[0].startswith("-dvv "))

    def test_mac_installer_invalid_release_leaves_installed_app_untouched(self):
        fixture = (ROOT / "scripts/fixtures/codesign/developer-id.txt").read_text()
        result, installed, calls, edited, _ = self.mac_installer(fixture, 0, verify_status=1)
        self.assertEqual(result.returncode, 1)
        self.assertIn("invalid app signature", result.stderr)
        self.assertEqual(installed, self.PREVIOUS_APP)
        self.assertFalse(edited)
        self.assertEqual(len(calls), 2)
        self.assertTrue(calls[1].startswith("--verify --deep --strict "))

    def write_core(self, path, version, check=0, marker=""):
        """An h0x-core that prints `version` and answers the signature check with `check`."""
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(f'''#!/bin/sh
# {marker}
case "$1" in
  --version) echo "{version}" ;;
  update) echo "check" >> "{self.bin / 'events'}"; exit {check} ;;
esac
''')
        path.chmod(0o755)
        return path

    def write_app(self, path, marker, identifier="tech.pavii.h0xade"):
        """A HyperOx.app (or, for Linux, an h0x-ade folder) that says `marker`."""
        if path.name == "HyperOx.app":
            (path / "Contents/MacOS").mkdir(parents=True)
            (path / "Contents/Info.plist").write_text(
                f"<dict>\n  <key>CFBundleIdentifier</key>\n  <string>{identifier}</string>\n</dict>\n")
            (path / "Contents/MacOS/HyperOx").write_text(marker)
        else:
            path.mkdir(parents=True)
            (path / "h0x-ade").write_text(marker)
            (path / "h0x-ade.svg").write_text("icon")
        return path

    def app_marker(self, path):
        file = path / ("Contents/MacOS/HyperOx" if path.name == "HyperOx.app" else "h0x-ade")
        return file.read_text() if file.exists() else None

    def leftovers(self, folder):
        return sorted(p.name for p in folder.iterdir() if ".install-" in p.name) if folder.exists() else []

    def tree(self, *folders):
        """Every path under `folders` with its content, to compare before and after."""
        found = {}
        for folder in folders:
            for path in sorted(folder.rglob("*")):
                found[str(path)] = os.readlink(path) if path.is_symlink() else path.read_bytes() if path.is_file() else None
        return found

    # A quote, a double quote, a space and a $ in the home folder's name.
    ODD_HOME = """o'dd "my" $home"""

    def fresh_places(self):
        """An empty home and stand-in for /Applications, and no stubs left from another case."""
        if shutil.which("h0x-core"):
            self.skipTest("an h0x-core on this machine's PATH")
        for name in ("mv", "rm"):
            (self.bin / name).unlink(missing_ok=True)
        places = self.bin / "places"
        shutil.rmtree(places, ignore_errors=True)
        home, system = places / self.ODD_HOME, places / "System Applications"
        home.mkdir(parents=True)
        system.mkdir()
        return home, system

    def install(self, os_name, home, core_works=True, check=0, sha=None, path="", **extra):
        """Runs install.sh to the end against the real release sites (stubbed curl),
        for a release that says "new" and needs core 0.1.31. Returns the result, the
        URLs, and the events in order: "check" (the signature), "core app=old|new|none"
        (the core's installer ran, with that app in place)."""
        work = self.bin
        mac = os_name == "Darwin"
        name, target = ("HyperOx.app", "macos-aarch64") if mac else ("h0x-ade", "linux-x86_64")
        shutil.rmtree(work / "release", ignore_errors=True)
        source = self.write_app(work / "release" / name, "new")
        asset = f"h0x-ade-{target}.tar.gz"
        archive = work / asset
        with tarfile.open(archive, "w:gz") as tar:
            tar.add(source, arcname=name)
        sha = sha or hashlib.sha256(archive.read_bytes()).hexdigest()
        url = f"https://github.com/hyper-0x/h0x-ADE-Releases/releases/download/v1.0.0/{asset}"
        manifest = work / "latest.json"
        manifest.write_text('{"version":"1.0.0","core_min":"0.1.31","targets":{"%s":{"url":"%s","sha256":"%s"}}}' % (target, url, sha))
        new_core = self.write_core(work / "new-core", "h0x-core 0.1.31", check, "updated")
        events, urls = work / "events", work / "urls"
        for log in (events, urls):
            log.unlink(missing_ok=True)
        place = '"$HOME/.local/share/h0x-ade/h0x-ade"'
        if mac:
            place = '"$H0X_ADE_APPLICATIONS_DIR/HyperOx.app/Contents/MacOS/HyperOx" "$HOME/Applications/HyperOx.app/Contents/MacOS/HyperOx"'
        core_installer = work / "core-installer.sh"
        core_installer.write_text(f'''app=none
for f in {place}; do [ -f "$f" ] && app=$(cat "$f") && break; done
echo "core app=$app" >> "{events}"
[ "$H0X_CORE_VERSION" = 0.1.31 ] || exit 96
{"" if core_works else 'echo "h0x-core: swap failed" >&2; exit 1'}
mkdir -p "$H0X_CORE_INSTALL_DIR"
cp "{new_core}" "$H0X_CORE_INSTALL_DIR/h0x-core.new" && mv -f "$H0X_CORE_INSTALL_DIR/h0x-core.new" "$H0X_CORE_INSTALL_DIR/h0x-core"
''')
        self.stub("curl", f'''url=; out=; prev=
for a; do
  if [ "$prev" = -o ]; then out=$a; else case $a in -*) ;; *) url=$a ;; esac; fi
  prev=$a
done
echo "$url" >> "{urls}"
case $url in
  */latest/download/latest.json) cp "{manifest}" "$out" ;;
  *.minisig) echo signature > "$out" ;;
  */install.sh) cp "{core_installer}" "$out" ;;
  *.tar.gz) cp "{archive}" "$out" ;;
  *) exit 22 ;;
esac''')
        self.stub("codesign", f'''[ "$1" != -dvv ] || cat "{ROOT / 'scripts/fixtures/codesign/developer-id.txt'}" >&2''')
        # Nothing outside the temp folder is told about the test's app.
        for tool in ("lsregister", "update-desktop-database", "gtk-update-icon-cache", "dbus-send"):
            self.stub(tool, "exit 0")
        script = (ROOT / "distribution/install.sh").read_text()
        script = script.replace("/usr/bin/codesign", f'"{self.bin}/codesign"')
        script = re.sub(r"/System/Library/\S*/lsregister", lambda _: f'"{self.bin}/lsregister"', script)
        installer = work / "install.sh"
        installer.write_text(script)
        env = {k: v for k, v in os.environ.items() if not k.startswith(("H0X_", "XDG_"))}
        env.update(PATH=f"{self.bin}:{path}{os.environ['PATH']}", TEST_OS=os_name,
                   TEST_ARCH="arm64" if mac else "x86_64", HOME=str(home), **extra)
        result = self.run_installer(["sh", str(installer)], env)
        read = lambda p: p.read_text().splitlines() if p.exists() else []
        return result, read(urls), read(events)

    def test_mac_installs_cannot_reach_the_real_applications_folder(self):
        for folder in (None, "", "/Applications", str(self.bin) + "/../Applications"):
            with self.subTest(folder=folder):
                env = {"TEST_OS": "Darwin", "HOME": str(self.bin)}
                if folder is not None:
                    env["H0X_ADE_APPLICATIONS_DIR"] = folder
                with self.assertRaisesRegex(RuntimeError, "H0X_ADE_APPLICATIONS_DIR"):
                    self.run_installer(["false"], env)

    def test_installer_updates_an_older_core_and_only_an_older_one(self):
        # The version there, then the events in order; no "core" event: left alone.
        # Over a core that is there, a check comes before its installer too.
        before, after, alone = ["check", "core app=old", "check"], ["check", "check", "core app=new"], ["check"]
        for version, expected in (
            ("0.1.8", before), ("0.0.99", before),
            ("0.1.9", after), ("0.1.30", after), ("0.1.30 (build 1)", after),
            ("0.1.31", alone), ("0.1.100", alone), ("0.2.0", alone), ("1.0.0", alone),
        ):
            with self.subTest(version=version):
                home, _ = self.fresh_places()
                core = self.write_core(home / ".local/bin/h0x-core", f"h0x-core {version}")
                old = core.read_bytes()
                app = self.write_app(home / ".local/share/h0x-ade", "old")
                result, urls, events = self.install("Linux", home)
                self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
                self.assertEqual(events, expected)
                self.assertEqual(self.app_marker(app), "new")
                core_urls = [u for u in urls if "Core-Releases" in u]
                if expected == alone:
                    self.assertEqual(core.read_bytes(), old)
                    self.assertEqual(core_urls, [])
                    self.assertNotIn("h0x-ade: ", result.stdout, "nothing to say about the core")
                else:
                    self.assertIn("# updated", core.read_text())
                    script = "https://github.com/hyper-0x/h0x-ADE-Core-Releases/releases/download/v0.1.31/install.sh"
                    self.assertEqual(core_urls, [script, script + ".minisig"])

    def test_installer_installs_a_missing_core_before_the_signature_check(self):
        home, _ = self.fresh_places()
        result, _, events = self.install("Linux", home)
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertEqual(events, ["core app=none", "check"])
        self.assertIn("# updated", (home / ".local/bin/h0x-core").read_text())

    def test_installer_leaves_a_core_of_unknown_version_and_says_so_once(self):
        for version in ("h0x-core 0.1.30-rc.1", "h0x-core 0.1.31-rc.1", "h0x-core 0.1", "h0x-core", "hc 0.1.2", ""):
            with self.subTest(version=version):
                home, _ = self.fresh_places()
                core = self.write_core(home / ".local/bin/h0x-core", version)
                old = core.read_bytes()
                result, _, events = self.install("Linux", home)
                self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
                self.assertEqual(events, ["check"])
                self.assertEqual(core.read_bytes(), old)
                said = [line for line in result.stdout.splitlines() if str(core) in line]
                self.assertEqual(len(said), 1, result.stdout)

    def test_installer_leaves_a_linked_core_and_one_elsewhere_and_says_so_once(self):
        for where in ("linked, folder on PATH", "linked, folder not on PATH", "elsewhere", "elsewhere, pre-release"):
            with self.subTest(where=where):
                home, _ = self.fresh_places()
                version = "h0x-core 0.1.30" + ("-rc.1" if "pre-release" in where else "")
                core = self.write_core(home.parent / "packages/h0x-core", version)
                old, bin_dir, path = core.read_bytes(), home / ".local/bin", ""
                bin_dir.mkdir(parents=True)
                if "linked" in where:
                    (bin_dir / "h0x-core").symlink_to(core)
                if where != "linked, folder not on PATH":
                    path = f"{bin_dir if 'linked' in where else core.parent}:"
                result, _, events = self.install("Linux", home, path=path)
                self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
                self.assertEqual(events, ["check"])
                self.assertEqual(core.read_bytes(), old)
                self.assertEqual((bin_dir / "h0x-core").is_symlink(), "linked" in where)
                said = [line for line in result.stdout.splitlines() if line.startswith("h0x-ade: ") and "h0x-core" in line]
                self.assertEqual(len(said), 1, result.stdout)

    def test_installer_does_not_replace_a_core_link_whose_target_is_gone(self):
        # An unmounted volume, or a package manager in the middle of an upgrade.
        home, _ = self.fresh_places()
        link = home / ".local/bin/h0x-core"
        link.parent.mkdir(parents=True)
        link.symlink_to(home / "gone/h0x-core")
        result, *_ = self.install("Linux", home)
        self.assertTrue(link.is_symlink(), "the link was replaced")
        self.assertIn(str(link), result.stdout + result.stderr, "and it is named")

    def test_a_core_installer_the_core_cannot_verify_is_not_run(self):
        # The app download verifies, the core's installer does not.
        home, _ = self.fresh_places()
        core = home / ".local/bin/h0x-core"
        core.parent.mkdir(parents=True)
        core.write_text('#!/bin/sh\ncase "$*" in --version) echo "h0x-core 0.1.30" ;; */install.sh\\ --check) exit 1 ;; esac\n')
        core.chmod(0o755)
        old = core.read_bytes()
        app = self.write_app(home / ".local/share/h0x-ade", "old")
        result, _, events = self.install("Linux", home)
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertEqual(events, [], "the core installer ran")
        self.assertEqual(core.read_bytes(), old)
        self.assertEqual(self.app_marker(app), "new")
        self.assertIn("could not check its signature", result.stdout)

    def test_a_failed_core_update_keeps_the_old_core_and_installs_a_checked_app(self):
        # 0.1.8 cannot check a signature (exit 2): without the update there is no app.
        for version, check, installed in (("0.1.30", 0, True), ("0.1.8", 0, True), ("0.1.8", 2, False)):
            with self.subTest(version=version, check=check):
                home, _ = self.fresh_places()
                core = self.write_core(home / ".local/bin/h0x-core", f"h0x-core {version}", check)
                old = core.read_bytes()
                app = self.write_app(home / ".local/share/h0x-ade", "old")
                result, _, events = self.install("Linux", home, core_works=False, check=check)
                self.assertEqual(result.returncode, 0 if installed else 1, result.stdout + result.stderr)
                self.assertEqual(self.app_marker(app), "new" if installed else "old")
                self.assertEqual(core.read_bytes(), old)
                self.assertIn("h0x-core didn't update", result.stdout)
                # A core that cannot check runs no installer.
                self.assertEqual(len([e for e in events if e.startswith("core")]), 1 if installed else 0, "tried once")

    def test_a_wrong_checksum_or_signature_changes_nothing_on_disk(self):
        for os_name in ("Linux", "Darwin"):
            # A bad checksum stops even the update of a core that can't check signatures.
            for version, bad in (("0.1.8", {"sha": "0" * 64}), ("0.1.30", {"check": 1})):
                with self.subTest(os=os_name, bad=bad):
                    home, system = self.fresh_places()
                    self.write_core(home / ".local/bin/h0x-core", f"h0x-core {version}", bad.get("check", 0))
                    self.write_app(system / "HyperOx.app", "old")
                    self.write_app(home / "Applications/HyperOx.app", "old")
                    self.write_app(home / ".local/share/h0x-ade", "old")
                    was = self.tree(home, system)
                    result, *_ = self.install(os_name, home, H0X_ADE_APPLICATIONS_DIR=str(system), **bad)
                    self.assertEqual(result.returncode, 1, result.stdout + result.stderr)
                    self.assertEqual(self.tree(home, system), was)

    def mac_places(self, shared=None, own=None):
        """A Mac with a current core and an old app (`shared`, `own`: its identifier) in each folder."""
        home, system = self.fresh_places()
        self.write_core(home / ".local/bin/h0x-core", "h0x-core 0.1.31")
        paths = system / "HyperOx.app", home / "Applications/HyperOx.app"
        for path, identifier in zip(paths, (shared, own)):
            if identifier:
                self.write_app(path, "old", identifier)
        return home, system, *paths

    def assert_opens(self, home, app):
        self.assertEqual(os.readlink(home / ".local/bin/h0x-ade"), str(app / "Contents/MacOS/HyperOx"))

    OURS = "tech.pavii.h0xade"

    def test_mac_installer_updates_the_app_where_it_is(self):
        for shared, own in ((None, None), (None, self.OURS), (self.OURS, None), (self.OURS, self.OURS)):
            with self.subTest(shared=shared, own=own):
                home, system, shared_app, own_app = self.mac_places(shared, own)
                result, *_ = self.install("Darwin", home, H0X_ADE_APPLICATIONS_DIR=str(system))
                self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
                app, other = (shared_app, own_app) if shared else (own_app, shared_app)
                self.assertEqual(self.app_marker(app), "new")
                self.assert_opens(home, app)
                self.assertEqual(self.app_marker(other), "old" if shared and own else None)
                self.assertEqual(str(other) in result.stdout, bool(shared and own), "a second copy is named")
                self.assertEqual(self.leftovers(system) + self.leftovers(home / "Applications"), [])

    def test_mac_installer_uses_the_home_folder_when_the_shared_app_is_not_writable(self):
        if os.geteuid() == 0:
            self.skipTest("root can write everything")
        for locked in ("folder", "app"):
            for own in (None, self.OURS):
                with self.subTest(locked=locked, own=own):
                    home, system, shared_app, own_app = self.mac_places(self.OURS, own)
                    path = system if locked == "folder" else shared_app
                    path.chmod(0o555)
                    try:
                        result, *_ = self.install("Darwin", home, H0X_ADE_APPLICATIONS_DIR=str(system))
                    finally:
                        path.chmod(0o755)
                    self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
                    self.assertEqual((self.app_marker(shared_app), self.app_marker(own_app)), ("old", "new"))
                    self.assert_opens(home, own_app)
                    self.assertIn(str(shared_app), result.stdout, "the second copy is named")

    def test_mac_installer_never_replaces_another_program_or_a_link(self):
        for kind in ("com.example.other", "tech.pavii.h0xade.beta", "techXpaviiXh0xade", "no plist", "a file", "link"):
            for folder in ("shared", "own"):
                with self.subTest(kind=kind, folder=folder):
                    home, system, shared_app, own_app = self.mac_places()
                    path = shared_app if folder == "shared" else own_app
                    path.parent.mkdir(exist_ok=True)
                    if kind == "link":
                        # Even to this very app.
                        path.symlink_to(self.write_app(home / "elsewhere/HyperOx.app", "old"), target_is_directory=True)
                    elif kind == "a file":
                        path.write_text("mine")
                    elif kind == "no plist":
                        path.mkdir()
                        (path / "mine").write_text("mine")
                    else:
                        self.write_app(path, "old", kind)
                    was = self.tree(path.parent, home)
                    result, *_ = self.install("Darwin", home, H0X_ADE_APPLICATIONS_DIR=str(system))
                    self.assertIn(str(path), result.stdout + result.stderr, "it is named")
                    now = self.tree(path.parent, home)
                    self.assertEqual({p: now.get(p) for p in was}, was)
                    if folder == "shared":
                        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
                        self.assertEqual(self.app_marker(own_app), "new")
                        self.assert_opens(home, own_app)
                    else:
                        self.assertEqual(result.returncode, 1, result.stdout + result.stderr)
                        self.assertEqual(now, was)

    def test_mac_installer_updates_the_shared_app_beside_another_program_in_the_home_folder(self):
        home, system, shared_app, own_app = self.mac_places(self.OURS, "com.example.other")
        result, *_ = self.install("Darwin", home, H0X_ADE_APPLICATIONS_DIR=str(system))
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertEqual((self.app_marker(shared_app), self.app_marker(own_app)), ("new", "old"))

    def swap_places(self):
        """(os, where the old app is) for each place the installer swaps an app in."""
        return (("Linux", "linux"), ("Darwin", "shared"), ("Darwin", "own"))

    def old_app(self, place):
        home, system = self.fresh_places()
        self.write_core(home / ".local/bin/h0x-core", "h0x-core 0.1.31")
        app = {"linux": home / ".local/share/h0x-ade", "shared": system / "HyperOx.app",
               "own": home / "Applications/HyperOx.app"}[place]
        return home, system, self.write_app(app, "old")

    def stub_mv(self, bring="", aside="", swap="", back=""):
        """`mv` with shell code before each step of the swap: bringing the new app
        beside the old one, moving the old one aside, the new one in, the old one back.
        `$go` does the move."""
        real = shutil.which("mv", path=os.environ["PATH"])
        self.stub("mv", f'''go() {{ "{real}" "$@"; }}
case "$1" in
  *.install-new*) {swap or ":"} ;;
  *.install-old*) {back or ":"} ;;
  *) case "$2" in
    *.install-new*) {bring or ":"} ;;
    *.install-old*) {aside or ":"} ;;
  esac ;;
esac
go "$@"''')

    def test_a_failed_or_interrupted_swap_leaves_a_whole_app_and_no_leftovers(self):
        half = 'mkdir -p "$2"; echo half > "$2/half"'
        for os_name, place in self.swap_places():
            for case, steps in {
                "half copied, then full": {"bring": f"{half}; exit 1"},
                "stopped while copying": {"bring": f"{half}; kill -TERM $PPID; exit 1"},
                "the old one is locked": {"aside": "exit 1"},
                "stopped between the moves": {"aside": 'go "$@"; kill -TERM $PPID; exit 0'},
                "hung up between the moves": {"aside": 'go "$@"; kill -HUP $PPID; exit 0'},
                "the new one does not go in": {"swap": "exit 1"},
            }.items():
                with self.subTest(place=place, case=case):
                    home, system, app = self.old_app(place)
                    self.stub_mv(**steps)
                    result, *_ = self.install(os_name, home, H0X_ADE_APPLICATIONS_DIR=str(system))
                    self.assertEqual(result.returncode, 1, result.stdout + result.stderr)
                    self.assertEqual(self.app_marker(app), "old")
                    self.assertFalse((app / "half").exists())
                    self.assertEqual(self.leftovers(app.parent), [])

    def test_the_next_run_repairs_a_swap_that_was_killed(self):
        half = 'mkdir -p "$2"; echo half > "$2/half"'
        for os_name, place in self.swap_places():
            for case, steps in {
                "while copying": {"bring": f"{half}; kill -9 $PPID; exit 1"},
                "between the moves": {"aside": 'go "$@"; kill -9 $PPID; exit 1'},
                "before cleaning up": {"swap": 'go "$@"; kill -9 $PPID; exit 1'},
            }.items():
                with self.subTest(place=place, case=case):
                    home, system, app = self.old_app(place)
                    self.stub_mv(**steps)
                    env = {"H0X_ADE_APPLICATIONS_DIR": str(system)}
                    result, *_ = self.install(os_name, home, **env)
                    self.assertNotIn(result.returncode, (0, 1), "it was killed")
                    self.assertNotEqual(self.leftovers(app.parent), [], "nothing was left half-done")
                    # The next run can't bring its own copy: an app is there all the same.
                    self.stub_mv(bring="exit 1")
                    result, *_ = self.install(os_name, home, **env)
                    self.assertEqual(result.returncode, 1, result.stdout + result.stderr)
                    self.assertEqual(self.app_marker(app), "new" if case == "before cleaning up" else "old")
                    (self.bin / "mv").unlink()
                    result, *_ = self.install(os_name, home, **env)
                    self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
                    self.assertEqual(self.app_marker(app), "new")
                    self.assertFalse((app / "half").exists())
                    self.assertEqual(self.leftovers(app.parent), [])

    def test_an_old_copy_that_cannot_be_removed_is_named(self):
        real = shutil.which("rm", path=os.environ["PATH"])
        for os_name, place in self.swap_places():
            with self.subTest(place=place):
                home, system, app = self.old_app(place)
                self.stub("rm", f'case "$2" in *.install-old*) [ ! -e "$2" ] || exit 1 ;; esac\n"{real}" "$@"')
                result, *_ = self.install(os_name, home, H0X_ADE_APPLICATIONS_DIR=str(system))
                self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
                self.assertEqual(self.app_marker(app), "new")
                (left,) = self.leftovers(app.parent)
                self.assertIn(str(app.parent / left), result.stdout)

    def test_installer_swaps_from_a_temp_folder_on_another_file_system(self):
        shm = Path("/dev/shm")
        if not shm.is_dir() or shm.stat().st_dev == self.bin.stat().st_dev:
            self.skipTest("no second file system here")
        other = tempfile.TemporaryDirectory(dir=shm)
        self.addCleanup(other.cleanup)
        for os_name, place in self.swap_places():
            with self.subTest(place=place):
                home, system, app = self.old_app(place)
                result, *_ = self.install(os_name, home, TMPDIR=other.name, H0X_ADE_APPLICATIONS_DIR=str(system))
                self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
                self.assertEqual(self.app_marker(app), "new")
                self.assertEqual(self.leftovers(app.parent), [])
                self.assertEqual(list(Path(other.name).iterdir()), [], "the temp folder is cleaned up")

    def program(self, path, body):
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text("#!/bin/sh\n" + body + "\n")
        path.chmod(0o755)
        return path

    def text(self, path, content="mine"):
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(content)
        return path

    def fake_core(self, path):
        """An h0x-core: `live-<session>` in the test folder is its `ls --json`, no such
        file is an empty list, `unreachable` and `core-stuck` make `ls` and `stop` fail.
        It reads its stdin, which under `curl | sh` would be the rest of the script."""
        return self.program(path, f'''cat > /dev/null
live="{self.bin}/live-${{H0X_CORE_SESSION:-default}}"
case "$1 ${{2-}}" in
  "--version ") echo "h0x-core 0.1.31" ;;
  "ls --json") [ ! -e "{self.bin}/unreachable" ] || exit 1
    if [ -e "$live" ]; then cat "$live"; else echo '{{"terminals": []}}'; fi ;;
  "ls ") echo "t1  make test" ;;
  "server stop") echo "core stop $H0X_CORE_SESSION" >> "{self.bin}/events"; [ ! -e "{self.bin}/core-stuck" ] ;;
  *) exit 2 ;;
esac''')

    def fake_h0x(self, path):
        return self.program(path, f'''cat > /dev/null
case "$1 ${{2-}}" in
  "--version ") echo "h0x 0.9.9" ;;
  "session list") cat "{self.bin}/h0x-sessions" 2>/dev/null || echo '{{"sessions": []}}' ;;
  "session stop") echo "h0x stop $3" >> "{self.bin}/events" ;;
  *) exit 2 ;;
esac''')

    def fake_app(self, path):
        """The app's program: open while `open` exists; quits when asked, unless `app-stuck`."""
        return self.program(path, f'''cat > /dev/null
case "$1 ${{2-}}" in
  "status ") [ -e "{self.bin}/open" ] ;;
  "do app.quit") echo "app quit" >> "{self.bin}/events"; [ -e "{self.bin}/app-stuck" ] || rm -f "{self.bin}/open" ;;
  *) echo "the app opened" >> "{self.bin}/events" ;;
esac''')

    SWITCHES = ("events", "open", "app-stuck", "core-stuck", "unreachable", "h0x-sessions", "live-default", "live-work", "asked")

    def old_copy(self, folder, *names):
        """What an update keeps beside the app: the files of an earlier version."""
        for name in names:
            self.text(folder / name, "<key>CFBundleIdentifier</key><string>tech.pavii.h0xade</string>" if name.endswith(".plist") else "an earlier version")
        return folder

    def installed_everything(self, os_name):
        """A home with all that is ours, its data, and other people's things beside it.
        Returns the home, the /Applications, what is ours, and the five data folders."""
        home, system = self.fresh_places()
        for name in self.SWITCHES:
            (self.bin / name).unlink(missing_ok=True)
        bin_dir, share, config = home / ".local/bin", home / ".local/share", home / ".config"
        if os_name == "Darwin":
            apps = [system / "HyperOx.app", home / "Applications/HyperOx.app"]
            for app in apps:
                self.write_app(app, "")
                self.fake_app(app / "Contents/MacOS/HyperOx")
            ours = apps + [self.old_copy(app.with_name(app.name + suffix), "Contents/Info.plist", "Contents/MacOS/HyperOx") for app in apps
                           for suffix in (".previous.noindex", ".download.noindex", ".install-old.noindex")]
            ours.append(self.text(home / "Library/LaunchAgents/tech.pavii.h0xade.plist",
                                  "<key>Label</key><string>tech.pavii.h0xade</string>"))
            target = apps[0] / "Contents/MacOS/HyperOx"
            self.text(system / "HyperOx Notes.app/Contents/Info.plist")
            self.text(home / "Library/LaunchAgents/com.example.other.plist")
        else:
            app = self.write_app(share / "h0x-ade", "")
            self.fake_app(app / "h0x-ade")
            ours = [app] + [self.old_copy(share / f"h0x-ade{suffix}", "h0x-ade", "h0x-voice", "h0x-ade.svg", "LICENSE", "THIRD-PARTY-NOTICES")
                            for suffix in (".previous", ".download", ".install-old", ".failed-1")]
            ours += [
                self.text(share / "h0x-ade.new.json"),
                self.text(share / "applications/h0x-ade.desktop", f"[Desktop Entry]\nExec={bin_dir}/h0x-ade\n"),
                self.text(share / "icons/hicolor/scalable/apps/h0x-ade.svg"),
                self.text(config / "autostart/hyperox.desktop", f'[Desktop Entry]\nExec="{app}/h0x-ade"\n'),
            ]
            target = app / "h0x-ade"
            self.text(share / "h0x-ade-notes/mine")
            self.text(share / "applications/other.desktop")
            self.text(config / "autostart/other.desktop")
        bin_dir.mkdir(parents=True, exist_ok=True)
        (bin_dir / "h0x-ade").symlink_to(target)
        self.text(bin_dir / "h0x-core-tools/h0x-wt")
        self.fake_core(bin_dir / "previous/h0x-core")
        ours += [bin_dir / "h0x-ade", bin_dir / "h0x-core-tools", bin_dir / "previous",
                 self.text(bin_dir / "last-good.json", '{"version":"0.1.31"}'),
                 self.fake_h0x(bin_dir / "h0x"), self.fake_core(bin_dir / "h0x-core")]
        data = [config / "h0x-ade", config / "h0x-core", home / ".local/state/h0x-core", config / "h0x", home / ".local/state/h0x"]
        self.text(data[0] / "accounts.json", '{"accounts": [{"uid": "u1"}, {"uid": "u2"}]}')
        self.text(data[1] / "config.toml", "a = 1")
        for session in ("default", "work"):
            self.text(data[2] / session / "history", f"history of {session}\r\n\0")
        self.text(data[3] / "config.toml", "b = 2")
        self.text(data[4] / "session.json", "{}")
        for other in (".claude/settings.json", ".safeagents/rules.json", ".config/herdr-app/settings.json",
                      ".local/bin/uv", ".local/bin/herdr-core", "Library/Application Support/h0x-ADE/config.json"):
            self.text(home / other)
        return home, system, ours, data

    def uninstall(self, os_name, home, system, *options, answer=None, option="--uninstall", path="", cwd=ROOT, **extra):
        """Runs install.sh --uninstall as `curl | sh -s --` does: the script is its stdin.
        `answer` is what is typed at each question; None: there is no terminal. Returns
        the result, the questions, and what the programs were told, in order."""
        for tool in ("lsregister", "update-desktop-database", "gtk-update-icon-cache", "dbus-send", "sleep"):
            self.stub(tool, "exit 0")
        self.stub("curl", 'echo "unexpected download" >&2; exit 97')
        script = (ROOT / "distribution/install.sh").read_text()
        script = re.sub(r"/System/Library/\S*/lsregister", lambda _: f'"{self.bin}/lsregister"', script)
        # A stand-in for the terminal: no test may wait for a person.
        keys, asked = self.bin / "no-terminal/keys", self.bin / "no-terminal/asked"
        if answer is not None:
            keys, asked = self.text(self.bin / "keys", answer + "\n"), self.bin / "asked"
        script = script.replace("</dev/tty", f'<"{keys}"').replace(">/dev/tty", f'>>"{asked}"')
        self.assertNotIn("/dev/tty", script)
        env = {k: v for k, v in os.environ.items() if not k.startswith(("H0X_", "XDG_"))}
        env.update(PATH=f"{self.bin}:{path}{os.environ['PATH']}", TEST_OS=os_name, TEST_ARCH="arm64" if os_name == "Darwin" else "x86_64",
                   HOME=str(home), H0X_ADE_APPLICATIONS_DIR=str(system), **extra)
        arguments = [option] if option else []
        result = self.run_installer(["sh", "-s", "--", *arguments, *options], env, input=script, cwd=cwd)
        read = lambda p: p.read_text() if p.exists() else ""
        return result, read(self.bin / "asked"), read(self.bin / "events").splitlines()

    def without(self, tree, paths):
        """`tree` less `paths` and everything in them."""
        gone = [str(p) for p in paths]
        return {k: v for k, v in tree.items() if not any(k == g or k.startswith(g + os.sep) for g in gone)}

    def test_uninstall_removes_what_is_ours_and_nothing_else_and_can_be_repeated(self):
        for os_name in ("Linux", "Darwin"):
            with self.subTest(os=os_name):
                home, system, ours, data = self.installed_everything(os_name)
                before = self.tree(home, system)
                result, asked, _ = self.uninstall(os_name, home, system)
                self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
                self.assertEqual(asked, "", "nothing runs, so nothing is asked")
                after = self.tree(home, system)
                self.assertEqual(after, self.without(before, ours))
                for folder in data:
                    self.assertIn(str(folder), result.stdout, "what is kept is named in full")
                result, *_ = self.uninstall(os_name, home, system)
                self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
                self.assertEqual(self.tree(home, system), after)

    def test_uninstall_finishes_one_that_stopped_half_way(self):
        for os_name in ("Linux", "Darwin"):
            # The core's program goes last, so all but it can be gone already.
            for n in range(len(self.installed_everything(os_name)[2]) - 1):
                home, system, ours, _ = self.installed_everything(os_name)
                missing = ours[n]
                if missing.name == "h0x-ade.desktop":
                    continue
                with self.subTest(os=os_name, missing=str(missing.relative_to(home.parent))):
                    before = self.tree(home, system)
                    shutil.rmtree(missing) if missing.is_dir() and not missing.is_symlink() else missing.unlink()
                    result, *_ = self.uninstall(os_name, home, system)
                    self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
                    self.assertEqual(self.tree(home, system), self.without(before, ours))

    LIVE = '{"terminals": [{"address": "t1", "title": "make"}, {"address": "mac/t1"}]}'
    H0X_LIVE = '{\n "sessions": [\n {"name": "side", "running": true},\n {"name": "old", "running": false}\n ]\n}'

    def test_uninstall_asks_before_it_ends_running_terminals(self):
        for running, file, content, stopped in (
            ("core", "live-work", self.LIVE, "core stop work"),
            ("core that does not answer", "unreachable", "", "core stop work"),
            ("h0x", "h0x-sessions", self.H0X_LIVE, "h0x stop side"),
        ):
            for options, answer, goes_on in (((), None, False), ((), "", False), ((), "n", False), ((), "yesterday", False),
                                             ((), "y", True), ((), "yes", True), (("--yes",), None, True)):
                with self.subTest(running=running, options=options, answer=answer):
                    home, system, ours, _ = self.installed_everything("Linux")
                    self.text(self.bin / file, content)
                    before = self.tree(home, system)
                    result, asked, events = self.uninstall("Linux", home, system, *options, answer=answer)
                    self.assertIn("side" if running == "h0x" else "work", result.stdout, "what runs is listed")
                    self.assertEqual(bool(asked), answer is not None)
                    if goes_on:
                        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
                        self.assertIn(stopped, events)
                        self.assertNotIn("h0x stop old", events)
                        self.assertEqual(self.tree(home, system), self.without(before, ours))
                    else:
                        self.assertNotEqual(result.returncode, 0)
                        self.assertIn("nothing was removed", result.stderr)
                        self.assertEqual(events, [])
                        self.assertEqual(self.tree(home, system), before)

    def test_uninstall_does_not_take_an_h0x_that_does_not_answer_for_a_stopped_one(self):
        home, system, *_ = self.installed_everything("Linux")
        h0x = self.program(home / ".local/bin/h0x", '[ "$1" = --version ] && echo "h0x 0.9.9"')
        result, *_ = self.uninstall("Linux", home, system)
        self.assertNotEqual(result.returncode, 0, "its sessions may be running")
        self.assertTrue(h0x.exists())

    def test_uninstall_does_not_ask_about_terminals_on_other_machines(self):
        home, system, *_ = self.installed_everything("Linux")
        self.text(self.bin / "live-default", '{"terminals": [{"address": "mac/t1"}, {"address": "box/t2"}]}')
        result, *_ = self.uninstall("Linux", home, system)
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)

    def test_uninstall_removes_data_only_after_a_typed_yes(self):
        # --yes answers the question about running terminals, never this one.
        for options, answer, removed in ((("--remove-data",), "yes", True), (("--remove-data",), "y", False),
                                         (("--remove-data",), "YES", False), (("--remove-data",), "", False),
                                         (("--remove-data", "--yes"), "no", False), (("--yes",), "yes", False)):
            with self.subTest(options=options, answer=answer):
                home, system, ours, data = self.installed_everything("Linux")
                before = self.tree(home, system)
                result, asked, _ = self.uninstall("Linux", home, system, *options, answer=answer)
                self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
                self.assertEqual("Type yes" in asked, "--remove-data" in options)
                self.assertEqual(self.tree(home, system), self.without(before, ours + (data if removed else [])))
                for folder in data:
                    self.assertRegex(result.stdout, re.escape(str(folder)) + r" \(\s*[\d.,]+\w*\)", "listed with its size")
                for account in ("u1", "u2"):
                    self.assertEqual(f"account.{account}" in result.stdout, "--remove-data" in options, "the sign-ins that stay are named")

    def test_uninstall_removes_nothing_when_it_cannot_ask_about_the_data(self):
        for options in (("--remove-data",), ("--remove-data", "--yes")):
            with self.subTest(options=options):
                home, system, *_ = self.installed_everything("Linux")
                before = self.tree(home, system)
                result, _, events = self.uninstall("Linux", home, system, *options)
                self.assertNotEqual(result.returncode, 0)
                self.assertEqual((self.tree(home, system), events), (before, []))

    def test_uninstall_quits_an_open_app_first(self):
        for os_name in ("Linux", "Darwin"):
            for stuck in (False, True):
                with self.subTest(os=os_name, stuck=stuck):
                    home, system, ours, _ = self.installed_everything(os_name)
                    self.text(self.bin / "open")
                    if stuck:
                        self.text(self.bin / "app-stuck")
                    before = self.tree(home, system)
                    result, _, events = self.uninstall(os_name, home, system)
                    self.assertEqual(events[0], "app quit", "before the core stops: the app would start it again")
                    self.assertNotIn("the app opened", events)
                    if stuck:
                        self.assertNotEqual(result.returncode, 0)
                        self.assertEqual(self.tree(home, system), before)
                        self.assertFalse([e for e in events if "stop" in e], "the terminals keep running")
                    else:
                        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
                        self.assertEqual(self.tree(home, system), self.without(before, ours))

    def test_uninstall_leaves_other_peoples_things_with_our_names(self):
        def link(path, home):
            path.symlink_to(self.fake_core(home / f"packages/{path.name}"))

        def linked_folder(path, home):
            path.symlink_to(self.write_app(home / f"elsewhere/{path.name}", "old"), target_is_directory=True)

        cases = (
            ("Darwin", "/HyperOx.app", lambda p, h: self.write_app(p, "old", "com.example.other")),
            ("Darwin", "/HyperOx.app", linked_folder),
            ("Darwin", "Applications/HyperOx.app", lambda p, h: self.write_app(p, "old", "tech.pavii.h0xade.beta")),
            ("Darwin", "Applications/HyperOx.app", linked_folder),
            ("Darwin", "Library/LaunchAgents/tech.pavii.h0xade.plist", lambda p, h: self.text(p, "<string>com.example.other</string>")),
            ("Linux", ".local/share/h0x-ade", linked_folder),
            # The old Electron h0x-ADE, and a folder of the person's own.
            ("Linux", ".local/share/h0x-ade", lambda p, h: (self.write_app(p, "old"), self.text(p / "resources/app.asar"))),
            ("Linux", ".local/share/h0x-ade", lambda p, h: self.text(p / "mine")),
            ("Linux", ".local/share/applications/h0x-ade.desktop", lambda p, h: self.text(p, "Exec=/usr/bin/other\n")),
            ("Linux", ".config/autostart/hyperox.desktop", lambda p, h: self.text(p, 'Exec="/usr/bin/other"\n')),
            ("Linux", ".local/bin/h0x-ade", lambda p, h: self.program(p, "echo mine")),
            ("Linux", ".local/bin/h0x-core", link),
            ("Linux", ".local/bin/h0x-core", lambda p, h: self.program(p, "echo other 1.0")),
            ("Linux", ".local/bin/h0x", link),
            ("Linux", ".local/bin/h0x", lambda p, h: self.program(p, "echo h0x-core 1.0")),
            ("Linux", ".local/bin/last-good.json", lambda p, h: self.text(p, "mine")),
        )
        for n, (os_name, name, make) in enumerate(cases):
            with self.subTest(case=n, os=os_name, name=name):
                home, system, *_ = self.installed_everything(os_name)
                path = system / name[1:] if name.startswith("/") else home / name
                shutil.rmtree(path) if path.is_dir() and not path.is_symlink() else path.unlink()
                make(path, home)
                before = self.tree(home, system)
                mine = {k: v for k, v in before.items() if k == str(path) or k.startswith(str(path) + os.sep) or "packages" in k or "elsewhere" in k}
                result, *_ = self.uninstall(os_name, home, system)
                self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
                after = self.tree(home, system)
                self.assertEqual({k: after.get(k, "removed") for k in mine}, mine)

    def test_uninstall_keeps_a_file_someone_put_in_the_cores_previous_folder(self):
        home, system, *_ = self.installed_everything("Linux")
        mine = self.text(home / ".local/bin/previous/mine")
        result, *_ = self.uninstall("Linux", home, system)
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertEqual([p.name for p in mine.parent.iterdir()], ["mine"])
        self.assertIn(str(mine.parent), result.stdout)

    def test_uninstall_leaves_a_package_managers_core_and_its_data(self):
        home, system, ours, data = self.installed_everything("Linux")
        (home / ".local/bin/h0x-core").unlink()
        package = self.fake_core(home.parent / "packages/h0x-core")
        before = self.tree(home, package.parent)
        result, *_ = self.uninstall("Linux", home, system, "--remove-data", answer="yes", path=f"{package.parent}:")
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        after = self.tree(home, package.parent)
        kept = [str(package), str(data[1] / "config.toml"), str(data[2] / "work/history")]
        self.assertEqual({k: after.get(k) for k in kept}, {k: before[k] for k in kept})
        self.assertFalse(data[0].exists())

    def test_uninstall_says_what_it_could_not_remove_and_fails(self):
        real = shutil.which("rm", path=os.environ["PATH"])
        for os_name, name in (("Linux", "hyperox.desktop"), ("Darwin", "HyperOx.app"), ("Linux", "h0x-core")):
            with self.subTest(os=os_name, name=name):
                home, system, ours, _ = self.installed_everything(os_name)
                locked = [p for p in ours if p.name == name]
                before = self.tree(home, system)
                self.stub("rm", f'[ "$1" != -rf ] || case "$2" in */{name}) exit 1 ;; esac\n"{real}" "$@"')
                result, *_ = self.uninstall(os_name, home, system)
                self.assertNotEqual(result.returncode, 0)
                self.assertNotIn("Hyper-0x is uninstalled", result.stdout)
                for path in locked:
                    self.assertIn(str(path), result.stderr)
                link = [home / ".local/bin/h0x-ade"] if name == "HyperOx.app" else []
                rest = [p for p in ours if p not in locked + link]
                self.assertEqual(self.tree(home, system), self.without(before, rest), "the rest is removed")

    def test_uninstall_keeps_a_core_that_does_not_stop(self):
        home, system, ours, data = self.installed_everything("Linux")
        self.text(self.bin / "core-stuck")
        before = self.tree(home, system)
        result, *_ = self.uninstall("Linux", home, system, "--remove-data", answer="yes")
        self.assertNotEqual(result.returncode, 0)
        after = self.tree(home, system)
        for path in ("h0x-core", "h0x-core-tools/h0x-wt", "previous/h0x-core"):
            self.assertEqual(after.get(str(home / ".local/bin" / path)), before[str(home / ".local/bin" / path)])
        self.assertTrue((data[2] / "work/history").exists(), "a running core's state stays")

    # A person's own things in an app folder: a name like an option, a hidden one, a
    # folder with one of our file names, and one beside our programs' names.
    YOURS = {"notes.txt": "mine", ".hidden": "mine too", "..odd": "odd", "-rf": "not an option", "h0x-ade.conf": "a = 1",
             "h0x-voice/take 1.wav": "la", "my folder/deep/a b.txt": "deep\r\n\0"}

    def put_yours(self, folder, tag=""):
        """Puts them in `folder`; `tag` tells one folder's from another's."""
        for name, content in self.YOURS.items():
            if (folder / name.split("/")[0]).is_file():
                (folder / name.split("/")[0]).unlink()
            self.text(folder / name, content + tag)

    def yours_in(self, folder):
        return {p.relative_to(folder).as_posix(): p.read_bytes().decode() for p in folder.rglob("*") if p.is_file()}

    def test_a_reinstall_moves_your_files_out_of_the_app_folder_and_names_the_place(self):
        home, system, app = self.old_app("linux")
        self.put_yours(app)
        self.text(app / ".directory", "a file manager's")
        # Two names are taken, one by a link to nothing.
        taken = self.text(app.with_name("h0x-ade.your-files") / "notes.txt", "from before")
        app.with_name("h0x-ade.your-files-2").symlink_to(home / "nothing")
        result, *_ = self.install("Linux", home)
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertEqual(self.app_marker(app), "new")
        self.assertEqual(sorted(p.name for p in app.iterdir()), ["h0x-ade", "h0x-ade.svg"])
        place = app.with_name("h0x-ade.your-files-3")
        self.assertEqual(self.yours_in(place), self.YOURS)
        self.assertIn(str(place), result.stdout)
        self.assertEqual(taken.read_text(), "from before")
        self.assertEqual(self.leftovers(app.parent), [])

    def test_a_reinstall_makes_no_folder_for_a_file_managers_own_files(self):
        home, system, app = self.old_app("linux")
        for name in ("desktop.ini", "Thumbs.db", ".directory"):
            self.text(app / name)
        result, *_ = self.install("Linux", home)
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertEqual(self.app_marker(app), "new")
        self.assertEqual([p.name for p in app.parent.iterdir() if "your-files" in p.name], [])

    def test_a_reinstall_stops_before_it_replaces_anything_when_your_file_cannot_move(self):
        real = shutil.which("mv", path=os.environ["PATH"])
        # The first one that moves (nothing is moved yet) and the last.
        for locked in ("h0x-voice", "..odd"):
            with self.subTest(locked=locked):
                home, system, app = self.old_app("linux")
                self.put_yours(app)
                self.stub("mv", f'case "$1" in */{locked}) echo "mv: denied" >&2; exit 1 ;; esac\n"{real}" "$@"')
                result, *_ = self.install("Linux", home)
                self.assertEqual(result.returncode, 1, result.stdout + result.stderr)
                self.assertIn("nothing was replaced", result.stderr)
                self.assertEqual(self.app_marker(app), "old")
                self.assertTrue((app / "h0x-ade.svg").exists())
                self.assertEqual(self.leftovers(app.parent), [])
                places = [p for p in app.parent.iterdir() if "your-files" in p.name]
                found = {k: v for folder in [app, *places] for k, v in self.yours_in(folder).items()}
                self.assertEqual({k: found.get(k) for k in self.YOURS}, self.YOURS, "nothing is lost")
                for place in places:
                    self.assertIn(str(place), result.stdout + result.stderr, "files that moved are named")
                # Once it can move, the next run finishes.
                (self.bin / "mv").unlink()
                result, *_ = self.install("Linux", home)
                self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
                self.assertEqual(self.app_marker(app), "new")
                found = {k: v for p in app.parent.iterdir() if "your-files" in p.name for k, v in self.yours_in(p).items()}
                self.assertEqual(found, self.YOURS)

    def test_a_mac_reinstall_takes_nothing_out_of_the_signed_bundle(self):
        for place in ("own", "shared"):
            with self.subTest(place=place):
                home, system, app = self.old_app(place)
                result, *_ = self.install("Darwin", home, H0X_ADE_APPLICATIONS_DIR=str(system))
                self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
                self.assertEqual(self.app_marker(app), "new")
                self.assertEqual([p.name for p in app.parent.iterdir()], ["HyperOx.app"])

    def test_uninstall_moves_your_files_out_of_the_app_and_its_old_copies(self):
        # An old copy without its icon is one too: a removal can have stopped half way.
        for icon in (True, False):
            with self.subTest(icon=icon):
                home, system, ours, _ = self.installed_everything("Linux")
                share = home / ".local/share"
                before = self.tree(home, system)
                copies = ["h0x-ade", "h0x-ade.previous", "h0x-ade.install-old", "h0x-ade.failed-1"]
                for copy in copies:
                    self.put_yours(share / copy, copy)
                    if not icon and copy != "h0x-ade":
                        (share / copy / "h0x-ade.svg").unlink()
                result, *_ = self.uninstall("Linux", home, system)
                self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
                places = [p for p in share.iterdir() if "your-files" in p.name]
                self.assertEqual(sorted(sorted(self.yours_in(p).items()) for p in places),
                                 sorted(sorted((k, v + copy) for k, v in self.YOURS.items()) for copy in copies))
                for place in places:
                    self.assertIn(str(place), result.stdout)
                self.assertEqual(self.without(self.tree(home, system), places), self.without(before, ours))

    def test_uninstall_leaves_a_folder_your_file_cannot_move_out_of(self):
        real = shutil.which("mv", path=os.environ["PATH"])
        for copy in ("h0x-ade", "h0x-ade.previous", "h0x-ade.failed-1"):
            with self.subTest(copy=copy):
                home, system, *_ = self.installed_everything("Linux")
                folder = home / ".local/share" / copy
                mine = self.text(folder / "notes.txt")
                self.stub("mv", f'case "$1" in */notes.txt) exit 1 ;; esac\n"{real}" "$@"')
                result, *_ = self.uninstall("Linux", home, system)
                self.assertNotEqual(result.returncode, 0)
                self.assertNotIn("Hyper-0x is uninstalled", result.stdout)
                self.assertTrue(mine.exists(), "your file was removed")
                self.assertIn(f"left {folder} alone", result.stdout)
                self.assertEqual([p.name for p in folder.parent.iterdir() if "your-files" in p.name], [], "an empty folder stays")

    def test_uninstall_leaves_what_only_has_a_name_like_our_old_copies(self):
        for os_name, name in (("Darwin", "HyperOx.app.previous notes"), ("Darwin", "HyperOx.app.new-ideas"), ("Darwin", "HyperOx.app.install-guide"),
                              ("Linux", "h0x-ade.previous notes"), ("Linux", "h0x-ade.new-ideas"), ("Linux", "h0x-ade.your-files")):
            with self.subTest(os=os_name, name=name):
                home, system, *_ = self.installed_everything(os_name)
                mine = self.text((home / "Applications" if os_name == "Darwin" else home / ".local/share") / name / "mine")
                result, *_ = self.uninstall(os_name, home, system)
                self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
                self.assertTrue(mine.exists(), "a folder that is not ours was removed")

    def test_uninstall_leaves_a_link_or_a_file_where_an_old_copy_would_be(self):
        for kind in ("link", "file"):
            with self.subTest(kind=kind):
                home, system, *_ = self.installed_everything("Linux")
                copy = home / ".local/share/h0x-ade.previous"
                shutil.rmtree(copy)
                if kind == "link":
                    copy.symlink_to(self.text(home / "elsewhere/mine").parent, target_is_directory=True)
                else:
                    self.text(copy)
                self.uninstall("Linux", home, system)
                self.assertTrue(copy.exists(), "it was removed")
                self.assertTrue(kind == "file" or (home / "elsewhere/mine").exists())

    def remove_data_guarded(self, home, system, options=(), cwd=None, **extra):
        """uninstall --remove-data, answered yes, where a wrong removal must not happen
        for real: `rm` only deletes in the test's folder and logs anything else."""
        log = self.bin / "outside"
        log.unlink(missing_ok=True)
        real = shutil.which("rm", path=os.environ["PATH"])
        self.stub("rm", f'''for a; do case $a in -rf | -f | "{self.bin}"/*) ;; *) echo "$a" >> "{log}"; exit 1 ;; esac; done
"{real}" "$@"''')
        self.stub("du", 'printf "4.0K\\t%s\\n" "$2"')
        result, *_ = self.uninstall("Linux", home, system, "--remove-data", *options, answer="yes", cwd=cwd or self.bin, **extra)
        self.assertFalse(log.exists(), f"tried to remove {log.read_text() if log.exists() else ''}")
        return result

    def test_uninstall_leaves_a_data_folder_that_cannot_be_ours(self):
        # The folder's name is told by a function: (home) -> what H0X_ADE_HOME says, the folder it is.
        cases = {
            "the root": lambda h: ("/", None),
            "the root, twice": lambda h: ("//", None),
            "the home folder": lambda h: (str(h), h),
            "the home folder, a slash after it": lambda h: (f"{h}/", h),
            "the home folder, the long way": lambda h: (str(h / "sub" / ".."), h),
            "a parent of the home folder": lambda h: (str(h.parent), h.parent),
            "a relative path": lambda h: ("data", h.parent / "data"),
            "a relative path with dots": lambda h: ("./data", h.parent / "data"),
            "a link": lambda h: (str(h.parent / "link"), h.parent / "data"),
        }
        for name, where in cases.items():
            with self.subTest(name=name):
                home, system, *_ = self.installed_everything("Linux")
                (home / "sub").mkdir()
                # All have our file in them: that is not enough.
                self.text(home.parent / "data/signin-done")
                self.text(home / "signin-done")
                self.text(home.parent / "signin-done")
                (home.parent / "link").symlink_to(home.parent / "data", target_is_directory=True)
                value, folder = where(home)
                before = self.tree(folder) if folder and folder.name == "data" else {}
                result = self.remove_data_guarded(home, system, cwd=home.parent, H0X_ADE_HOME=value)
                self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
                said = [line for line in result.stdout.splitlines() if line.startswith("h0x-ade: left ") and " alone: " in line]
                self.assertEqual(len(said), 1, result.stdout)
                if folder and folder.name != "data":
                    self.assertIn(str(folder), said[0])
                elif value.startswith("/") and not folder:
                    self.assertIn(f"left {value} alone", said[0])
                for kept in (home / "signin-done", home.parent / "signin-done", home / ".claude/settings.json", home.parent / "link/signin-done"):
                    self.assertTrue(kept.exists(), kept)
                if before:
                    self.assertEqual(self.tree(folder), before)

    def test_uninstall_never_removes_the_data_folder_a_variable_names(self):
        # Our files in it prove nothing about the others: H0X_ADE_HOME can be ~/Documents.
        for content in ((), ("config.toml", "notes.txt"), ("signin-done", "accounts.json", "update-state.json"), ("signin-done", "notes.txt")):
            with self.subTest(content=content):
                home, system, _, data = self.installed_everything("Linux")
                chosen = home.parent / "chosen"
                chosen.mkdir()
                for name in content:
                    self.text(chosen / name)
                before = self.tree(chosen)
                result = self.remove_data_guarded(home, system, H0X_ADE_HOME=str(chosen))
                self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
                self.assertTrue(chosen.is_dir(), "it was removed")
                self.assertEqual(self.tree(chosen), before)
                self.assertIn(f"left {chosen} alone: you chose this folder", result.stdout)
                self.assertTrue(data[0].exists(), "the default folder is not the one in use")
                self.assertFalse(data[2].exists(), "the others go as before")

    def test_uninstall_removes_only_our_own_folders_under_an_xdg_variable(self):
        ours = ("config/h0x-ade", "config/h0x-core", "state/h0x-core", "config/h0x", "state/h0x")
        for relative in (False, True):
            with self.subTest(relative=relative):
                home, system, *_ = self.installed_everything("Linux")
                xdg = home.parent / "xdg"
                for folder in ours:
                    self.text(xdg / folder / "notes")
                for other in ("config/notes", "config/h0x-notes/notes", "state/other/notes"):
                    self.text(xdg / other)
                before = self.tree(xdg)
                at = Path("xdg") if relative else xdg
                result = self.remove_data_guarded(home, system, cwd=home.parent, XDG_CONFIG_HOME=str(at / "config"), XDG_STATE_HOME=str(at / "state"))
                self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
                self.assertEqual(self.tree(xdg), before if relative else self.without(before, [xdg / f for f in ours]))
                self.assertEqual(result.stdout.count("alone: it is not a full path"), len(ours) if relative else 0)

    def test_uninstall_never_removes_a_folder_that_holds_the_home_folder(self):
        # The home folder is <places>/h0x/me and XDG_CONFIG_HOME is <places>: its h0x is not ours.
        home, system, *_ = self.installed_everything("Linux")
        moved = home.parent / "h0x/me"
        moved.parent.mkdir()
        home.rename(moved)
        self.text(moved / "notes")
        result = self.remove_data_guarded(moved, system, XDG_CONFIG_HOME=str(home.parent))
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertTrue((moved / "notes").exists(), "the home folder was removed")
        self.assertIn(f"left {moved.parent} alone: it is your home folder or holds it", result.stdout)

    def test_uninstall_leaves_a_default_data_folder_that_is_a_link(self):
        for n in range(5):
            home, system, _, data = self.installed_everything("Linux")
            with self.subTest(folder=str(data[n].relative_to(home))):
                real = home.parent / "elsewhere"
                data[n].rename(real)
                data[n].symlink_to(real, target_is_directory=True)
                before = self.tree(real)
                # An empty variable is one that is not set.
                result = self.remove_data_guarded(home, system, H0X_ADE_HOME="", XDG_CONFIG_HOME="", XDG_STATE_HOME="")
                self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
                self.assertTrue(data[n].is_symlink(), "the link was removed")
                self.assertEqual(self.tree(real), before)
                self.assertIn(f"left {data[n]} alone", result.stdout)
                self.assertEqual([d for i, d in enumerate(data) if i != n and d.exists()], [], "the others go as before")

    def test_uninstall_keeps_an_h0x_that_does_not_answer_or_stop_and_its_data(self):
        for case, body in {
            "does not answer": "exit 1",
            "does not stop": f'''case "$1 $2" in "session list") cat "{self.bin}/h0x-sessions" ;; *) exit 1 ;; esac''',
        }.items():
            with self.subTest(case=case):
                home, system, _, data = self.installed_everything("Linux")
                self.text(self.bin / "h0x-sessions", self.H0X_LIVE)
                h0x = self.program(home / ".local/bin/h0x", f'[ "$1" != --version ] || {{ echo "h0x 0.9.9"; exit 0; }}\n{body}')
                previous = self.text(home / ".local/bin/h0x.previous")
                kept = h0x, previous, data[3] / "config.toml", data[4] / "session.json"
                before = [p.read_bytes() for p in kept]
                result = self.remove_data_guarded(home, system, ("--yes",))
                self.assertNotEqual(result.returncode, 0)
                self.assertEqual([p.read_bytes() if p.exists() else "removed" for p in kept], before)
                self.assertIn("h0x didn't stop, so it is kept", result.stderr)
                self.assertIn("h0x's settings and state stay", result.stdout)
                self.assertFalse(data[0].exists(), "the app's own data goes as asked")

    def test_uninstall_from_inside_our_own_terminal_does_nothing(self):
        for name in ("H0X_TERMINAL_ID", "H0X_ENV"):
            with self.subTest(name=name):
                home, system, *_ = self.installed_everything("Linux")
                before = self.tree(home, system)
                result, _, events = self.uninstall("Linux", home, system, "--yes", **{name: "1"})
                self.assertNotEqual(result.returncode, 0)
                self.assertEqual((self.tree(home, system), events), (before, []))

    def test_a_wrong_option_installs_and_removes_nothing(self):
        for options in (("--uninstal",), ("uninstall",), ("-u",), ("",), ("--uninstall", "--bogus"), ("--bogus", "--uninstall"),
                        ("--remove-data",), ("--yes",), ("--uninstall --yes",), ("--help",)):
            with self.subTest(options=options):
                home, system, *_ = self.installed_everything("Linux")
                before = self.tree(home, system)
                result, _, events = self.uninstall("Linux", home, system, *options, option="")
                self.assertEqual(result.returncode, 0 if options == ("--help",) else 2, result.stdout + result.stderr)
                self.assertNotIn("unexpected download", result.stderr)
                self.assertEqual((self.tree(home, system), events), (before, []))

    def test_an_install_after_an_uninstall_finds_the_old_files_untouched(self):
        for os_name in ("Linux", "Darwin"):
            with self.subTest(os=os_name):
                home, system, _, data = self.installed_everything(os_name)
                before = self.tree(*data)
                result, *_ = self.uninstall(os_name, home, system)
                self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
                result, *_ = self.install(os_name, home, H0X_ADE_APPLICATIONS_DIR=str(system))
                self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
                self.assertEqual(self.tree(*data), before)

    def test_the_windows_installer_checks_run_only_on_a_ci_runner(self):
        # They install and uninstall for the real user, so a person's PC must refuse them.
        text = (ROOT / "scripts/test-uninstall-windows.ps1").read_text(encoding="utf-8")
        first = next(l for l in text.splitlines() if l and not l.startswith("#"))
        self.assertEqual(first, 'if ($env:GITHUB_ACTIONS -ne "true") { throw "This changes the real user\'s PATH, registry and programs: it only runs on a CI runner." }')

    def test_intel_mac_package_stops_before_build(self):
        for args in ((), ("x86_64-apple-darwin",)):
            with self.subTest(args=args):
                result = self.run_script("scripts/package", "Darwin", "x86_64", *args)
                self.assertEqual(result.returncode, 1)
                self.assertIn("Intel Macs aren't supported; build from source", result.stderr)
                self.assertNotIn("unexpected build", result.stderr)

    def test_supported_installers_still_try_download(self):
        for os_name, arch in (("Darwin", "arm64"), ("Linux", "x86_64"), ("Linux", "aarch64")):
            with self.subTest(os=os_name, arch=arch):
                result = self.run_script("distribution/install.sh", os_name, arch)
                self.assertEqual(result.returncode, 1)
                self.assertIn("unexpected download", result.stderr)
                self.assertNotIn("Intel Macs", result.stderr)

    def test_packages_keep_full_notices_on_every_platform(self):
        checkout = self.bin / "checkout"
        for path in [
            "Cargo.toml", ".cargo/config.toml", "LICENSE", "THIRD-PARTY-NOTICES", "scripts/package",
            "assets/icons/h0x-ade-icon.svg", "assets/icons/h0x-ade.ico", "assets/icons/h0x-ade-notify.png", "assets/icons/HyperOx.icns",
        ]:
            destination = checkout / path
            destination.parent.mkdir(parents=True, exist_ok=True)
            shutil.copy2(ROOT / path, destination)
        sign = checkout / "scripts/mac-sign"
        sign.write_text("#!/bin/sh\nexit 0\n")
        sign.chmod(0o755)
        release = checkout / "target/release"
        release.mkdir(parents=True)
        for name in ("h0x-ade", "h0x-ade.exe", "h0x-voice", "h0x-voice.exe"):
            (release / name).write_bytes(b"test binary")
        self.stub("cargo", "exit 0")
        for os_name, arch, target, prefix, helper in (
            ("Linux", "x86_64", "linux-x86_64", "h0x-ade", "h0x-ade/h0x-voice"),
            ("Darwin", "arm64", "macos-aarch64", "HyperOx.app/Contents/Resources", "HyperOx.app/Contents/MacOS/h0x-voice"),
            ("MINGW64_NT", "x86_64", "windows-x86_64", "h0x-ade", "h0x-ade/h0x-voice.exe"),
        ):
            with self.subTest(target=target):
                result = self.run_script(checkout / "scripts/package", os_name, arch)
                self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
                with tarfile.open(checkout / f"dist/h0x-ade-{target}.tar.gz") as archive:
                    self.assertIn(helper, archive.getnames())
                    for name in ("LICENSE", "THIRD-PARTY-NOTICES"):
                        self.assertEqual(
                            archive.extractfile(f"{prefix}/{name}").read(),
                            (ROOT / name).read_bytes(),
                        )
        self.stub("cargo", 'echo "unexpected build" >&2; exit 97')
        for name in ("LICENSE", "THIRD-PARTY-NOTICES"):
            notice = checkout / name
            original = notice.read_bytes()
            for state in ("empty", "missing"):
                with self.subTest(notice=name, state=state):
                    if state == "empty":
                        notice.write_bytes(b"")
                    else:
                        notice.unlink()
                    result = self.run_script(checkout / "scripts/package", "Linux", "x86_64")
                    self.assertEqual(result.returncode, 1)
                    self.assertIn(f"{name} is missing or empty", result.stderr)
                    self.assertNotIn("unexpected build", result.stderr)
            notice.write_bytes(original)

    def test_supported_packages_still_try_build(self):
        for os_name, arch in (("Darwin", "arm64"), ("Linux", "x86_64"), ("Linux", "aarch64")):
            with self.subTest(os=os_name, arch=arch):
                result = self.run_script("scripts/package", os_name, arch)
                self.assertEqual(result.returncode, 97)
                self.assertIn("unexpected build", result.stderr)
                self.assertNotIn("Intel Macs", result.stderr)


if __name__ == "__main__":
    unittest.main()
