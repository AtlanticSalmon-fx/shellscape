# Install Shellscape on a real Windows, open its window, drive the shell in
# it and uninstall again. Run by release.yml on the freshly built installers.
#
#   pwsh scripts/windows-smoke.ps1 -Dist dist -Out smoke
#
# Changes the machine it runs on (installs and uninstalls Shellscape), so
# only use it on a throwaway one. Logs and screenshots are left in -Out.
param(
    [Parameter(Mandatory)] [string] $Dist,
    [Parameter(Mandatory)] [string] $Out
)
$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName System.Drawing, System.Windows.Forms

$Dist = (Resolve-Path $Dist).Path
$Out = (New-Item -ItemType Directory -Force $Out).FullName

function Assert([bool] $ok, [string] $what) {
    if (-not $ok) { throw "FAILED: $what" }
    Write-Host "  ok: $what"
}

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

Write-Host '== setup.exe, PowerShell 7'
Invoke-Installer $setup '/S'
$exe = Join-Path $perUser 'shellscape.exe'
Assert (Test-Path $exe) "installed to $perUser"
$bytes = [System.Text.Encoding]::ASCII.GetString([System.IO.File]::ReadAllBytes($exe))
Assert ($bytes -notmatch '(?i)vcruntime140') 'needs no Visual C++ runtime'
Assert ((Test-Path "$perUser\conpty.dll") -and (Test-Path "$perUser\OpenConsole.exe")) 'brings its own ConPTY'
Test-App 'setup' $exe 'pwsh.exe'
Invoke-Installer (Join-Path $perUser 'uninstall.exe') '/S'
Assert (Wait-Gone $exe) 'uninstalled'

Write-Host '== .msi, Windows PowerShell'
Invoke-Installer 'msiexec.exe' "/i `"$msi`" /qn /norestart"
$exe = Join-Path $perMachine 'shellscape.exe'
Assert (Test-Path $exe) "installed to $perMachine"
Test-App 'msi' $exe 'powershell.exe'
Invoke-Installer 'msiexec.exe' "/x `"$msi`" /qn /norestart"
Assert (Wait-Gone $exe) 'uninstalled'
