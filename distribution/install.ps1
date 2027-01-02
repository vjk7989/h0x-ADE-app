# Installs the Hyper-0x ADE app on Windows, and h0x-core if there's none yet:
#
#   powershell -c "irm https://github.com/hyper-0x/h0x-ADE-Releases/releases/latest/download/install.ps1 | iex"
#
# The app into %LOCALAPPDATA%\Programs\h0x-ade (added to your PATH for
# `h0x-ade`), Hyper-0x in the Start menu. The core, with its own installer,
# only if none is there yet; the app keeps it current after that. Running it
# again updates the app (an open one keeps running until it quits). No admin
# needed. The core is the version this release pins (core_min in its manifest),
# never "latest". The app download must carry the release key's signature (its
# .minisig); h0x-core checks it before anything downloaded is unpacked, as the
# core's own installer does (which, on a first install, trusts TLS to GitHub
# and the checksum, documented there).
# H0X_ADE_RELEASES_URL (app) and H0X_CORE_RELEASES_URL (core) point elsewhere (tests).
#
# Uninstall (settings and sessions are kept):
#
#   powershell -c "& ([scriptblock]::Create((irm <this script's address>))) -Uninstall"
#
# -RemoveData also removes settings and sessions, after you type yes. -Yes ends
# running terminals without asking. -FromSetup is the Setup uninstaller's: the
# app folder is Setup's to remove, and exit code 2 means nothing was removed.

