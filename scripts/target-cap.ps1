# Keeps the disk that build output takes in check (docs/agents/DEV_FLOW.md, "Build output"):
#   pwsh -File scripts/target-cap.ps1 [-DryRun]     (daily as a scheduled task: -Install)
#  1. reports the size of every target dir
#  2. removes the target dirs of worktrees that are gone (a bunshn-wt-* folder git no longer knows)
#  3. if the worktrees' target dirs exceed $CapGB, removes the longest unused ones until they fit
# It only ever removes target/ or target-ui/ of a folder directly beside the main checkout: never the
# main checkout's own, never one in use, never one written in the last $IdleHours, never one that holds
# something cargo did not put at its top, a repository, a link or a file git tracks.
param([int]$CapGB = 100, [double]$IdleHours = 2, [switch]$DryRun, [switch]$Install)
$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot 'target-lib.ps1')

if ($Install) {
    # The main checkout's copy stays when a worktree is removed; an older one there would delete
    # worktrees' target dirs.
    $main = (Get-Checkouts).Main
    $script = Join-Path $main 'scripts/target-cap.ps1'
    if (-not (Test-Path -LiteralPath (Join-Path $main 'scripts/target-lib.ps1'))) { throw "update $main first: its target-cap.ps1 is the old one" }
    $action = New-ScheduledTaskAction -Execute (Get-Command pwsh).Source `
        -Argument "-NoProfile -WindowStyle Hidden -File `"$script`" -CapGB $CapGB -IdleHours $IdleHours"
    $trigger = New-ScheduledTaskTrigger -Daily -At 12:00
    $opts = New-ScheduledTaskSettingsSet -StartWhenAvailable -DontStopIfGoingOnBatteries -AllowStartIfOnBatteries
    Register-ScheduledTask -TaskName 'Bunshn target cap' -Action $action -Trigger $trigger -Settings $opts -Force | Out-Null
    Write-Host 'Registered scheduled task "Bunshn target cap" (daily, catches up if missed).'
    return
}

$co = Get-Checkouts
# What may be removed: target dirs of worktrees beside the main checkout, and of leftovers there.
$beside = @($co.Worktrees | Where-Object { (Split-Path $_) -eq $co.Parent })
$gone = @(Get-ChildItem -LiteralPath $co.Parent -Directory -Force | Where-Object {
        $_.Name -like 'bunshn-wt-*' -and $_.FullName -notin $co.Worktrees -and
        -not (Test-Path -LiteralPath (Join-Path $_.FullName '.git'))
    } | ForEach-Object FullName)

function Get-Targets($dir) {
    if (-not (Test-Path -LiteralPath $dir)) { return }
    Get-ChildItem -LiteralPath $dir -Directory -Force |
        Where-Object { $_.Name -match '^target(-ui|-trash-[0-9a-f]{8})?$' }
}

