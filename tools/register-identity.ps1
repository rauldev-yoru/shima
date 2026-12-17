# Shima F0 V2: register the sparse identity package (run with Windows PowerShell 5.1).
# Usage: powershell.exe -NoProfile -ExecutionPolicy Bypass -File register-identity.ps1 [-Remove]
param([switch]$Remove, [string]$Msix = 'shima-identity.msix')
$ErrorActionPreference = 'Stop'
$dir = Split-Path -Parent $MyInvocation.MyCommand.Path
if ($Remove) {
    Get-AppxPackage Shima.Identity | Remove-AppxPackage
    'REMOVED'
    exit 0
}
try {
    Add-AppxPackage -Path (Join-Path $dir $Msix) -ExternalLocation $dir
    'ADD_OK'
} catch {
    'ADD_FAIL 0x{0:X8} {1}' -f $_.Exception.HResult, $_.Exception.Message
}
Get-AppxPackage Shima.Identity | Select-Object Name, Version, Status, IsPartiallyStaged, PackageFullName, InstallLocation | Format-List
