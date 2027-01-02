# The local run before a pull request: format, clippy, build, then the tests with cargo-nextest and
# CI's profile, in this checkout's own target/. Only the crates that the changes against origin/dev
# can affect, chosen as CI does (affected.mjs); all of them if that is not known:
#   pwsh -File scripts/test-all.ps1 [-All | -Package bunshn-server,bunshn-protocol]
# Needs cargo-nextest (ci.yml `test` pins the version). Fails on a suite whose tests did not run.
[CmdletBinding(PositionalBinding = $false)]  # a stray word is an error, not silently dropped
param([string[]]$Package, [switch]$All)
$ErrorActionPreference = 'Stop'
$root = (Resolve-Path (Join-Path $PSScriptRoot '..')).Path
Set-Location $root
# One inherited from a shell or an old habit would share the dir with another checkout.
$env:CARGO_TARGET_DIR = Join-Path $root 'target'
$cargo = Join-Path $HOME ('.cargo/bin/cargo' + ($IsWindows ? '.exe' : ''))  # plain `cargo` may be a broken shim
# `pwsh -File` passes a,b as one word.
$Package = @($Package -split ',' | Where-Object { $_ })
if ($All -and $Package) { throw '-All or -Package, not both' }
$scope = @(if ($Package) { $Package | ForEach-Object { '-p', $_ } } else { '--workspace' })
if (-not $All -and -not $Package) {
    $chosen = try { node scripts/affected.mjs local } catch { $null }
    if ($LASTEXITCODE -or -not $chosen) { Write-Warning 'what changed is not known: testing everything' }
    elseif ($chosen -eq 'none') {
        Write-Host 'No crate in crates/ is affected by the changes against origin/dev: nothing to run here (phone and installers are tested on GitHub). -All runs every crate.'
        exit 0
    } else { $scope = @($chosen -split ' ') }
}
Write-Host "testing: $scope"
$clock = [Diagnostics.Stopwatch]::StartNew()

function Step($name, [scriptblock]$run) {
    Write-Host "== $name" -ForegroundColor Cyan
    $t = [Diagnostics.Stopwatch]::StartNew()
    $global:LASTEXITCODE = 0
    & $run
    if ($LASTEXITCODE) { Write-Host "FAILED: $name" -ForegroundColor Red; exit 1 }
    Write-Host ('   {0:N1} s' -f $t.Elapsed.TotalSeconds)
}

Step 'format' { & $cargo fmt --all --check }
Step 'clippy' { & $cargo clippy @scope --all-targets --locked -- -D warnings }
Step 'build' { & $cargo build @scope --all-targets --locked }

Write-Host '== tests' -ForegroundColor Cyan
$json = & $cargo nextest list @scope --profile ci --locked --message-format json
if ($LASTEXITCODE) { Write-Host 'FAILED: listing the tests' -ForegroundColor Red; exit 1 }
$suites = ($json | ConvertFrom-Json -AsHashtable).'rust-suites'
$junit = Join-Path $env:CARGO_TARGET_DIR 'nextest/ci/junit.xml'
Remove-Item -LiteralPath $junit -ErrorAction Ignore  # not the last run's numbers
& $cargo nextest run @scope --profile ci --locked --no-fail-fast
$failedRun = $LASTEXITCODE
$ran = @{}
if (Test-Path -LiteralPath $junit) {
    foreach ($s in ([xml](Get-Content -Raw -LiteralPath $junit)).testsuites.testsuite) { $ran[$s.name] = $s }
}

$rows = foreach ($id in $suites.Keys | Sort-Object) {
    $cases = @($suites[$id].testcases.Values)
    if (-not $cases) { continue }
    $ignored = @($cases | Where-Object { $_.ignored }).Count
    $s = $ran[$id]
    $run = 0; $failed = 0; $wall = 0.0
    if ($s) {
        $run = [int]$s.tests
        $failed = [int]$s.failures + [int]$s.errors
        # From the first test's start to the last one's end; they run side by side.
        $times = foreach ($c in $s.testcase) {
            $begin = ([DateTimeOffset]$c.timestamp).ToUnixTimeMilliseconds() / 1000
            [pscustomobject]@{ Begin = $begin; End = $begin + [double]$c.time }
        }
        $wall = ($times.End | Measure-Object -Maximum).Maximum - ($times.Begin | Measure-Object -Minimum).Minimum
    }
    [pscustomobject]@{ Suite = $id; Run = $run; Passed = $run - $failed; Failed = $failed; Ignored = $ignored
        Seconds = [math]::Round($wall, 1); Missing = $cases.Count - $ignored - $run }
}
$rows | Format-Table Suite, Run, Passed, Failed, Ignored, Seconds -AutoSize | Out-Host
$total = [int]($rows | Measure-Object Run -Sum).Sum
$missing = @($rows | Where-Object Missing -gt 0)
if ($total -eq 0) { Write-Host 'FAILED: 0 TESTS RAN' -ForegroundColor Red; exit 1 }
foreach ($m in $missing) { Write-Host "FAILED: $($m.Suite): $($m.Missing) tests did not run ($($m.Run) ran)" -ForegroundColor Red }
if ($failedRun -or $missing) { Write-Host 'FAILED: tests' -ForegroundColor Red; exit 1 }

# nextest runs no doc tests (ci.yml). Cargo fails where no chosen crate has a library.
Step 'doc tests' { & $cargo test @scope -p bunshn-protocol --locked --no-fail-fast --doc }
Write-Host ('All passed: {0} tests, {1:N0} s in all.' -f $total, $clock.Elapsed.TotalSeconds) -ForegroundColor Green
