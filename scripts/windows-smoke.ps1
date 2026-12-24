# Install Shellscape on a real Windows, open its window, drive the shell in
# it and uninstall again. Run by release.yml on the freshly built installers.
#
#   pwsh scripts/windows-smoke.ps1 -Dist dist -Out smoke
#
# Changes the machine it runs on (installs and uninstalls Shellscape), so
# only use it on a throwaway one. Logs and screenshots are left in -Out.
# Carries on after a failed check and fails at the end, naming them all.
param(
    [Parameter(Mandatory)] [string] $Dist,
    [Parameter(Mandatory)] [string] $Out,
    # Used by the script itself: the part that runs as another user.
    [switch] $AsOtherUser
)
$ErrorActionPreference = 'Stop'
[Console]::OutputEncoding = [System.Text.Encoding]::UTF8
Add-Type -AssemblyName System.Drawing, System.Windows.Forms

$Dist = (Resolve-Path $Dist).Path
$Out = (New-Item -ItemType Directory -Force $Out).FullName

$script:failed = @()
function Assert([bool] $ok, [string] $what) {
    if ($ok) { Write-Host "  ok: $what" } else {
        Write-Host "  FAILED: $what"
        $script:failed += $what
    }
}

Add-Type @'
using System;
using System.Collections.Generic;
using System.Runtime.InteropServices;
using System.Text;

public static class Win {
    delegate bool EnumProc(IntPtr window, IntPtr arg);
    [DllImport("user32.dll")] static extern bool EnumWindows(EnumProc f, IntPtr arg);
    [DllImport("user32.dll")] static extern bool EnumChildWindows(IntPtr window, EnumProc f, IntPtr arg);
    [DllImport("user32.dll")] static extern uint GetWindowThreadProcessId(IntPtr window, out uint pid);
    [DllImport("user32.dll")] static extern bool IsWindowVisible(IntPtr window);
    [DllImport("user32.dll")] static extern bool IsWindowEnabled(IntPtr window);
    [DllImport("user32.dll")] static extern IntPtr GetDlgItem(IntPtr dialog, int id);
    [DllImport("user32.dll")] static extern bool PostMessage(IntPtr window, uint msg, IntPtr w, IntPtr l);
    [DllImport("user32.dll", CharSet = CharSet.Unicode)]
    static extern IntPtr SendMessageTimeout(IntPtr window, uint msg, IntPtr w, StringBuilder l, uint flags, uint ms, out IntPtr result);
    [DllImport("user32.dll")] public static extern bool SetForegroundWindow(IntPtr window);

    static string Text(IntPtr window) {
        var text = new StringBuilder(512);
        SendMessageTimeout(window, 0x0D /* WM_GETTEXT */, (IntPtr)512, text, 2, 1000, out _);
        return text.ToString();
    }

    // The enabled dialog of a process: a message box disables its owner.
    public static IntPtr Dialog(uint pid) {
        var found = IntPtr.Zero;
        EnumWindows((w, _) => {
            GetWindowThreadProcessId(w, out var owner);
            if (owner == pid && IsWindowVisible(w) && IsWindowEnabled(w) && found == IntPtr.Zero) found = w;
            return true;
        }, IntPtr.Zero);
        return found;
    }

    public static string Describe(IntPtr dialog) {
        var texts = new List<string> { Text(dialog) };
        EnumChildWindows(dialog, (w, _) => {
            if (IsWindowVisible(w) && Text(w) != "") texts.Add(Text(w));
            return true;
        }, IntPtr.Zero);
        return string.Join(" | ", texts);
    }

    // Press the default button (Next, Install, Finish, OK) when it is enabled.
    public static void Accept(IntPtr dialog) {
        var button = GetDlgItem(dialog, 1);
        if (button != IntPtr.Zero && IsWindowEnabled(button))
            PostMessage(dialog, 0x111 /* WM_COMMAND */, (IntPtr)1, button);
    }
}
'@

function Invoke-Installer([string] $exe, [string] $arguments) {
    $p = Start-Process $exe -ArgumentList $arguments -PassThru
    $null = $p.Handle # keeps ExitCode readable
    if (-not $p.WaitForExit(180000)) { $p.Kill(); throw "$exe did not finish" }
    if ($p.ExitCode -ne 0) { throw "$exe $arguments exited with $($p.ExitCode)" }
}

