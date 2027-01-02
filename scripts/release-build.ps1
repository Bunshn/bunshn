# Builds the programs of a release (docs/RELEASING.md), as .github/workflows/release.yml does:
#   pwsh -File scripts/release-build.ps1
# A plain `cargo build --release` is for your own use: its programs name your user folder.
$ErrorActionPreference = 'Stop'
$flags = @(
    # Linked in, or Bunshn would not start on a PC without the Visual C++ redistributable.
    if ($IsWindows) { '-C', 'target-feature=+crt-static' }
    # Panics name source files, and those of the crates are in the user folder.
    "--remap-path-prefix=$HOME=~"
)
$env:CARGO_ENCODED_RUSTFLAGS = $flags -join [char]0x1f  # a folder name may have spaces
$env:CARGO_INCREMENTAL = '0'  # a worktree's own config may turn it on (scripts/new-worktree.ps1)
# The same for the C and C++ code in crates, such as the asserts of Luau.
$env:CFLAGS = $env:CXXFLAGS = $IsWindows ? "/d1trimfile:$HOME\" : "-ffile-prefix-map=$HOME=~"
Set-Location (Join-Path $PSScriptRoot '..')
$programs = 'bunshn-server', 'bunshn-desktop'
if ($IsMacOS) { $programs += 'bunshn-updater' }  # replaces the app
$exe = $IsWindows ? '.exe' : ''
$cargo = Join-Path $HOME ".cargo/bin/cargo$exe"  # plain `cargo` may be a broken shim
if ($IsMacOS -and -not (Test-Path $cargo)) { $cargo = 'cargo' }  # the CI Mac has it elsewhere
& $cargo build --release --locked ($programs | ForEach-Object { '-p', ($_ -replace 'updater$', 'update'), '--bin', $_ })
if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }

$target = (& $cargo metadata --format-version 1 --no-deps | ConvertFrom-Json).target_directory
$userFolder = $IsWindows ? '(?i)[a-z]:[\\/]Users[\\/][^\0]{0,80}' : "$([regex]::Escape($HOME))/[^\0]{0,80}"
foreach ($p in $programs) {
    $text = [Text.Encoding]::Latin1.GetString([IO.File]::ReadAllBytes("$target/release/$p$exe"))
    if ($text -match $userFolder) { throw "$p$exe names a user folder: $($Matches[0])" }
}
