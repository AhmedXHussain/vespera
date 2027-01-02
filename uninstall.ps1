param(
    [string]$InstallDir = (Join-Path $env:LOCALAPPDATA 'Vespera\app'),
    [switch]$PurgeData
)

$ErrorActionPreference = 'Stop'
$dataDir = [System.IO.Path]::GetFullPath((Join-Path $env:LOCALAPPDATA 'Vespera')).TrimEnd('\')
$resolvedInstall = [System.IO.Path]::GetFullPath($InstallDir).TrimEnd('\')
$taskName = 'Vespera Startup'
$startMenuLnk = Join-Path ([Environment]::GetFolderPath('Programs')) 'Vespera.lnk'
$exe = Join-Path $resolvedInstall 'Vespera.exe'
$hadErrors = $false

if ($resolvedInstall.Equals($dataDir, [StringComparison]::OrdinalIgnoreCase) -and -not $PurgeData) {
    throw "Refusing to remove user data directory '$dataDir' via -InstallDir without -PurgeData."
}

if (Test-Path $exe) {
    Write-Host '[Vespera] Stopping running instance...' -ForegroundColor Cyan
    try {
        $p = Start-Process -FilePath $exe -ArgumentList '--quit' -WindowStyle Hidden -PassThru -ErrorAction SilentlyContinue
        if ($p) { $null = $p.WaitForExit(5000) }
    } catch {}
    Write-Host '[Vespera] Restoring static Windows desktop...' -ForegroundColor Cyan
    try {
        $r = Start-Process -FilePath $exe -ArgumentList '--restore' -WindowStyle Hidden -PassThru -ErrorAction SilentlyContinue
        if ($r) { $null = $r.WaitForExit(5000) }
    } catch {}
}

foreach ($procName in @('Vespera', 'Vespera.LockSvc')) {
    Get-Process -Name $procName -ErrorAction SilentlyContinue | Stop-Process -Force -ErrorAction SilentlyContinue
}
Start-Sleep -Milliseconds 400

$existingTask = Get-ScheduledTask -TaskName $taskName -ErrorAction SilentlyContinue
if ($existingTask) {
    try {
        Unregister-ScheduledTask -TaskName $taskName -Confirm:$false
        Write-Host "[Vespera] Removed scheduled task '\$taskName'." -ForegroundColor Cyan
    } catch {
        Write-Warning "Failed to remove scheduled task '\$taskName': $($_.Exception.Message)"
        $hadErrors = $true
    }
}

if (Test-Path $startMenuLnk) {
    try {
        Remove-Item -LiteralPath $startMenuLnk -Force
        Write-Host '[Vespera] Removed Start Menu shortcut.' -ForegroundColor Cyan
    } catch {
        Write-Warning "Failed to remove Start Menu shortcut '$startMenuLnk': $($_.Exception.Message)"
        $hadErrors = $true
    }
}

if (Test-Path $resolvedInstall) {
    try {
        Remove-Item -LiteralPath $resolvedInstall -Recurse -Force
    } catch {
        Write-Warning "Failed to fully remove '$resolvedInstall': $($_.Exception.Message)"
    }
    if (Test-Path $resolvedInstall) {
        Write-Warning "Some files remain at '$resolvedInstall'. Close any process holding them and re-run uninstall.ps1."
        $hadErrors = $true
    } else {
        Write-Host "[Vespera] Removed binaries at $resolvedInstall." -ForegroundColor Cyan
    }
}

if ($PurgeData -and (Test-Path $dataDir)) {
    try {
        Remove-Item -LiteralPath $dataDir -Recurse -Force
    } catch {
        Write-Warning "Failed to fully remove '$dataDir': $($_.Exception.Message)"
    }
    if (Test-Path $dataDir) {
        Write-Warning "Some files remain at '$dataDir'."
        $hadErrors = $true
    } else {
        Write-Host "[Vespera] Removed user data at $dataDir." -ForegroundColor Cyan
    }
} elseif (Test-Path $dataDir) {
    Write-Host "[Vespera] Kept user settings at $dataDir (pass -PurgeData to delete)." -ForegroundColor Yellow
}

if ($hadErrors) {
    Write-Warning 'Vespera uninstall finished with warnings. See details above.'
    exit 1
}

Write-Host 'Vespera uninstalled cleanly. Windows explorer.exe was never modified.' -ForegroundColor Green
