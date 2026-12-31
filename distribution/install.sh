#!/bin/sh
# Installs the Hyper-0x ADE app, and h0x-core if there's none or an old one:
#
#   curl -fsSL https://github.com/hyper-0x/h0x-ADE-Releases/releases/latest/download/install.sh | sh
#
# Linux: the app into ~/.local/share/h0x-ade, `h0x-ade` in ~/.local/bin,
# a launcher entry and icon. macOS: HyperOx.app into ~/Applications (or over
# the copy in /Applications, if that one is this app and you can write it),
# keeping its release signature intact (ad hoc for unsigned/dev builds). The
# core, with its own installer, into ~/.local/bin/h0x-core if none is there yet
# or the one there is older than this release needs (running terminals keep
# running); the app keeps it current after that. Running it again updates the app.
# The core is the version this release pins (core_min in its manifest), never
# "latest". The app download must carry the release key's signature (its
# .minisig); h0x-core checks it before anything downloaded is unpacked, as the
# core's own installer does (which, on a first install, trusts TLS to GitHub
# and the checksum, documented there). A core that is already there also checks
# the core installer's signature before it is run.
# H0X_ADE_RELEASES_URL (app) and H0X_CORE_RELEASES_URL (core) point elsewhere (tests),
# H0X_ADE_APPLICATIONS_DIR stands in for /Applications (tests).
#
# Uninstall: `... | sh -s -- --uninstall` (--help lists the options).
set -eu

uninstall= remove_data= yes=
for a; do
  case $a in
    --uninstall) uninstall=1 ;;
    --remove-data) remove_data=1 ;;
    --yes) yes=1 ;;
    --help | -h)
      cat <<'EOF'
Installs or updates the Hyper-0x ADE app and h0x-core.

  sh install.sh [--help]
  curl -fsSL <this script> | sh -s -- --uninstall [--remove-data] [--yes]

  --uninstall    remove the app, h0x-core and h0x; settings and sessions are kept
  --remove-data  with --uninstall: also remove those, after you type yes
  --yes          with --uninstall: end running terminals without asking
  --help         this text

A core installed with H0X_CORE_INSTALL_DIR, or h0x with H0X_INSTALL_DIR, is
found when the same variable is set.
EOF
      exit 0 ;;
    *) printf 'h0x-ade: unknown option %s (--help lists them); nothing was done.\n' "$a" >&2; exit 2 ;;
  esac
done
if [ -z "$uninstall" ] && [ -n "$remove_data$yes" ]; then
  printf 'h0x-ade: --remove-data and --yes only go with --uninstall; nothing was done.\n' >&2
  exit 2
fi

releases=${H0X_ADE_RELEASES_URL:-https://github.com/hyper-0x/h0x-ADE-Releases/releases}
core_releases=${H0X_CORE_RELEASES_URL:-https://github.com/hyper-0x/h0x-ADE-Core-Releases/releases}
bin="$HOME/.local/bin"
# https only, and the downloads on GitHub; a site set by H0X_ADE_RELEASES_URL
# or H0X_CORE_RELEASES_URL (tests: a local http one) is trusted as it is, unsigned.
proto='=https'
[ -n "${H0X_ADE_RELEASES_URL:-}" ] && proto='=https,http'
core_proto='=https'
[ -n "${H0X_CORE_RELEASES_URL:-}" ] && core_proto='=https,http'
# Said loudly: set in a profile and forgotten, either one turns a check off.
[ -n "$uninstall" ] || [ -z "${H0X_ADE_RELEASES_URL:-}" ] || printf 'h0x-ade: WARNING: H0X_ADE_RELEASES_URL is set: downloads from that site are NOT signature-checked (unset it for a normal install).\n' >&2
[ -n "$uninstall" ] || [ -z "${H0X_CORE_RELEASES_URL:-}" ] || printf 'h0x-ade: WARNING: H0X_CORE_RELEASES_URL is set: the core is downloaded from that site and its signature is NOT checked (unset it for a normal install).\n' >&2

say() { printf '%s\n' "$*"; }
fail() { say "h0x-ade: $*" >&2; exit 1; }
need() { command -v "$1" >/dev/null 2>&1 || fail "needs $1"; }
# This app's macOS bundle, by its identifier; never a link, never just the name.
ours() {
  [ -d "$1" ] && [ ! -L "$1" ] &&
    cat "$1/Contents/Info.plist" 2>/dev/null | tr -d ' \t\r\n' |
      grep -q '<key>CFBundleIdentifier</key><string>tech\.pavii\.h0xade</string>'
}

# keep_yours DIR APP: before an app folder is replaced or removed, what we did
# not put there (scripts/package packs our names) moves to a free
# APP.your-files (-2, -3 ...). 1 when something can't be moved.
keep_yours() {
  [ -d "$1" ] && [ ! -L "$1" ] || return 0
  [ -r "$1" ] && [ -x "$1" ] || return 1
  yours=
  for f in "$1"/* "$1"/.[!.]* "$1"/..?*; do
    [ -e "$f" ] || [ -L "$f" ] || continue
    case ${f##*/} in
      h0x-ade | h0x-voice | h0x-ade.svg | LICENSE | THIRD-PARTY-NOTICES)
        if [ -f "$f" ] && [ ! -L "$f" ]; then continue; fi ;;
      desktop.ini | Desktop.ini | Thumbs.db | .directory) continue ;;
    esac
    if [ -z "$yours" ]; then
      yours=$2.your-files n=1
      while [ -e "$yours" ] || [ -L "$yours" ]; do
        n=$((n + 1))
        yours=$2.your-files-$n
      done
      mkdir "$yours" || return 1
    fi
    mv "$f" "$yours/" || { rmdir "$yours" 2>/dev/null || say "h0x-ade: some of your files are in $yours."; return 1; }
  done
  [ -z "$yours" ] || say "h0x-ade: files that are not Hyper-0x ADE's were in $1; they are now in $yours."
}
case "$(uname -s)" in
  Linux) os=linux ;;
  Darwin) os=macos ;;
  MINGW* | MSYS* | CYGWIN*) fail "this installer is for Linux and macOS; on Windows, run this in PowerShell: irm $releases/latest/download/install.ps1 | iex" ;;
  *) fail "no build for $(uname -s)" ;;
