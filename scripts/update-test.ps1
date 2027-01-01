# Proves a published update on Windows: installs the version before it, lets that one's own updater
# find, check and install the new one, and waits until the new one has reached its server.
#   pwsh -File scripts/update-test.ps1 -Version 0.5.0-dev.14
# Needs gh, and runs nothing that the release workflow did not attest. In CI it runs the installer; elsewhere it unpacks the zip into a temporary folder, as
# the installer would take the place of your Bunshn in Settings > Apps. Either way it runs as the
# instance `updatetest`, with its own data, which is removed at the end.
param(
    [Parameter(Mandatory)][string]$Version,
    [string]$Repo = 'Bunshn/bunshn'
)
$ErrorActionPreference = 'Stop'
if (-not $IsWindows) { throw 'Windows only' }

function ConvertTo-Order($v) {
    if ($v -notmatch '^(\d+\.\d+\.\d+)(-dev\.(\d+))?$') { return $null }
    [pscustomobject]@{ Text = $v; Dev = [bool]$Matches[2]; Number = [version]$Matches[1]; N = [int]$Matches[3] }
}
function Skip($why) { Write-Host "::warning::Update not tested: $why"; exit 0 }

$new = ConvertTo-Order $Version
if (-not $new) { throw "not a version: $Version" }
$releases = gh api "repos/$Repo/releases?per_page=100" | ConvertFrom-Json
if ($LASTEXITCODE) { throw 'gh could not list the releases' }
# A publish that found its branch moved on released nothing.
if (-not ($releases | Where-Object { $_.tag_name -eq "v$Version" -and -not $_.draft })) { Skip "v$Version is not published" }
$old = $releases | Where-Object { -not $_.draft } | ForEach-Object {
    $v = ConvertTo-Order ($_.tag_name -replace '^v', '')
    # Only a release with a signed list has an updater to test.
    if ($v -and $v.Dev -eq $new.Dev -and ($_.assets.name -contains "bunshn-$($v.Text)-update.txt") -and
        ($v.Number -lt $new.Number -or ($v.Number -eq $new.Number -and $v.N -lt $new.N))) { $v }
} | Sort-Object Number, N | Select-Object -Last 1
if (-not $old) { Skip "no earlier release of this line can update itself" }
$old = $old.Text

$work = Join-Path ($env:RUNNER_TEMP ?? [IO.Path]::GetTempPath()) "bunshn-update-test-$PID"
$data = Join-Path $env:APPDATA 'bunshn-updatetest'
if (Test-Path $data) { throw "$data is there already; an earlier test may still run" }
New-Item -ItemType Directory $work | Out-Null
$name = "bunshn-$old-windows-x86_64"
$file = if ($env:CI) { "$name-setup.exe" } else { "$name.zip" }
gh release download "v$old" -R $Repo -p $file -D $work
if ($LASTEXITCODE) { throw "could not download $file" }
# Before it runs: built by the release workflow for the branch of its line. A release's files can be
# changed by who may write to the repository; an attestation cannot be made for them.
$branch = if ($new.Dev) { 'dev' } else { 'main' }
gh attestation verify (Join-Path $work $file) -R $Repo --signer-workflow "$Repo/.github/workflows/release.yml" --source-ref "refs/heads/$branch"
if ($LASTEXITCODE) { throw "$file of $old is not what the release workflow built from $branch" }
# What is started below gets no token.
Remove-Item Env:GH_TOKEN, Env:GITHUB_TOKEN -ErrorAction Ignore

if ($env:CI) {
    $dir = Join-Path $work 'app'
    # /D must be last, and takes no quotes.
    $setup = Start-Process (Join-Path $work $file) "/S /D=$dir" -PassThru -Wait
    if ($setup.ExitCode) { throw "the installer of $old failed ($($setup.ExitCode))" }
} else {
    tar -xf (Join-Path $work $file) -C $work
    if ($LASTEXITCODE) { throw "could not unpack $file" }
    $dir = Join-Path $work $name
}
$desktop = Join-Path $dir 'bunshn-desktop.exe'
$server = Join-Path $dir 'bunshn-server.exe'
$log = Join-Path $data 'desktop.log'

