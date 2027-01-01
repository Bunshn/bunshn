# Gathers the licence notices a release archive must ship into <Out>/licences (docs/RELEASING.md):
#   pwsh -File scripts/release-notices.ps1 -Out <release folder>
# Bunshn's own licences, the bundled fonts' OFL (bunshn-brand crate and desktop assets), the harness marks' NOTICE
# (Lobe Icons, MIT), the tool marks' NOTICE (Simple Icons, CC0), the vendored gpui-pre-windows, gpui-pre-linux and gpui-pre-macos licences (Apache-2.0), the Rust standard library's
# licences, and every linked crate's licence with its text. Fails if a linked crate is not permissive.
param([Parameter(Mandatory)][string]$Out, [string]$Target = ($IsWindows ? 'x86_64-pc-windows-msvc' : $IsMacOS ? 'aarch64-apple-darwin' : 'x86_64-unknown-linux-gnu'))
$ErrorActionPreference = 'Stop'
[Console]::OutputEncoding = [Text.Encoding]::UTF8  # cargo writes authors' names as UTF-8
$repo = (Resolve-Path (Join-Path $PSScriptRoot '..')).Path
$cargo = Join-Path $HOME ".cargo/bin/cargo$($IsWindows ? '.exe' : '')"  # plain `cargo` may be a broken shim
if (-not (Test-Path $cargo)) { $cargo = 'cargo' }
$dir = New-Item -ItemType Directory -Force (Join-Path $Out 'licences')

# The bunshn-brand checkout Cargo actually builds (a git dependency, so its path is not fixed).
$meta = & $cargo metadata --locked --format-version 1 --manifest-path (Join-Path $repo 'Cargo.toml') | ConvertFrom-Json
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
    'fonts-NotoSerif-OFL.txt'             = Join-Path $repo 'crates/bunshn-desktop/assets/fonts/NotoSerif-OFL.txt'
    'harness-icons-NOTICE.txt'            = Join-Path $repo 'crates/bunshn-desktop/assets/harness/NOTICE.txt'
    'tool-icons-NOTICE.txt'               = Join-Path $repo 'crates/bunshn-desktop/assets/tools/NOTICE.txt'
    'gpui-pre-windows-LICENSE-APACHE.txt' = Join-Path $repo 'vendor/gpui-pre-windows/LICENSE-APACHE'
    'gpui-pre-linux-LICENSE-APACHE.txt'   = Join-Path $repo 'vendor/gpui-pre-linux/LICENSE-APACHE'
    'gpui-pre-macos-LICENSE-APACHE.txt'   = Join-Path $repo 'vendor/gpui-pre-macos/LICENSE-APACHE'
    # The icon set gpui-kit embeds is Lucide (ISC), not covered by the crate's own licence.
    'icons-Lucide-LICENSE.txt'            = Join-Path (Get-CrateDir 'gpui-kit-assets') 'LICENSE-LUCIDE'
    # The math fonts RaTeX embeds are KaTeX's (OFL), not covered by the crate's MIT. The crate's copy of
    # the OFL has no copyright lines.
    'fonts-KaTeX-OFL.txt'                 = Join-Path (Get-CrateDir 'ratex-katex-fonts') 'fonts/OFL.txt'
    # The fonts' copyright and reserved names, and KaTeX's own MIT notice: RaTeX is made from KaTeX.
    'math-KaTeX-NOTICE.txt'               = Join-Path $repo 'crates/bunshn-desktop/assets/math/NOTICE.txt'
    # mlua builds Luau in from this crate, which the list of linked crates does not have: it only helps build.
    'Luau-LICENSE.txt'                    = Join-Path (Get-CrateDir 'luau0-src') 'LICENSE'
    'rust-std-COPYRIGHT.html'             = Join-Path (& ($cargo -replace 'cargo(\.exe)?$', 'rustc$1') --print sysroot) 'share/doc/rust/COPYRIGHT-library.html'
}
foreach ($name in $files.Keys) { Copy-Item $files[$name] (Join-Path $dir $name) }
# Downloaded at first use of dictation, not shipped, but CC BY 4.0 asks for credit.
'Dictation model: NVIDIA Parakeet TDT 0.6B v3 (https://huggingface.co/nvidia/parakeet-tdt-0.6b-v3), licensed CC BY 4.0 (https://creativecommons.org/licenses/by/4.0/). Downloaded on first use, not bundled.' |
    Set-Content (Join-Path $dir 'dictation-model-NOTICE.txt')

# Only crates linked into the shipped binaries: the release target, normal edges, nothing reached
# only through a proc-macro (those run at build time and are not distributed).
$crates = & $cargo tree --locked --manifest-path (Join-Path $repo 'Cargo.toml') --workspace -e normal,no-proc-macro `
    --target $Target --prefix none -f '{p}|{l}' | ForEach-Object { $_ -replace ' \(\*\)$' } |
    Sort-Object -Unique |
    Where-Object { $_ -and $_ -notmatch '^bunshn-' } |
    ForEach-Object { $n, $l = $_ -split '\|', 2; [pscustomobject]@{ name = ($n -split ' ')[0..1] -join ' '; license = $l } }
if ($LASTEXITCODE -ne 0) { throw 'cargo tree failed' }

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

# MIT, BSD and Apache-2.0 want their text to ship with a binary: each distinct text once, under the
# crates it came with. A crate packaged without one gets its authors and the standard text.
$packages = @{}
foreach ($p in $meta.packages) { $packages["$($p.name) v$($p.version)"] = $p }
$bare = @()
$texts = foreach ($c in $crates) {
    $p = $packages[$c.name]
    $found = Get-ChildItem (Split-Path $p.manifest_path) -Recurse -File |
        Where-Object Name -match '^(LICEN[CS]E|COPYING|COPYRIGHT|NOTICE|UNLICENSE)(?!.*\.(rs|svg)$)'
    foreach ($f in $found) {
        [pscustomobject]@{ crate = $c.name; text = ((Get-Content -Raw $f.FullName) -replace "`r").Trim() }
    }
    if ($found) { continue }
    if ($c.license -notmatch 'MIT|Apache-2\.0') { throw "$($c.name) [$($c.license)] comes without its licence text" }
    $by = if ($p.authors) { $p.authors -replace ' <.+?>' -join ', ' } else { 'its authors' }
    $bare += "$($c.name) ($($c.license)), copyright $by, $($p.repository)"
}
$rule = '=' * 80
& {
    $crates | ForEach-Object { "$($_.name): $($_.license)" }
    $texts | Group-Object text | ForEach-Object { '', $rule, (($_.Group.crate | Sort-Object -Unique) -join ', '), $rule, $_.Name }
    '', $rule, 'Packaged without a licence text. Apache-2.0 is in LICENSE-APACHE, MIT is below:', '', $bare, $rule
    (Get-Content $files['LICENSE-MIT']) -notmatch '^Copyright'
} | Set-Content (Join-Path $dir 'THIRD-PARTY-LICENCES.txt')

Get-ChildItem $dir | ForEach-Object { Write-Host "$($_.Name)  $($_.Length) bytes" }
