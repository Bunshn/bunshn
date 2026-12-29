# Shared by target-cap.ps1 and new-worktree.ps1: which checkouts there are, how big a target dir is,
# and whether someone is using it.

# From a git hook, these would point at another repository.
Remove-Item Env:GIT_DIR, Env:GIT_WORK_TREE, Env:GIT_COMMON_DIR -ErrorAction Ignore

function Get-Checkouts {
    $common = git -C $PSScriptRoot rev-parse --path-format=absolute --git-common-dir
    if ($LASTEXITCODE -or -not $common) { throw 'not a git checkout' }
    $main = [IO.Path]::GetFullPath((Split-Path $common))
    $list = git -C $main worktree list --porcelain
    # Without the list, every worktree would look like one that is gone.
    if ($LASTEXITCODE -or -not $list) { throw 'git worktree list failed' }
    [pscustomobject]@{
        Main      = $main
        Parent    = Split-Path $main
        Worktrees = @($list | Where-Object { $_ -like 'worktree *' } |
            ForEach-Object { [IO.Path]::GetFullPath($_.Substring(9)) } | Where-Object { $_ -ne $main })
    }
}

function Test-Link($path) {
    [bool]((Get-Item -LiteralPath $path -Force).Attributes -band [IO.FileAttributes]::ReparsePoint)
}

# Size, last write, and whether it holds a link or a repository, or something could not be read.
# Links are not followed.
function Measure-Target($path) {
    $bytes = 0L; $links = $false; $checkout = $false
    $newest = (Get-Item -LiteralPath $path -Force).LastWriteTimeUtc
    $unread = $null
    foreach ($i in Get-ChildItem -LiteralPath $path -Recurse -Force -ErrorAction SilentlyContinue -ErrorVariable unread) {
        if ($i.Attributes -band [IO.FileAttributes]::ReparsePoint) { $links = $true; continue }
        if ($i.Name -eq '.git') { $checkout = $true }
        # A bare repository has no .git.
        if ($i.Name -eq 'HEAD' -and -not $i.PSIsContainer -and (Test-Path -LiteralPath (Join-Path $i.DirectoryName 'objects')) -and
            (Test-Path -LiteralPath (Join-Path $i.DirectoryName 'refs'))) { $checkout = $true }
        if (-not $i.PSIsContainer) { $bytes += $i.Length }
        if ($i.LastWriteTimeUtc -gt $newest) { $newest = $i.LastWriteTimeUtc }
    }
    [pscustomobject]@{ GB = [math]::Round($bytes / 1GB, 2); Newest = $newest; Links = $links; Checkout = $checkout; Unread = [bool]$unread }
}

# Why the target dir is in use, or nothing. A build holds cargo's lock; rustc, build scripts and
# tests name the dir in their command line. A program started through a junction or a subst drive
# names another path, but Windows lets nobody write to a running one.
function Get-Use($target) {
    $needle = $target.Replace('/', '\').TrimEnd('\') + '\'
    foreach ($p in Get-CimInstance Win32_Process -ErrorAction Stop) {
        if ($p.ProcessId -eq $PID) { continue }
        foreach ($s in $p.ExecutablePath, $p.CommandLine) {
            if ($s -and $s.Replace('/', '\').Contains($needle, [StringComparison]::OrdinalIgnoreCase)) {
                return "process $($p.Name) ($($p.ProcessId))"
            }
        }
    }
    foreach ($lock in Get-ChildItem -LiteralPath $target -Recurse -Depth 3 -File -Force -Filter '.cargo*lock' -ErrorAction SilentlyContinue) {
        # Opened shared, so that a cargo starting now waits for the lock and does not fail.
        $file = $null
        try {
            $file = [IO.File]::Open($lock.FullName, 'Open', 'ReadWrite', 'ReadWrite, Delete')
            $file.Lock(0, [long]::MaxValue)
            $file.Unlock(0, [long]::MaxValue)
        } catch { return "locked $($lock.Name)" }
        finally { if ($file) { $file.Dispose() } }
    }
    foreach ($bin in Get-ChildItem -LiteralPath $target -Recurse -File -Force -ErrorAction SilentlyContinue |
            Where-Object Extension -in '.exe', '.dll') {
        try { [IO.File]::Open($bin.FullName, 'Open', 'ReadWrite', 'ReadWrite, Delete').Dispose() }
        catch { return "$($bin.Name) is running or open" }
    }
}
