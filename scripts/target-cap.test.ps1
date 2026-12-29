# What target-cap.ps1 must keep, in a scratch repository in the temp folder:
#   pwsh -File scripts/target-cap.test.ps1
$ErrorActionPreference = 'Stop'
if (-not $IsWindows) { throw 'Windows only' }
$root = Join-Path ([IO.Path]::GetTempPath()) ('target-cap-test-' + [guid]::NewGuid().ToString('N'))
$repo = Join-Path $root 'repo'
New-Item -ItemType Directory "$repo/scripts" | Out-Null
Copy-Item "$PSScriptRoot/target-lib.ps1", "$PSScriptRoot/target-cap.ps1" "$repo/scripts"

function Invoke-Git { git -c user.name=t -c user.email=t@t @args 2>&1 | Out-Null; if ($LASTEXITCODE) { throw "git $args" } }
function New-File($path, $text = 'x') { New-Item -ItemType File -Force $path -Value $text | Out-Null }
function New-Target($dir) { New-File "$dir/target/CACHEDIR.TAG"; New-File "$dir/target/debug/a.o" }
function New-Junction($path, $to) { New-Item -ItemType Junction -Path $path -Target $to | Out-Null; $path }
function Get-Dir($case) { Join-Path $root "bunshn-wt-$case" }
function Add-Case($case) { Invoke-Git -C $repo worktree add -q (Get-Dir $case) -b $case; New-Target (Get-Dir $case) }
function Copy-Ping($to) { Copy-Item "$env:SystemRoot/System32/PING.EXE" $to }
function Start-Ping($exe) { Start-Process $exe -ArgumentList '-n 300 127.0.0.1' -PassThru -WindowStyle Hidden }

$junctions = @(); $running = @(); $denied = $null; $bad = 0
function Assert($what, [bool]$ok) {
    Write-Host ('{0}  {1}' -f ($ok ? 'ok  ' : 'FAIL'), $what)
    if (-not $ok) { $script:bad++ }
}

