# Makes the Windows downloads from a prepared release folder (the two programs and licences/):
#   pwsh -File packaging/windows/package.ps1 -Dir bunshn-X.Y.Z-windows-x86_64 -Version X.Y.Z
# Writes <Dir>.zip and the installer <Dir>-setup.exe beside the folder. Needs NSIS.
param(
    [Parameter(Mandatory)][string]$Dir,
    [Parameter(Mandatory)][string]$Version,
    [string]$Product = 'Bunshn'  # another name installs beside a real Bunshn, to try the installer
)
$ErrorActionPreference = 'Stop'
$Dir = (Resolve-Path $Dir).Path.TrimEnd('\')

$makensis = (Get-Command makensis -ErrorAction SilentlyContinue).Source
if (-not $makensis) { $makensis = Join-Path ${env:ProgramFiles(x86)} 'NSIS\makensis.exe' }
if (-not (Test-Path $makensis)) { throw 'makensis not found: install NSIS' }

Compress-Archive $Dir "$Dir.zip" -Force

# The uninstaller names each licence file: it never removes a folder with what is in it.
$list = New-TemporaryFile
Get-ChildItem "$Dir\licences" -File | ForEach-Object { "Delete `"`$INSTDIR\licences\$($_.Name)`"" } |
    Set-Content $list
$size = [int]((Get-ChildItem $Dir -Recurse -File | Measure-Object Length -Sum).Sum / 1KB)
& $makensis /V2 /WX "/DVERSION=$Version" "/DSRC=$Dir" "/DOUT=$Dir-setup.exe" "/DSIZE_KB=$size" `
    "/DLICENCES_NSH=$($list.FullName)" "/DPRODUCT=$Product" (Join-Path $PSScriptRoot 'bunshn.nsi')
$code = $LASTEXITCODE
Remove-Item -LiteralPath $list.FullName
if ($code) { throw "makensis failed ($code)" }
