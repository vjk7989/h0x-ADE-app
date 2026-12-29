# Uninstall checks for distribution/install.ps1, with stand-in programs. No download.
if ($env:GITHUB_ACTIONS -ne "true") { throw "This changes the real user's PATH, registry and programs: it only runs on a CI runner." }
$ErrorActionPreference = "Stop"

function Assert($Condition, $Message) {
    if (-not $Condition) { throw "uninstall check failed: $script:case - $Message`n$script:said" }
}

$installer = (Resolve-Path "$PSScriptRoot\..\distribution\install.ps1").Path
$tmp = Join-Path $env:RUNNER_TEMP "h0x uninstall $([guid]::NewGuid().ToString('N'))"
$switches = Join-Path $tmp "switches"
$programs = Join-Path $tmp "Local App Data\Programs"
$ade = "$programs\h0x-ade"
$core = "$programs\h0x-core"
$standalone = "$env:USERPROFILE\.h0x\packages\standalone"
$h0xLink = "$programs\HyperOx\bin"
$runKey = "HKCU:\Software\Microsoft\Windows\CurrentVersion\Run"
$toastKey = "HKCU:\Software\Classes\AppUserModelId\HyperOx.Desktop"
$setupKey = "HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\h0x-ade_is1"
$menu = Join-Path ([Environment]::GetFolderPath("Programs")) "HyperOx.lnk"
$powershell = Join-Path $env:SystemRoot "System32\WindowsPowerShell\v1.0\powershell.exe"
foreach ($path in "$env:USERPROFILE\.h0x", "$env:USERPROFILE\.config\h0x-ade", $toastKey, $setupKey, $menu) {
    if (Test-Path -LiteralPath $path) { throw "$path is already on this runner" }
}

$key = [Microsoft.Win32.Registry]::CurrentUser.OpenSubKey("Environment", $true)
$names = $key.GetValueNames()
$wasPath = [string]$key.GetValue("Path", "", [Microsoft.Win32.RegistryValueOptions]::DoNotExpandEnvironmentNames)
$wasKind = if ($names -contains "Path") { $key.GetValueKind("Path") } else { $null }
$wasEnv = @{}
foreach ($name in "LOCALAPPDATA", "APPDATA", "USERPROFILE", "TEMP", "TMP", "H0X_ADE_RELEASES_URL", "H0X_TEST_SWITCHES", "H0X_ADE_HOME", "H0X_CORE_INSTALL_DIR", "XDG_CONFIG_HOME", "XDG_STATE_HOME") { $wasEnv[$name] = [Environment]::GetEnvironmentVariable($name) }

function Raw-Path { [string]$key.GetValue("Path", "", [Microsoft.Win32.RegistryValueOptions]::DoNotExpandEnvironmentNames) }
function Put($path, $text = "mine") {
    New-Item -ItemType Directory -Force (Split-Path $path) | Out-Null
    [IO.File]::WriteAllText($path, $text)
}
function Put-Program($path) {
    New-Item -ItemType Directory -Force (Split-Path $path) | Out-Null
    Copy-Item -LiteralPath "$tmp\standin.exe" -Destination $path -Force
}
function Put-App($folder) {
    foreach ($name in "h0x-ade.exe", "h0x-voice.exe", "h0x-ade.svg", "h0x-ade.ico", "h0x-ade-notify.png", "LICENSE", "THIRD-PARTY-NOTICES") { Put "$folder\$name" "an earlier version" }
}
function Remove-Junction($path) {
    $item = Get-Item -LiteralPath $path -Force -ErrorAction SilentlyContinue
    if ($item -and $item.LinkType) { [IO.Directory]::Delete($path) }
}
# Every file under our folders and the data folders, with its content.
function Snapshot($folders) {
    $all = foreach ($folder in $folders) {
        Get-ChildItem -LiteralPath $folder -Recurse -Force -File -ErrorAction SilentlyContinue |
            ForEach-Object { "$($_.FullName) = $([Convert]::ToBase64String([IO.File]::ReadAllBytes($_.FullName)))" }
    }
    (@($all) | Sort-Object) -join "`n"
}
function Everything { (Snapshot $programs, "$env:USERPROFILE\.h0x", $data) + "`n" + (Raw-Path) }

function Clear-World {
    Remove-Junction $h0xLink
    Remove-Junction "$standalone\current"
    Remove-Junction $core
    foreach ($path in "$tmp\Local App Data", "$tmp\Roaming", $switches, "$env:USERPROFILE\.h0x", "$env:USERPROFILE\.config\h0x-ade", "$tmp\Tools", $menu, $toastKey, $setupKey) {
        if (Test-Path -LiteralPath $path) { Remove-Item -LiteralPath $path -Recurse -Force }
    }
    Remove-ItemProperty -LiteralPath $runKey -Name HyperOx -ErrorAction SilentlyContinue
}

