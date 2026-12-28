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
$menu = Join-Path ([Environment]::GetFolderPath("Programs")) "HyperOx.lnk"
$powershell = Join-Path $env:SystemRoot "System32\WindowsPowerShell\v1.0\powershell.exe"
foreach ($path in "$env:USERPROFILE\.h0x", "$env:USERPROFILE\.config\h0x-ade", $toastKey, $menu) {
    if (Test-Path -LiteralPath $path) { throw "$path is already on this runner" }
}

$key = [Microsoft.Win32.Registry]::CurrentUser.OpenSubKey("Environment", $true)
$names = $key.GetValueNames()
$wasPath = [string]$key.GetValue("Path", "", [Microsoft.Win32.RegistryValueOptions]::DoNotExpandEnvironmentNames)
$wasKind = if ($names -contains "Path") { $key.GetValueKind("Path") } else { $null }
$wasEnv = @{}
foreach ($name in "LOCALAPPDATA", "APPDATA", "H0X_ADE_RELEASES_URL", "H0X_TEST_SWITCHES") { $wasEnv[$name] = [Environment]::GetEnvironmentVariable($name) }

function Raw-Path { [string]$key.GetValue("Path", "", [Microsoft.Win32.RegistryValueOptions]::DoNotExpandEnvironmentNames) }
function Put($path, $text = "mine") {
    New-Item -ItemType Directory -Force (Split-Path $path) | Out-Null
    [IO.File]::WriteAllText($path, $text)
}
function Put-Program($path) {
    New-Item -ItemType Directory -Force (Split-Path $path) | Out-Null
    Copy-Item -LiteralPath "$tmp\standin.exe" -Destination $path -Force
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
    foreach ($path in "$tmp\Local App Data", "$tmp\Roaming", $switches, "$env:USERPROFILE\.h0x", "$env:USERPROFILE\.config\h0x-ade", $menu, $toastKey) {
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
    foreach ($suffix in ".previous", ".new", ".download", ".old", ".failed-1") { Put "$ade$suffix\file" }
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
        if (me == "h0x-ade") {
            if (line == "stay") { while (File.Exists(At("open"))) System.Threading.Thread.Sleep(100); return 0; }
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
} finally {
    Clear-World
    if ($wasKind) { $key.SetValue("Path", $wasPath, $wasKind) } else { $key.DeleteValue("Path", $false) }
    $key.Close()
    foreach ($name in $wasEnv.Keys) { [Environment]::SetEnvironmentVariable($name, $wasEnv[$name]) }
    Remove-Item -LiteralPath $tmp -Recurse -Force -ErrorAction SilentlyContinue
}
