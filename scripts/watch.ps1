# Watch mode: on a save under crates\ or src\, rebuild pabrica (debug) and start it again.
# Run from anywhere: pwsh C:\Dev\pabrica\scripts\watch.ps1   Stop with Ctrl+C.
param(
    # Quiet time after the last save before building, so a burst of saves is one rebuild.
    [int]$DebounceMs = 800
)
$ErrorActionPreference = 'Stop'
$repo = Split-Path $PSScriptRoot -Parent
$exe = Join-Path $repo 'target\debug\pabrica.exe'
$cargo = Join-Path $PSScriptRoot 'cargo-voice.ps1'

function Test-Watched([string]$path) {
    $rel = $path.Substring($repo.Length).TrimStart('\')
    ($rel -like 'crates\*' -or $rel -like 'src\*' -or $rel -eq 'build.rs') -and
        ($rel -like '*.rs' -or $rel -like '*.toml')
}

# False when pabrica stays open: it has unsaved text, or it is waiting for an answer. Never kills it.
function Stop-Pabrica {
    $all = @(Get-CimInstance Win32_Process -Filter "Name = 'pabrica.exe'" | Where-Object { $_.ExecutablePath -eq $exe })
    # Only the user's own window: not a --demo one, nor an `api` call that is still running.
    $mine = @($all | Where-Object { $_.CommandLine -match '^\s*("[^"]*"|\S+)(\s+--(restarted|at-login))*\s*$' })
    $others = @($all | Where-Object { $_ -notin $mine })
    if ($others) {
        # They lock the exe, so the build would fail after closing the user's window.
        Write-Host "pabrica stays open: close the other pabrica on this exe first (pid $($others.ProcessId -join ', '))." -ForegroundColor Yellow
        return $false
    }
    $running = $mine | ForEach-Object { Get-Process -Id $_.ProcessId -ErrorAction SilentlyContinue }
    if (-not $running) { return $true }
    $answer = & $exe api app.action '{"name":"pabrica::Quit"}' 2>&1
    if ($LASTEXITCODE -ne 0) { Write-Host "pabrica stays open: $answer" -ForegroundColor Yellow; return $false }
    $running | Wait-Process -Timeout 10 -ErrorAction SilentlyContinue
    if ($running | Where-Object { -not $_.HasExited }) {
        Write-Host 'pabrica did not close: look for a question in its window.' -ForegroundColor Yellow
        return $false
    }
    return $true
}

function Update-Pabrica {
    Push-Location $repo
    try {
        # Check while the app still runs: a broken build never closes it.
        & $cargo check --bin pabrica
        if ($LASTEXITCODE -ne 0) { Write-Host 'Build failed: pabrica keeps running.' -ForegroundColor Red; return }
        if (-not (Stop-Pabrica)) { return }
        & $cargo build --bin pabrica
        if ($LASTEXITCODE -ne 0) { Write-Host 'Build failed after closing pabrica.' -ForegroundColor Red; return }
        # Through Explorer, so this shell's environment does not leak into the app.
        Start-Process explorer.exe $exe
        Write-Host "Started $(Get-Date -Format HH:mm:ss)" -ForegroundColor Green
    } finally { Pop-Location }
}

$watcher = [System.IO.FileSystemWatcher]::new($repo)
$watcher.IncludeSubdirectories = $true
$watcher.NotifyFilter = [System.IO.NotifyFilters]'FileName, LastWrite'
Write-Host "Watching $repo\crates and \src. Ctrl+C stops."
while ($true) {
    $change = $watcher.WaitForChanged([System.IO.WatcherChangeTypes]::All, 1000)
    if ($change.TimedOut -or -not (Test-Watched (Join-Path $repo $change.Name))) { continue }
    # Only watched files restart the quiet time; writes under target\ do not.
    $quietSince = Get-Date
    while (((Get-Date) - $quietSince).TotalMilliseconds -lt $DebounceMs) {
        $more = $watcher.WaitForChanged([System.IO.WatcherChangeTypes]::All, $DebounceMs)
        if (-not $more.TimedOut -and (Test-Watched (Join-Path $repo $more.Name))) { $quietSince = Get-Date }
    }
    Write-Host "Changed: $($change.Name)"
    Update-Pabrica
}