function Wait-Gone([string] $path) {
    # The NSIS uninstaller continues in a copy of itself after returning.
    for ($i = 0; $i -lt 60 -and (Test-Path $path); $i++) { Start-Sleep 1 }
    -not (Test-Path $path)
}

# Screenshot the desktop.
function Save-Screenshot([string] $path) {
    $b = [System.Windows.Forms.Screen]::PrimaryScreen.Bounds
    $bmp = [System.Drawing.Bitmap]::new($b.Width, $b.Height)
    $g = [System.Drawing.Graphics]::FromImage($bmp)
    $g.CopyFromScreen($b.Location, [System.Drawing.Point]::Empty, $b.Size)
    $bmp.Save($path)
    $g.Dispose()
    $bmp.Dispose()
}

# Open the installed program with `shell` and use it like a person would.
function Test-App([string] $name, [string] $exe, [string] $shell) {
    $dir = (New-Item -ItemType Directory -Force (Join-Path $Out $name)).FullName
    @('name,size,owner', 'alpha,10,root', 'beta,20,admin', 'gamma,30,guest') |
        Set-Content (Join-Path $dir 'files.csv')
    $null = New-Item -ItemType Directory -Force (Join-Path $dir 'plugins')
    $config = Join-Path $dir 'config.toml'
    Set-Content $config "[shell]`nprogram = `"$shell`""

    # A plugin next to the config: runs WebAssembly compiled on this machine.
    Copy-Item (Join-Path $PSScriptRoot '../market/plugins/hello') (Join-Path $dir 'plugins/hello') -Recurse

    $env:SMOKE_DIR = $dir
    $env:SHELLSCAPE_CONFIG = $config
    $env:SHELLSCAPE_LOG_DIR = $dir
    $env:SHELLSCAPE_STATE_DIR = Join-Path $dir 'state'
    # `;` separates steps; `\n` is Enter.
    $env:SHELLSCAPE_SCRIPT = @(
        'wait:10000', 'dump'
        'type:Write-Output "你好 smoke" > $env:SMOKE_DIR\typed.txt\n', 'wait:2000'
        'type:cd C:\Windows\n', 'wait:2000'
        'type:cat $env:SMOKE_DIR\files.csv\n', 'wait:3000'
        'palette', 'palette-query:统计上一条输出', 'palette-run', 'wait:3000'
        'split-right', 'wait:5000', 'new-tab', 'wait:5000', 'dump', 'tab:1'
        'wait:12000', 'quit'
    ) -join '; '

    # Explorer and the Start menu start programs in their own directory.
    $p = Start-Process $exe -WorkingDirectory (Split-Path $exe) -PassThru
    $null = $p.Handle
    $log = Join-Path $dir 'shellscape.log'
    # The last step before the final wait: the window now shows two panes.
    for ($i = 0; $i -lt 90 -and -not $p.HasExited; $i++) {
        if ((Test-Path $log) -and (Select-String $log -Pattern 'script: Action\(SelectTab' -Quiet)) { break }
        Start-Sleep 1
    }
    Start-Sleep 2
    Save-Screenshot (Join-Path $dir 'screen.png')
    $console = Get-Process OpenConsole -ErrorAction SilentlyContinue |
        Where-Object Path -Like "$(Split-Path $exe)*"
    $exited = $p.WaitForExit(60000)
    if (-not $exited) { $p.Kill() }

    $text = if (Test-Path $log) { Get-Content $log -Raw } else { '' }
    Write-Host "----- $name log"; Write-Host $text; Write-Host '-----'
    Assert $exited 'the window closes on quit'
    Assert ($p.ExitCode -eq 0) "exit code 0 (got $($p.ExitCode))"
    Assert (-not (Get-ChildItem $dir -Filter 'crash-*.txt')) 'no crash report'
    Assert ($text -match 'GPU: ') 'a GPU adapter draws the window'
    Assert ($text -notmatch ' ERROR ') 'no errors in the log'
    $typed = Join-Path $dir 'typed.txt'
    Assert ((Test-Path $typed) -and (Get-Content $typed -Raw).Trim() -eq '你好 smoke') 'typed text (with Chinese) reaches the shell'
    Assert ($text -match 'cwd=Some\("C:[\\/]+Windows"\)') 'the shell reports its directory'
    Assert ($text -match 'output is a Csv table \(3 rows\)') 'command output becomes a table'
    Assert ($text -match 'plugin .*: Notify') 'a plugin runs'
    Assert ($null -ne $console) 'the shells run in the bundled ConPTY'
    Assert ($text -match 'dump: tabs=2 ') 'a second tab opens'
    Assert ($text -match 'dump:   tab 1 pane 1 ') 'the window splits'
    $first = [regex]::Match($text, 'cwd=Some\("([^"]*)"\)').Groups[1].Value -replace '[\\/]+', '/'
    Assert ($first -eq ($env:USERPROFILE -replace '\\', '/')) "the first shell starts in the home directory (got $first)"
}

$setup = Join-Path $Dist 'Shellscape-x86_64-setup.exe'
$msi = Join-Path $Dist 'Shellscape-x86_64.msi'
$perUser = Join-Path $env:LOCALAPPDATA 'Shellscape'
$perMachine = Join-Path $env:ProgramFiles 'Shellscape'
$programs = 'shellscape.exe', 'conpty.dll', 'OpenConsole.exe'

# Click through an installer the way a user in a hurry does: always the
# default button.
function Invoke-Wizard([string] $exe, [string[]] $arguments) {
    $p = if ($arguments) { Start-Process $exe -ArgumentList $arguments -PassThru } else { Start-Process $exe -PassThru }
    $null = $p.Handle
    $pages = @()
    for ($i = 0; $i -lt 60 -and -not $p.HasExited; $i++) {
        Start-Sleep 1
        $dialog = [Win]::Dialog($p.Id)
        if ($dialog -eq [IntPtr]::Zero) { continue }
        $page = [Win]::Describe($dialog) -replace '\s+', ' '
        if ($pages.Count -eq 0 -or $pages[-1] -ne $page) {
            $pages += $page
            Write-Host "  page: $($page.Substring(0, [Math]::Min(300, $page.Length)))"
        }
        [Win]::Accept($dialog)
    }
    if (-not $p.HasExited) {
        Save-Screenshot (Join-Path $Out 'wizard-stuck.png')
        $p.Kill()
        Assert $false "the wizard finishes ($exe)"
        return
    }
    Assert ($p.ExitCode -eq 0) "the wizard finishes with exit code 0 (got $($p.ExitCode))"
}

# Start it like a user, with no test settings, and type on the keyboard.
# Leaves it running with a command in progress.
function Start-Daily([string] $target) {
    Get-ChildItem Env:SHELLSCAPE_* | Remove-Item
    if ($target) { Start-Process $target }
    $p = $null
    for ($i = 0; $i -lt 30; $i++) {
        Start-Sleep 1
        $p = Get-Process shellscape -ErrorAction SilentlyContinue | Select-Object -First 1
        if ($p -and $p.MainWindowHandle -ne 0) { break }
    }
    Assert ($null -ne $p) 'it starts'
    if (-not $p) { return }
    Start-Sleep 6 # the shell's prompt
    $null = [Win]::SetForegroundWindow($p.MainWindowHandle)
    Start-Sleep 1
    # Esc closes the tour of the first launch.
    [System.Windows.Forms.SendKeys]::SendWait('{ESC}')
    Start-Sleep 1
    [System.Windows.Forms.SendKeys]::SendWait('ping -t 127.0.0.1{ENTER}')
    for ($i = 0; $i -lt 10 -and -not (Get-Process PING -ErrorAction SilentlyContinue); $i++) { Start-Sleep 1 }
    Assert ($null -ne (Get-Process PING -ErrorAction SilentlyContinue)) 'keys typed on the keyboard reach the shell'
}

function Stop-App {
    Get-Process shellscape -ErrorAction SilentlyContinue | Stop-Process -Force
    Start-Sleep 2
}

# Programs keep working with bytes added at the end, so this tells an old
# installation from a new one.
function Set-Old([string] $dir) {
    # OpenConsole.exe outlives the window by a moment.
    for ($i = 0; $i -lt 30 -and (Get-Process shellscape, OpenConsole -ErrorAction SilentlyContinue | Where-Object Path -Like "$dir\*"); $i++) { Start-Sleep 1 }
    foreach ($f in $programs) { [IO.File]::AppendAllText("$dir\$f", 'OLD') }
}
function Test-Old([string] $dir) {
    foreach ($f in $programs) {
        $path = "$dir\$f"
        if (-not (Test-Path $path)) { return $true }
        $bytes = [IO.File]::ReadAllBytes($path)
        if ([Text.Encoding]::ASCII.GetString($bytes, $bytes.Length - 3, 3) -eq 'OLD') { return $true }
    }
    $false
}

# "Installed apps" entries.
function Get-Installed {
    Get-ChildItem 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall', 'HKLM:\Software\Microsoft\Windows\CurrentVersion\Uninstall' -ErrorAction SilentlyContinue |
        Where-Object { $_.GetValue('DisplayName') -eq 'Shellscape' } |
        ForEach-Object { "$($_.Name) $($_.GetValue('DisplayVersion'))" }
}

# Everything an uninstalled Shellscape may leave are the user's own files.
function Assert-Clean([string] $dir) {
    $left = @(Get-Installed)
    if (Test-Path $dir) {
        $left += Get-ChildItem $dir -Recurse -File | Where-Object {
            -not ($dir -eq $perUser -and $_.FullName -match '\\(logs\\.*|welcomed|history\.jsonl|session\.json)$')
        } | ForEach-Object FullName
    }
    $menus = "$env:APPDATA\Microsoft\Windows\Start Menu", "$env:ProgramData\Microsoft\Windows\Start Menu", [Environment]::GetFolderPath('Desktop'), "$env:PUBLIC\Desktop"
    $left += Get-ChildItem $menus -Recurse -Filter '*Shellscape*' -ErrorAction SilentlyContinue | ForEach-Object FullName
    $left += Get-Process shellscape, PING -ErrorAction SilentlyContinue | ForEach-Object { "process $($_.Path)" }
    Assert ($left.Count -eq 0) "nothing but the user's own files is left$(if ($left) { ': ' + ($left -join '; ') })"
}

# The same .msi as a later version would be: other product code and version.
function New-LaterMsi([string] $path) {
    Copy-Item $msi $path
    $installer = New-Object -ComObject WindowsInstaller.Installer
    $db = $installer.OpenDatabase($path, 1)
    foreach ($q in "UPDATE Property SET Value='{$([guid]::NewGuid().ToString().ToUpper())}' WHERE Property='ProductCode'",
        "UPDATE Property SET Value='0.99.0' WHERE Property='ProductVersion'") {
        $view = $db.OpenView($q)
        $view.Execute()
        $view.Close()
    }
    $info = $db.SummaryInformation(1)
    $info.Property(9) = "{$([guid]::NewGuid().ToString().ToUpper())}"
    $info.Persist()
    $db.Commit()
    $view = $info = $db = $installer = $null
    [GC]::Collect()
    [GC]::WaitForPendingFinalizers()
}

function Test-SetupBasics([string] $shell) {
    Invoke-Installer $setup '/S'
    $exe = Join-Path $perUser 'shellscape.exe'
    Assert (Test-Path $exe) "installed to $perUser"
    Test-App 'setup' $exe $shell
}

function Complete-Smoke {
    if ($script:failed) { throw "$($script:failed.Count) checks failed: $($script:failed -join '; ')" }
    Write-Host 'all checks passed'
}

if ($AsOtherUser) {
    Write-Host "running as $env:USERNAME, home $env:USERPROFILE"
    Test-SetupBasics 'powershell.exe'
    Invoke-Installer (Join-Path $perUser 'uninstall.exe') '/S'
    Assert (Wait-Gone (Join-Path $perUser 'shellscape.exe')) 'uninstalled'
    Start-Sleep 3
    Assert-Clean $perUser
    Complete-Smoke
    exit 0
}

Write-Host '== setup.exe, PowerShell 7'
Test-SetupBasics 'pwsh.exe'
$exe = Join-Path $perUser 'shellscape.exe'
$bytes = [System.Text.Encoding]::ASCII.GetString([System.IO.File]::ReadAllBytes($exe))
Assert ($bytes -notmatch '(?i)vcruntime140') 'needs no Visual C++ runtime'
Assert ((Test-Path "$perUser\conpty.dll") -and (Test-Path "$perUser\OpenConsole.exe")) 'brings its own ConPTY'

Write-Host '== setup.exe over an older, running copy'
Set-Old $perUser
Start-Daily "$env:APPDATA\Microsoft\Windows\Start Menu\Programs\Shellscape\Shellscape.lnk"
Invoke-Installer $setup '/S'
Assert (-not (Test-Old $perUser)) 'every program file is replaced'
Assert (@(Get-Installed).Count -eq 1) 'it is listed once in the installed apps'

Write-Host '== uninstalling a running copy'
Start-Daily $exe
Invoke-Installer (Join-Path $perUser 'uninstall.exe') '/S'
Assert (Wait-Gone $exe) 'uninstalled'
Start-Sleep 3
Assert-Clean $perUser
Assert (Test-Path "$env:APPDATA\shellscape\config.toml") 'the settings are kept'

Write-Host '== clicking through setup.exe, into a path with a space and Chinese characters'
$chinese = 'C:\测试 目录\Shellscape'
Invoke-Wizard $setup "/D=$chinese"
Assert (Test-Path "$chinese\shellscape.exe") "installed to $chinese"
Start-Daily # the last page started it
Stop-App
if (Test-Path "$chinese\shellscape.exe") {
    Set-Old $chinese
    Start-Daily "$chinese\shellscape.exe"
    Invoke-Wizard $setup
    Assert (-not (Test-Old $chinese)) 'clicking through it again replaces the running copy in the same place'
    Start-Sleep 5
    Stop-App
    Invoke-Installer "$chinese\uninstall.exe" '/S'
    Assert (Wait-Gone "$chinese\shellscape.exe") 'uninstalled'
    Start-Sleep 3
    Assert-Clean $chinese
}

Write-Host '== .msi, Windows PowerShell'
Invoke-Installer 'msiexec.exe' "/i `"$msi`" /qn /norestart"
$exe = Join-Path $perMachine 'shellscape.exe'
Assert (Test-Path $exe) "installed to $perMachine"
Test-App 'msi' $exe 'powershell.exe'

Write-Host '== a later .msi over it'
Set-Old $perMachine
$later = Join-Path $env:TEMP 'later.msi'
New-LaterMsi $later
Start-Daily "$env:ProgramData\Microsoft\Windows\Start Menu\Programs\Shellscape\Shellscape.lnk"
Stop-App
Invoke-Installer 'msiexec.exe' "/i `"$later`" /qn /norestart"
Assert (-not (Test-Old $perMachine)) 'every program file is replaced'
$installed = @(Get-Installed)
Assert ($installed.Count -eq 1 -and $installed[0] -match '0\.99\.0') "only the later version is listed (got $installed)"
Invoke-Installer 'msiexec.exe' "/x `"$later`" /qn /norestart"
Assert (Wait-Gone $exe) 'uninstalled'
Assert-Clean $perMachine

Write-Host '== setup.exe for a user without admin rights, whose name has a space and Chinese characters'
$name = '测试 用户'
$password = ConvertTo-SecureString "Aa1!$([guid]::NewGuid())" -AsPlainText -Force
$null = New-LocalUser $name -Password $password
Add-LocalGroupMember -SID 'S-1-5-32-545' -Member $name
$shared = 'C:\shellscape-smoke'
$null = New-Item -ItemType Directory -Force $shared, "$shared\market\plugins", "$shared\out"
Copy-Item $PSScriptRoot "$shared\scripts" -Recurse
Copy-Item (Join-Path $PSScriptRoot '../market/plugins/hello') "$shared\market\plugins\hello" -Recurse
Copy-Item $Dist "$shared\dist" -Recurse
$null = icacls $shared /grant '*S-1-5-32-545:(OI)(CI)M' /T
$p = Start-Process (Get-Process -Id $PID).Path -PassThru -LoadUserProfile -UseNewEnvironment -WorkingDirectory $shared `
    -Credential ([pscredential]::new($name, $password)) `
    -ArgumentList "-NoProfile -Command `"& $shared\scripts\windows-smoke.ps1 -Dist $shared\dist -Out $shared\out -AsOtherUser *> $shared\out\log.txt; exit `$LASTEXITCODE`""
$null = $p.Handle
$done = $p.WaitForExit(240000)
if (-not $done) { $p.Kill($true) }
Get-Content "$shared\out\log.txt" -ErrorAction SilentlyContinue | ForEach-Object { Write-Host "    $_" }
Copy-Item "$shared\out" (Join-Path $Out 'other-user') -Recurse -ErrorAction SilentlyContinue
Assert ($done -and (Select-String "$shared\out\log.txt" -Pattern '^all checks passed' -Quiet)) 'everything works for them'

Complete-Smoke