esac

# Uninstall. Only what is ours is removed, by what it is and not only its name;
# anything already gone is no error. Programs get </dev/null: under `curl | sh`
# stdin is this script.
if [ -n "$uninstall" ]; then
  # Ending the terminals would end this script half way.
  [ -z "${H0X_TERMINAL_ID:-}${H0X_ENV:-}" ] || fail "run this from a terminal outside Hyper-0x and h0x: nothing was removed."
  can_ask() { ( : </dev/tty >/dev/tty ) 2>/dev/null; }
  ask() { printf '%s ' "$1" >/dev/tty; read -r reply </dev/tty || reply=; }
  [ -z "$remove_data" ] || can_ask || fail "--remove-data asks before it removes, and there is no terminal to ask on: nothing was removed."
  data=${XDG_DATA_HOME:-$HOME/.local/share}
  config=${XDG_CONFIG_HOME:-$HOME/.config}
  state=${XDG_STATE_HOME:-$HOME/.local/state}
  core_dir=${H0X_CORE_INSTALL_DIR:-$bin}
  h0x_dir=${H0X_INSTALL_DIR:-$bin}
  failed=
  # is_program FILE NAME: a real file (a link is a package manager's) that says it is NAME.
  is_program() {
    [ -f "$1" ] && [ ! -L "$1" ] && [ -x "$1" ] &&
      "$1" --version </dev/null 2>/dev/null | head -n 1 | grep -q "^$2 [0-9]"
  }
  gone() {
    for p; do
      [ -e "$p" ] || [ -L "$p" ] || continue
      if rm -rf "$p"; then say "removed $p"; else say "h0x-ade: could not remove $p" >&2; failed=1; fi
    done
  }
  left() { say "h0x-ade: left $1 alone: $2."; }

  core=
  for c in "$core_dir/h0x-core" "$bin/h0x-core"; do
    if is_program "$c" h0x-core; then core=$c; break; fi
  done
  h0x=
  for c in "$h0x_dir/h0x" "$bin/h0x"; do
    if is_program "$c" h0x; then h0x=$c; break; fi
  done

  # A core that stopped removed its socket (core.lock names it) and its holders'
  # are gone too: asking would only start it again.
  stopped() {
    sock=$(cat "$1/core.lock" 2>/dev/null) && [ -n "$sock" ] && [ ! -e "$sock" ] || return 1
    for held in "${sock%.sock}".holder.*; do [ ! -e "$held" ] || return 1; done
  }

  # What is running ends with this: listed, and asked about.
  live=0
  if [ -n "$core" ]; then
    for d in "$state/h0x-core"/*/; do
      [ -d "$d" ] || continue
      ! stopped "${d%/}" || continue
      session=${d%/}
      session=${session##*/}
      if list=$(H0X_CORE_SESSION="$session" "$core" ls --json </dev/null 2>/dev/null); then
        # Terminals on other machines (machine/t1) keep running.
        n=$(printf '%s' "$list" | grep -o '"address": *"[^"/]*"' | wc -l | tr -d ' ')
        [ "$n" -gt 0 ] || continue
        say "h0x-core session $session: $n running terminal(s):"
        H0X_CORE_SESSION="$session" "$core" ls </dev/null || true
      else
        n=1
        say "h0x-core session $session: could not ask it what is running."
      fi
      live=$((live + n))
    done
  fi
  h0x_sessions= h0x_unknown=
  if [ -n "$h0x" ]; then
    if list=$("$h0x" session list --json </dev/null 2>/dev/null); then
      h0x_sessions=$(printf '%s' "$list" | tr -d '\n ' | tr '{' '\n' |
        grep '"running":true' | sed -n 's/.*"name":"\([^"]*\)".*/\1/p') || h0x_sessions=
    else
      h0x_unknown=1
      say "h0x: could not ask it what is running."
      live=$((live + 1))
    fi
    for session in $h0x_sessions; do
      say "h0x session $session is running."
      live=$((live + 1))
    done
  fi
  if [ "$live" -gt 0 ] && [ -z "$yes" ]; then
    can_ask || fail "terminals are running and there is no terminal to ask on: nothing was removed. Close them, or add --yes to end them."
    ask "Uninstalling ends the $live running above. Go on? [y/N]"
    case $reply in y | Y | yes | YES) ;; *) fail "nothing was removed." ;; esac
  fi

  # An open app would start h0x-core again: it is asked to quit (20 s), or
  # nothing is removed. Only this app's own program is run.
  quit_app() {
    "$1" status </dev/null >/dev/null 2>&1 || return 0
    "$1" do app.quit </dev/null >/dev/null 2>&1 || true
    waited=0
    while "$1" status </dev/null >/dev/null 2>&1; do
      [ "$waited" -lt 20 ] || fail "Hyper-0x ADE is still open: quit it and run this again. Nothing was removed."
      sleep 1
      waited=$((waited + 1))
    done
  }
  if [ "$os" = linux ]; then
    if [ -f "$data/h0x-ade/h0x-ade.svg" ] && [ -x "$data/h0x-ade/h0x-ade" ]; then quit_app "$data/h0x-ade/h0x-ade"; fi
  else
    for app in "${H0X_ADE_APPLICATIONS_DIR:-/Applications}/HyperOx.app" "$HOME/Applications/HyperOx.app"; do
      if ours "$app" && [ -x "$app/Contents/MacOS/HyperOx" ]; then quit_app "$app/Contents/MacOS/HyperOx"; fi
    done
  fi

  # The background services end first.
  h0x_stopped=1 core_stopped=1
  [ -z "$h0x_unknown" ] || "$h0x" server stop </dev/null >/dev/null 2>&1 || h0x_stopped=
  for session in $h0x_sessions; do
    "$h0x" session stop "$session" </dev/null >/dev/null || h0x_stopped=
  done
  if [ -n "$core" ]; then
    for d in "$state/h0x-core"/*/; do
      [ -d "$d" ] || continue
      session=${d%/}
      H0X_CORE_SESSION="${session##*/}" "$core" server stop </dev/null >/dev/null || core_stopped=
    done
  fi

  # number PREFIX PATH SUFFIX: PATH is exactly PREFIX<number>SUFFIX.
  number() {
    n=${2#"$1"}
    n=${n%"$3"}
    case $n in '' | *[!0-9]*) return 1 ;; esac
    [ "$2" = "$1$n$3" ]
  }
  # old_copy PATH: a folder an install or update left beside the app goes; a link
  # or a file with that name stays.
  old_copy() {
    if [ -L "$1" ] || { [ -e "$1" ] && [ ! -d "$1" ]; }; then left "$1" "it is a link or a file"; else gone "$1"; fi
  }

  # The app.
  if [ "$os" = linux ]; then
    home="$data/h0x-ade"
    # Not the old Electron h0x-ADE: it has resources/app.asar.
    app_ours() { [ -d "$home" ] && [ ! -L "$home" ] && [ -f "$home/h0x-ade.svg" ] && [ ! -e "$home/resources/app.asar" ]; }
    if app_ours || { [ ! -e "$home" ] && [ ! -L "$home" ]; }; then
      for d in "$home" "$home.previous" "$home.new" "$home.download" "$home.install-new" \
        "$home.install-old" "$home".install-old.* "$home".failed-*; do
        case $d in
          "$home".install-old.*) number "$home.install-old." "$d" "" || continue ;;
          "$home".failed-*) number "$home.failed-" "$d" "" || continue ;;
        esac
        # Only the updater fills .new and .download: they go whole.
        case $d in
          "$home") ;;
          "$home.new" | "$home.download" | "$home.install-new") old_copy "$d"; continue ;;
          *) if [ -L "$d" ] || [ ! -d "$d" ]; then old_copy "$d"; continue; fi ;;
        esac
        if keep_yours "$d" "$home"; then gone "$d"; else
          left "$d" "a file that is not ours could not be moved out of it"
          failed=1
        fi
      done
      gone "$home.new.json"
    else
      left "$home" "it is a link or not this app's folder"
    fi
    desktop="$data/applications/h0x-ade.desktop"
    if grep -qxF "Exec=$bin/h0x-ade" "$desktop" 2>/dev/null; then
      gone "$desktop" "$data/icons/hicolor/scalable/apps/h0x-ade.svg"
      command -v update-desktop-database >/dev/null 2>&1 && update-desktop-database "$data/applications" 2>/dev/null || true
      [ -f "$data/icons/hicolor/icon-theme.cache" ] && gtk-update-icon-cache -f -t "$data/icons/hicolor" >/dev/null 2>&1 || true
    fi
    autostart="$config/autostart/hyperox.desktop"
    if grep -q '^Exec=".*/h0x-ade"$' "$autostart" 2>/dev/null; then gone "$autostart"; fi
    # The link into the folder just removed.
    if [ "$(readlink "$bin/h0x-ade" 2>/dev/null)" = "$home/h0x-ade" ] && [ ! -e "$home/h0x-ade" ]; then
      gone "$bin/h0x-ade"
    fi
  else
    for app in "${H0X_ADE_APPLICATIONS_DIR:-/Applications}/HyperOx.app" "$HOME/Applications/HyperOx.app"; do
      if ours "$app"; then
        if [ -w "${app%/*}" ] && [ -w "$app" ]; then
          /System/Library/Frameworks/CoreServices.framework/Frameworks/LaunchServices.framework/Support/lsregister -u "$app" 2>/dev/null || true
          gone "$app"
        else
          say "h0x-ade: you can't remove $app without an administrator: drag it to the Trash." >&2
          failed=1
        fi
      elif [ -e "$app" ] || [ -L "$app" ]; then
        left "$app" "it is a link or not this app"
        continue
      fi
      if [ -w "${app%/*}" ]; then
        for d in "$app.previous.noindex" "$app.new.noindex" "$app.download.noindex" "$app.install-new.noindex" \
          "$app.install-old.noindex" "$app".install-old.*.noindex "$app".failed-*; do
          case $d in
            "$app".install-old.noindex) ;;
            "$app".install-old.*) number "$app.install-old." "$d" .noindex || continue ;;
            "$app".failed-*) number "$app.failed-" "$d" "" || continue ;;
          esac
          old_copy "$d"
        done
        gone "$app.new.json.noindex"
      fi
    done
    agent="$HOME/Library/LaunchAgents/tech.pavii.h0xade.plist"
    if grep -qF '<string>tech.pavii.h0xade</string>' "$agent" 2>/dev/null; then gone "$agent"; fi
    case $(readlink "$bin/h0x-ade" 2>/dev/null) in
      */HyperOx.app/Contents/MacOS/HyperOx) [ -e "$bin/h0x-ade" ] || gone "$bin/h0x-ade" ;;
    esac
  fi

  # h0x, then h0x-core, with what their updates keep beside them.
  if [ -n "$h0x_stopped" ]; then
    for dir in "$h0x_dir" "$bin"; do
      if is_program "$dir/h0x" h0x; then
        gone "$dir/h0x.previous" "$dir/h0x"
      elif [ -e "$dir/h0x" ] || [ -L "$dir/h0x" ]; then
        left "$dir/h0x" "a link (a package manager's) or not h0x"
      fi
      [ "$h0x_dir" != "$bin" ] || break
    done
  else
    say "h0x-ade: h0x didn't stop, so it is kept (see above)." >&2
    failed=1
  fi
  if [ -n "$core_stopped" ]; then
    for dir in "$core_dir" "$bin"; do
      if is_program "$dir/h0x-core" h0x-core; then
        earlier=$failed failed=
        if [ -e "$dir/h0x-core-tools/h0x-wt" ]; then gone "$dir/h0x-core-tools/h0x-wt"; fi
        rm -f "$dir/h0x-core-tools/h0x-wt.new"
        rmdir "$dir/h0x-core-tools" 2>/dev/null || true
        if [ -e "$dir/previous/h0x-core" ]; then
          rm -f "$dir/previous/h0x-core" "$dir/previous/h0x-core-tools/h0x-wt"
          rmdir "$dir/previous/h0x-core-tools" 2>/dev/null || true
          rmdir "$dir/previous" 2>/dev/null || say "h0x-ade: left $dir/previous: it holds files h0x-core didn't put there."
        fi
        if grep -q '^{"version":' "$dir/last-good.json" 2>/dev/null; then gone "$dir/last-good.json"; fi
        # The program last, and only once the rest is gone: the next run knows
        # the folder by it.
        gone "$dir/h0x-core.new" "$dir/h0x-core.staged"
        [ -n "$failed" ] || gone "$dir/h0x-core"
        failed=$earlier$failed
      elif [ -e "$dir/h0x-core" ] || [ -L "$dir/h0x-core" ]; then
        left "$dir/h0x-core" "a link (a package manager's) or not h0x-core"
      fi
      [ "$core_dir" != "$bin" ] || break
    done
  else
    say "h0x-ade: h0x-core didn't stop, so it is kept (see above)." >&2
    failed=1
  fi

  # Settings, sessions and state: kept, unless asked for and confirmed. Those
  # of an h0x-core or h0x that stays are its own.
  set --
  # A data folder a variable names outright is never removed.
  if [ -z "${H0X_ADE_HOME:-}" ]; then
    set -- "$config/h0x-ade"
  elif [ -d "$H0X_ADE_HOME" ]; then
    left "$H0X_ADE_HOME" "you chose this folder, delete it yourself"
  fi
  if [ -e "$core_dir/h0x-core" ] || [ -e "$bin/h0x-core" ] || command -v h0x-core >/dev/null 2>&1; then
    say "h0x-core's settings and state stay: there is still an h0x-core here."
  else
    set -- "$@" "$config/h0x-core" "$state/h0x-core"
  fi
  if [ -e "$h0x_dir/h0x" ] || [ -e "$bin/h0x" ] || command -v h0x >/dev/null 2>&1; then
    say "h0x's settings and state stay: there is still an h0x here."
  else
    set -- "$@" "$config/h0x" "$state/h0x"
  fi
  # Sign-in entries in the system keychain are not removed: named at the end.
  accounts= bridge=
  if [ -n "$remove_data" ]; then
    accounts=$(grep -o '"uid": *"[^"]*"' "${H0X_ADE_HOME:-$config/h0x-ade}/accounts.json" 2>/dev/null | sed 's/.*: *"/account./; s/"$//') || accounts=
    if [ -d "$config/h0x-core/bridge" ]; then bridge=$config/h0x-core/bridge/; fi
  fi
  # may_remove DIR: never through a link, never a path that isn't full, /, the
  # home folder or one that holds it.
  may_remove() {
    dir=$1
    case $dir in /*) ;; *) why="it is not a full path"; return 1 ;; esac
    while :; do case $dir in ?*/) dir=${dir%/} ;; *) break ;; esac; done
    [ ! -L "$dir" ] || { why="it is a link"; return 1; }
    real=$(cd -P -- "$dir" && pwd -P) && mine=$(cd -P -- "$HOME" && pwd -P) || { why="it can't be read"; return 1; }
    r=${real%/}
    case $mine/ in "$r"/*) why="it is your home folder or holds it"; return 1 ;; esac
  }
  found=
  for d; do
    if [ -d "$d" ]; then
      [ -n "$found" ] || say "Your data:"
      found=1
      say "  $d ($(du -sh "$d" 2>/dev/null | cut -f1))"
    fi
  done
  if [ -n "$found" ]; then
    reply=
    if [ -n "$remove_data" ]; then ask "Type yes to remove these folders too:"; fi
    if [ "$reply" = yes ]; then
      for d; do
        [ -d "$d" ] || continue
        if may_remove "$d"; then gone "$d"; else left "$d" "$why"; fi
      done
    else
      say "Kept, so a new install finds your settings and sessions."
    fi
  fi
  if [ -n "$accounts$bridge" ]; then
    if [ "$os" = macos ]; then
      say "Sign-in entries stay in your login keychain (Keychain Access):"
    else
      say "Sign-in entries stay in your keyring (secret-tool; the second name is the key or account):"
    fi
    for a in $accounts; do say "  service h0x-ade, account $a"; done
    [ -z "$bridge" ] || say "  service h0x-core bridge, accounts starting $bridge"
  fi
  [ -z "$failed" ] || fail "some things could not be removed (see above)."
  say "Hyper-0x is uninstalled."
  exit 0
fi

need curl
need tar
case "$(uname -m)" in
  x86_64 | amd64) arch=x86_64 ;;
  arm64 | aarch64) arch=aarch64 ;;
  *) fail "no build for $(uname -m)" ;;
esac
if [ "$os" = macos ] && [ "$arch" = x86_64 ]; then
  # Rosetta reports x86_64 even on Apple Silicon.
  if [ "$(sysctl -n hw.optional.arm64 2>/dev/null || true)" = 1 ] ||
     [ "$(sysctl -n sysctl.proc_translated 2>/dev/null || true)" = 1 ]; then
    arch=aarch64
  else
    fail "Intel Macs aren't supported; see https://app.hyper0x.org/docs/"
  fi
fi
target="$os-$arch"

sha256() {
  if command -v sha256sum >/dev/null 2>&1; then sha256sum "$1" | cut -d' ' -f1
  else shasum -a 256 "$1" | cut -d' ' -f1; fi
}

# The new copy and the old one while swap_in runs; Spotlight skips `.noindex`.
ni=
if [ "$os" = macos ]; then ni=.noindex; fi
new=.install-new$ni old=.install-old$ni
# restore DEST: put the old one back if a swap stopped with nothing at DEST
# (the last one: an earlier one that couldn't be removed comes before it).
restore() {
  if [ -e "$1" ] || [ -L "$1" ]; then return 0; fi
  back=$1$old last= n=0
  while [ -e "$back" ] || [ -L "$back" ]; do
    last=$back n=$((n + 1))
    back=$1.install-old.$n$ni
  done
  if [ -d "$last" ]; then mv "$last" "$1" || true; fi
}
# swap_in SRC DEST: DEST becomes SRC. SRC is first brought beside DEST (it may
# come from another volume), and the old DEST is only removed once the new one
# is in place; if anything goes wrong it is put back, SRC is where it was, and
# swap_in returns 1 with the reason in $tmp/mv.err.
swapping=
swap_in() {
  swapping=$2
  : >"$tmp/mv.err"
  aside=$2$old n=0
  # One that can't be removed stays, and this swap takes the next free name.
  while [ -e "$aside" ] || [ -L "$aside" ]; do
    ! rm -rf "$aside" 2>/dev/null || break
    say "h0x-ade: could not remove the old copy in $aside; delete it yourself."
    n=$((n + 1))
    aside=$2.install-old.$n$ni
  done
  if rm -rf "$2$new" && mv "$1" "$2$new" 2>"$tmp/mv.err" &&
     { { [ ! -e "$2" ] && [ ! -L "$2" ]; } || mv "$2" "$aside" 2>"$tmp/mv.err"; } &&
     mv "$2$new" "$2" 2>"$tmp/mv.err"; then
    swapping=
    rm -rf "$aside" || say "h0x-ade: could not remove the old copy in $aside; delete it yourself."
    return 0
  fi
  cat "$tmp/mv.err" >&2
  restore "$2"
  [ -e "$1" ] || mv "$2$new" "$1" || true
  rm -rf "$2$new" || true
  swapping=
  return 1
}

tmp=$(mktemp -d)
cleanup() {
  if [ -n "$swapping" ]; then restore "$swapping"; rm -rf "$swapping$new"; fi
  rm -rf "$tmp"
}
trap cleanup EXIT
trap 'exit 1' HUP INT TERM

curl -fsSL --connect-timeout 30 --speed-limit 1 --speed-time 60 --proto "$proto" --proto-redir "$proto" "$releases/latest/download/latest.json" -o "$tmp/latest.json" || fail "cannot reach $releases"
# Read without jq: the manifest is flat enough for sed once spaces are gone.
flat=$(tr -d '\n ' < "$tmp/latest.json")
entry=$(printf '%s' "$flat" | sed -n "s/.*\"$target\":{\([^}]*\)}.*/\1/p")
url=$(printf '%s' "$entry" | sed -n 's/.*"url":"\([^"]*\)".*/\1/p')
want=$(printf '%s' "$entry" | sed -n 's/.*"sha256":"\([^"]*\)".*/\1/p')
version=$(printf '%s' "$flat" | sed -n 's/^{"version":"\([^"]*\)".*/\1/p')
core_min=$(printf '%s' "$flat" | sed -n 's/.*"core_min":"\([^"]*\)".*/\1/p')
[ -n "$url" ] && [ -n "$want" ] || fail "no build for $target yet"
if [ -z "${H0X_ADE_RELEASES_URL:-}" ]; then
  case $url in
    https://github.com/* | https://objects.githubusercontent.com/* | https://release-assets.githubusercontent.com/*) ;;
    *) fail "refusing to download $url: not an https link on GitHub" ;;
  esac