$found = foreach ($dir in @($co.Main) + $co.Worktrees + $gone) {
    foreach ($t in Get-Targets $dir) {
        $kind = if ($dir -eq $co.Main) { 'main' } elseif ($dir -in $gone) { 'gone' } `
            elseif ($dir -in $beside) { 'worktree' } else { 'elsewhere' }
        $m = Measure-Target $t.FullName
        [pscustomobject]@{ Kind = $kind; Dir = $dir; Path = $t.FullName; GB = $m.GB; Newest = $m.Newest }
    }
}
foreach ($f in $found) {
    Write-Host ('{0,8:N2} GB  {1,-9} {2:yyyy-MM-dd HH:mm}  {3}' -f $f.GB, $f.Kind, $f.Newest.ToLocalTime(), $f.Path)
}

# Why it must stay, or nothing.
function Get-Refusal($f) {
    $name = Split-Path $f.Path -Leaf
    if ($f.Kind -notin 'worktree', 'gone') { return "$($f.Kind): never removed" }
    if ((Split-Path $f.Dir) -ne $co.Parent -or $f.Dir -eq $co.Main -or $f.Path -ne (Join-Path $f.Dir $name)) { return 'not beside the main checkout' }
    # git may still list a path where another repository now is.
    if ($f.Kind -eq 'worktree') {
        $common = git -C $f.Dir rev-parse --path-format=absolute --git-common-dir 2>$null
        if ($LASTEXITCODE -or [IO.Path]::GetFullPath($common) -ne [IO.Path]::GetFullPath((Join-Path $co.Main '.git'))) { return 'its folder is not a worktree of this repository' }
    }
    if ((Test-Link $f.Dir) -or (Test-Link $f.Path)) { return 'is a link' }
    $m = Measure-Target $f.Path  # again: the listing may be minutes old
    if ($m.Links) { return 'holds a link' }
    if ($m.Unread) { return 'part of it cannot be read' }
    # Another checkout may build into it through a link.
    foreach ($o in $found) {
        $item = Get-Item -LiteralPath $o.Path -Force -ErrorAction Ignore
        if (-not $item.LinkType) { continue }
        $to = [IO.Path]::GetFullPath($item.ResolveLinkTarget($true).FullName).TrimEnd('\') + '\'
        if ($to.StartsWith($f.Path + '\', [StringComparison]::OrdinalIgnoreCase)) { return "$($o.Path) links into it" }
    }
    if ($m.Checkout -or ($co.Worktrees | Where-Object { $_.StartsWith($f.Path + '\', [StringComparison]::OrdinalIgnoreCase) })) { return 'holds a git checkout' }
    if ($name -like 'target-trash-*') {
        if (-not (Test-Path -LiteralPath "$($f.Path).owned")) { return 'not renamed by this script (no .owned file beside it)' }
    } else {
        if ($f.Kind -eq 'worktree') {
            $tracked = git -C $f.Dir ls-files -- $name
            if ($LASTEXITCODE -or $tracked) { return 'holds files git tracks' }
        }
        $own = Get-ChildItem -LiteralPath $f.Path -File -Force |
            Where-Object Name -notin 'CACHEDIR.TAG', '.rustc_info.json', '.future-incompat-report.json'
        if ($own) { return "holds a file cargo did not put there: $(@($own)[0].Name)" }
        if (-not (Test-Path -LiteralPath (Join-Path $f.Path 'CACHEDIR.TAG'))) { return 'no CACHEDIR.TAG: not made by cargo' }
        if ($m.Newest -gt [DateTime]::UtcNow.AddHours(-$IdleHours)) { return "written in the last $IdleHours h" }
    }
    # A leftover folder may hold another repository, which may build here.
    if ($f.Kind -eq 'gone' -and (Get-ChildItem -LiteralPath $f.Dir -Directory -Force |
            Where-Object { Test-Path -LiteralPath (Join-Path $_.FullName '.git') })) { return 'its folder holds a git checkout' }
    Get-Use $f.Path
}

# Returns whether it is gone (or, in a dry run, would be).
function Remove-Target($f, $why) {
    $refusal = Get-Refusal $f
    if ($refusal) { Write-Host "keep   $($f.Path): $refusal"; return $false }
    if ($DryRun) { Write-Host "would remove $($f.Path) ($($f.GB) GB): $why"; return $true }
    # Renaming first fails as a whole while a file in it is open. It does not for a running program,
    # so look again afterwards. The .owned file says that a later run may finish the removal.
    $trash = $f.Path
    if ((Split-Path $trash -Leaf) -notlike 'target-trash-*') {
        $trash = Join-Path $f.Dir ('target-trash-' + [guid]::NewGuid().ToString('N').Substring(0, 8))
        Set-Content -LiteralPath "$trash.owned" -Value $f.Path
        try { [IO.Directory]::Move($f.Path, $trash) }
        catch {
            Remove-Item -LiteralPath "$trash.owned"
            Write-Host "keep   $($f.Path): in use ($($_.Exception.Message))"; return $false
        }
        $use = Get-Use $trash
        if ($use) {
            try { [IO.Directory]::Move($trash, $f.Path); Remove-Item -LiteralPath "$trash.owned" }
            catch { Write-Warning "left as $trash for the next run: $($_.Exception.Message)" }
            Write-Host "keep   $($f.Path): $use"; return $false
        }
    }
    Write-Host "remove $($f.Path) ($($f.GB) GB): $why"
    try {
        Remove-Item -LiteralPath $trash -Recurse -Force
        Remove-Item -LiteralPath "$trash.owned"
    }
    catch { Write-Warning "left $trash for the next run: $($_.Exception.Message)"; return $false }
    $true
}

$left = @()
foreach ($f in $found | Where-Object Kind -in 'worktree', 'gone') {
    $trash = (Split-Path $f.Path -Leaf) -like 'target-trash-*'
    if (($f.Kind -eq 'gone' -or $trash) -and (Remove-Target $f ($trash ? 'left over' : 'its worktree is gone'))) { continue }
    $left += $f
}
[double]$total = ($left | Measure-Object GB -Sum).Sum
foreach ($f in $left | Sort-Object Newest) {
    if ($total -le $CapGB) { break }
    if (Remove-Target $f "over the cap, unused since $($f.Newest.ToLocalTime().ToString('yyyy-MM-dd HH:mm'))") { $total -= $f.GB }
}
Write-Host ('Worktree target dirs: {0:N1} GB (cap {1} GB){2}' -f $total, $CapGB, ($DryRun ? ', dry run: nothing removed' : ''))
[double]$mainGB = ($found | Where-Object Kind -eq 'main' | Measure-Object GB -Sum).Sum
Write-Host ('Main checkout: {0:N1} GB, never removed here. To empty it, when no one builds in it: cargo clean' -f $mainGB)