# All that is ours, its data, and other things beside it.
function New-World($name) {
    $script:case = $name
    $script:said = ""
    Clear-World
    New-Item -ItemType Directory -Force $switches | Out-Null
    Put-Program "$ade\h0x-ade.exe"
    Put "$ade\h0x-ade.svg"
    foreach ($suffix in ".previous", ".new", ".download", ".old", ".failed-1") { Put-App "$ade$suffix" }
    Put "$ade.new.json"
    Put "$programs\h0x-ade-notes\mine"
    Put-Program "$core\h0x-core.exe"
    Put-Program "$core\previous\h0x-core.exe"
    Put "$core\conpty\conpty.dll"
    Put "$core\h0x-core-tools\h0x-wt.exe"
    Put "$core\THIRD-PARTY-NOTICES\notice"
    Put "$core\last-good.json"
    Put-Program "$standalone\releases\0.9.9\h0x.exe"
    New-Item -ItemType Junction -Path "$standalone\current" -Target "$standalone\releases\0.9.9" | Out-Null
    New-Item -ItemType Directory -Force (Split-Path $h0xLink) | Out-Null
    New-Item -ItemType Junction -Path $h0xLink -Target "$standalone\releases\0.9.9" | Out-Null
    foreach ($folder in $data) { Put "$folder\work\history" "history`r`n$([char]0)" }
    Set-ItemProperty -LiteralPath $runKey -Name HyperOx -Value "`"$ade\h0x-ade.exe`" --hidden"
    New-Item -Path $toastKey -Force | Out-Null
    Set-ItemProperty -LiteralPath $toastKey -Name IconUri -Value "$ade\h0x-ade-notify.png"
    Set-Shortcut "$ade\h0x-ade.exe"
    $key.SetValue("Path", "$others;$ade;$core;$h0xLink", [Microsoft.Win32.RegistryValueKind]::ExpandString)
}
function Set-Shortcut($target) {
    $link = (New-Object -ComObject WScript.Shell).CreateShortcut($menu)
    $link.TargetPath = $target
    $link.Save()
}

# No terminal: stdin is empty. $answers: a copy of the script that reads those instead of the keyboard.
function Uninstall([string[]]$options, [string[]]$answers) {
    $file = $installer
    if ($null -ne $answers) {
        $text = [IO.File]::ReadAllText($installer)
        Assert ($text.Contains("[Console]::IsInputRedirected") -and $text.Contains("Read-Host")) "the script asks in another way now"
        $file = "$tmp\asks.ps1"
        $list = ($answers | ForEach-Object { "'$_'" }) -join ", "
        $asks = "`$answers = [Collections.Queue]@($list)`nfunction Read-Host(`$question) { Write-Host `"ASKED `$question`"; `$answers.Dequeue() }`n"
        [IO.File]::WriteAllText($file, $asks + $text.Replace("[Console]::IsInputRedirected", "`$false"))
    }
    $ErrorActionPreference = "Continue"
    $script:said = $null | & $powershell -NoProfile -ExecutionPolicy Bypass -File $file @options 2>&1 | Out-String -Width 4096
    $script:code = $LASTEXITCODE
}
function Assert-Removed {
    Assert ($code -eq 0) "exit code $code"
    foreach ($path in $ade, "$ade.previous", "$ade.new", "$ade.new.json", "$ade.download", "$ade.old", "$ade.failed-1", $core, $standalone, $h0xLink, $menu, $toastKey) {
        Assert (-not (Test-Path -LiteralPath $path)) "$path is still there"
    }
    Assert (-not (Get-ItemProperty -LiteralPath $runKey -Name HyperOx -ErrorAction SilentlyContinue)) "it still starts at login"
    Assert ((Raw-Path) -ceq $others) "PATH is $(Raw-Path)"
    Assert ($key.GetValueKind("Path") -eq "ExpandString") "PATH lost its type"
    Assert (Test-Path "$programs\h0x-ade-notes\mine") "a folder that only starts like ours went"
}

