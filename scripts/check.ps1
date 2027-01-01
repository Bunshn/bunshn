# What CI checks, on this computer:
#   pwsh -File scripts/check.ps1
# Windows as CI's lint, test and deps jobs; then, if there is WSL, the Linux lint and tests
# (scripts/check-linux.sh) of the last commit. Stops at the first failure and retries nothing.
$ErrorActionPreference = 'Stop'
if (-not $IsWindows) { throw 'Windows only' }
Set-Location (Join-Path $PSScriptRoot '..')
# Leave the computer usable.
(Get-Process -Id $PID).PriorityClass = 'BelowNormal'
$env:CARGO_BUILD_JOBS ??= '8'
$cargo = Join-Path $HOME '.cargo/bin/cargo.exe'  # plain `cargo` may be a broken shim

function Step($name, [scriptblock]$run) {
    Write-Host "== $name" -ForegroundColor Cyan
    $global:LASTEXITCODE = 0
    & $run
    if ($LASTEXITCODE) { Write-Host "FAILED: $name" -ForegroundColor Red; exit 1 }
}

Step 'release scripts' { node --test packaging/release/products.test.mjs packaging/release/protocol.test.mjs packaging/release/stable-pr.test.mjs packaging/release/merged-back.test.mjs packaging/release/stray-tags.test.mjs packaging/release/sign.test.mjs packaging/release/add-macos.test.mjs packaging/release/macos-release.test.mjs packaging/release/macos-again.test.mjs scripts/affected.test.mjs packaging/release/previous-apk.test.mjs }
Step 'protocol' { node packaging/release/protocol.mjs }
Step 'releases are merged back' {
    git fetch --quiet --tags origin
    if (-not $LASTEXITCODE) { node packaging/release/merged-back.mjs }
}
# Git's own sh; another one on PATH may be WSL's.
$sh = Join-Path (Split-Path (Split-Path (Get-Command git).Source)) 'bin/sh.exe'
$skipped = @()
& $cargo deny --version *> $null
if ($LASTEXITCODE) {
    $skipped += 'licences and sources (cargo install cargo-deny --locked)'
} else {
    Step 'licences and sources' { & $sh .githooks/check-deps }
}
Step 'format' { & $cargo fmt --all --check }
Step 'clippy (Windows)' { & $cargo clippy --workspace --all-targets --locked -- -D warnings }
Step 'tests (Windows)' { & $cargo test --workspace --locked --no-fail-fast }

$distro = if (Get-Command wsl -ErrorAction Ignore) { wsl -- uname -s 2>$null }
function Done {
    if ($skipped) { Write-Host "Passed, but NOT checked: $($skipped -join '; ')" -ForegroundColor Yellow }
    else { Write-Host 'All checks passed.' -ForegroundColor Green }
    exit 0
}
if ($distro -ne 'Linux') { $skipped += 'Linux and the phone app (no WSL)'; Done }
if (git status --porcelain) { Write-Host 'Uncommitted changes are not in the Linux checks.' -ForegroundColor Yellow }
$tar = Join-Path ([IO.Path]::GetTempPath()) "bunshn-check-$PID.tar"
try {
    Step 'export' { git -c core.autocrlf=false -c core.eol=lf archive -o $tar HEAD }
    $in = wsl --exec wslpath -a $tar.Replace('\', '/')
    Step 'Linux (WSL)' { wsl --exec bash -lc "src=`$HOME/.cache/bunshn-check/src && rm -rf `$src && mkdir -p `$src && tar -xf '$in' -C `$src && sh `$src/scripts/check-linux.sh" }
} finally {
    Remove-Item $tar -ErrorAction Ignore
}
Done
