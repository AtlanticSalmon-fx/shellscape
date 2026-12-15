# Shellscape shell integration for PowerShell (pwsh and Windows PowerShell):
# marks prompts and commands with OSC 133 and reports the directory with
# OSC 7. Loaded automatically by Shellscape after your profile, so it wraps
# whatever prompt you (or oh-my-posh, starship) set up.

if ($global:__ShellscapeLoaded) { return }
$global:__ShellscapeLoaded = $true
$global:__ShellscapeRan = $false
$global:__ShellscapeOrigPrompt = $function:prompt

function global:prompt {
    $ok = $?
    $code = $global:LASTEXITCODE
    $e = [char]27
    $bel = [char]7
    $out = ''
    if ($global:__ShellscapeRan) {
        $status = if ($ok) { 0 } elseif ($code) { $code } else { 1 }
        $out += "$e]133;D;$status$bel"
    }
    $global:__ShellscapeRan = $false
    $loc = $executionContext.SessionState.Path.CurrentLocation
    if ($loc.Provider.Name -eq 'FileSystem') {
        $p = ($loc.ProviderPath -replace '\\', '/')
        $out += "$e]7;file://$env:COMPUTERNAME/$([uri]::EscapeUriString($p))$bel"
    }
    $out += "$e]133;A$bel"
    $inner = if ($global:__ShellscapeOrigPrompt) { & $global:__ShellscapeOrigPrompt } else { "PS $($loc)> " }
    $global:LASTEXITCODE = $code
    return $out + ($inner -join '') + "$e]133;B$bel"
}

if (Get-Module PSReadLine) {
    Set-PSReadLineKeyHandler -Chord Enter -ScriptBlock {
        $line = $null
        $cursor = $null
        [Microsoft.PowerShell.PSConsoleReadLine]::GetBufferState([ref]$line, [ref]$cursor)
        if ($line.Trim().Length -gt 0) {
            $global:__ShellscapeRan = $true
            [Console]::Write("$([char]27)]133;C;cmdline_url=$([uri]::EscapeDataString($line))$([char]7)")
        }
        [Microsoft.PowerShell.PSConsoleReadLine]::AcceptLine()
    }
}
