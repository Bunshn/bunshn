# Builds this checkout and starts it as the instance `test`, beside the Bunshn you work in:
#   pwsh -File scripts/try.ps1
# It has its own data (%APPDATA%\bunshn-test). A test instance that still runs is ended first.
$ErrorActionPreference = 'Stop'
if (-not $IsWindows) { throw 'Windows only; elsewhere run: bunshn-desktop --instance test' }
Set-Location (Join-Path $PSScriptRoot '..')
$programs = 'bunshn-server', 'bunshn-desktop'
# As a release is built: a worktree's own config may say otherwise (scripts/new-worktree.ps1).
$env:CARGO_INCREMENTAL = '0'
$env:CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_LINKER = 'link.exe'
$cargo = Join-Path $HOME '.cargo/bin/cargo.exe'  # plain `cargo` may be a broken shim
& $cargo build --release --locked ($programs | ForEach-Object { '-p', $_, '--bin', $_ })
if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }

# Run a copy: Windows locks the file of a running program, which would block the next build.
$target = (& $cargo metadata --format-version 1 --no-deps | ConvertFrom-Json).target_directory
$run = Join-Path ([IO.Path]::GetFullPath($target)) 'try'
New-Item -ItemType Directory -Force $run | Out-Null
function Get-Running($name) {
    @(Get-Process $name -ErrorAction Ignore | Where-Object { $_.Path -eq (Join-Path $run "$name.exe") })
}
Get-Running 'bunshn-desktop' | Stop-Process -Force
# Its server ends by itself, with its agents.
Get-Running 'bunshn-server' | ForEach-Object { if (-not $_.WaitForExit(15000)) { $_ | Stop-Process -Force } }
foreach ($p in $programs) { Copy-Item "$target/release/$p.exe" $run -Force }

# Windows starts it, not this script: it would end with the agent or terminal that runs this, and
# take over their environment (the tokens and settings of the Bunshn you work in).
$data = Join-Path $env:APPDATA 'bunshn-test'
$began = [DateTime]::UtcNow
$made = Invoke-CimMethod Win32_Process -MethodName Create -Arguments @{
    CommandLine = "`"$run\bunshn-desktop.exe`" --instance test"; CurrentDirectory = $run
}
if ($made.ReturnValue -ne 0) { throw "it did not start (Win32_Process.Create: $($made.ReturnValue))" }
$pairing = Get-Item (Join-Path $data 'pairing.json') -ErrorAction Ignore
while (-not $pairing -or $pairing.LastWriteTimeUtc -lt $began) {
    if (([DateTime]::UtcNow - $began).TotalSeconds -gt 30) { throw "its server did not start; see $data\server.log" }
    Start-Sleep -Milliseconds 200
    $pairing = Get-Item (Join-Path $data 'pairing.json') -ErrorAction Ignore
}
"Running. Its data and logs: $data"
