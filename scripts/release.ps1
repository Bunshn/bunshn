# Bump the workspace version, build, package, commit and tag. See docs/RELEASING.md.
# Usage: scripts/release.ps1 major|minor|patch [-Push]
param(
    [Parameter(Mandatory)][ValidateSet('major', 'minor', 'patch')][string]$Bump,
    [switch]$Push
)
$ErrorActionPreference = 'Stop'
$root = Split-Path $PSScriptRoot
Set-Location $root
$cargo = "$env:USERPROFILE\.cargo\bin\cargo.exe"

if (git status --porcelain) { throw 'Working tree not clean' }
if ((git branch --show-current) -ne 'main') { throw 'Release from main' }

$toml = Get-Content Cargo.toml -Raw
if ($toml -notmatch '(?m)^\[workspace\.package\]\r?\nversion = "(\d+)\.(\d+)\.(\d+)"') { throw 'No workspace version' }
[int]$maj, [int]$min, [int]$pat = $Matches[1..3]
switch ($Bump) {
    'major' { $maj++; $min = 0; $pat = 0 }
    'minor' { $min++; $pat = 0 }
    'patch' { $pat++ }
}
$v = "$maj.$min.$pat"
if (git tag -l "v$v") { throw "Tag v$v exists" }

$toml = $toml -replace '(?m)(^\[workspace\.package\]\r?\nversion = )"[^"]+"', "`$1`"$v`""
[IO.File]::WriteAllText("$root\Cargo.toml", $toml)

& $cargo build --release -p tern-server -p tern-desktop
if ($LASTEXITCODE) { throw 'Build failed' }

$dist = "$root\target\dist"
New-Item -ItemType Directory -Force $dist | Out-Null
$zip = "$dist\tern-$v-windows-x64.zip"
Compress-Archive -Force -Path target\release\tern-desktop.exe, target\release\tern-server.exe -DestinationPath $zip

git add Cargo.toml Cargo.lock
git commit -m "Release $v"
git tag -a "v$v" -m "Tern $v"
if ($Push) { git push origin main "v$v" }
Write-Output "v$v -> $zip"