# Only what runs from the folder of this test, never another Bunshn.
function Get-Ours { @(Get-Process bunshn-desktop, bunshn-server -ErrorAction Ignore | Where-Object { $_.Path -and $_.Path.StartsWith("$dir\", 'OrdinalIgnoreCase') }) }
function Start-Bunshn { Start-Process $desktop '--instance', 'updatetest' -WorkingDirectory $dir -PassThru }
function Wait-Until($seconds, $what, [scriptblock]$done) {
    $end = [DateTime]::UtcNow.AddSeconds($seconds)
    while (-not (& $done)) {
        if ([DateTime]::UtcNow -gt $end) { throw "after $seconds s: $what" }
        Start-Sleep -Seconds 1
    }
}
function Get-Said($program) { "$(& $program --version | Out-String)".Trim().Split(' ')[-1] }

try {
    if ((Get-Said $desktop) -ne $old) { throw "the installed desktop is not $old" }
    Write-Host "Installed $old; waiting for it to download $Version"
    $first = Start-Bunshn
    $update = Join-Path $dir '.update'
    $ready = Join-Path $update 'ready'
    $why = $null
    $again = [DateTime]::UtcNow.AddSeconds(60)
    Wait-Until 300 "$old has not downloaded $Version" {
        if ($first.HasExited) { throw "$old ended by itself ($($first.ExitCode)): no window here?" }
        if ((Test-Path $ready) -and (Get-Content $ready -TotalCount 2)[1] -eq "bunshn $Version") { return $true }
        # It looks for updates 15 seconds after its start, and then not for hours: one failed look
        # (GitHub's limit per address, say) is no failed update. `part` and `package` are a download.
        if ($script:again -and [DateTime]::UtcNow -gt $script:again -and
            -not (Test-Path (Join-Path $update 'part')) -and -not (Test-Path (Join-Path $update 'package'))) {
            $script:again = $null
            # Older versions do not write it down.
            $script:why = Get-Content $log -ErrorAction Ignore | Where-Object { $_ -like 'could not update: *' } | Select-Object -Last 1
            if (-not $script:why) { $script:why = 'it wrote no reason into desktop.log' }
            Write-Host "::warning title=Restart needed::$old had downloaded nothing after 60 s, so it is started again, once. This may be a fault in its updater. Its reason: $script:why"
            Stop-Process -Id $first.Id -Force
            Wait-Until 60 "the server of $old still runs" { -not (Get-Ours) }
            $script:first = Start-Bunshn
        }
        $false
    }
    Stop-Process -Id $first.Id -Force
    # Its server ends by itself.
    Wait-Until 60 "the server of $old still runs" { -not (Get-Ours) }

    Write-Host "Downloaded and signed; starting again, which installs it"
    Start-Bunshn | Out-Null
    # Written by the old version once the new one has reached its server.
    Wait-Until 240 "$Version was not installed" {
        $text = Get-Content $log -Raw -ErrorAction Ignore
        if ($text -match 'does not work here|could not be installed|could not undo') { throw 'the update was refused or undone' }
        $text -and $text.Contains("updated from $old to $Version")
    }
    foreach ($p in $desktop, $server) {
        if ((Get-Said $p) -ne $Version) { throw "$p is not $Version" }
    }
    Wait-Until 30 "$Version does not run" { (Get-Ours).Name -contains 'bunshn-desktop' -and (Get-Ours).Name -contains 'bunshn-server' }
    Write-Host "Updated from $old to $Version; the new version reached its server$(if ($why) { ', but ONLY AFTER A RESTART of the old one' })"
} catch {
    foreach ($f in $log, (Join-Path $data 'server.log')) {
        if (Test-Path $f) { Write-Host "--- $f"; Get-Content $f -Tail 60 | Write-Host }
    }
    throw
} finally {
    # The desktop first: its server then ends by itself.
    Get-Ours | Where-Object Name -eq 'bunshn-desktop' | Stop-Process -Force
    Get-Ours | ForEach-Object { if (-not $_.WaitForExit(15000)) { $_ | Stop-Process -Force } }
    Start-Sleep -Seconds 2
    Remove-Item $data, $work -Recurse -Force -ErrorAction Ignore
}