fi

say "Installing Hyper-0x ADE ${version:-} for $target..."
# Fetched exactly as the list gives it, under the release's own file name:
# its signature is bound to that name.
asset=${url%%[?#]*}
asset=${asset##*/}
archive="$tmp/$asset"
# get PROTO URL OUT SITE: https only, redirects too; unless SITE (a test site)
# is set, the URL it ended up at must be on GitHub as well.
get() {
  final=$(curl -fsSL --connect-timeout 30 --speed-limit 1 --speed-time 60 --proto "$1" --proto-redir "$1" -w '%{url_effective}' -o "$3" "$2") || return 1
  [ -n "$4" ] && return 0
  case $final in
    '' | https://github.com/* | https://objects.githubusercontent.com/* | https://release-assets.githubusercontent.com/*) ;;
    *) rm -f "$3"; fail "refusing the download from $final: redirected off GitHub" ;;
  esac
}
get "$proto" "$url" "$archive" "${H0X_ADE_RELEASES_URL:-}" || fail "download failed"
[ "$(sha256 "$archive")" = "$want" ] || fail "download is damaged (checksum mismatch); try again"

# The core, at the version this release pins (never "latest"): installed if
# there's none, and ~/.local/bin/h0x-core updated if it is older. One from
# elsewhere (a package manager, a link, another folder on PATH) is left alone;
# the app updates it. Its installer is downloaded to a file and run, not piped;
# over an h0x-core that is there it swaps the planned way (running terminals
# keep running, the old one is kept and put back if the new one fails).
core_present() { [ -e "$bin/h0x-core" ] || [ -L "$bin/h0x-core" ] || command -v h0x-core >/dev/null 2>&1; }
pinned() { printf '%s' "$core_min" | grep -Eq '^[0-9]+\.[0-9]+\.[0-9]+$'; }
install_core() {
  pinned || return 1
  from=$core_releases/download/v$core_min/install.sh
  # Its signature names the file install.sh, so it is saved under that name.
  mkdir -p "$tmp/core"
  get "$core_proto" "$from" "$tmp/core/install.sh" "${H0X_CORE_RELEASES_URL:-}" || return 1
  # Over a core that is there, that core checks the installer before it runs.
  if [ -n "$stale" ] && [ -z "${H0X_CORE_RELEASES_URL:-}" ]; then
    get "$core_proto" "$from.minisig" "$tmp/core/install.sh.minisig" "" &&
      "$bin/h0x-core" update --from "$tmp/core/install.sh" --check >/dev/null || {
      say "h0x-ade: h0x-core's installer was not run: $bin/h0x-core could not check its signature (0.1.9 or newer can). To install anew, remove that file and run this again."
      return 1
    }
  fi
  H0X_CORE_VERSION="$core_min" H0X_CORE_INSTALL_DIR="$bin" sh "$tmp/core/install.sh"
}
ensure_core() {
  core_present && return 0
  install_core
}
# X.Y.Z of the h0x-core at $1; nothing for a pre-release or anything unreadable.
core_version() {
  "$1" --version 2>/dev/null | sed -n 's/^h0x-core \([0-9][0-9]*\.[0-9][0-9]*\.[0-9][0-9]*\)\([ +].*\)\{0,1\}$/\1/p' | head -n 1
}
# older A B: X.Y.Z A is before X.Y.Z B, compared as numbers.
older() {
  awk -v a="$1" -v b="$2" 'BEGIN { split(a, x, "."); split(b, y, ".")
    for (i = 1; i <= 3; i++) if (x[i] + 0 != y[i] + 0) exit !(x[i] + 0 < y[i] + 0)
    exit 1 }'
}
# The version of an h0x-core that is to be updated here.
stale=
if pinned; then
  if [ -e "$bin/h0x-core" ] && [ ! -L "$bin/h0x-core" ]; then
    have=$(core_version "$bin/h0x-core")
    if [ -z "$have" ]; then
      say "h0x-ade: left $bin/h0x-core as it is: it is a pre-release or its version can't be read (needed: $core_min)."
    elif older "$have" "$core_min"; then
      stale=$have
    fi
  else
    # A link, or one elsewhere on PATH.
    if [ -L "$bin/h0x-core" ]; then other=$bin/h0x-core; else other=$(command -v h0x-core 2>/dev/null) || other=; fi
    if [ -n "$other" ]; then
      have=$(core_version "$other")
      if [ -z "$have" ]; then
        say "h0x-ade: left $other as it is: it is a pre-release or its version can't be read (needed: $core_min)."
      elif older "$have" "$core_min"; then
        say "h0x-ade: $other is h0x-core $have, older than the $core_min this release needs: update it the way you installed it."
      fi
    fi
  fi
fi
update_core() {
  say "Updating h0x-core $stale to $core_min (running terminals keep running)..."
  ( install_core ) || say "h0x-ade: h0x-core didn't update (see above); $bin/h0x-core stays. Run this again to retry."
  stale=
}

if [ -z "${H0X_ADE_RELEASES_URL:-}" ]; then
  # The checksum comes from the same place as the file: the signature is what
  # proves the release key made it. h0x-core (0.1.9 or newer) checks it, so
  # nothing from the download is unpacked before that.
  mkdir -p "$bin"
  # A core before 0.1.9 can't check a signature: its update is tried first, and refused.
  if [ -n "$stale" ] && older "$stale" 0.1.9; then update_core; fi
  ensure_core || fail "needs h0x-core $core_min to check the signature, and it did not install"
  if [ -x "$bin/h0x-core" ]; then core="$bin/h0x-core"; else core=$(command -v h0x-core 2>/dev/null) || core=; fi
  [ -n "$core" ] || fail "h0x-core is there but cannot run ($bin/h0x-core): fix or remove it, then run this again"
  get "$proto" "${url%%[?#]*}.minisig" "$archive.minisig" "" || fail "no signature for $asset: ${url%%[?#]*}.minisig"
  "$core" update --from "$archive" --check >/dev/null || fail "$asset is not signed by the Hyper-0x release key, or h0x-core could not check it (see above; h0x-core 0.1.9 or newer is needed)"
fi
tar -xzf "$archive" -C "$tmp"
mkdir -p "$bin"

if [ "$os" = linux ]; then
  data=${XDG_DATA_HOME:-$HOME/.local/share}
  home="$data/h0x-ade"
  mkdir -p "$data"
  restore "$home"
  keep_yours "$home" "$home" || fail "a file that is not Hyper-0x ADE's could not be moved out of $home: nothing was replaced"
  swap_in "$tmp/h0x-ade" "$home" || fail "could not put the app in $home"
  ln -sfn "$home/h0x-ade" "$bin/h0x-ade"
  mkdir -p "$data/applications" "$data/icons/hicolor/scalable/apps"
  cp "$home/h0x-ade.svg" "$data/icons/hicolor/scalable/apps/h0x-ade.svg"
  cat > "$data/applications/h0x-ade.desktop" <<EOF
[Desktop Entry]
Type=Application
Name=Hyper-0x ADE
Comment=Terminals and coding agents that keep running
Exec=$bin/h0x-ade
Icon=h0x-ade
Terminal=false
Categories=Development;
StartupWMClass=h0x-ade
EOF
  command -v update-desktop-database >/dev/null 2>&1 && update-desktop-database "$data/applications" 2>/dev/null || true
  [ -f "$data/icons/hicolor/icon-theme.cache" ] && gtk-update-icon-cache -f -t "$data/icons/hicolor" >/dev/null 2>&1 || true
  # Plasma remembers a missing icon until it is told the theme changed,
  # so a fresh install shows an empty page in the taskbar.
  command -v dbus-send >/dev/null 2>&1 &&
    dbus-send --session --type=signal /KIconLoader org.kde.KIconLoader.iconChanged int32:0 2>/dev/null || true
else
  app="$HOME/Applications/HyperOx.app"
  # Where the .dmg is dragged to.
  system=${H0X_ADE_APPLICATIONS_DIR:-/Applications}
  shared="$system/HyperOx.app"
  restore "$app"
  restore "$shared"
  if ours "$shared"; then
    if [ -w "$system" ] && [ -w "$shared" ]; then
      if ours "$app"; then
        say "h0x-ade: there is also a copy in $app: it is not updated or removed. Delete it if you don't want two."
      fi
      app=$shared
    else
      say "h0x-ade: you can't write $shared, so this installs into $app; a second, older copy stays in $system."
    fi
  elif [ -e "$shared" ] || [ -L "$shared" ]; then
    say "h0x-ade: left $shared alone: it is a link or not this app."
  fi
  # Nothing there, or this app: else it is not replaced.
  prepare() {
    if { [ -e "$app" ] || [ -L "$app" ]; } && ! ours "$app"; then
      fail "$app is a link or not this app, so it is not replaced: move it away and run this again."
    fi
    mkdir -p "${app%/*}"
  }
  prepare
  # Prepared in the temp folder, so Spotlight never indexes a half-made
  # bundle under a temporary name in Applications.
  # Never change a certificate-signed bundle: macOS permissions follow its
  # signing identity. Only unsigned/ad-hoc development builds need this PATH.
  signed=false
  if signature=$(/usr/bin/codesign -dvv "$tmp/HyperOx.app" 2>&1); then
    if printf '%s\n' "$signature" | grep -q '^Authority=Developer ID Application:'; then
      signed=true
    elif ! printf '%s\n' "$signature" | grep -qx 'Signature=adhoc'; then
      fail "cannot determine app signature: $signature"
    fi
  elif ! printf '%s\n' "$signature" | grep -q ': code object is not signed at all$'; then
    fail "cannot determine app signature: $signature"
  fi
  if [ "$signed" = true ]; then
    /usr/bin/codesign --verify --deep --strict "$tmp/HyperOx.app" || fail "invalid app signature"
  else
    # PlistBuddy would read a quote or backslash in the folder's name as its
    # own: then it is left out (the app looks in ~/.local/bin itself).
    path_bin=$bin:
    case $bin in *[\"\'\\]*) path_bin= ;; esac
    /usr/libexec/PlistBuddy -c "Add :LSEnvironment:PATH string ${path_bin}/opt/homebrew/bin:/usr/local/bin:/usr/bin:/bin" "$tmp/HyperOx.app/Contents/Info.plist"
    /usr/bin/codesign --force --sign - "$tmp/HyperOx.app" >/dev/null 2>&1
  fi
  if ! swap_in "$tmp/HyperOx.app" "$app"; then
    # macOS can refuse to change an app in /Applications that looks writable.
    { [ "$app" = "$shared" ] && grep -Eq 'Operation not permitted|Permission denied' "$tmp/mv.err"; } ||
      fail "could not put the app in $app"
    app="$HOME/Applications/HyperOx.app"
    say "h0x-ade: macOS would not let this change $shared, so this installs into $app; a second, older copy stays in $system."
    prepare
    swap_in "$tmp/HyperOx.app" "$app" || fail "could not put the app in $app"
  fi
  ln -sfn "$app/Contents/MacOS/HyperOx" "$bin/h0x-ade"
  /System/Library/Frameworks/CoreServices.framework/Frameworks/LaunchServices.framework/Support/lsregister -f "$app" 2>/dev/null || true
fi

if [ -n "$stale" ]; then update_core; fi
ensure_core || say "h0x-core didn't install; Hyper-0x will offer it when it opens."

say "Hyper-0x is installed. Open it from your apps, or run: h0x-ade"
case ":$PATH:" in
  *":$bin:"*) ;;
  *) say "Add $bin to your PATH to use h0x-ade and h0x-core from a terminal." ;;
esac
