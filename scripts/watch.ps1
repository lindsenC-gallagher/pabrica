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

function Stop-Pabrica {
    $running = Get-Process pabrica -ErrorAction SilentlyContinue | Where-Object { $_.Path -eq $exe }
    if (-not $running) { return }
    # Ask first, so the app saves its layout; kill only what is still up after 10 s.
    & $exe api app.action '{"name":"pabrica::Quit"}' *> $null
    $running | Wait-Process -Timeout 10 -ErrorAction SilentlyContinue
    $running | Where-Object { -not $_.HasExited } | Stop-Process -Force
}

function Update-Pabrica {
    Push-Location $repo
    try {
        # Check while the app still runs: a broken build never closes it.
        & $cargo check --bin pabrica
        if ($LASTEXITCODE -ne 0) { Write-Host 'Build failed: pabrica keeps running.' -ForegroundColor Red; return }
        Stop-Pabrica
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
