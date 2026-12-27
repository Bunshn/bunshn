# Installs or updates Bunshn for the current Windows user, without admin rights:
#   irm https://raw.githubusercontent.com/Bunshn/bunshn/main/scripts/install.ps1 | iex
# With options: & ([scriptblock]::Create((irm https://raw.githubusercontent.com/Bunshn/bunshn/dev/scripts/install.ps1))) -Dev
#   -Dev             the newest test build
#   -Version 0.5.0   that version, also if a newer one is installed
#   -Uninstall       removes Bunshn
# It installs only what Bunshn's release key has signed, and stops if Bunshn runs. Threads and
# settings are never touched.
param([switch]$Dev, [string]$Version, [switch]$Uninstall)
# In its own scope, so that nothing here changes your shell. No `exit`: that would close it. It takes
# the options from above and not after its last brace, where a cut-off download would lose them.
& {
    Set-StrictMode -Off
    $ErrorActionPreference = 'Stop'
    $ProgressPreference = 'SilentlyContinue'  # Windows PowerShell downloads slowly with the bar

    # scripts/install.test.mjs changes the next three lines, in a copy. The keys are those of
    # crates/bunshn-update/update-keys.txt, as OpenSSH writes them.
    $api, $files = 'https://api.github.com/repos/Bunshn/bunshn/releases', 'https://github.com/Bunshn/bunshn/releases/download'
    $keys = @('ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIFsTy9jAp8m8yViSQb0KJnbEuLSHP/bP0xv2DCHuDk7o')
    $product = 'Bunshn'
    $page = 'https://github.com/Bunshn/bunshn/releases'

    # Sorts as versions do: 0.5.0-dev.9 < 0.5.0-dev.10 < 0.5.0. Nothing for what is no version.
    function ConvertTo-Order([string]$v) {
        if ($v -cmatch '^(\d{1,6})\.(\d{1,6})\.(\d{1,6})(-dev\.(\d{1,9}))?\z') {
            $n = if ($Matches[4]) { [int]$Matches[5] } else { 999999999 }
            '{0:d6}{1:d6}{2:d6}{3:d9}' -f [int]$Matches[1], [int]$Matches[2], [int]$Matches[3], $n
        }
    }
    # Where the installer puts it, or has put it.
    function Get-Folder {
        $known = (Get-ItemProperty "HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\$product" -ErrorAction Ignore).InstallLocation
        if ($known) { $known } else { "$env:LOCALAPPDATA\Programs\$product" }
    }
    # Windows lets nobody write to a program that runs.
    function Assert-NotRunning([string]$dir) {
        foreach ($p in 'bunshn-desktop.exe', 'bunshn-server.exe') {
            if (-not (Test-Path -LiteralPath "$dir\$p")) { continue }
            try { [IO.File]::Open("$dir\$p", 'Open', 'Write', 'ReadWrite, Delete').Close() }
            catch [IO.IOException] { throw 'Bunshn is running, maybe with agents at work. Quit it from its tray icon, then run this line again.' }
        }
    }
    function Get-Said([string]$program) { "$(& $program --version | Out-String)".Trim().Split(' ')[-1] }
    # Not Get-FileHash: Windows PowerShell does not find it when it inherits the module path of PowerShell 7.
    function Get-Sha256([string]$file) {
        $stream = [IO.File]::OpenRead($file)
        try { [BitConverter]::ToString([Security.Cryptography.SHA256]::Create().ComputeHash($stream)) -replace '-', '' }
        finally { $stream.Dispose() }
    }
    # Only by the protocol of the address above (https): Windows PowerShell follows a redirect to http.
    function Get-Web([string]$url, [string]$to) {
        $more = if ($to) { @{ OutFile = $to; PassThru = $true } } else { @{} }
        $answer = Invoke-WebRequest -UseBasicParsing $url @more
        $from = $answer.BaseResponse.ResponseUri  # Windows PowerShell; the next line is PowerShell 7
        if (-not $from) { $from = $answer.BaseResponse.RequestMessage.RequestUri }
        if ($from.Scheme -ne ([uri]$api).Scheme) { throw "It came from an address that is not secure: $($from.Scheme)://$($from.Host)" }
        $answer
    }
    function Save-File([string]$url, [string]$to) {
        try { $null = Get-Web $url $to }
        catch {
            if ([int]$_.Exception.Response.StatusCode -eq 404) {
                throw "There is no $($url.Split('/')[-1]), so this script cannot check Bunshn ${Version}: it is not out, or older than such signatures. See $page"
            }
            throw "The download failed: $($_.Exception.Message)"
        }
    }

    $temp = $null
    $changed = $false
    try {
        $arch = if ($env:PROCESSOR_ARCHITEW6432) { $env:PROCESSOR_ARCHITEW6432 } else { $env:PROCESSOR_ARCHITECTURE }
        if ($env:OS -ne 'Windows_NT' -or $arch -ne 'AMD64') { throw 'Bunshn for Windows needs a 64-bit Intel or AMD processor (x86_64). For Linux and macOS there is install.sh.' }
        if ([Environment]::OSVersion.Version -lt [version]'10.0.18362') { throw 'Bunshn needs Windows 11, or Windows 10 version 1903 or later.' }
        $Version = $Version -replace '^v', ''
        if ($Version -and -not (ConvertTo-Order $Version)) { throw "$Version is not a version, such as 0.5.0 or 0.5.0-dev.20" }
        if ($Version -and $Dev) { throw 'Use -Dev or -Version, not both' }
        $dir = Get-Folder
        Assert-NotRunning $dir

        if ($Uninstall) {
            $remove = "$dir\uninstall.exe"
            if (-not (Test-Path -LiteralPath $remove)) { throw "There is no installed Bunshn in $dir." }
            $changed = $true
            # `_?=` keeps it in this process, so that it can be waited for; then it cannot delete itself.
            # It must be last, and takes no quotes.
            $done = Start-Process $remove "/S _?=$dir" -Wait -PassThru
            if ($done.ExitCode) { throw "The uninstaller failed (exit code $($done.ExitCode))." }
            Remove-Item -LiteralPath $remove
            if (-not (Get-ChildItem -LiteralPath $dir -Force)) { Remove-Item -LiteralPath $dir }
            Write-Host "Bunshn is removed. Your threads and settings stay in $env:APPDATA\bunshn." -ForegroundColor Green
            return
        }

        [Net.ServicePointManager]::SecurityProtocol = [Net.ServicePointManager]::SecurityProtocol -bor [Net.SecurityProtocolType]::Tls12
        # 1. The version. What GitHub says here is not trusted: the signed list has to name it too.
        $given = [bool]$Version
        if (-not $given) {
            try { $releases = (Get-Web $(if ($Dev) { "${api}?per_page=100" } else { "$api/latest" })).Content | ConvertFrom-Json }
            catch { throw "GitHub did not say which versions there are. Try again later. ($($_.Exception.Message))" }
            $Version = if ($Dev) {
                # The highest test build that has a file for Windows.
                $releases | ForEach-Object { $_ } | Where-Object { $_.tag_name -cmatch '^v[\d.]+-dev\.\d+\z' } | Where-Object {
                    $_.assets.name -ccontains "bunshn-$($_.tag_name.Substring(1))-windows-x86_64-setup.exe"
                } | ForEach-Object { $_.tag_name.Substring(1) } | Sort-Object { ConvertTo-Order $_ } | Select-Object -Last 1
            } else { "$($releases.tag_name)" -replace '^v', '' }
            if (-not (ConvertTo-Order $Version)) { throw "There is no version for this system yet: $page" }
            # Whoever can edit the releases can mark a test build "latest"; its signature is good.
            if (-not $Dev -and $Version -like '*-dev.*') { throw "GitHub names a test build, $Version, as the latest release, so it was not installed. For test builds, use -Dev." }
            if (Test-Path -LiteralPath "$dir\bunshn-server.exe") {
                $old = try { Get-Said "$dir\bunshn-server.exe" } catch { '' }  # one that does not run is repaired
                if ((ConvertTo-Order $old) -gt (ConvertTo-Order $Version)) {
                    throw "Bunshn $old is installed, which is newer than $Version. An older one may not understand your data. To install it all the same, use -Version $Version."
                }
            }
        }
        Write-Host "Bunshn $Version for Windows"

        # 2. The list of its files, signed by Bunshn.
        $temp = Join-Path ([IO.Path]::GetTempPath()) "bunshn-$([guid]::NewGuid())"
        New-Item -ItemType Directory $temp | Out-Null
        Save-File "$files/v$Version/bunshn-$Version-update.txt" "$temp\list"
        Save-File "$files/v$Version/bunshn-$Version-update.txt.sig" "$temp\list.sig"
        [IO.File]::WriteAllText("$temp\signers", (($keys | ForEach-Object { "bunshn namespaces=`"bunshn-update`" $_`n" }) -join ''))
        # The one of Windows (from a 32-bit PowerShell under its other name), one on PATH, that of Git.
        $tools = @("$env:SystemRoot\System32\OpenSSH\ssh-keygen.exe", "$env:SystemRoot\Sysnative\OpenSSH\ssh-keygen.exe",
            (Get-Command ssh-keygen.exe -CommandType Application -ErrorAction Ignore | Select-Object -First 1).Source,
            "$env:ProgramFiles\Git\usr\bin\ssh-keygen.exe") | Where-Object { $_ -and (Test-Path -LiteralPath $_) }
        $signed = $false
        foreach ($tool in $tools) {
            # The file itself as its input: a pipe of Windows PowerShell would change the bytes.
            $check = Start-Process $tool '-Y verify -f signers -I bunshn -n bunshn-update -s list.sig' -WorkingDirectory $temp -NoNewWindow -Wait -PassThru `
                -RedirectStandardInput "$temp\list" -RedirectStandardOutput "$temp\out" -RedirectStandardError "$temp\why"
            if ($check.ExitCode -eq 0) { $signed = $true; break }
            # One before OpenSSH 8.1 does not know -Y: try the next.
            if ([IO.File]::ReadAllText("$temp\why") -notmatch 'option') { throw 'This release is not signed by Bunshn, so it was not installed.' }
        }
        if (-not $signed) {
            throw 'ssh-keygen is missing or older than OpenSSH 8.1, and without it the signature cannot be checked. Add "OpenSSH Client" in Settings > System > Optional features, or install Git for Windows, then run this line again.'
        }

        # 3. The list is of this version, and names the file.
        $name = "bunshn-$Version-windows-x86_64-setup.exe"
        $lines = [IO.File]::ReadAllText("$temp\list").Split("`n")
        if ($lines[1] -cne "bunshn $Version") { throw "The signed list is not of Bunshn $Version, so it was not installed." }
        $asset = $lines | Select-Object -Skip 2 | Where-Object { $_ -cmatch "^[0-9a-f]{64} \d{1,12} $([regex]::Escape($name))\z" } | Select-Object -First 1
        if (-not $asset) { throw "The signed list has no $name." }
        $digest, $size, $null = $asset.Split(' ')
        Write-Host 'The release is signed by Bunshn'

        # 4. The file is the one in the list.
        Write-Host "Downloading $([math]::Ceiling([long]$size / 1000000)) MB"
        Save-File "$files/v$Version/$name" "$temp\$name"
        if ((Get-Item -LiteralPath "$temp\$name").Length -ne [long]$size) { throw "$name does not have the signed size, so it was not installed." }
        if ((Get-Sha256 "$temp\$name") -ne $digest) { throw "$name is not the signed file: it is damaged or changed. It was not installed." }
        Write-Host 'The file is the signed one'

        # 5. The installer, which would close a running Bunshn without asking.
        Assert-NotRunning $dir
        try { $setup = Start-Process "$temp\$name" '/S' -Wait -PassThru }
        catch { throw "Windows did not start the installer. Smart App Control blocks programs like Bunshn that are not signed for Windows. ($($_.Exception.Message))" }
        $changed = $true
        if ($setup.ExitCode) { throw "The installer failed (exit code $($setup.ExitCode))." }
        $dir = Get-Folder
        foreach ($p in 'bunshn-server.exe', 'bunshn-desktop.exe') {
            $is = try { Get-Said "$dir\$p" } catch { $_.Exception.Message }
            if ($is -ne $Version) { throw "Bunshn $Version was installed, but $p does not run here: $is" }
        }
        Write-Host "Bunshn $Version is installed. Start it from the Start menu." -ForegroundColor Green
    } catch {
        Write-Host $_.Exception.Message -ForegroundColor Red
        if (-not $changed) { Write-Host 'Nothing was changed.' -ForegroundColor Red }
        throw 'The Bunshn install script stopped.'
    } finally {
        if ($temp) { Remove-Item -Recurse -Force -LiteralPath $temp -ErrorAction Ignore }
    }
}
