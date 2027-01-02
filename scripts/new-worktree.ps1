# A new worktree beside the main checkout, ready to build:
#   pwsh -File scripts/new-worktree.ps1 NAME [-Branch feat/x] [-Base origin/dev] [-From DIR | -NoSeed]
# It gets its own target/, copied from a warm one so that dependencies are not built again, and
# incremental builds. A plain `git worktree add` also has its own target/, only cold and slower.
param(
    [Parameter(Mandatory)][ValidatePattern('^[A-Za-z0-9][A-Za-z0-9._-]*$')][string]$Name,
    [string]$Branch = $Name,
    [string]$Base = 'origin/dev',
    [string]$From,       # a checkout whose target/ to copy; default: the one built last
    [switch]$NoSeed,
    [int]$MaxSeedGB = 20 # a larger one holds too many old builds to be worth a copy
)
$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot 'target-lib.ps1')
$started = Get-Date
$co = Get-Checkouts
$dir = Join-Path $co.Parent "bunshn-wt-$Name"
if (Test-Path -LiteralPath $dir) { throw "$dir exists" }
if ($From -and -not (Test-Path -LiteralPath (Join-Path $From 'target/debug'))) { throw "$From has no target/debug" }

git -C $co.Main worktree add --no-track -b $Branch $dir $Base
if ($LASTEXITCODE) { exit $LASTEXITCODE }

# For this computer's dev builds only: CI has no such file, and the scripts that build a release turn it
# off. Incremental builds, and the linker that comes with Rust: a changed line in the server is built in
# half the time. It is set here for every cargo command, as another linker makes cargo build all again.
New-Item -ItemType Directory -Force (Join-Path $dir '.cargo') | Out-Null
Set-Content -LiteralPath (Join-Path $dir '.cargo/config.toml') -Value "# Written by scripts/new-worktree.ps1.`n[build]`nincremental = true`n`n[target.x86_64-pc-windows-msvc]`nlinker = `"rust-lld.exe`""

if (-not $NoSeed) {
    $candidates = if ($From) { @([IO.Path]::GetFullPath($From)) } else {
        @(@($co.Main) + $co.Worktrees | Where-Object { Test-Path -LiteralPath (Join-Path $_ 'target/debug') } |
            # One built with another linker is of no use: cargo would build it all again.
            Where-Object { Select-String -LiteralPath (Join-Path $_ '.cargo/config.toml') -Pattern 'rust-lld' -Quiet -ErrorAction Ignore } |
            Sort-Object { (Get-Item -LiteralPath (Join-Path $_ 'target/debug') -Force).LastWriteTimeUtc } -Descending)
    }
    $seed = $null
    foreach ($c in $candidates | Where-Object { $_ -ne $dir }) {
        $t = Join-Path $c 'target'
        if (-not (Test-Path -LiteralPath (Join-Path $t 'debug'))) { continue }
        $use = Get-Use $t
        if ($use) { Write-Host "not copying $t`: $use"; continue }
        $gb = (Measure-Target $t).GB
        if ($gb -gt $MaxSeedGB) { Write-Host "not copying $t`: $gb GB, over $MaxSeedGB"; continue }
        $seed = $t; break
    }
    if ($seed) {
        Write-Host "copying $seed"
        $to = Join-Path $dir 'target'
        robocopy (Join-Path $seed 'debug') (Join-Path $to 'debug') /E /XD incremental /XJ /MT:16 /R:1 /W:1 /NFL /NDL /NJH /NJS /NP | Out-Null
        if ($LASTEXITCODE -ge 8) { Write-Warning "robocopy $LASTEXITCODE`: the copy is incomplete, the first build does the rest" }
        foreach ($f in 'CACHEDIR.TAG', '.rustc_info.json') {
            $p = Join-Path $seed $f
            if (Test-Path -LiteralPath $p) { Copy-Item -LiteralPath $p $to }
        }
        $use = Get-Use $seed
        if ($use) {
            # A build began there during the copy: it may mix old and new files.
            Write-Warning "dropping the copy: $seed`: $use"
            Remove-Item -LiteralPath $to -Recurse -Force
        }
        # Cargo judges our own crates by file times, and their programs name the folder they were
        # built in (tests find the fake harnesses so). Newer sources make it build them here.
        $now = Get-Date
        foreach ($f in git -C $dir ls-files '*.rs') { (Get-Item -LiteralPath (Join-Path $dir $f)).LastWriteTime = $now }
    } else {
        Write-Host 'no warm target to copy: the first build here is a full one'
    }
}
$global:LASTEXITCODE = 0
Write-Host ('Ready in {0:N0} s: {1}' -f ((Get-Date) - $started).TotalSeconds, $dir)
