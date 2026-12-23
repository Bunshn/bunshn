# Installs or updates Bunshn for the current Windows user:
#   irm https://raw.githubusercontent.com/Bunshn/bunshn/main/scripts/install.ps1 | iex
# A given version: set $env:BUNSHN_VERSION = '0.5.0' first, or run this file with -Version 0.5.0.
# A running Bunshn from the install folder is closed.
param([string]$Version = $env:BUNSHN_VERSION)
# In its own scope, so that nothing here changes your shell. No `exit`: that would close it.
& {
    param([string]$Version)
    $ErrorActionPreference = 'Stop'
    $ProgressPreference = 'SilentlyContinue'  # Windows PowerShell downloads slowly with the bar
    $arch = if ($env:PROCESSOR_ARCHITEW6432) { $env:PROCESSOR_ARCHITEW6432 } else { $env:PROCESSOR_ARCHITECTURE }
    if ($env:OS -ne 'Windows_NT' -or $arch -ne 'AMD64') { throw 'Bunshn needs Windows on a 64-bit Intel or AMD (x86_64) processor.' }
    [Net.ServicePointManager]::SecurityProtocol = [Net.ServicePointManager]::SecurityProtocol -bor [Net.SecurityProtocolType]::Tls12

    $api = 'https://api.github.com/repos/Bunshn/bunshn/releases'
    $url = if ($Version) { "$api/tags/v$($Version.TrimStart('v'))" } else { "$api/latest" }
    $release = Invoke-RestMethod -UseBasicParsing $url
    $name = "bunshn-$($release.tag_name.TrimStart('v'))-windows-x86_64-setup.exe"
    $asset = $release.assets | Where-Object { $_.name -eq $name }
    if (-not $asset) { throw "Release $($release.tag_name) has no $name. Older releases have only the zip." }
    if ($asset.digest -notmatch '^sha256:[0-9a-fA-F]{64}$') { throw "GitHub gives no SHA-256 for $name, so it cannot be checked." }

    $temp = Join-Path ([IO.Path]::GetTempPath()) "bunshn-$([guid]::NewGuid())"
    New-Item -ItemType Directory $temp | Out-Null
    try {
        $file = Join-Path $temp $name
        Write-Host "Downloading $name"
        Invoke-WebRequest -UseBasicParsing $asset.browser_download_url -OutFile $file
        $hash = (Get-FileHash -Algorithm SHA256 $file).Hash
        if ("sha256:$hash" -ne $asset.digest) { throw "$name does not match its SHA-256: the download is damaged or changed." }
        Write-Host 'Installing'
        $setup = Start-Process $file -ArgumentList '/S' -Wait -PassThru
        if ($setup.ExitCode -ne 0) { throw "The installer failed (exit code $($setup.ExitCode))." }
        Write-Host 'Bunshn is installed. Start it from the Start menu.'
    } finally {
        Remove-Item -Recurse -Force $temp
    }
} $Version
