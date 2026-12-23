# Keeps the CI cache small. rust-cache keeps every old build of a dependency, so the cache only grew.
# Pass the cargo commands this job ran. Builds they don't use are deleted, and the cache is saved only if a
# dependency was built or deleted.
#   pwsh scripts/ci-cache.ps1 'build --release --locked'
$ErrorActionPreference = 'Stop'

$used = @{}
foreach ($command in $args) {
    # Nothing is built again: this lists the files the command uses.
    cargo @(-split $command) --message-format json 2>$null |
        Select-String 'target[\\/]+(\w+)[\\/]+build[\\/]+([^\\/"]+)[\\/]+(\w+)' -AllMatches |
        ForEach-Object Matches |
        ForEach-Object { $used[$_.Groups[1..3].Value -join '/'] = $true }
    if ($LASTEXITCODE) { throw "cargo $command failed" }
}
if (!$used.Count) { throw 'cargo listed no builds, so its folder layout must have changed.' }

# Restored folders keep their old time, so a folder newer than the checkout was built by this job.
$checkout = (Get-Item Cargo.toml).LastWriteTime
# rust-cache leaves out the workspace's own crates. A build's folder is named by its hash.
$builds = Get-Item target/*/build/*/* | Where-Object { $_.Parent.Name -notlike 'pabrica*' -and $_.Name -match '^[0-9a-f]{16}$' }
$old = @($builds | Where-Object { !$used["$($_.Parent.Parent.Parent.Name)/$($_.Parent.Name)/$($_.Name)"] })
$new = @($builds | Where-Object LastWriteTime -gt $checkout)
$old | Remove-Item -Recurse -Force

$save = [bool]($old.Count + $new.Count)
"Dependency builds: $(@($builds).Count) found, $($new.Count) new, $($old.Count) not used and deleted. Save the cache: $save"
if ($env:GITHUB_ENV) { "SAVE_CACHE=$save" >> $env:GITHUB_ENV }
