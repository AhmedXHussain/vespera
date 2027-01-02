param(
    [string]$InstallDir = (Join-Path $env:LOCALAPPDATA 'Vespera\app'),
    [switch]$PurgeData
)

$ErrorActionPreference = 'Stop'
$dataDir = Join-Path $env:LOCALAPPDATA 'Vespera'
$taskName = 'Vespera Startup'
$startMenuLnk = Join-Path ([Environment]::GetFolderPath('Programs')) 'Vespera.lnk'
$exe = Join-Path $InstallDir 'Vespera.exe'

if (Test-Path $exe) {
    Write-Host '[Vespera] Stopping running instance...' -ForegroundColor Cyan
    try {
        Start-Process -FilePath $exe -ArgumentList '--quit' -WindowStyle Hidden -Wait -ErrorAction SilentlyContinue | Out-Null
    } catch {}
    Write-Host '[Vespera] Restoring static Windows desktop...' -ForegroundColor Cyan
    try {
        Start-Process -FilePath $exe -ArgumentList '--restore' -WindowStyle Hidden -Wait -ErrorAction SilentlyContinue | Out-Null
    } catch {}
}

Get-Process -Name 'Vespera' -ErrorAction SilentlyContinue | Stop-Process -Force -ErrorAction SilentlyContinue

if (Get-ScheduledTask -TaskName $taskName -ErrorAction SilentlyContinue) {
    Unregister-ScheduledTask -TaskName $taskName -Confirm:$false -ErrorAction SilentlyContinue
    Write-Host "[Vespera] Removed scheduled task '\$taskName'." -ForegroundColor Cyan
}

if (Test-Path $startMenuLnk) {
    Remove-Item -LiteralPath $startMenuLnk -Force -ErrorAction SilentlyContinue
    Write-Host "[Vespera] Removed Start Menu shortcut." -ForegroundColor Cyan
}

if (Test-Path $InstallDir) {
    Remove-Item -LiteralPath $InstallDir -Recurse -Force -ErrorAction SilentlyContinue
    Write-Host "[Vespera] Removed binaries at $InstallDir." -ForegroundColor Cyan
}

if ($PurgeData -and (Test-Path $dataDir)) {
    Remove-Item -LiteralPath $dataDir -Recurse -Force -ErrorAction SilentlyContinue
    Write-Host "[Vespera] Removed user data at $dataDir." -ForegroundColor Cyan
} elseif (Test-Path $dataDir) {
    Write-Host "[Vespera] Kept user settings at $dataDir (pass -PurgeData to delete)." -ForegroundColor Yellow
}

Write-Host 'Vespera uninstalled cleanly. Windows explorer.exe was never modified.' -ForegroundColor Green