# Its own scope: under `irm | iex` it would otherwise set the caller's variables.
& {
param([switch]$Uninstall, [switch]$RemoveData, [switch]$Yes, [switch]$FromSetup)
$ErrorActionPreference = "Stop"
$ProgressPreference = "SilentlyContinue"

# throw, not exit: under `irm | iex`, exit would close the person's window.
function Fail($why) { throw "h0x-ade: $why" }
# An unknown option is an error, not an install.
if ($args) { Fail "unknown option $args; nothing was done." }

$releases = if ($env:H0X_ADE_RELEASES_URL) { $env:H0X_ADE_RELEASES_URL.TrimEnd("/") } else { "https://github.com/hyper-0x/h0x-ADE-Releases/releases" }
$coreReleases = if ($env:H0X_CORE_RELEASES_URL) { $env:H0X_CORE_RELEASES_URL.TrimEnd("/") } else { "https://github.com/hyper-0x/h0x-ADE-Core-Releases/releases" }
# https only, and the downloads on GitHub; a site set by H0X_ADE_RELEASES_URL or
# H0X_CORE_RELEASES_URL (tests) is trusted as it is, unsigned.
$proto = if ($env:H0X_ADE_RELEASES_URL) { "=https,http" } else { "=https" }
$coreProto = if ($env:H0X_CORE_RELEASES_URL) { "=https,http" } else { "=https" }
# Said loudly: set in a profile and forgotten, either one turns a check off.
if ($env:H0X_ADE_RELEASES_URL) { [Console]::Error.WriteLine("h0x-ade: WARNING: H0X_ADE_RELEASES_URL is set: downloads from that site are NOT signature-checked (unset it for a normal install).") }
if ($env:H0X_CORE_RELEASES_URL) { [Console]::Error.WriteLine("h0x-ade: WARNING: H0X_CORE_RELEASES_URL is set: the core is downloaded from that site and its signature is NOT checked (unset it for a normal install).") }
# An https link on GitHub, no port and no user name; the host compared in lower case.
function Test-GitHub($url) {
    try { $u = [Uri]$url } catch { return $false }
    return $u.IsAbsoluteUri -and $u.Scheme -eq "https" -and $u.IsDefaultPort -and -not $u.UserInfo -and $u.Host.ToLowerInvariant() -in "github.com", "objects.githubusercontent.com", "release-assets.githubusercontent.com"
}
function Check($url) {
    if (-not $env:H0X_ADE_RELEASES_URL -and -not (Test-GitHub $url)) { Fail "refusing to download ${url}: not an https link on GitHub" }
}
function Check-Core($url) {
    if (-not $env:H0X_CORE_RELEASES_URL -and -not (Test-GitHub $url)) { Fail "refusing to download ${url}: not an https link on GitHub" }
}
# curl.exe https only (redirects too), and where it ended up must pass `check` as well.
function Get-File($url, $out, $protocol, $check) {
    # From inside the folder: a curl.exe may read its arguments in the ANSI code
    # page, so a path fails for a user name with letters outside it.
    Push-Location -LiteralPath (Split-Path $out)
    try { $final = curl.exe -fsSL --connect-timeout 30 --speed-limit 1 --speed-time 60 --proto $protocol --proto-redir $protocol -w "%{url_effective}" -o (Split-Path -Leaf $out) $url } finally { Pop-Location }
    if ($LASTEXITCODE) { return $false }
    if ($final) { & $check $final }
    return $true
}
$dir = Join-Path $env:LOCALAPPDATA "Programs\h0x-ade"

# Before an app folder is replaced or removed, what we did not put there (the
# files of h0x-ade.iss) moves to a free APP.your-files (-2, -3 ...). $false when
# something can't be moved.
function Keep-Yours($folder, $app) {
    $item = Get-Item -LiteralPath $folder -Force -ErrorAction SilentlyContinue
    if (-not $item -or -not $item.PSIsContainer -or $item.LinkType -in "Junction", "SymbolicLink") { return $true }
    $yours = $null
    try {
        $foreign = @(Get-ChildItem -LiteralPath $folder -Force -ErrorAction Stop | Where-Object {
            $ours = -not $_.PSIsContainer -and $_.LinkType -ne "SymbolicLink" -and
                ($_.Name -in "h0x-ade.exe", "h0x-voice.exe", "h0x-ade.svg", "h0x-ade.ico", "h0x-ade-notify.png", "LICENSE", "THIRD-PARTY-NOTICES" -or
                $_.Name -match '^unins\d{3}\.(exe|dat|msg)(\.tmp)?$' -or $_.Name -cmatch '^is-[0-9A-V]{5}\.tmp$')
            -not $ours -and $_.Name -notin "desktop.ini", "Thumbs.db", ".directory"
        })
        if (-not $foreign) { return $true }
        $n = 1
        $yours = "$app.your-files"
        while (Test-Path -LiteralPath $yours) { $n++; $yours = "$app.your-files-$n" }
        New-Item -ItemType Directory -Path $yours -ErrorAction Stop | Out-Null
        # A rename: a link moves as a link.
        foreach ($f in $foreign) {
            if ($f.PSIsContainer) { [IO.Directory]::Move($f.FullName, "$yours\$($f.Name)") }
            else { [IO.File]::Move($f.FullName, "$yours\$($f.Name)") }
        }
    } catch {
        if ($yours -and (Test-Path -LiteralPath $yours)) {
            if (Get-ChildItem -LiteralPath $yours -Force) { Write-Host "h0x-ade: some of your files are in $yours." }
            else { Remove-Item -LiteralPath $yours -Force }
        }
        return $false
    }
    Write-Host "h0x-ade: files that are not Hyper-0x ADE's were in $folder; they are now in $yours."
    return $true
}

if (-not $Uninstall -and ($RemoveData -or $Yes -or $FromSetup)) { Fail "-RemoveData, -Yes and -FromSetup only go with -Uninstall; nothing was done." }

# Uninstall. Only what is ours is removed, by what it is and not only its name;
# anything already gone is no error.
if ($Uninstall) {
    # What a program writes to stderr must not stop this (Windows PowerShell under "Stop").
    $ErrorActionPreference = "Continue"
    $did = @{ failed = $false }
    # Nothing has been removed yet.
    function Stop-Here($why) {
        if ($FromSetup) { Write-Host "h0x-ade: $why"; exit 2 }
        Fail $why
    }
    function Complain($why) { Write-Host "h0x-ade: $why"; $did.failed = $true }
    # A link or junction is someone's own arrangement: nothing behind it goes.
    function Is-Link($path) { (Get-Item -LiteralPath $path -Force -ErrorAction SilentlyContinue).LinkType -in "Junction", "SymbolicLink" }
    function Remove-Ours($path) {
        if (-not (Test-Path -LiteralPath $path)) { return }
        if (Is-Link $path) { Write-Host "h0x-ade: left $path alone: it is a link."; return }
        try { Remove-Item -LiteralPath $path -Recurse -Force -ErrorAction Stop; Write-Host "removed $path" }
        catch { Complain "could not remove $path (in use or locked): close what uses it and run this again." }
    }
    function Remove-IfEmpty($folder) {
        if ((Test-Path -LiteralPath $folder) -and -not (Is-Link $folder) -and -not (Get-ChildItem -LiteralPath $folder -Force)) { Remove-Item -LiteralPath $folder -Force }
    }
    function Under($path, $folder) { "$path".TrimStart('"').StartsWith("$folder\", [StringComparison]::OrdinalIgnoreCase) }
    function Running($names, $folders) {
        foreach ($p in Get-Process -Name $names -ErrorAction SilentlyContinue) {
            foreach ($f in $folders) { if (Under $p.Path $f) { return $true } }
        }
        return $false
    }
    function Is-Program($exe, $name) {
        if (-not (Test-Path -LiteralPath $exe -PathType Leaf)) { return $false }
        try { return "$(& $exe --version 2>$null)" -match "^$name \d" } catch { return $false }
    }
    # $null: there is no terminal to ask on.
    function Ask($question) {
        if ([Console]::IsInputRedirected) { return $null }
        try { return [string](Read-Host $question) } catch { return $null }
    }

    # Ending the terminals would end this script half way.
    if (-not $FromSetup -and ($env:H0X_TERMINAL_ID -or $env:H0X_ENV)) { Stop-Here "run this from a terminal outside Hyper-0x and h0x: nothing was removed." }
    if ($RemoveData -and [Console]::IsInputRedirected) { Stop-Here "-RemoveData asks before it removes, and there is no terminal to ask on: nothing was removed." }

    # The app: this script's folder, and the one Setup was told to use.
    $setupKey = "HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\h0x-ade_is1"
    $setupDir = "$((Get-ItemProperty -LiteralPath $setupKey -ErrorAction SilentlyContinue).InstallLocation)".TrimEnd("\")
    $appDirs = @($dir, $setupDir) | Where-Object { $_ } | Sort-Object -Unique
    # Not the old Electron h0x-ADE (resources\app.asar), and not a link.
    function App-Ours($folder) {
        $item = Get-Item -LiteralPath $folder -Force -ErrorAction SilentlyContinue
        if (-not $item -or $item.LinkType -or (Test-Path -LiteralPath "$folder\resources\app.asar")) { return $false }
        return [bool](@("h0x-ade.svg", "h0x-ade.ico", "h0x-ade-notify.png") | Where-Object { Test-Path -LiteralPath "$folder\$_" })
    }
    $coreDirs = @($env:H0X_CORE_INSTALL_DIR, (Join-Path $env:LOCALAPPDATA "Programs\h0x-core")) |
        Where-Object { $_ } | ForEach-Object { $_.TrimEnd("\") } | Sort-Object -Unique
    $cores = @($coreDirs | Where-Object { Is-Program "$_\h0x-core.exe" "h0x-core" })
    foreach ($d in $cores) {
        if ((Is-Link $d) -or (Is-Link "$d\h0x-core.exe")) { Write-Host "h0x-ade: left $d alone: it is a link." }
    }
    $cores = @($cores | Where-Object { -not ((Is-Link $_) -or (Is-Link "$_\h0x-core.exe")) })
    # h0x, only as its own installer lays it out.
    $h0xHome = if ($env:H0X_HOME) { $env:H0X_HOME.TrimEnd("\") } else { Join-Path $env:USERPROFILE ".h0x" }
    $standalone = Join-Path $h0xHome "packages\standalone"
    $h0xLink = if ($env:H0X_INSTALL_DIR) { $env:H0X_INSTALL_DIR.TrimEnd("\") } else { Join-Path $env:LOCALAPPDATA "Programs\HyperOx\bin" }
    $h0x = "$standalone\current\h0x.exe"
    if ((Is-Link $standalone) -or -not (Is-Program $h0x "h0x")) { $h0x = $null }

    # What is running ends with this: listed, and asked about.
    $live = 0
    $stateHome = if ($env:XDG_STATE_HOME) { $env:XDG_STATE_HOME } else { $env:LOCALAPPDATA }
    $configHome = if ($env:XDG_CONFIG_HOME) { $env:XDG_CONFIG_HOME } else { $env:APPDATA }
    $sessions = @(Get-ChildItem -LiteralPath "$stateHome\h0x-core" -Directory -ErrorAction SilentlyContinue | ForEach-Object { $_.Name })
    $wasSession = $env:H0X_CORE_SESSION
    # A core that stopped took its pipe (core.lock names it) and its holders'
    # are gone too: asking would only start it again. A running one holds the lock.
    function Is-Stopped($session) {
        try {
            $socket = [IO.File]::ReadAllText("$stateHome\h0x-core\$session\core.lock")
            if (-not $socket) { return $false }
            $held = ($socket -replace "\.sock$", "") + ".holder."
            return -not ([IO.Directory]::GetFiles("\\.\pipe\") | Where-Object { $_ -eq $socket -or $_.StartsWith($held) })
        } catch { return $false }
    }
    if ($cores) {
        $core = "$($cores[0])\h0x-core.exe"
        foreach ($s in $sessions) {
            if (Is-Stopped $s) { continue }
            $env:H0X_CORE_SESSION = $s
            $json = & $core ls --json 2>$null | Out-String
            if ($LASTEXITCODE) {
                Write-Host "h0x-core session ${s}: could not ask it what is running."
                $live++
                continue
            }
            # Terminals on other machines (machine/t1) keep running.
            $n = @(($json | ConvertFrom-Json).terminals | Where-Object { $_.address -and $_.address -notmatch "/" }).Count
            if (-not $n) { continue }
            Write-Host "h0x-core session ${s}: $n running terminal(s):"
            & $core ls | Out-Host
            $live += $n
        }
    }
    $h0xSessions = @()
    $h0xUnknown = $false
    if ($h0x) {
        $list = & $h0x session list --json 2>$null | Out-String
        if ($LASTEXITCODE) {
            $h0xUnknown = $true
            Write-Host "h0x: could not ask it what is running."
            $live++
        } elseif ($list.Trim()) { $h0xSessions = @(($list | ConvertFrom-Json).sessions | Where-Object { $_.running } | ForEach-Object { $_.name }) }
        foreach ($s in $h0xSessions) { Write-Host "h0x session $s is running."; $live++ }
    }
    if ($live -and -not $Yes) {
        $answer = Ask "Uninstalling ends the $live running above. Go on? [y/N]"
        if ($null -eq $answer) { $env:H0X_CORE_SESSION = $wasSession; Stop-Here "terminals are running and there is no terminal to ask on: nothing was removed. Close them, or add -Yes to end them." }
        if ($answer -notmatch "^(y|yes)$") { $env:H0X_CORE_SESSION = $wasSession; Stop-Here "nothing was removed." }
    }

    # An open app would start h0x-core again: it is asked to quit (20 s), or
    # nothing is removed. Only this app's own program is run.
    foreach ($d in $appDirs) {
        if ((App-Ours $d) -and (Running "h0x-ade" @($d))) { & "$d\h0x-ade.exe" do app.quit 2>&1 | Out-Null }
    }
    for ($waited = 0; (Running @("h0x-ade", "h0x-voice") $appDirs) -and $waited -lt 20; $waited++) { Start-Sleep -Seconds 1 }
    if (Running @("h0x-ade", "h0x-voice") $appDirs) { $env:H0X_CORE_SESSION = $wasSession; Stop-Here "Hyper-0x ADE is still open: quit it and run this again. Nothing was removed." }

    # The background services end first.
    $h0xStopped = $true
    if ($h0xUnknown) {
        & $h0x server stop 2>$null | Out-Null
        if ($LASTEXITCODE) { $h0xStopped = $false }
    }
    foreach ($s in $h0xSessions) {
        & $h0x session stop $s | Out-Null
        if ($LASTEXITCODE) { $h0xStopped = $false }
    }
    $coreStopped = $true
    if ($cores) {
        foreach ($s in $sessions) {
            $env:H0X_CORE_SESSION = $s
            & $core server stop | Out-Null
            if ($LASTEXITCODE) { $coreStopped = $false }
        }
    }
    $env:H0X_CORE_SESSION = $wasSession

    # Asked before the app's files go: which folders are this app's (or gone).
    $appHomes = @($appDirs | Where-Object { -not (Test-Path -LiteralPath $_) -or (App-Ours $_) })

    # <folder>.failed-<number>, where a version that did not start is kept.
    function Failed-Copies($folder) {
        $name = "^" + [regex]::Escape("$(Split-Path $folder -Leaf).failed-") + "\d+$"
        Get-ChildItem -LiteralPath (Split-Path $folder) -Force -ErrorAction SilentlyContinue |
            Where-Object { $_.Name -match $name } | ForEach-Object { $_.FullName }
    }

    # What is someone's own leaves our folder, and the old copies that go whole
    # (Setup's [UninstallDelete] takes some of them), before anything is removed.
    foreach ($d in $appDirs) {
        $whole = $d -eq $dir
        $old = @()
        if ($whole -and -not $FromSetup -and (App-Ours $d)) { $old += $d }
        if ($whole -or $FromSetup) {
            $old += "$d.previous", "$d.old"
            $old += @(Failed-Copies $d)
        }
        foreach ($folder in $old) {
            if (-not (Keep-Yours $folder $d)) { Stop-Here "a file that is not Hyper-0x ADE's could not be moved out of ${folder}: close what uses it and run this again. Nothing was removed." }
        }
    }

    # A folder Setup was told to use may hold other things (D:\Tools): only the
    # files h0x-ade.iss puts there go, then the folder if that left it empty.
    function Remove-Listed($folder, $unins) {
        $names = @("h0x-ade.exe", "h0x-voice.exe", "h0x-ade.svg", "h0x-ade.ico", "h0x-ade-notify.png", "LICENSE", "THIRD-PARTY-NOTICES")
        if ($unins) { $names += "$unins.exe", "$unins.dat", "$unins.msg" }
        foreach ($name in $names) {
            if (Test-Path -LiteralPath "$folder\$name" -PathType Leaf) { Remove-Ours "$folder\$name" }
        }
        Remove-IfEmpty $folder
        if (Test-Path -LiteralPath $folder) { Write-Host "h0x-ade: left $folder there: it holds files that are not the app's." }
    }
    # Setup's own uninstaller, by the name Setup recorded: another program's unins
    # files can be in the same folder.
    $unins = if ("$((Get-ItemProperty -LiteralPath $setupKey -ErrorAction SilentlyContinue).UninstallString)" -match '(unins\d{3})\.exe"?$') { $Matches[1] }

    # The app, with what its updates keep beside it (Setup removes its own).
    if (-not $FromSetup) {
        foreach ($d in $appDirs) {
            # Only our own default folder goes as a whole.
            $whole = $d -eq $dir
            if (App-Ours $d) {
                if ($whole) { Remove-Ours $d } else { Remove-Listed $d $(if ($d -eq $setupDir) { $unins }) }
            } elseif (Test-Path -LiteralPath $d) { Write-Host "h0x-ade: left $d alone: it is a link or not this app's folder."; continue }
            $beside = @(".previous", ".new", ".download", ".old" | ForEach-Object { "$d$_" })
            $beside += @(Failed-Copies $d)
            foreach ($b in $beside) {
                if (-not (Test-Path -LiteralPath $b)) { continue }
                if ((Is-Link $b) -or -not (Test-Path -LiteralPath $b -PathType Container)) { Write-Host "h0x-ade: left $b alone: it is a link or a file." }
                elseif ($whole) { Remove-Ours $b }
                elseif (App-Ours $b) { Remove-Listed $b }
                else { Write-Host "h0x-ade: left $b alone: nothing shows it is the app's." }
            }
            Remove-Ours "$d.new.json"
            Remove-Ours (Join-Path (Split-Path $d) "h0x-ade.uninstall.ps1")
        }
        if ($setupDir -and -not (Test-Path -LiteralPath "$setupDir\h0x-ade.exe")) { Remove-Ours $setupKey }
    }

    # Start at login, the Start menu and the notification name, if they are this app's.
    function In-App($path) { [bool]($appHomes | Where-Object { Under $path $_ }) }
    $runKey = "HKCU:\Software\Microsoft\Windows\CurrentVersion\Run"
    if (In-App (Get-ItemProperty -LiteralPath $runKey -Name HyperOx -ErrorAction SilentlyContinue).HyperOx) {
        Remove-ItemProperty -LiteralPath $runKey -Name HyperOx
        Write-Host "removed the start at login entry"
    }
    $menu = Join-Path ([Environment]::GetFolderPath("Programs")) "HyperOx.lnk"
    if ((Test-Path -LiteralPath $menu) -and (In-App (New-Object -ComObject Shell.Application).NameSpace([string](Split-Path $menu)).ParseName("HyperOx.lnk").GetLink.Path)) { Remove-Ours $menu }
    $toastKey = "HKCU:\Software\Classes\AppUserModelId\HyperOx.Desktop"
    if (In-App (Get-ItemProperty -LiteralPath $toastKey -ErrorAction SilentlyContinue).IconUri) { Remove-Ours $toastKey }

    # h0x: its two links first (deleting a junction keeps what it points to), then its releases.
    if (Is-Link $standalone) { Write-Host "h0x-ade: left $standalone alone: it is a link." }
    elseif (Test-Path -LiteralPath $standalone) {
        if (-not $h0xStopped -or (Running "h0x" @($standalone, $h0xLink))) {
            Complain "h0x is still running, so it stays (see above)."
        } else {
            foreach ($link in $h0xLink, "$standalone\current") {
                $item = Get-Item -LiteralPath $link -Force -ErrorAction SilentlyContinue
                if ($item -and $item.LinkType -eq "Junction" -and (Under "$($item.Target)" $standalone)) {
                    try { [IO.Directory]::Delete($link); Write-Host "removed $link" } catch { Complain "could not remove $link." }
                } elseif ($item) { Write-Host "h0x-ade: left $link alone: it is not h0x's link." }
            }
            if (Test-Path -Path "$([Management.Automation.WildcardPattern]::Escape($standalone))\releases\*\h0x.exe") {
                Remove-Ours "$standalone\releases"
                Remove-Ours "$standalone\install.lock"
            } else { Write-Host "h0x-ade: left $standalone alone: nothing shows it is h0x's." }
            Remove-IfEmpty $standalone
            Remove-IfEmpty (Split-Path $standalone)
            Remove-IfEmpty $h0xHome
            Remove-IfEmpty (Split-Path $h0xLink)
        }
    }
    # h0x-core: only what it puts in its folder, the program last so a later run finds it.
    foreach ($d in $cores) {
        if (-not $coreStopped -or (Running @("h0x-core", "h0x-wt") @($d))) { Complain "h0x-core is still running, so $d stays (see above)."; continue }
        $earlier = $did.failed
        $did.failed = $false
        # The folder the core's installer makes is its own; another one
        # (H0X_CORE_INSTALL_DIR) may be shared: there only the files by name.
        $default = $d -eq (Join-Path $env:LOCALAPPDATA "Programs\h0x-core")
        $folders = @($d)
        if (Test-Path -LiteralPath "$d\previous\h0x-core.exe") {
            Remove-Ours "$d\previous\h0x-core.exe"
            $folders += "$d\previous"
        }
        foreach ($folder in $folders) {
            foreach ($name in "conpty\conpty.dll", "conpty\x64\OpenConsole.exe", "h0x-core-tools\h0x-wt.exe") { Remove-Ours "$folder\$name" }
        }
        # What an update moved aside or staged.
        foreach ($folder in $d, "$d\conpty", "$d\conpty\x64", "$d\h0x-core-tools") {
            Get-ChildItem -LiteralPath $folder -File -Force -ErrorAction SilentlyContinue |
                Where-Object { $_.Name -match "^(h0x-core\.exe|conpty\.dll|OpenConsole\.exe|h0x-wt\.exe)\.(old|new|failed)-\d+-[0-9a-f]{32}$" } |
                ForEach-Object { Remove-Ours $_.FullName }
        }
        Remove-Ours "$d\.update.lock"
        if ($default -or "$(Get-Content -LiteralPath "$d\last-good.json" -Raw -ErrorAction SilentlyContinue)" -match '^\{"version":') { Remove-Ours "$d\last-good.json" }
        if ($default) { Remove-Ours "$d\THIRD-PARTY-NOTICES" }
        foreach ($folder in $folders) {
            foreach ($name in "conpty\x64", "conpty", "h0x-core-tools") { Remove-IfEmpty "$folder\$name" }
        }
        Remove-IfEmpty "$d\previous"
        # Only once the rest is gone: the next run knows the folder by it.
        if (-not $did.failed) { Remove-Ours "$d\h0x-core.exe"; Remove-IfEmpty $d }
        $did.failed = $did.failed -or $earlier
    }

    # The PATH entries of folders that are gone or empty now, out of those we add.
    $key = [Microsoft.Win32.Registry]::CurrentUser.OpenSubKey("Environment", $true)
    $raw = [string]$key.GetValue("Path", "", [Microsoft.Win32.RegistryValueOptions]::DoNotExpandEnvironmentNames)
    $added = @($appDirs) + @($coreDirs) + @($h0xLink, "$standalone\current")
    $kept = @($raw -split ";" | Where-Object {
        $e = [Environment]::ExpandEnvironmentVariables($_.Trim().Trim('"')).TrimEnd("\")
        -not ($e -and ($added -contains $e -or (Under $e "$standalone\releases")) -and
            (-not (Test-Path -LiteralPath $e) -or -not (Get-ChildItem -LiteralPath $e -Force)))
    }) -join ";"
    if ($kept -cne $raw) {
        $key.SetValue("Path", $kept, $key.GetValueKind("Path"))
        [Environment]::SetEnvironmentVariable("H0X_ADE_INSTALLING", "1", "User")
        [Environment]::SetEnvironmentVariable("H0X_ADE_INSTALLING", $null, "User")
        Write-Host "removed our folders from your PATH"
    }
    $key.Close()

    # Settings, sessions and state: kept, unless asked for and confirmed. Those
    # of an h0x-core or h0x that stays are its own.
    # A data folder a variable names outright is never removed.
    $data = @()
    if (-not $env:H0X_ADE_HOME) {
        $data += if ($env:XDG_CONFIG_HOME) { "$env:XDG_CONFIG_HOME\h0x-ade" } else { "$env:USERPROFILE\.config\h0x-ade" }
    } elseif (Test-Path -LiteralPath $env:H0X_ADE_HOME -PathType Container) {
        Write-Host "h0x-ade: left $env:H0X_ADE_HOME alone: you chose this folder, delete it yourself."
    }
    if (($coreDirs | Where-Object { Test-Path -LiteralPath "$_\h0x-core.exe" }) -or (Get-Command h0x-core -ErrorAction SilentlyContinue)) {
        Write-Host "h0x-core's settings and state stay: there is still an h0x-core here."
    } else {
        $data += "$configHome\h0x-core", "$stateHome\h0x-core"
    }
    if ((Test-Path -LiteralPath $standalone) -or (Get-Command h0x -ErrorAction SilentlyContinue)) {
        Write-Host "h0x's settings and state stay: there is still an h0x here."
    } else {
        $data += "$configHome\h0x", "$stateHome\h0x"
    }
    $data = @($data | Where-Object { Test-Path -LiteralPath $_ -PathType Container })
    # Why a data folder stays, or nothing. Never through a link, never a path that
    # isn't full, a drive, the home folder or one that holds it.
    function Why-Keep($folder) {
        $at = $folder -replace "/", "\"
        if ($at -notmatch '^([A-Za-z]:\\|\\\\)') { return "it is not a full path" }
        $full = [IO.Path]::GetFullPath($at).TrimEnd("\")
        if ($full -eq [IO.Path]::GetPathRoot("$full\").TrimEnd("\")) { return "it is a whole drive" }
        if (Under ([IO.Path]::GetFullPath($env:USERPROFILE).TrimEnd("\") + "\") $full) { return "it is your home folder or holds it" }
        if (Is-Link $full) { return "it is a link" }
    }
    if ($data) {
        Write-Host "Your data:"
        foreach ($d in $data) {
            $bytes = (Get-ChildItem -LiteralPath $d -Recurse -File -Force -ErrorAction SilentlyContinue | Measure-Object Length -Sum).Sum
            Write-Host ("  {0} ({1:N1} MB)" -f $d, ($bytes / 1MB))
        }
        if ($RemoveData -and (Ask "Type yes to remove these folders too") -ceq "yes") {
            foreach ($d in $data) {
                $why = Why-Keep $d
                if ($why) { Write-Host "h0x-ade: left $d alone: $why." } else { Remove-Ours $d }
            }
        } else {
            Write-Host "Kept, so a new install finds your settings and sessions."
        }
    }
    if ($did.failed) {
        if ($FromSetup) { exit 1 }
        Fail "some things could not be removed (see above)."
    }
    Write-Host "Hyper-0x is uninstalled."
    return
}

# Where Setup put the app, when it did: no second copy beside it.
$setupKey = "HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\h0x-ade_is1"
$setupDir = "$((Get-ItemProperty -LiteralPath $setupKey -ErrorAction SilentlyContinue).InstallLocation)".TrimEnd("\")
if ($setupDir -and ((Test-Path -LiteralPath $setupDir) -or (Test-Path -LiteralPath "$setupDir.old"))) { $dir = $setupDir }

$arch = if ($env:PROCESSOR_ARCHITEW6432) { $env:PROCESSOR_ARCHITEW6432 } else { $env:PROCESSOR_ARCHITECTURE }
if ($arch -ne "AMD64") { Fail "no build for $arch Windows yet (x64 only)" }
$target = "windows-x86_64"
# Windows' own tar: Git Bash's, often first on PATH, takes C:\ for a remote host.
$tar = Join-Path $env:SystemRoot "System32\tar.exe"
if (-not (Get-Command curl.exe -ErrorAction SilentlyContinue) -or -not (Test-Path $tar)) {
    Fail "needs curl.exe and tar.exe (Windows 10 1803 or newer)"
}

$tmp = Join-Path ([IO.Path]::GetTempPath()) "h0x-ade-install-$PID"
New-Item -ItemType Directory -Force $tmp | Out-Null
try {
    # A swap that stopped half way left the app only in .old: it goes back first.
    if (-not (Test-Path -LiteralPath $dir) -and (Test-Path -LiteralPath "$dir.old\h0x-ade.exe")) { Rename-Item "$dir.old" $dir }

    $manifest = "$releases/latest/download/latest.json"
    Check $manifest
    Push-Location -LiteralPath $tmp
    try { curl.exe -fsSL --connect-timeout 30 --speed-limit 1 --speed-time 60 --proto $proto --proto-redir $proto $manifest -o latest.json } finally { Pop-Location }
    if ($LASTEXITCODE) { Fail "cannot reach $releases" }
    $m = Get-Content -Raw "$tmp\latest.json" | ConvertFrom-Json
    $t = $m.targets.$target
    if (-not $t.url -or -not $t.sha256) { Fail "no build for $target yet" }
    Check $t.url

    Write-Host "Installing Hyper-0x ADE $($m.version) for $target..."
    # Fetched exactly as the list gives it, under the release's own file name:
    # its signature is bound to that name.
    $asset = ($t.url -replace "[?#].*", "") -replace ".*/", ""
    $archive = Join-Path $tmp $asset
    if (-not (Get-File $t.url $archive $proto ${function:Check})) { Fail "download failed: $($t.url)" }
    # .NET, not Get-FileHash: that one fails when PowerShell 7 starts 5.1.
    $stream = [IO.File]::OpenRead($archive)
    try { $got = -join ([Security.Cryptography.SHA256]::Create().ComputeHash($stream) | ForEach-Object { $_.ToString("x2") }) } finally { $stream.Close() }
    if ($got -ne $t.sha256) { Fail "the download is damaged (checksum mismatch); try again" }

    # The core: installed only if there's none yet, at the version this release
    # pins (never "latest"). One that's already there is left alone; the app
    # updates it. Its installer is downloaded to a file and run, not piped.
    $core = Join-Path $env:LOCALAPPDATA "Programs\h0x-core\h0x-core.exe"
    function Core-Present { (Test-Path $core) -or [bool](Get-Command h0x-core -ErrorAction SilentlyContinue) }
    function Ensure-Core {
        if (Core-Present) { return }
        if ($m.core_min -notmatch '^[0-9]+\.[0-9]+\.[0-9]+$') { throw "the release lists no core version" }
        $script = "$tmp\core-install.ps1"
        $url = "$coreReleases/download/v$($m.core_min)/install.ps1"
        Check-Core $url
        if (-not (Get-File $url $script $coreProto ${function:Check-Core})) { throw "cannot download $url" }
        $was = $env:H0X_CORE_VERSION
        $env:H0X_CORE_VERSION = $m.core_min
        try {
            $ps = Join-Path $env:SystemRoot "System32\WindowsPowerShell\v1.0\powershell.exe"
            & $ps -NoProfile -ExecutionPolicy Bypass -File $script
            if ($LASTEXITCODE) { throw "the core installer failed" }
        } finally { $env:H0X_CORE_VERSION = $was }
    }
    if (-not $env:H0X_ADE_RELEASES_URL) {
        # The checksum comes from the same place as the file: the signature is what
        # proves the release key made it. h0x-core (0.1.9 or newer) checks it, so
        # nothing from the download is unpacked before that.
        try { Ensure-Core } catch { Fail "needs h0x-core $($m.core_min) to check the signature, and it did not install: $_" }
        $checker = if (Test-Path $core) { $core } else { (Get-Command h0x-core).Source }
        $sigUrl = ($t.url -replace "[?#].*", "") + ".minisig"
        Check $sigUrl
        if (-not (Get-File $sigUrl "$archive.minisig" $proto ${function:Check})) { Fail "no signature for ${asset}: $sigUrl" }
        & $checker update --from $archive --check | Out-Null
        if ($LASTEXITCODE) { Fail "$asset is not signed by the Hyper-0x release key, or h0x-core could not check it (see above; h0x-core 0.1.9 or newer is needed)" }
    }
    # From inside the folder: Windows' tar reads its arguments in the ANSI code
    # page, so a path fails for a user name with letters outside it.
    Push-Location -LiteralPath $tmp
    try { & $tar -xzf $asset } finally { Pop-Location }
    if ($LASTEXITCODE -or -not (Test-Path "$tmp\h0x-ade\h0x-ade.exe")) { Fail "the download holds no complete app" }

    # A running app's folder can be renamed, not deleted: the old one goes
    # now if it can, else on the next install.
    New-Item -ItemType Directory -Force (Split-Path $dir) | Out-Null
    foreach ($folder in "$dir.old", $dir) {
        if (-not (Keep-Yours $folder $dir)) { Fail "a file that is not Hyper-0x ADE's could not be moved out of ${folder}: close what uses it and run this again. Nothing was replaced." }
    }
    # The new app comes beside the old one first (the download may be on another
    # drive), so the swap is two renames.
    if ((Get-Item -LiteralPath "$dir.new" -Force -ErrorAction SilentlyContinue).LinkType -in "Junction", "SymbolicLink") { Fail "$dir.new is a link: remove it and run this again. Nothing was replaced." }
    Remove-Item -Recurse -Force "$dir.new" -ErrorAction SilentlyContinue
    Copy-Item -LiteralPath "$tmp\h0x-ade" -Destination "$dir.new" -Recurse
    Remove-Item -Recurse -Force "$dir.old" -ErrorAction SilentlyContinue
    try {
        if (Test-Path $dir) { Rename-Item $dir "$dir.old" }
        Rename-Item "$dir.new" $dir
    } catch {
        $why = $_
        if (-not (Test-Path -LiteralPath $dir) -and (Test-Path -LiteralPath "$dir.old")) { Rename-Item "$dir.old" $dir }
        Remove-Item -Recurse -Force "$dir.new" -ErrorAction SilentlyContinue
        Fail "could not put the new app in ${dir}, so the earlier one stays: $why"
    }
    Remove-Item -Recurse -Force "$dir.old" -ErrorAction SilentlyContinue

    $exe = Join-Path $dir "h0x-ade.exe"
    $menu = Join-Path ([Environment]::GetFolderPath("Programs")) "HyperOx.lnk"
    # Shell.Application, as WScript.Shell has the same ANSI limit. It only edits a
    # shortcut that exists, and an empty file counts as one.
    if (-not (Test-Path -LiteralPath $menu)) { [IO.File]::WriteAllBytes($menu, [byte[]]@()) }
    $link = (New-Object -ComObject Shell.Application).NameSpace([string](Split-Path $menu)).ParseName("HyperOx.lnk").GetLink
    $link.Path = [string]$exe
    $link.WorkingDirectory = $env:USERPROFILE
    $link.Description = "Terminals and coding agents that keep running"
    $link.Save()

    # The raw user PATH, so %VARIABLES% in it stay unexpanded and keep their type.
    $key = [Microsoft.Win32.Registry]::CurrentUser.OpenSubKey("Environment", $true)
    $raw = [string]$key.GetValue("Path", "", [Microsoft.Win32.RegistryValueOptions]::DoNotExpandEnvironmentNames)
    $listed = $raw -split ";" | Where-Object { $_.Trim().TrimEnd("\") -ieq $dir.TrimEnd("\") }
    if (-not $listed) {
        $kind = if ($key.GetValueNames() -contains "Path") { $key.GetValueKind("Path") } else { [Microsoft.Win32.RegistryValueKind]::ExpandString }
        $key.SetValue("Path", $(if ($raw) { "$($raw.TrimEnd(';'));$dir" } else { $dir }), $kind)
        # Setting any user variable tells running programs the environment changed.
        [Environment]::SetEnvironmentVariable("H0X_ADE_INSTALLING", "1", "User")
        [Environment]::SetEnvironmentVariable("H0X_ADE_INSTALLING", $null, "User")
    }
    $key.Close()
    if (($env:Path -split ";") -notcontains $dir) { $env:Path += ";$dir" }

    try { Ensure-Core } catch { Write-Host "h0x-core didn't install; Hyper-0x will offer it when it opens." }

    Write-Host "Hyper-0x is installed. Open HyperOx from the Start menu, or run: h0x-ade"
} finally {
    Remove-Item -Recurse -Force $tmp -ErrorAction SilentlyContinue
}
} @args
