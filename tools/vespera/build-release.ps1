param(
    [string]$OutDir = ''
)
$ErrorActionPreference = 'Stop'
$root = (Resolve-Path "$PSScriptRoot\..\..").Path
if ([string]::IsNullOrWhiteSpace($OutDir)) {
    $OutDir = if ($env:CARGO_TARGET_DIR) { Join-Path $env:CARGO_TARGET_DIR 'release' } else { 'target\release' }
}

$prevRustFlags = $env:RUSTFLAGS
$prevVTap = $env:VESPERA_LOCK_TAP_SHA256
$prevVSvc = $env:VESPERA_LOCK_SVC_SHA256
$prevLTap = $env:LITEWALL_LOCK_TAP_SHA256
$prevLSvc = $env:LITEWALL_LOCK_SVC_SHA256

Push-Location $root
try {
    $env:RUSTFLAGS = '-C target-feature=+crt-static'
    Remove-Item Env:VESPERA_LOCK_TAP_SHA256 -ErrorAction SilentlyContinue
    Remove-Item Env:VESPERA_LOCK_SVC_SHA256 -ErrorAction SilentlyContinue
    Remove-Item Env:LITEWALL_LOCK_TAP_SHA256 -ErrorAction SilentlyContinue
    Remove-Item Env:LITEWALL_LOCK_SVC_SHA256 -ErrorAction SilentlyContinue

    Write-Host '=== Pass 1/3: Building litewall-lock-tap (static CRT) ==='
    cargo build --release -p litewall-lock-tap
    if ($LASTEXITCODE -ne 0) { throw 'Pass 1 (litewall-lock-tap) failed' }

    $tapPath = Join-Path $OutDir 'litewall_lock_tap.dll'
    $tapHash = (Get-FileHash -LiteralPath $tapPath -Algorithm SHA256).Hash.ToLowerInvariant()
    Write-Host "Pinned VESPERA_LOCK_TAP_SHA256 = $tapHash"

    Write-Host '=== Pass 2/3: Building litewall-lock-svc (pinned LockTap hash) ==='
    $env:VESPERA_LOCK_TAP_SHA256 = $tapHash
    $env:LITEWALL_LOCK_TAP_SHA256 = $tapHash
    cargo build --release -p litewall-lock-svc
    if ($LASTEXITCODE -ne 0) { throw 'Pass 2 (litewall-lock-svc) failed' }

    $svcPath = Join-Path $OutDir 'litewall-lock-svc.exe'
    $svcHash = (Get-FileHash -LiteralPath $svcPath -Algorithm SHA256).Hash.ToLowerInvariant()
    Write-Host "Pinned VESPERA_LOCK_SVC_SHA256 = $svcHash"

    Write-Host '=== Pass 3/3: Building workspace (pinned LockTap + LockSvc hashes) ==='
    $env:VESPERA_LOCK_SVC_SHA256 = $svcHash
    $env:LITEWALL_LOCK_SVC_SHA256 = $svcHash
    cargo build --release --workspace --exclude litewall-lock-tap --exclude litewall-lock-svc
    if ($LASTEXITCODE -ne 0) { throw 'Pass 3 (workspace) failed' }

    $tapAfter = (Get-FileHash -LiteralPath $tapPath -Algorithm SHA256).Hash.ToLowerInvariant()
    $svcAfter = (Get-FileHash -LiteralPath $svcPath -Algorithm SHA256).Hash.ToLowerInvariant()
    if ($tapAfter -ne $tapHash) {
        throw "litewall_lock_tap.dll changed during workspace build ($tapHash -> $tapAfter)"
    }
    if ($svcAfter -ne $svcHash) {
        throw "litewall-lock-svc.exe changed during workspace build ($svcHash -> $svcAfter)"
    }

    $rtPath = Join-Path $OutDir 'Vespera.exe'
    $svcBytes = [IO.File]::ReadAllBytes($svcPath)
    $rtBytes = [IO.File]::ReadAllBytes($rtPath)
    $svcAscii = [Text.Encoding]::ASCII.GetString($svcBytes)
    $rtAscii = [Text.Encoding]::ASCII.GetString($rtBytes)
    if (-not $svcAscii.Contains($tapHash)) {
        throw "litewall-lock-svc.exe does not embed pinned LockTap SHA-256 ($tapHash)"
    }
    if (-not $rtAscii.Contains($svcHash)) {
        throw "Vespera.exe does not embed pinned LockSvc SHA-256 ($svcHash)"
    }
    if (-not $rtAscii.Contains($tapHash)) {
        throw "Vespera.exe does not embed pinned LockTap SHA-256 ($tapHash)"
    }
    Write-Host "RELEASE_PIN_AUDIT_OK: tap=$tapHash svc=$svcHash"
} finally {
    Pop-Location
    if ($null -eq $prevRustFlags) { Remove-Item Env:RUSTFLAGS -ErrorAction SilentlyContinue } else { $env:RUSTFLAGS = $prevRustFlags }
    if ($null -eq $prevVTap) { Remove-Item Env:VESPERA_LOCK_TAP_SHA256 -ErrorAction SilentlyContinue } else { $env:VESPERA_LOCK_TAP_SHA256 = $prevVTap }
    if ($null -eq $prevVSvc) { Remove-Item Env:VESPERA_LOCK_SVC_SHA256 -ErrorAction SilentlyContinue } else { $env:VESPERA_LOCK_SVC_SHA256 = $prevVSvc }
    if ($null -eq $prevLTap) { Remove-Item Env:LITEWALL_LOCK_TAP_SHA256 -ErrorAction SilentlyContinue } else { $env:LITEWALL_LOCK_TAP_SHA256 = $prevLTap }
    if ($null -eq $prevLSvc) { Remove-Item Env:LITEWALL_LOCK_SVC_SHA256 -ErrorAction SilentlyContinue } else { $env:LITEWALL_LOCK_SVC_SHA256 = $prevLSvc }
}
