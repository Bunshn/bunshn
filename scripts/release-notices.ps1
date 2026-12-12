# Gathers the licence notices a release archive must ship into <Out>/licences (docs/RELEASING.md):
#   pwsh -File scripts/release-notices.ps1 -Out <release folder>
# Bunshn's own licences, the bundled fonts' OFL (bunshn-brand crate), the harness marks' NOTICE
# (Lobe Icons, MIT), the vendored gpui-pre-windows licence (Apache-2.0), and a summary of every
# linked Rust crate's licence (cargo tree). Fails if any linked crate is not permissive.
param([Parameter(Mandatory)][string]$Out, [string]$Target = 'x86_64-pc-windows-msvc')
$ErrorActionPreference = 'Stop'
$repo = (Resolve-Path (Join-Path $PSScriptRoot '..')).Path
$cargo = Join-Path $env:USERPROFILE '.cargo/bin/cargo.exe'  # plain `cargo` may be a broken shim
if (-not (Test-Path $cargo)) { $cargo = 'cargo' }
$dir = New-Item -ItemType Directory -Force (Join-Path $Out 'licences')

# The bunshn-brand checkout Cargo actually builds (a git dependency, so its path is not fixed).
$meta = & $cargo metadata --format-version 1 --manifest-path (Join-Path $repo 'Cargo.toml') | ConvertFrom-Json
function Get-CrateDir([string]$name) {
    $p = $meta.packages | Where-Object name -eq $name | Select-Object -First 1
    if (-not $p) { throw "$name not found in cargo metadata" }
    Split-Path $p.manifest_path
}
$brandDir = Get-CrateDir 'bunshn-brand'

$files = [ordered]@{
    'LICENSE-MIT'                         = Join-Path $repo 'LICENSE-MIT'
    'LICENSE-APACHE'                      = Join-Path $repo 'LICENSE-APACHE'
    'fonts-Inter-OFL.txt'                 = Join-Path $brandDir 'fonts/Inter-OFL.txt'
    'fonts-JetBrainsMono-OFL.txt'         = Join-Path $brandDir 'fonts/JetBrainsMono-OFL.txt'
    'harness-icons-NOTICE.txt'            = Join-Path $repo 'crates/bunshn-desktop/assets/harness/NOTICE.txt'
    'gpui-pre-windows-LICENSE-APACHE.txt' = Join-Path $repo 'vendor/gpui-pre-windows/LICENSE-APACHE'
    # The icon set gpui-kit embeds is Lucide (ISC), not covered by the crate's own licence.
    'icons-Lucide-LICENSE.txt'            = Join-Path (Get-CrateDir 'gpui-kit-assets') 'LICENSE-LUCIDE'
}
foreach ($name in $files.Keys) { Copy-Item $files[$name] (Join-Path $dir $name) }
# Downloaded at first use of dictation, not shipped, but CC BY 4.0 asks for credit.
'Dictation model: NVIDIA Parakeet TDT 0.6B v3 (https://huggingface.co/nvidia/parakeet-tdt-0.6b-v3), licensed CC BY 4.0 (https://creativecommons.org/licenses/by/4.0/). Downloaded on first use, not bundled.' |
    Set-Content (Join-Path $dir 'dictation-model-NOTICE.txt')

# shortcut: a licence-per-crate summary, not every crate's full licence text; binary releases need
# full texts, so switch to cargo-about (about.toml + template) instead of adding them by hand.
# Only crates linked into the shipped binaries: the release target, normal edges, nothing reached
# only through a proc-macro (those run at build time and are not distributed).
$crates = & $cargo tree --manifest-path (Join-Path $repo 'Cargo.toml') --workspace -e normal,no-proc-macro `
    --target $Target --prefix none -f '{p}|{l}' | ForEach-Object { $_ -replace ' \(\*\)$' } |
    Sort-Object -Unique |
    Where-Object { $_ -and $_ -notmatch '^bunshn-' } |
    ForEach-Object { $n, $l = $_ -split '\|', 2; [pscustomobject]@{ name = $n; license = $l } }
if ($LASTEXITCODE -ne 0) { throw 'cargo tree failed' }
$crates | ForEach-Object { "$($_.name): $($_.license)" } | Set-Content (Join-Path $dir 'THIRD-PARTY-LICENCES.txt')

# CLAUDE.md allows permissive licences only. A crate passes if one side of its OR expression is permissive.
$permissive = '^(MIT|MIT-0|Apache-2\.0|Apache-2\.0 WITH LLVM-exception|BSD-[23]-Clause|ISC|Zlib|Unicode-3\.0|Unicode-DFS-2016|CC0-1\.0|0BSD|BSL-1\.0|Unlicense|OFL-1\.1|CDLA-Permissive-2\.0)$'
function Test-Permissive([string]$expr) {
    if (-not $expr) { return $false }  # no licence field: a licence file to read by hand
    # Every AND term needs a permissive choice: "(A OR B) AND C". Bare "A OR B AND C" is not handled.
    foreach ($term in $expr -split '\s+AND\s+') {
        $choices = $term -split '\s+OR\s+|/' | ForEach-Object { $_.Trim('() ') }
        if (-not ($choices | Where-Object { $_ -match $permissive })) { return $false }
    }
    $true
}
$bad = $crates | Where-Object { -not (Test-Permissive $_.license) }
if ($bad) { throw "Non-permissive or unknown licences (check CLAUDE.md): $(($bad | ForEach-Object { "$($_.name) [$($_.license)]" }) -join ', ')" }

Get-ChildItem $dir | ForEach-Object { Write-Host "$($_.Name)  $($_.Length) bytes" }
