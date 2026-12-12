# Gathers the licence notices a release archive must ship into <Out>/licences (docs/RELEASING.md):
#   pwsh -File scripts/release-notices.ps1 -Out <release folder>
# Bunshn's own licences, the bundled fonts' OFL (bunshn-brand crate), the harness marks' NOTICE
# (Lobe Icons, MIT), the vendored gpui-pre-windows licence (Apache-2.0), and a summary of every
# Rust dependency's licence from cargo-license (a release-time tool: cargo install cargo-license).
param([Parameter(Mandatory)][string]$Out)
$ErrorActionPreference = 'Stop'
$repo = (Resolve-Path (Join-Path $PSScriptRoot '..')).Path
$cargo = Join-Path $env:USERPROFILE '.cargo/bin/cargo.exe'  # plain `cargo` may be a broken shim
if (-not (Test-Path $cargo)) { $cargo = 'cargo' }
$dir = New-Item -ItemType Directory -Force (Join-Path $Out 'licences')

# The bunshn-brand checkout Cargo actually builds (a git dependency, so its path is not fixed).
$meta = & $cargo metadata --format-version 1 --manifest-path (Join-Path $repo 'Cargo.toml') | ConvertFrom-Json
$brand = $meta.packages | Where-Object name -eq 'bunshn-brand' | Select-Object -First 1
if (-not $brand) { throw 'bunshn-brand not found in cargo metadata' }
$brandDir = Split-Path $brand.manifest_path

$files = [ordered]@{
    'LICENSE-MIT'                         = Join-Path $repo 'LICENSE-MIT'
    'LICENSE-APACHE'                      = Join-Path $repo 'LICENSE-APACHE'
    'fonts-Inter-OFL.txt'                 = Join-Path $brandDir 'fonts/Inter-OFL.txt'
    'fonts-JetBrainsMono-OFL.txt'         = Join-Path $brandDir 'fonts/JetBrainsMono-OFL.txt'
    'harness-icons-NOTICE.txt'            = Join-Path $repo 'crates/bunshn-desktop/assets/harness/NOTICE.txt'
    'gpui-pre-windows-LICENSE-APACHE.txt' = Join-Path $repo 'vendor/gpui-pre-windows/LICENSE-APACHE'
}
foreach ($name in $files.Keys) { Copy-Item $files[$name] (Join-Path $dir $name) }

# shortcut: a licence-per-crate summary, not every crate's full licence text; binary releases need
# full texts, so switch to cargo-about (about.toml + template) instead of adding them by hand.
& $cargo license --help *> $null
if ($LASTEXITCODE -ne 0) { throw 'cargo-license is missing: cargo install cargo-license' }
& $cargo license --manifest-path (Join-Path $repo 'Cargo.toml') --avoid-dev-deps --avoid-build-deps |
    Set-Content (Join-Path $dir 'THIRD-PARTY-LICENCES.txt')
if ($LASTEXITCODE -ne 0) { throw 'cargo license failed' }

Get-ChildItem $dir | ForEach-Object { Write-Host "$($_.Name)  $($_.Length) bytes" }
