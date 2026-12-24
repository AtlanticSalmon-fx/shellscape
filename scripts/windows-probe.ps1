param([string] $Dist, [string] $Out)
$ErrorActionPreference = 'Continue'
[Console]::OutputEncoding = [System.Text.Encoding]::UTF8
Add-Type -AssemblyName System.Windows.Forms
Add-Type @'
using System; using System.Text; using System.Collections.Generic; using System.Runtime.InteropServices;
public static class W {
  public delegate bool P(IntPtr h, IntPtr l);
  [DllImport("user32.dll")] public static extern bool EnumWindows(P p, IntPtr l);
  [DllImport("user32.dll")] public static extern bool EnumChildWindows(IntPtr h, P p, IntPtr l);
  [DllImport("user32.dll")] public static extern uint GetWindowThreadProcessId(IntPtr h, out uint pid);
  [DllImport("user32.dll")] public static extern bool IsWindowVisible(IntPtr h);
  [DllImport("user32.dll")] public static extern bool IsWindowEnabled(IntPtr h);
  [DllImport("user32.dll")] public static extern IntPtr GetDlgItem(IntPtr h, int id);
  [DllImport("user32.dll")] public static extern bool SetForegroundWindow(IntPtr h);
  [DllImport("user32.dll")] public static extern bool PostMessage(IntPtr h, uint m, IntPtr w, IntPtr l);
  [DllImport("user32.dll", CharSet=CharSet.Unicode)] public static extern IntPtr SendMessageTimeout(IntPtr h, uint m, IntPtr w, StringBuilder l, uint f, uint t, out IntPtr r);
  public static string Text(IntPtr h) { var s = new StringBuilder(512); IntPtr r; SendMessageTimeout(h, 0x0D, (IntPtr)512, s, 2, 1000, out r); return s.ToString(); }
  public static List<IntPtr> Tops(uint pid) { var a = new List<IntPtr>(); EnumWindows((h, l) => { uint p; GetWindowThreadProcessId(h, out p); if (p == pid && IsWindowVisible(h)) a.Add(h); return true; }, IntPtr.Zero); return a; }
  public static string Texts(IntPtr h) { var a = new List<string>(); a.Add(Text(h)); EnumChildWindows(h, (c, l) => { if (IsWindowVisible(c)) { var t = Text(c); if (t != "") a.Add(t); } return true; }, IntPtr.Zero); return string.Join(" | ", a); }
}
'@
$Dist = (Resolve-Path $Dist).Path
$setup = "$Dist\Shellscape-x86_64-setup.exe"; $msi = "$Dist\Shellscape-x86_64.msi"
$user = "$env:LOCALAPPDATA\Shellscape"; $machine = "$env:ProgramFiles\Shellscape"
function Head($t) { Write-Host "`n######## $t" }
function Show {
  foreach ($d in $user, $machine, "$env:APPDATA\shellscape", 'C:\测试 目录', 'C:\msi 测试') { if (Test-Path $d) { Write-Host "  DIR $d"; Get-ChildItem $d -Recurse -File | Select-Object -First 25 | ForEach-Object { Write-Host "     $($_.FullName.Substring($d.Length)) $($_.Length)" } } }
  foreach ($d in "$env:APPDATA\Microsoft\Windows\Start Menu", "$env:ProgramData\Microsoft\Windows\Start Menu", [Environment]::GetFolderPath('Desktop'), "$env:PUBLIC\Desktop") { Get-ChildItem $d -Recurse -Filter '*hellscape*' -ErrorAction SilentlyContinue | ForEach-Object { Write-Host "  LINK $($_.FullName)" } }
  foreach ($k in 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall', 'HKLM:\Software\Microsoft\Windows\CurrentVersion\Uninstall') { Get-ChildItem $k -ErrorAction SilentlyContinue | Where-Object { $_.GetValue('DisplayName') -eq 'Shellscape' } | ForEach-Object { Write-Host "  ARP $($_.Name) v=$($_.GetValue('DisplayVersion')) loc=$($_.GetValue('InstallLocation')) un=$($_.GetValue('UninstallString'))" } }
  foreach ($k in 'HKCU:\Software\Shellscape', 'HKLM:\Software\Shellscape') { if (Test-Path $k) { Write-Host "  REG $k"; Get-ChildItem $k -Recurse | ForEach-Object { $i = $_; $i.GetValueNames() | ForEach-Object { Write-Host "     $($i.Name) [$_]=$($i.GetValue($_))" } } } }
  Get-Process shellscape, OpenConsole, PING -ErrorAction SilentlyContinue | ForEach-Object { Write-Host "  PROC $($_.Id) $($_.Path)" }
}
function Run($exe, $a) { $p = Start-Process $exe -ArgumentList $a -PassThru; $null = $p.Handle; $sw = [Diagnostics.Stopwatch]::StartNew(); if (-not $p.WaitForExit(120000)) { $p.Kill(); Write-Host "  TIMEOUT $exe $a" } else { Write-Host "  exit $($p.ExitCode) after $([int]$sw.Elapsed.TotalSeconds)s: $(Split-Path $exe -Leaf) $a" } }
function Tamper($dir) { foreach ($f in 'shellscape.exe', 'conpty.dll', 'OpenConsole.exe') { [IO.File]::AppendAllText("$dir\$f", 'OLD') }; Write-Host '  made the installed files "old"' }
function Old($dir) { foreach ($f in 'shellscape.exe', 'conpty.dll', 'OpenConsole.exe') { $p = "$dir\$f"; if (Test-Path $p) { $b = [IO.File]::ReadAllBytes($p); $t = [Text.Encoding]::ASCII.GetString($b, $b.Length - 3, 3); Write-Host "  $f old=$($t -eq 'OLD')" } else { Write-Host "  $f MISSING" } } }
function Launch($target, $cmd) {
  Start-Process $target
  for ($i = 0; $i -lt 20; $i++) { Start-Sleep 1; $p = Get-Process shellscape -ErrorAction SilentlyContinue | Select-Object -First 1; if ($p -and $p.MainWindowHandle -ne 0) { break } }
  Start-Sleep 6
  if (-not $p) { Write-Host '  NOT RUNNING'; return }
  $p.Refresh(); Write-Host "  running pid=$($p.Id) title=$($p.MainWindowTitle) path=$($p.Path)"
  $null = [W]::SetForegroundWindow($p.MainWindowHandle); Start-Sleep 1
  [System.Windows.Forms.SendKeys]::SendWait($cmd + '{ENTER}'); Start-Sleep 4
  Write-Host "  ping started: $([bool](Get-Process PING -ErrorAction SilentlyContinue))"
}
function Wizard($exe, $a) {
  $sp = @{ FilePath = $exe; PassThru = $true }; if ($a) { $sp.ArgumentList = $a }
  $p = Start-Process @sp; $null = $p.Handle; $last = ''
  for ($i = 0; $i -lt 60 -and -not $p.HasExited; $i++) {
    Start-Sleep 1
    foreach ($h in [W]::Tops($p.Id)) {
      if (-not [W]::IsWindowEnabled($h)) { continue }
      $t = [W]::Texts($h); if ($t -ne $last) { Write-Host "  PAGE $($t -replace '\s+', ' ')"; $last = $t }
      $b = [W]::GetDlgItem($h, 1)
      if ($b -ne 0 -and [W]::IsWindowEnabled($b)) { $null = [W]::PostMessage($b, 0xF5, 0, 0) }
    }
  }
  if ($p.HasExited) { Write-Host "  wizard exit $($p.ExitCode)" } else { Write-Host '  wizard STUCK'; $p.Kill() }
}
$ping = 'ping -t 127.0.0.1'
Head '1 setup /S'; Run $setup '/S'; Show
$lnk = Get-ChildItem "$env:APPDATA\Microsoft\Windows\Start Menu" -Recurse -Filter Shellscape.lnk | Select-Object -First 1
Tamper $user
Head '2 launch from the Start menu, defaults'; Launch $lnk.FullName $ping; Show; Get-Content "$user\logs\shellscape.log"
Head '3 setup /S over a running copy'; Run $setup '/S'; Old $user; Start-Sleep 3; Show
Head '4 launch, then uninstall while running'; Launch "$user\shellscape.exe" $ping; Run "$user\uninstall.exe" '/S'; Start-Sleep 10; Show
Head '5 wizard install, wizard over running copy'; Wizard $setup; Start-Sleep 5; Show
Tamper $user 2>&1 | Out-Null
Wizard $setup; Old $user; Start-Sleep 3; Show
Get-Process shellscape -ErrorAction SilentlyContinue | Stop-Process; Start-Sleep 2
Run "$user\uninstall.exe" '/S'; Start-Sleep 6; Show
Head '6 setup into a path with Chinese and a space'; Run $setup '/S /D=C:\测试 目录\Shellscape'; Launch 'C:\测试 目录\Shellscape\shellscape.exe' $ping; Show
Get-Process shellscape -ErrorAction SilentlyContinue | Stop-Process; Start-Sleep 2; Run 'C:\测试 目录\Shellscape\uninstall.exe' '/S'; Start-Sleep 6; Show
Head '7 msi'; Run msiexec.exe "/i `"$msi`" /qn /norestart"; Show
Tamper $machine; Launch "$env:ProgramData\Microsoft\Windows\Start Menu\Programs\Shellscape\Shellscape.lnk" $ping
Head '8 same msi again while running'; Run msiexec.exe "/i `"$msi`" /qn /norestart /l*v $env:TEMP\m8.log"; Old $machine; Show
Head '9 msi repair'; Get-Process shellscape -ErrorAction SilentlyContinue | Stop-Process; Start-Sleep 2; Run msiexec.exe "/fa `"$msi`" /qn /norestart"; Old $machine
Head '10 setup on top of msi'; Run $setup '/S'; Show; Run "$user\uninstall.exe" '/S'; Start-Sleep 6; Show
Head '11 uninstall msi while running'; Launch "$machine\shellscape.exe" $ping; Run msiexec.exe "/x `"$msi`" /qn /norestart"; Show
Get-Process shellscape -ErrorAction SilentlyContinue | Stop-Process; Start-Sleep 2; Show
Head '12 msi into a path with Chinese and a space'; Run msiexec.exe "/i `"$msi`" /qn /norestart INSTALLDIR=`"C:\msi 测试\Shellscape`""; Launch 'C:\msi 测试\Shellscape\shellscape.exe' $ping; Show
Get-Process shellscape -ErrorAction SilentlyContinue | Stop-Process; Start-Sleep 2; Run msiexec.exe "/x `"$msi`" /qn /norestart"; Show
Write-Host 'done'
