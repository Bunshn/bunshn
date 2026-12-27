# Runs the waiting part of update-test.ps1 itself, with short times and stand-ins for Bunshn:
#   pwsh -File scripts/update-test.test.ps1
$ErrorActionPreference = 'Stop'
$text = [IO.File]::ReadAllText("$PSScriptRoot/update-test.ps1") -replace "`r"
$wait = [regex]::Match($text, '(?s)function Wait-Until.*?\n}\n').Value
$part = [regex]::Match($text, '(?s)    \$update = Join-Path.*?\n        \$false\n    }\n').Value
$short = $part.Replace('AddSeconds(60)', 'AddSeconds(2)').Replace('Wait-Until 300', 'Wait-Until 8')
if (-not $wait -or $short -eq $part) { throw 'update-test.ps1 has changed: this test does not find its part' }
$stubs = @'
param($case, $dir)
$ErrorActionPreference = 'Stop'
$starts = 1; $old = '1'; $Version = '2'; $log = "$dir/desktop.log"
function Get-Ours { @() }
function Stop-Process { }
function Set-Ready { Set-Content "$dir/.update/ready" "signature`nbunshn 2" }
function Start-Bunshn { $script:starts++; if ($case -ne 'never') { Set-Ready }; [pscustomobject]@{ Id = 0; HasExited = $false } }
$first = [pscustomobject]@{ Id = 0; HasExited = $false }
if ($case -eq 'at once') { Set-Ready }
if ($case -eq 'reason') { Set-Content $log "another line`ncould not update: error 403" }
if ($case -eq 'loading') {
    Set-Content "$dir/.update/part" x
    $null = Start-ThreadJob { param($d) Start-Sleep 5; Set-Content "$d/.update/ready" "signature`nbunshn 2" } -ArgumentList $dir
}
'@
$want = [ordered]@{
    'at once' = '^downloaded, 1 start$'
    'loading' = '^downloaded, 1 start$'
    'reason'  = '(?s)^::warning title=Restart needed::.*Its reason: could not update: error 403\ndownloaded, 2 start$'
    'silent'  = '(?s)^::warning title=Restart needed::.*wrote no reason.*\ndownloaded, 2 start$'
    'never'   = '(?s)^::warning .*\nafter 8 s: 1 has not downloaded 2, 2 start$'
}
$work = Join-Path ([IO.Path]::GetTempPath()) "bunshn-update-test-test-$PID"
try {
    $bad = $want.Keys | ForEach-Object -Parallel {
        $dir = Join-Path $using:work $_
        New-Item -ItemType Directory "$dir/.update" -Force | Out-Null
        $end = 'Write-Host "$r, $starts start"'
        [IO.File]::WriteAllText("$dir/t.ps1", "$using:stubs`n$using:wait`ntry {`n$using:short`n`$r = 'downloaded' } catch { `$r = `"`$_`" }`n$end")
        $said = (& "$dir/t.ps1" $_ $dir 6>&1 | Out-String).Trim() -replace "`r"
        if ($said -notmatch ($using:want)[$_]) { "$_`: $said" } else { Write-Host "ok $_" }
    }
} finally { Remove-Item -Recurse -Force $work -ErrorAction Ignore }
if ($bad) { throw ($bad -join "`n") }
