# Runs cargo with microphone mode's speech to text (the `voice` feature) when this PC has the tools
# for it, and without it otherwise. Pass any cargo arguments. Start it with `pwsh`, as below:
# called as ./scripts/cargo-voice.ps1, PowerShell drops a bare `--` before the script sees it.
#   pwsh scripts/cargo-voice.ps1 build
#   pwsh scripts/cargo-voice.ps1 build --release
#   pwsh scripts/cargo-voice.ps1 run -- --demo
$llvm = "$env:ProgramFiles\LLVM"
$vswhere = "${env:ProgramFiles(x86)}\Microsoft Visual Studio\Installer\vswhere.exe"
# A shell opened before CMake was installed does not have it on PATH yet.
if (-not (Get-Command cmake -ErrorAction SilentlyContinue)) { $env:PATH += ";$env:ProgramFiles\CMake\bin" }

$missing = @()
if (-not (Get-Command cmake -ErrorAction SilentlyContinue)) { $missing += 'CMake (winget install Kitware.CMake)' }
if (-not (Test-Path "$llvm\bin\libclang.dll")) { $missing += 'LLVM (winget install LLVM.LLVM)' }
$vs = if (Test-Path $vswhere) {
    & $vswhere -latest -products * -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property installationPath
}
$sdk = Get-ChildItem "${env:ProgramFiles(x86)}\Windows Kits\10\Include" -Directory -ErrorAction SilentlyContinue |
    Where-Object { Test-Path "$_\ucrt" } | Sort-Object { [version]$_.Name } | Select-Object -Last 1
if (-not $vs -or -not $sdk) { $missing += "Visual Studio's C++ tools" }

# Before a bare `--`: what follows it goes to the app or the tests, not to cargo.
$cut = [array]::IndexOf($args, '--')
if ($cut -lt 0) { $cut = $args.Count }
$before = @($args | Select-Object -First $cut)
$after = @($args | Select-Object -Skip $cut)

$voice = @()
if ($missing) {
    Write-Host "Building without speech to text. Missing: $($missing -join ', ')." -ForegroundColor Yellow
} else {
    # CMake's compiler test passes Windows' 260-character path limit when this is over about 80.
    $i = [array]::IndexOf($before, '--target-dir')
    $target = if ($i -ge 0) { $before[$i + 1] } else { (cargo metadata --no-deps --format-version 1 | ConvertFrom-Json).target_directory }
    $target = $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($target)
    if ($target.Length -gt 70) {
        Write-Host "The target folder's path is $($target.Length) characters long, and speech to text needs 70 or fewer: $target" -ForegroundColor Red
        Write-Host 'Set CARGO_TARGET_DIR (or --target-dir) to a shorter folder, such as C:\t.' -ForegroundColor Red
        exit 1
    }
    # LLVM 23's libclang finds neither its own headers nor Visual Studio's, so bindgen gets the paths.
    $vc = (Get-Content "$vs\VC\Auxiliary\Build\Microsoft.VCToolsVersion.default.txt").Trim()
    $bindgenArgs = "-resource-dir `"$(& "$llvm\bin\clang.exe" -print-resource-dir)`" " +
        "-isystem `"$vs\VC\Tools\MSVC\$vc\include`" -isystem `"$sdk\ucrt`""
    $env:BINDGEN_EXTRA_CLANG_ARGS_x86_64_pc_windows_msvc = $bindgenArgs -replace '\\', '/'
    $voice = '--features', 'voice'
}
cargo @before @voice @after
exit $LASTEXITCODE