try {
    New-Item -ItemType Directory -Force $tmp | Out-Null
    $env:LOCALAPPDATA = "$tmp\Local App Data"
    $env:APPDATA = "$tmp\Roaming"
    $env:H0X_TEST_SWITCHES = $switches
    # An install by mistake could not download anything.
    $env:H0X_ADE_RELEASES_URL = "http://127.0.0.1:9"
    $data = "$env:USERPROFILE\.config\h0x-ade", "$env:APPDATA\h0x-core", "$env:LOCALAPPDATA\h0x-core", "$env:APPDATA\h0x", "$env:LOCALAPPDATA\h0x"
    # Not ours, one of them unexpanded: they stay as they are.
    $others = "%SystemRoot%\h0x-test;$programs\h0x-ade-notes"

    # One program for all three names. A file named after a session is that session's
    # list; `open` keeps the app running, `stuck` makes it ignore the request to quit.
    Put "$tmp\standin.cs" @'
using System;
using System.IO;
class Standin {
    static string At(string name) { return Path.Combine(Environment.GetEnvironmentVariable("H0X_TEST_SWITCHES"), name); }
    static void Log(string line) { File.AppendAllText(At("events"), line + "\n"); }
    static int Main(string[] args) {
        string me = Path.GetFileNameWithoutExtension(Environment.GetCommandLineArgs()[0]);
        string line = string.Join(" ", args);
        string session = Environment.GetEnvironmentVariable("H0X_CORE_SESSION");
        if (line == "stay") { while (File.Exists(At("open"))) System.Threading.Thread.Sleep(100); return 0; }
        if (me == "h0x" && line != "--version" && File.Exists(At("h0x-silent"))) return 1;
        if (me == "h0x" && line.StartsWith("session stop ") && File.Exists(At("h0x-stuck"))) return 1;
        if (me == "h0x-ade") {
            Log("app " + line);
            if (line == "do app.quit" && !File.Exists(At("stuck"))) File.Delete(At("open"));
            return 0;
        }
        if (line == "--version") { Console.WriteLine(me + " 0.9.9"); return 0; }
        if (line == "ls --json") {
            Console.WriteLine(File.Exists(At("live-" + session)) ? File.ReadAllText(At("live-" + session)) : "{\"terminals\": []}");
            return 0;
        }
        if (line == "ls") { Console.WriteLine("t1  make test"); return 0; }
        if (line == "session list --json") {
            Console.WriteLine(File.Exists(At("live-h0x")) ? File.ReadAllText(At("live-h0x")) : "{\"sessions\": []}");
            return 0;
        }
        if (line == "server stop") { Log("core stop " + session); return 0; }
        if (line.StartsWith("session stop ")) { Log("h0x stop " + args[2]); return 0; }
        return 2;
    }
}
'@
    & "$env:SystemRoot\Microsoft.NET\Framework64\v4.0.30319\csc.exe" /nologo "/out:$tmp\standin.exe" "$tmp\standin.cs"
    if ($LASTEXITCODE) { throw "the stand-in program did not compile" }
    $live = '{"terminals": [{"address": "t1"}, {"address": "mac/t1"}]}'

    New-World "everything of ours goes, the rest stays, twice"
    $kept = Snapshot $data
    Uninstall @("-Uninstall")
    Assert-Removed
    Assert ((Snapshot $data) -ceq $kept) "settings or sessions changed"
    foreach ($folder in $data) { Assert ($said.Contains($folder)) "$folder is not named" }
    # The second time as the README has it.
    $command = "& ([scriptblock]::Create([IO.File]::ReadAllText('$installer'))) -Uninstall"
    $said = $null | & $powershell -NoProfile -ExecutionPolicy Bypass -Command $command | Out-String
    $code = $LASTEXITCODE
    Assert-Removed
    Assert ((Snapshot $data) -ceq $kept) "the second run changed settings or sessions"

    foreach ($part in "$ade\h0x-ade.exe", "$ade.previous", "$core\conpty", "$core\previous", "$core\last-good.json", $menu, $toastKey) {
        New-World "half removed: $part"
        Remove-Item -LiteralPath $part -Recurse -Force
        Uninstall @("-Uninstall")
        Assert-Removed
    }

    foreach ($what in "live-work", "live-h0x") {
        $list = if ($what -eq "live-h0x") { '{"sessions": [{"name": "side", "running": true}, {"name": "old", "running": false}]}' } else { $live }
        $stop = if ($what -eq "live-h0x") { "h0x stop side" } else { "core stop work" }
        foreach ($answer in $null, "", "n", "yesterday", "y", "-Yes") {
            New-World "running: $what, answer: '$answer'"
            Put "$switches\$what" $list
            $before = Everything
            if ($null -eq $answer) { Uninstall @("-Uninstall") }
            elseif ($answer -eq "-Yes") { Uninstall @("-Uninstall", "-Yes") }
            else { Uninstall @("-Uninstall") @($answer) }
            if ($answer -in "y", "-Yes") {
                Assert-Removed
                Assert ((Get-Content "$switches\events") -contains $stop) "it was not stopped"
            } else {
                Assert ($code -ne 0) "it says it worked"
                Assert ((Everything) -ceq $before) "something changed"
                Assert (-not (Test-Path "$switches\events")) "something was stopped"
            }
        }
    }

    New-World "data goes only after a typed yes"
    $before = Everything
    foreach ($options in @("-Uninstall", "-RemoveData"), @("-Uninstall", "-RemoveData", "-Yes")) {
        Uninstall $options
        Assert ($code -ne 0 -and (Everything) -ceq $before) "without a terminal something changed"
    }
    $kept = Snapshot $data
    # -Yes does not answer this question.
    Uninstall @("-Uninstall", "-RemoveData", "-Yes") @("y")
    Assert-Removed
    Assert ($said -match "ASKED .*yes") "it did not ask"
    Assert ((Snapshot $data) -ceq $kept) "data went without a yes"
    Uninstall @("-Uninstall", "-RemoveData") @("yes")
    Assert ($code -eq 0) "exit code $code"
    foreach ($folder in $data) {
        Assert ($said -match ([regex]::Escape($folder) + " \([\d.,]+ MB\)")) "$folder is not listed with its size"
        Assert (-not (Test-Path -LiteralPath $folder)) "$folder is still there"
    }

    foreach ($stuck in $false, $true) {
        New-World "the app is open, stuck: $stuck"
        Put "$switches\open"
        if ($stuck) { Put "$switches\stuck" }
        $before = Everything
        $app = Start-Process "$ade\h0x-ade.exe" -ArgumentList "stay" -WindowStyle Hidden -PassThru
        try {
            Uninstall @("-Uninstall")
            Assert (@(Get-Content "$switches\events")[0] -eq "app do app.quit") "the app was not asked to quit first"
            if ($stuck) {
                Assert ($code -ne 0 -and (Everything) -ceq $before) "something changed under an open app"
                Uninstall @("-Uninstall", "-FromSetup")
                Assert ($code -eq 2) "Setup is told $code, not that nothing was removed"
            } else { Assert-Removed }
        } finally {
            Remove-Item "$switches\open" -ErrorAction SilentlyContinue
            $app.WaitForExit(10000) | Out-Null
        }
    }

    New-World "a file in use is named, and goes the next time"
    $held = [IO.File]::Open("$core\conpty\conpty.dll", "Open", "Read", "None")
    try { Uninstall @("-Uninstall") } finally { $held.Close() }
    Assert ($code -ne 0) "it says it worked"
    Assert ($said.Contains("$core\conpty")) "the file in use is not named"
    Assert (-not (Test-Path $ade)) "the rest is not removed"
    # The next run may find no h0x-core.exe any more: what it left must still go.
    Uninstall @("-Uninstall")
    Assert-Removed

    New-World "Setup removes the app folder itself"
    Uninstall @("-Uninstall", "-FromSetup")
    Assert ($code -eq 0) "exit code $code"
    Assert (Test-Path "$ade\h0x-ade.exe") "the app folder is Setup's"
    Assert (-not (Test-Path $core)) "the core is still there"
    New-World "Setup with running terminals"
    Put "$switches\live-work" $live
    $before = Everything
    Uninstall @("-Uninstall", "-FromSetup")
    Assert ($code -eq 2 -and (Everything) -ceq $before) "exit code $code, or something changed"

    New-World "other people's things with our names"
    Remove-Item -LiteralPath $ade, $core -Recurse -Force
    Put "$ade\resources\app.asar"   # the old Electron h0x-ADE
    Put "$ade\h0x-ade.ico"
    Put "$core\h0x-core.exe" "not a program"
    Set-ItemProperty -LiteralPath $runKey -Name HyperOx -Value "C:\other\h0x-ade.exe"
    Set-ItemProperty -LiteralPath $toastKey -Name IconUri -Value "C:\other\icon.png"
    Set-Shortcut "$env:SystemRoot\System32\notepad.exe"
    Uninstall @("-Uninstall")
    foreach ($path in "$ade\resources\app.asar", "$ade\h0x-ade.ico", "$core\h0x-core.exe", $toastKey, $menu) { Assert (Test-Path -LiteralPath $path) "$path was removed" }
    Assert ((Get-ItemProperty -LiteralPath $runKey).HyperOx -eq "C:\other\h0x-ade.exe") "another program's start at login was removed"
    Assert (((Raw-Path) -split ";") -contains $ade) "the PATH entry of a folder that stays was removed"

    New-World "a linked core folder is a package manager's"
    Move-Item -LiteralPath $core "$programs\package"
    New-Item -ItemType Junction -Path $core -Target "$programs\package" | Out-Null
    $kept = Snapshot "$programs\package"
    Uninstall @("-Uninstall")
    Assert ((Snapshot "$programs\package") -ceq $kept) "files behind the link were removed"

    # A person's own things, in an app folder; $tag tells one folder's from another's.
    $yours = [ordered]@{ "notes.txt" = "mine"; ".hidden" = "mine too"; "unins notes.txt" = "mine"; "my folder\deep\a b.txt" = "deep`r`n$([char]0)" }
    function Put-Yours($folder, $tag = "") {
        foreach ($name in $yours.Keys) { Put "$folder\$name" "$($yours[$name])$tag" }
        (Get-Item -LiteralPath "$folder\.hidden").Attributes = "Hidden"
    }
    function Has-Yours($folder, $tag = "") {
        foreach ($name in $yours.Keys) {
            if (-not (Test-Path -LiteralPath "$folder\$name") -or [IO.File]::ReadAllText("$folder\$name") -cne "$($yours[$name])$tag") { return $false }
        }
        return $true
    }
    function Your-Places { @(Get-ChildItem -LiteralPath $programs -Directory -Force | Where-Object { $_.Name -like "h0x-ade.your-files*" } | ForEach-Object { $_.FullName }) }
    # An error's text is wrapped at the console's width.
    function Says($text) { ($said -replace "\s", "").Contains(($text -replace "\s", "")) }
    # Runs the script with these variables set, then puts them back.
    function With-Env($vars, $block) {
        $was = @{}
        foreach ($name in $vars.Keys) { $was[$name] = [Environment]::GetEnvironmentVariable($name); [Environment]::SetEnvironmentVariable($name, $vars[$name]) }
        try { & $block } finally { foreach ($name in $was.Keys) { [Environment]::SetEnvironmentVariable($name, $was[$name]) } }
    }

    # An install from a release in the test's folder: a function stands in for curl.exe.
    foreach ($name in "h0x-ade.exe", "h0x-voice.exe", "h0x-ade.svg", "h0x-ade.ico") { Put "$tmp\release\h0x-ade\$name" "new" }
    & "$env:SystemRoot\System32\tar.exe" -czf "$tmp\release.tar.gz" -C "$tmp\release" h0x-ade
    if ($LASTEXITCODE) { throw "the test release was not packed" }
    $stream = [IO.File]::OpenRead("$tmp\release.tar.gz")
    try { $sha = -join ([Security.Cryptography.SHA256]::Create().ComputeHash($stream) | ForEach-Object { $_.ToString("x2") }) } finally { $stream.Close() }
    Put "$tmp\latest.json" "{`"version`":`"9.9.9`",`"core_min`":`"0.1.31`",`"targets`":{`"windows-x86_64`":{`"url`":`"$env:H0X_ADE_RELEASES_URL/app.tar.gz`",`"sha256`":`"$sha`"}}}"
    Put "$tmp\installs.ps1" (@'
function curl.exe {
    $out = $args[[Array]::IndexOf($args, "-o") + 1]
    $from = if ("$args" -match "latest\.json") { "latest.json" } else { "release.tar.gz" }
    Copy-Item -LiteralPath "TMP\$from" -Destination $out
    $global:LASTEXITCODE = 0
}
# The new app cannot move in.
function Rename-Item($Path, $NewName) {
    if ($env:H0X_TEST_STOP_SWAP -and $Path -like "*.new") { throw "injected move failure" }
    Microsoft.PowerShell.Management\Rename-Item -LiteralPath $Path -NewName $NewName
}
'@.Replace("TMP", $tmp) + "`n" + [IO.File]::ReadAllText($installer))
    New-Item -ItemType Directory -Force "$tmp\temp" | Out-Null
    function Install($temp = "$tmp\temp") {
        With-Env @{ TEMP = $temp; TMP = $temp } {
            $ErrorActionPreference = "Continue"
            $script:said = $null | & $powershell -NoProfile -ExecutionPolicy Bypass -File "$tmp\installs.ps1" 2>&1 | Out-String -Width 4096
            $script:code = $LASTEXITCODE
        }
    }

    New-World "a reinstall moves your files out of the app folder"
    Put-Yours $ade
    Put "$ade\desktop.ini"
    Put "$ade.your-files\notes.txt" "from before"
    Install
    Assert ($code -eq 0) "exit code $code"
    Assert ([IO.File]::ReadAllText("$ade\h0x-ade.exe") -eq "new") "the app was not replaced"
    Assert (Has-Yours "$ade.your-files-2") "your files are not in $ade.your-files-2"
    Assert (-not (Test-Path "$ade.your-files-2\desktop.ini")) "desktop.ini counts as yours"
    Assert ((Says "$ade.your-files-2")) "the place is not named"
    Assert ([IO.File]::ReadAllText("$ade.your-files\notes.txt") -eq "from before") "an earlier folder was used again"
    foreach ($left in "both", "only .old") {
        New-World "a reinstall whose new app cannot move in, there before: $left"
        if ($left -eq "only .old") {
            Remove-Item -LiteralPath "$ade.old" -Recurse -Force
            Move-Item -LiteralPath $ade "$ade.old"
        }
        With-Env @{ H0X_TEST_STOP_SWAP = "1" } { Install }
        Assert ($code -ne 0 -and (Says "the earlier one stays")) "exit code $code"
        Assert ([IO.File]::ReadAllText("$ade\h0x-ade.svg") -eq "mine") "the earlier app is not back"
        Assert (Test-Path "$ade\h0x-ade.exe") "it has no program"
        Assert (-not (Test-Path "$ade.old") -and -not (Test-Path "$ade.new")) "a copy was left beside it"
    }
    New-World "a reinstall with only Windows' own files makes no folder"
    Put "$ade\desktop.ini"
    Put "$ade\Thumbs.db"
    Install
    Assert ($code -eq 0 -and [IO.File]::ReadAllText("$ade\h0x-ade.exe") -eq "new") "exit code $code"
    Assert (-not (Your-Places)) "a folder was made"
    # The shortcut is made, or taken over, for a user name with letters outside the ANSI
    # code page; an uninstall removes it, but not one that points elsewhere by then.
    $odd = "$tmp\$([char]0x010D)$([char]0x65E5) user"
    function Menu-Link { (New-Object -ComObject Shell.Application).NameSpace([string](Split-Path $menu)).ParseName("HyperOx.lnk").GetLink }
    foreach ($before in "none", "another folder's") {
        foreach ($elsewhere in $false, $true) {
            New-World "letters outside the code page, shortcut before: $before, elsewhere at the end: $elsewhere"
            if ($before -eq "none") { Remove-Item -LiteralPath $menu }
            Put-Program "$odd\Programs\h0x-core\h0x-core.exe"
            New-Item -ItemType Directory -Force "$odd\Temp" | Out-Null
            With-Env @{ LOCALAPPDATA = $odd } {
                Install "$odd\Temp"
                Assert ($code -eq 0) "exit code $code"
                Assert ([IO.File]::ReadAllText("$odd\Programs\h0x-ade\h0x-ade.exe") -eq "new") "the app is not there"
                Assert (-not (Get-ChildItem -LiteralPath "$odd\Temp" -Filter "h0x-ade-install-*")) "the download stays"
                $link = Menu-Link
                Assert ($link.Path -ceq "$odd\Programs\h0x-ade\h0x-ade.exe") "the shortcut opens $($link.Path)"
                if ($elsewhere) {
                    $link.Path = "$odd\Programs\h0x-ade-notes\h0x-ade.exe"
                    $link.Save()
                }
                Uninstall @("-Uninstall")
                Assert ($code -eq 0) "exit code $code"
                Assert (-not (Test-Path -LiteralPath "$odd\Programs\h0x-ade")) "the app is still there"
                Assert ((Test-Path -LiteralPath $menu) -eq $elsewhere) "the shortcut: $(Test-Path -LiteralPath $menu)"
            }
            Remove-Item -LiteralPath $odd -Recurse -Force
        }
    }

    New-World "a reinstall stops when your file cannot move"
    Put-Yours $ade
    $before = [Convert]::ToBase64String([IO.File]::ReadAllBytes("$ade\h0x-ade.exe"))
    $held = [IO.File]::Open("$ade\unins notes.txt", "Open", "Read", "None")
    try { Install } finally { $held.Close() }
    Assert ($code -ne 0 -and (Says "Nothing was replaced")) "exit code $code"
    Assert ([Convert]::ToBase64String([IO.File]::ReadAllBytes("$ade\h0x-ade.exe")) -eq $before) "the app was replaced"
    foreach ($name in $yours.Keys) {
        $at = @(@($ade) + @(Your-Places) | Where-Object { Test-Path -LiteralPath "$_\$name" })
        Assert ($at.Count -eq 1 -and [IO.File]::ReadAllText("$($at[0])\$name") -ceq $yours[$name]) "$name is lost"
    }
    foreach ($place in Your-Places) { Assert ((Says $place)) "$place is not named" }

    New-World "an uninstall moves your files out of the app and its old copies"
    $copies = $ade, "$ade.previous", "$ade.old", "$ade.failed-1"
    foreach ($copy in $copies) { Put-Yours $copy (Split-Path $copy -Leaf) }
    # An old copy without its icon is one too.
    Remove-Item "$ade.failed-1\h0x-ade.svg", "$ade.failed-1\h0x-ade.ico", "$ade.failed-1\h0x-ade-notify.png"
    Uninstall @("-Uninstall")
    Assert-Removed
    Assert (@(Your-Places).Count -eq 4) "$(Your-Places)"
    foreach ($copy in $copies) {
        $place = @(Your-Places | Where-Object { Has-Yours $_ (Split-Path $copy -Leaf) })
        Assert ($place.Count -eq 1) "the files of $copy are lost"
        Assert ((Says $place[0])) "$($place[0]) is not named"
    }
    New-World "Setup's own files go, also what a killed Setup left; files that only start like them stay"
    foreach ($name in "unins000.exe", "unins000.dat", "is-A1B2C.tmp", "uninspiring.dat", "is-notes.tmp", "is-notes.tmp.txt") { Put "$ade\$name" }
    Uninstall @("-Uninstall")
    Assert-Removed
    Assert (@(Your-Places).Count -eq 1) "$(Your-Places)"
    $names = (Get-ChildItem -LiteralPath @(Your-Places)[0] -Force | ForEach-Object { $_.Name } | Sort-Object) -join ", "
    Assert ($names -eq "is-notes.tmp, is-notes.tmp.txt, uninspiring.dat") "your files are: $names"
    foreach ($copy in $copies) {
        New-World "an uninstall stops when your file in $copy cannot move"
        Put "$copy\notes.txt"
        $before = Everything
        $held = [IO.File]::Open("$copy\notes.txt", "Open", "Read", "None")
        try { Uninstall @("-Uninstall") } finally { $held.Close() }
        Assert ($code -ne 0 -and (Says "Nothing was removed")) "exit code $code"
        Assert ((Everything) -ceq $before) "something changed"
    }

    # Setup was told to use a folder with other things in it.
    $tools = "$tmp\Tools"
    foreach ($foreign in $true, $false) {
        foreach ($fromSetup in $false, $true) {
            New-World "a custom Setup folder, other files: $foreign, from Setup: $fromSetup"
            Put-App $tools
            Put-App "$tools.previous"
            Put "$tools\unins001.exe"
            Put "$tools\unins001.dat"
            New-Item -Path $setupKey -Force | Out-Null
            Set-ItemProperty -LiteralPath $setupKey -Name InstallLocation -Value "$tools\"
            Set-ItemProperty -LiteralPath $setupKey -Name UninstallString -Value "`"$tools\unins001.exe`""
            if ($foreign) {
                Put-Yours $tools
                # Another program's uninstaller.
                Put "$tools\unins000.exe" "another's"
                Put "$tools\unins000.dat" "another's"
                Put "$tools.previous\notes.txt" "an old note"
            }
            Uninstall $(if ($fromSetup) { "-Uninstall", "-FromSetup" } else { "-Uninstall" })
            Assert ($code -eq 0) "exit code $code"
            if ($foreign) {
                Assert (Has-Yours $tools) "your files left $tools"
                foreach ($name in "unins000.exe", "unins000.dat") { Assert (Test-Path "$tools\$name") "another program's $name was removed" }
                $note = @(Get-ChildItem -LiteralPath $tmp -Directory | Where-Object { $_.Name -like "Tools.*" -and (Test-Path "$($_.FullName)\notes.txt") })
                Assert ($note.Count -eq 1 -and [IO.File]::ReadAllText("$($note[0].FullName)\notes.txt") -eq "an old note") "the note in the old copy is lost"
            }
            if ($fromSetup) {
                Assert (Test-Path "$tools\h0x-ade.exe") "the app's files are Setup's to remove"
            } else {
                foreach ($name in "h0x-ade.exe", "h0x-voice.exe", "h0x-ade.svg", "h0x-ade.ico", "h0x-ade-notify.png", "LICENSE", "THIRD-PARTY-NOTICES", "unins001.exe", "unins001.dat") {
                    Assert (-not (Test-Path "$tools\$name")) "our $name is still there"
                }
                Assert ((Test-Path $tools) -eq $foreign) "the folder goes only when it is empty"
                Assert (-not (Test-Path $setupKey)) "Setup's entry is still there"
            }
            Get-ChildItem -LiteralPath $tmp -Directory | Where-Object { $_.Name -like "Tools.*" } | Remove-Item -Recurse -Force
        }
    }

    # A core folder of the person's own choice, with other programs' files under the same names.
    New-World "a custom core folder"
    Put-Program "$tools\h0x-core.exe"
    Put-Program "$tools\previous\h0x-core.exe"
    foreach ($name in "conpty\conpty.dll", "conpty\x64\OpenConsole.exe", "h0x-core-tools\h0x-wt.exe") { Put "$tools\$name" }
    Put "$tools\last-good.json" '{"version":"0.1.31"}'
    $theirs = "conpty\mine.dll", "conpty\x64\mine.exe", "THIRD-PARTY-NOTICES\notice", "previous\mine.txt", "h0x-core-tools\mine.exe", "h0x-core.txt", "notes.txt"
    foreach ($name in $theirs) { Put "$tools\$name" "another's" }
    With-Env @{ H0X_CORE_INSTALL_DIR = $tools } { Uninstall @("-Uninstall") }
    Assert-Removed
    foreach ($name in $theirs) { Assert ((Test-Path "$tools\$name") -and [IO.File]::ReadAllText("$tools\$name") -eq "another's") "$name was removed" }
    foreach ($name in "h0x-core.exe", "previous\h0x-core.exe", "conpty\conpty.dll", "conpty\x64\OpenConsole.exe", "h0x-core-tools\h0x-wt.exe", "last-good.json") {
        Assert (-not (Test-Path "$tools\$name")) "our $name is still there"
    }
    New-World "a custom core folder whose previous, conpty and last-good.json are another program's"
    Put-Program "$tools\h0x-core.exe"
    $theirs = "conpty\mine.dll", "previous\mine.txt", "last-good.json"
    foreach ($name in $theirs) { Put "$tools\$name" "another's" }
    With-Env @{ H0X_CORE_INSTALL_DIR = $tools } { Uninstall @("-Uninstall") }
    Assert-Removed
    foreach ($name in $theirs) { Assert (Test-Path "$tools\$name") "$name was removed" }

    # Data folders a variable chose. The home folder and the drive are stand-ins, each with our mark in it.
    $people = "$tmp\people"
    foreach ($folder in "$people\me", $people, "$people\me\data", "$tmp\drive") { Put "$folder\signin-done" }
    foreach ($name in "notes.txt", "config.toml") { Put "$people\me\plain\$name" }
    New-Item -ItemType Directory -Force "$people\me\empty", "$people\me\sub" | Out-Null
    New-Item -ItemType Junction -Path "$people\me\link" -Target "$people\me\data" | Out-Null
    $drive = @("Q:", "R:", "T:" | Where-Object { -not (Test-Path "$_\") })[0]
    subst.exe $drive "$tmp\drive"
    if ($LASTEXITCODE) { throw "no stand-in drive" }
    Push-Location "$people\me"
    try {
        $left = "$drive\", "$drive/", "$people\me", "$people\me\", "$people\me\sub\..", $people, "data", ".\data", "$people\me\link", "$people\me\plain", "$people\me\empty"
        foreach ($value in $left) {
            New-World "H0X_ADE_HOME is $value"
            $kept = Snapshot $people, "$tmp\drive"
            With-Env @{ H0X_ADE_HOME = $value; USERPROFILE = "$people\me" } { Uninstall @("-Uninstall", "-RemoveData") @("yes") }
            Assert ($code -eq 0) "exit code $code"
            Assert ((Says "h0x-ade: left $value alone: ")) "it is not named"
            Assert ((Snapshot $people, "$tmp\drive") -ceq $kept) "it was removed"
            Assert ((Test-Path "$people\me\link") -and (Test-Path "$people\me\empty")) "a link or a folder was removed"
            Assert (-not (Test-Path "$env:APPDATA\h0x-core")) "the default folders go as before"
        }
        foreach ($mark in "signin-done", "accounts.json", "update-state.json") {
            # Our file in it proves nothing about the others.
            New-World "H0X_ADE_HOME with our $mark"
            Put "$people\me\ours\$mark"
            With-Env @{ H0X_ADE_HOME = "$people\me\ours"; USERPROFILE = "$people\me" } { Uninstall @("-Uninstall", "-RemoveData") @("yes") }
            Assert ($code -eq 0) "exit code $code"
            Assert (Test-Path "$people\me\ours\$mark") "it was removed"
            Assert (Says "left $people\me\ours alone: you chose this folder") "it is not named"
        }
    } finally {
        Pop-Location
        subst.exe $drive /d
        Remove-Junction "$people\me\link"
    }
    New-World "only our own folders under XDG_CONFIG_HOME and XDG_STATE_HOME go"
    $ours = "config\h0x-ade", "config\h0x-core", "state\h0x-core", "config\h0x", "state\h0x"
    $theirs = "config\notes", "config\h0x-notes\notes", "state\other\notes"
    foreach ($folder in $ours) { Put "$tmp\xdg\$folder\notes" }
    foreach ($name in $theirs) { Put "$tmp\xdg\$name" }
    With-Env @{ XDG_CONFIG_HOME = "$tmp\xdg\config"; XDG_STATE_HOME = "$tmp\xdg\state" } { Uninstall @("-Uninstall", "-RemoveData") @("yes") }
    Assert ($code -eq 0) "exit code $code"
    foreach ($folder in $ours) { Assert (-not (Test-Path "$tmp\xdg\$folder")) "$folder is still there" }
    foreach ($name in $theirs) { Assert (Test-Path "$tmp\xdg\$name") "$name was removed" }
    foreach ($folder in $data) {
        New-World "a default data folder that is a link: $folder"
        Move-Item -LiteralPath $folder "$folder.elsewhere"
        New-Item -ItemType Junction -Path $folder -Target "$folder.elsewhere" | Out-Null
        $kept = Snapshot "$folder.elsewhere"
        try {
            Uninstall @("-Uninstall", "-RemoveData") @("yes")
            Assert ($code -eq 0) "exit code $code"
            Assert (Test-Path -LiteralPath $folder) "the link was removed"
            Assert ((Says "left $folder alone: it is a link")) "it is not named"
            Assert ((Snapshot "$folder.elsewhere") -ceq $kept) "files behind the link were removed"
        } finally {
            Remove-Junction $folder
            Remove-Item -LiteralPath "$folder.elsewhere" -Recurse -Force
        }
    }

    foreach ($how in "silent", "stuck") {
        New-World "an h0x that is $how"
        Put "$switches\h0x-$how"
        Put "$switches\live-h0x" '{"sessions": [{"name": "side", "running": true}]}'
        Put "$switches\open"
        $process = Start-Process "$standalone\releases\0.9.9\h0x.exe" -ArgumentList "stay" -WindowStyle Hidden -PassThru
        try {
            $before = Everything
            Uninstall @("-Uninstall")
            Assert ($code -ne 0 -and (Everything) -ceq $before) "it was not asked about"
            Uninstall @("-Uninstall", "-Yes", "-RemoveData") @("yes")
        } finally {
            Remove-Item "$switches\open" -ErrorAction SilentlyContinue
            $process.WaitForExit(10000) | Out-Null
        }
        Assert ($code -ne 0) "it says it worked"
        Assert ((Says "h0x is still running, so it stays")) "it does not say so"
        Assert (Test-Path "$standalone\current\h0x.exe") "h0x was removed"
        Assert ((Test-Path "$env:APPDATA\h0x\work\history") -and (Test-Path "$env:LOCALAPPDATA\h0x\work\history")) "its data was removed"
        Assert (-not (Test-Path $ade)) "the app stayed"
    }

    New-World "a wrong option installs and removes nothing"
    $before = Everything
    foreach ($options in @("-Bogus"), @("uninstall"), @("-Uninstall", "-Bogus"), @("-Yes"), @("-RemoveData"), @("-FromSetup")) {
        Uninstall $options
        Assert ((Everything) -ceq $before) "$options changed something"
        Assert ($said -notmatch "Installing|cannot reach|uninstalled") "$options did something"
    }
    foreach ($name in "H0X_TERMINAL_ID", "H0X_ENV") {
        [Environment]::SetEnvironmentVariable($name, "1")
        try { Uninstall @("-Uninstall", "-Yes") } finally { [Environment]::SetEnvironmentVariable($name, $null) }
        Assert ($code -ne 0 -and (Everything) -ceq $before) "$name is set, and something changed"
    }
    Write-Host "Uninstall checks passed."
# A stand-in that failed on purpose may have been the last program.
exit 0
} finally {
    Clear-World
    if ($wasKind) { $key.SetValue("Path", $wasPath, $wasKind) } else { $key.DeleteValue("Path", $false) }
    $key.Close()
    foreach ($name in $wasEnv.Keys) { [Environment]::SetEnvironmentVariable($name, $wasEnv[$name]) }
    Remove-Item -LiteralPath $tmp -Recurse -Force -ErrorAction SilentlyContinue
}