try {
    Invoke-Git -C $repo init -q
    Invoke-Git -C $repo add -A
    Invoke-Git -C $repo commit -qm i

    foreach ($c in 'idle', 'sp [x] y', 'tracked', 'linked', 'linkout', 'nested', 'bare', 'notes', 'unread', 'trash', 'running', 'viajunction', 'swap', 'notag') {
        if ($c -eq 'sp [x] y') { Invoke-Git -C $repo worktree add -q (Get-Dir $c) -b spaced; New-Target (Get-Dir $c) } else { Add-Case $c }
    }
    New-File "$(Get-Dir tracked)/target/keep.rs"
    Invoke-Git -C (Get-Dir tracked) add -f target/keep.rs
    Invoke-Git -C (Get-Dir tracked) commit -qm t
    New-File "$(Get-Dir tracked)/target/keep.rs" 'not committed'
    # The main checkout builds into a worktree's target.
    $junctions += New-Junction "$repo/target" "$(Get-Dir linked)/target"
    New-File "$root/outside/precious.txt"
    $junctions += New-Junction "$(Get-Dir linkout)/target/debug/out" "$root/outside"
    Invoke-Git -C (Get-Dir nested) worktree add -q "$(Get-Dir nested)/target/inner" -b inner
    Invoke-Git init -q --bare "$(Get-Dir bare)/target/r.git"
    New-File "$(Get-Dir notes)/target/my-notes.md"
    New-File "$(Get-Dir unread)/target/shut/f"
    $denied = "$(Get-Dir unread)/target/shut"
    icacls $denied /deny "$($env:USERNAME):(RD)" | Out-Null
    New-File "$(Get-Dir trash)/target-trash-deadbeef/work.txt"
    Copy-Ping "$(Get-Dir running)/target/debug/p.exe"
    $running += Start-Ping "$(Get-Dir running)/target/debug/p.exe"
    Copy-Ping "$(Get-Dir viajunction)/target/debug/p.exe"
    $junctions += New-Junction "$root/j" "$(Get-Dir viajunction)/target"
    $running += Start-Ping "$root/j/debug/p.exe"
    Move-Item -LiteralPath (Get-Dir swap) "$root/moved"
    Invoke-Git init -q (Get-Dir swap); New-Target (Get-Dir swap)
    Remove-Item -LiteralPath "$(Get-Dir notag)/target/CACHEDIR.TAG"
    # Folders git does not list: uncommitted work beside target/, and a repository of its own.
    New-File "$(Get-Dir gone)/work.rs"; New-Target (Get-Dir gone)
    Invoke-Git init -q "$(Get-Dir gonebox)/live"; New-Target (Get-Dir gonebox)
    New-Target (Join-Path $root 'unrelated')

    $out = pwsh -NoProfile -File "$repo/scripts/target-cap.ps1" -DryRun -CapGB -1 -IdleHours 0 | Out-String
    Write-Host $out
    $removed = @([regex]::Matches($out, '(?m)^would remove (.+?) \(') | ForEach-Object { $_.Groups[1].Value })
    $expected = 'idle', 'sp [x] y', 'trash', 'gone' | ForEach-Object { Join-Path (Get-Dir $_) 'target' }
    foreach ($e in $expected) { Assert "would remove $e" ($removed -contains $e) }
    Assert 'would remove nothing else' (-not ($removed | Where-Object { $_ -notin $expected }))
    foreach ($why in @{
            tracked = 'holds files git tracks'; linked = 'links into it'; linkout = 'holds a link'
            nested = 'holds a git checkout'; bare = 'holds a git checkout'; notes = 'did not put there'
            unread = 'cannot be read'; trash = 'no \.owned file'; running = 'process p\.exe'
            viajunction = 'running or open'; swap = 'not a worktree of this repository'; notag = 'no CACHEDIR'
            gonebox = 'its folder holds a git checkout'
        }.GetEnumerator()) {
        Assert "keeps $($why.Key): $($why.Value)" ($out -match "keep .*bunshn-wt-$($why.Key)\\target\S*: .*$($why.Value)")
    }

    # A program that starts between the check and the rename. A dry run renames nothing, so this one
    # removes for real, here in the scratch folder, with a Get-Use that starts it after its first look.
    $late = "$(Get-Dir idle)/target/debug/late.exe"
    Copy-Ping $late
    Add-Content "$repo/scripts/target-lib.ps1" @'

$script:first = ${function:Get-Use}
function Get-Use($target) {
    $use = & $script:first $target
    if (-not $use -and $target -like '*bunshn-wt-idle\target') {
        $p = Start-Process (Join-Path $target 'debug\late.exe') -ArgumentList '-n 60 127.0.0.1' -PassThru -WindowStyle Hidden
        Set-Content (Join-Path $PSScriptRoot 'late.pid') $p.Id
    }
    $use
}
'@
    $out = pwsh -NoProfile -File "$repo/scripts/target-cap.ps1" -CapGB -1 -IdleHours 0 | Out-String
    if (Test-Path "$repo/scripts/late.pid") { $running += Get-Process -Id (Get-Content "$repo/scripts/late.pid") -ErrorAction Ignore }
    Assert 'a program started after the check keeps its target whole' ((Test-Path $late) -and (Test-Path "$(Get-Dir idle)/target/debug/a.o"))
    Assert 'the real run removed only what it may' (-not (Test-Path "$(Get-Dir gone)/target") -and (Test-Path "$(Get-Dir gone)/work.rs") -and
        (Test-Path "$root/outside/precious.txt") -and (Test-Path "$(Get-Dir tracked)/target/keep.rs") -and (Test-Path "$(Get-Dir linked)/target/debug/a.o"))
} finally {
    foreach ($p in $running) { if ($p) { Stop-Process -Id $p.Id -Force -ErrorAction Ignore; $p.WaitForExit(5000) | Out-Null } }
    if ($denied) { icacls $denied /remove:d $env:USERNAME | Out-Null }
    # The links first, so that nothing is removed through them.
    foreach ($j in $junctions) { if (Test-Path -LiteralPath $j) { [IO.Directory]::Delete($j) } }
    if ((Split-Path $root -Leaf) -like 'target-cap-test-*') { Remove-Item -LiteralPath $root -Recurse -Force }
}
if ($bad) { Write-Host "$bad FAILED" -ForegroundColor Red; exit 1 }
Write-Host 'All passed.' -ForegroundColor Green
