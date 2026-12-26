# Keeps Cargo build output bounded. Runs daily as a scheduled task (install once with -Install)
# and by agents after big builds:  pwsh -File scripts/target-cap.ps1
#  1. deletes stray target dirs (anything but target/ and target-ui/, mobile/target* and target dirs inside worktrees)
#  2. cargo sweep: drops artefacts not used for $Days days
#  3. if target/ + target-ui/ still exceed $CapGB, cargo clean them (target/ first) until under the cap
param([int]$CapGB = 40, [int]$Days = 7, [switch]$Install)
$ErrorActionPreference = 'Continue'
# The main checkout even when run from a worktree; else its target dirs count as a worktree's strays.
$repo = (Resolve-Path (Join-Path (git -C $PSScriptRoot rev-parse --path-format=absolute --git-common-dir) '..')).Path
$cargo = Join-Path $env:USERPROFILE '.cargo/bin/cargo.exe'  # plain `cargo` may be a broken shim

if ($Install) {
    $action = New-ScheduledTaskAction -Execute (Get-Command pwsh).Source `
        -Argument "-NoProfile -WindowStyle Hidden -File `"$PSCommandPath`" -CapGB $CapGB -Days $Days"
    $trigger = New-ScheduledTaskTrigger -Daily -At 12:00
    $opts = New-ScheduledTaskSettingsSet -StartWhenAvailable -DontStopIfGoingOnBatteries -AllowStartIfOnBatteries
    Register-ScheduledTask -TaskName 'Bunshn target cap' -Action $action -Trigger $trigger -Settings $opts -Force | Out-Null
    Write-Host 'Registered scheduled task "Bunshn target cap" (daily, catches up if missed).'
    return
}

function Get-SizeGB($dir) {
    if (-not (Test-Path $dir)) { return 0 }
    $bytes = (Get-ChildItem $dir -Recurse -File -Force -ErrorAction SilentlyContinue | Measure-Object Length -Sum).Sum
    [math]::Round($bytes / 1GB, 2)
}

$keep = @('target', 'target-ui') | ForEach-Object { Join-Path $repo $_ }

# 1. Strays: other target-* dirs in the repo, and any target dir inside a worktree.
$worktrees = git -C $repo worktree list --porcelain | Where-Object { $_ -like 'worktree *' } |
    ForEach-Object { (Resolve-Path $_.Substring(9)).Path } | Where-Object { $_ -ne $repo }
$strays = @(Get-ChildItem $repo -Directory -Filter 'target*' | Where-Object { $_.FullName -notin $keep })
# mobile/ is a workspace of its own but builds into target/ (mobile/.cargo/config.toml).
$strays += @(Get-ChildItem (Join-Path $repo 'mobile') -Directory -Filter 'target*' -ErrorAction SilentlyContinue)
foreach ($wt in $worktrees) {
    $strays += @(Get-ChildItem $wt, (Join-Path $wt 'mobile') -Directory -Filter 'target*' -ErrorAction SilentlyContinue)
}
foreach ($s in $strays) {
    Write-Warning "Removing stray target dir $($s.FullName) ($(Get-SizeGB $s.FullName) GB)"
    Remove-Item $s.FullName -Recurse -Force -ErrorAction SilentlyContinue
}

# 2. Stale artefacts (cargo-sweep finds the target dir through cargo metadata, so via the env var).
$hasSweep = Test-Path (Join-Path $env:USERPROFILE '.cargo/bin/cargo-sweep.exe')
if (-not $hasSweep) { Write-Warning 'cargo-sweep missing (cargo install cargo-sweep); falling back to cargo clean' }
function Invoke-Sweep($dir, $arg) {
    $env:CARGO_TARGET_DIR = $dir
    & $cargo sweep @arg $repo
    Remove-Item Env:CARGO_TARGET_DIR
}
if ($hasSweep) { foreach ($dir in $keep | Where-Object { Test-Path $_ }) { Invoke-Sweep $dir @('--time', $Days) } }

# 3. Size cap: trim target/ oldest-first to what target-ui/ leaves of the cap; clean target-ui/
# only if it alone is over. A running exe (Windows lock) survives either.
[double]$ui = Get-SizeGB $keep[1]
[double]$main = Get-SizeGB $keep[0]
if ($ui + $main -gt $CapGB) {
    Write-Warning "Target dirs total $($ui + $main) GB > cap $CapGB GB: pruning"
    $budget = [math]::Max(0, $CapGB - $ui)
    if ($hasSweep -and $budget -gt 0) { Invoke-Sweep $keep[0] @('--maxsize', "$([int]($budget * 1024))MB") }
    # sweep only trims fingerprinted artefacts (not build/, incremental/), so fall back to a full clean
    if ((Get-SizeGB $keep[0]) -gt $budget) { & $cargo clean --manifest-path (Join-Path $repo 'Cargo.toml') --target-dir $keep[0] }
    if ($ui -gt $CapGB) { & $cargo clean --manifest-path (Join-Path $repo 'Cargo.toml') --target-dir $keep[1] }
}
$total = ($keep | ForEach-Object { Get-SizeGB $_ } | Measure-Object -Sum).Sum
Write-Host "Target dirs: $total GB (cap $CapGB GB)"
