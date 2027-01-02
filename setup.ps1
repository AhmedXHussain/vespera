param(
    [string]$InstallDir = (Join-Path $env:LOCALAPPDATA 'Vespera\app'),
    [string]$Wallpaper = '',
    [switch]$FromSource,
    [switch]$AllowUnverified,
    [switch]$SkipWallpaperPicker,
    [switch]$NoStartup,
    [switch]$NoLaunch,
    [string]$ReleaseTag = 'latest',
    [string]$Repo = 'AhmedXHussain/vespera'
)

$ErrorActionPreference = 'Stop'
try {
    [Net.ServicePointManager]::SecurityProtocol = [Net.ServicePointManager]::SecurityProtocol -bor [Net.SecurityProtocolType]::Tls12
} catch {}
$ProgressPreference = 'SilentlyContinue'

$utf8NoBom = [System.Text.UTF8Encoding]::new($false)
$dataDir = Join-Path $env:LOCALAPPDATA 'Vespera'
$taskName = 'Vespera Startup'
$startMenuLnk = Join-Path ([Environment]::GetFolderPath('Programs')) 'Vespera.lnk'
$tempRoot = Join-Path $env:TEMP ("vespera-setup-" + [Guid]::NewGuid().ToString('N').Substring(0, 8))

function Write-Step([string]$msg) {
    Write-Host "[Vespera] $msg" -ForegroundColor Cyan
}

function Write-JsonNoBom([string]$path, $obj) {
    $parent = Split-Path -Parent $path
    if (-not (Test-Path $parent)) {
        New-Item -ItemType Directory -Path $parent -Force | Out-Null
    }
    $json = $obj | ConvertTo-Json -Depth 12
    [System.IO.File]::WriteAllText($path, $json, $utf8NoBom)
}

function Test-Sha256Pins([string]$dir) {
    $tap = Join-Path $dir 'Vespera.LockTap.dll'
    $svc = Join-Path $dir 'Vespera.LockSvc.exe'
    $exe = Join-Path $dir 'Vespera.exe'
    foreach ($p in @($tap, $svc, $exe)) {
        if (-not (Test-Path $p)) {
            throw "Missing required binary: $p"
        }
    }
    $tapHash = (Get-FileHash -LiteralPath $tap -Algorithm SHA256).Hash.ToLowerInvariant()
    $svcHash = (Get-FileHash -LiteralPath $svc -Algorithm SHA256).Hash.ToLowerInvariant()
    $svcAscii = [System.Text.Encoding]::ASCII.GetString([System.IO.File]::ReadAllBytes($svc))
    $exeAscii = [System.Text.Encoding]::ASCII.GetString([System.IO.File]::ReadAllBytes($exe))
    if (-not $svcAscii.Contains($tapHash)) {
        throw "Integrity check failed: Vespera.LockSvc.exe does not embed LockTap pin ($tapHash)."
    }
    if (-not $exeAscii.Contains($tapHash) -or -not $exeAscii.Contains($svcHash)) {
        throw "Integrity check failed: Vespera.exe does not embed matching LockTap/LockSvc pins."
    }
    Write-Step "Verified SHA-256 binary pins (tap=$($tapHash.Substring(0, 12))..., svc=$($svcHash.Substring(0, 12))...)."
}

function Stop-ExistingVespera([string]$dir) {
    $exe = Join-Path $dir 'Vespera.exe'
    if (Test-Path $exe) {
        try {
            $p = Start-Process -FilePath $exe -ArgumentList '--quit' -WindowStyle Hidden -PassThru -ErrorAction SilentlyContinue
            if ($p) { $null = $p.WaitForExit(5000) }
        } catch {}
    }
    Start-Sleep -Milliseconds 400
    foreach ($procName in @('Vespera', 'Vespera.LockSvc')) {
        Get-Process -Name $procName -ErrorAction SilentlyContinue | Stop-Process -Force -ErrorAction SilentlyContinue
    }
    Start-Sleep -Milliseconds 300
}

function Find-FirstExisting([string[]]$candidates) {
    foreach ($c in $candidates) {
        if (-not [string]::IsNullOrWhiteSpace($c) -and (Test-Path $c)) {
            return $c
        }
    }
    return $null
}

function New-PortableRadialConfig([string]$vesperaExe) {
    $gamingItems = @()
    $steam = Find-FirstExisting @(
        "${env:ProgramFiles(x86)}\Steam\steam.exe",
        "$env:ProgramFiles\Steam\steam.exe"
    )
    if ($steam) { $gamingItems += @{ id = 'steam'; label = 'Steam'; target = $steam; kind = 'app' } }
    $epic = Find-FirstExisting @(
        "${env:ProgramFiles(x86)}\Epic Games\Launcher\Portal\Binaries\Win64\EpicGamesLauncher.exe",
        "$env:ProgramFiles\Epic Games\Launcher\Portal\Binaries\Win64\EpicGamesLauncher.exe"
    )
    if ($epic) { $gamingItems += @{ id = 'epic'; label = 'Epic Games'; target = $epic; kind = 'app' } }
    $gamingItems += @{ id = 'taskmgr_g'; label = 'Task Manager'; target = 'action:taskmgr'; kind = 'action' }

    $aiItems = @()
    $vscode = Find-FirstExisting @(
        "$env:LOCALAPPDATA\Programs\Microsoft VS Code\Code.exe",
        "$env:ProgramFiles\Microsoft VS Code\Code.exe"
    )
    if ($vscode) { $aiItems += @{ id = 'vscode'; label = 'VS Code'; target = $vscode; kind = 'app' } }
    $aiItems += @{ id = 'terminal'; label = 'Terminal'; target = 'action:terminal'; kind = 'action' }
    $aiItems += @{ id = 'settings_ai'; label = 'Vespera Settings'; target = $vesperaExe; args = '--settings'; kind = 'app' }

    $webItems = @()
    $brave = Find-FirstExisting @(
        "$env:ProgramFiles\BraveSoftware\Brave-Browser\Application\brave.exe",
        "$env:LOCALAPPDATA\BraveSoftware\Brave-Browser\Application\brave.exe"
    )
    $chrome = Find-FirstExisting @(
        "$env:ProgramFiles\Google\Chrome\Application\chrome.exe",
        "${env:ProgramFiles(x86)}\Google\Chrome\Application\chrome.exe"
    )
    $edge = Find-FirstExisting @(
        "${env:ProgramFiles(x86)}\Microsoft\Edge\Application\msedge.exe",
        "$env:ProgramFiles\Microsoft\Edge\Application\msedge.exe"
    )
    if ($brave) { $webItems += @{ id = 'brave'; label = 'Brave'; target = $brave; kind = 'app' } }
    if ($chrome) { $webItems += @{ id = 'chrome'; label = 'Chrome'; target = $chrome; kind = 'app' } }
    if ($edge) { $webItems += @{ id = 'edge'; label = 'Edge'; target = $edge; kind = 'app' } }
    if ($webItems.Count -eq 0) {
        $webItems += @{ id = 'browser'; label = 'Browser'; target = 'action:browser'; kind = 'action' }
    }
    $webItems += @{ id = 'github'; label = 'GitHub'; target = 'https://github.com'; kind = 'url' }

    $filesItems = @(
        @{ id = 'vfiles'; label = 'Vespera Files'; target = $vesperaExe; args = '--files'; kind = 'app' },
        @{ id = 'downloads'; label = 'Downloads'; target = (Join-Path $env:USERPROFILE 'Downloads'); kind = 'folder' },
        @{ id = 'desktop'; label = 'Desktop'; target = [Environment]::GetFolderPath('Desktop'); kind = 'folder' },
        @{ id = 'thispc'; label = 'This PC'; target = 'action:thispc'; kind = 'action' }
    )

    $sysItems = @(
        @{ id = 'vsettings'; label = 'Vespera Settings'; target = $vesperaExe; args = '--settings'; kind = 'app' },
        @{ id = 'taskmgr'; label = 'Task Manager'; target = 'action:taskmgr'; kind = 'action' },
        @{ id = 'winsettings'; label = 'Windows Settings'; target = 'action:settings'; kind = 'action' },
        @{ id = 'calc'; label = 'Calculator'; target = 'action:calc'; kind = 'action' },
        @{ id = 'notepad'; label = 'Notepad'; target = 'action:notepad'; kind = 'action' }
    )

    return @{
        schema = 1
        enabled = $true
        hotkey = 'Ctrl+Alt+Space'
        launch_mode = 'hover-instant'
        dwell_ms = 140
        outer_flick_launch = $true
        radius_dip = 138
        hub_size_pct = 100
        anim_speed = 'snappy'
        glass_opacity = 88
        floating_button = $true
        floating_edge = 'right'
        hub_style = 'chrono_bezel'
        hide_on_overlap = $true
        hide_in_fullscreen = $true
        items = $sysItems
        hubs = @(
            @{ id = 'gaming'; label = 'Gaming'; icon = 'gamepad'; items = $gamingItems },
            @{ id = 'ai'; label = 'AI Hub'; icon = 'spark'; items = $aiItems },
            @{ id = 'web'; label = 'Web & Docs'; icon = 'globe'; items = $webItems },
            @{ id = 'files'; label = 'Files'; icon = 'folder'; items = $filesItems },
            @{ id = 'system'; label = 'System'; icon = 'grid'; items = $sysItems }
        )
    }
}

try {
    if (-not [Environment]::Is64BitOperatingSystem) {
        throw 'Vespera requires 64-bit Windows 10 (build 19045+) or Windows 11.'
    }
    New-Item -ItemType Directory -Path $tempRoot -Force | Out-Null
    New-Item -ItemType Directory -Path $InstallDir -Force | Out-Null
    New-Item -ItemType Directory -Path $dataDir -Force | Out-Null

    if ($FromSource) {
        if ([string]::IsNullOrWhiteSpace($PSScriptRoot)) {
            throw 'Cannot use -FromSource when invoked via irm | iex. Clone the repository first and run .\setup.ps1 -FromSource.'
        }
        Write-Step 'Checking Rust toolchain and MSVC build tools...'
        if (-not (Get-Command cargo -ErrorAction SilentlyContinue)) {
            throw 'Rust (cargo) is not installed. Install it from https://rustup.rs and re-run .\setup.ps1 -FromSource.'
        }
        $vsWhere = "${env:ProgramFiles(x86)}\Microsoft Visual Studio\Installer\vswhere.exe"
        $hasMsvc = (Get-Command cl.exe -ErrorAction SilentlyContinue) -or (
            (Test-Path $vsWhere) -and (& $vsWhere -latest -products * -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property installationPath)
        )
        if (-not $hasMsvc) {
            throw 'MSVC C++ Build Tools not found. Install Visual Studio Build Tools with "Desktop development with C++".'
        }
        $buildScript = Join-Path $PSScriptRoot 'tools\vespera\build-release.ps1'
        if (-not (Test-Path $buildScript)) {
            throw "Build script not found: $buildScript"
        }
        Write-Step 'Building static-CRT pinned release binaries from source...'
        & $buildScript

        $stageBin = Join-Path $tempRoot 'src-stage'
        New-Item -ItemType Directory -Path $stageBin -Force | Out-Null
        $outRel = if ($env:CARGO_TARGET_DIR) { Join-Path $env:CARGO_TARGET_DIR 'release' } else { Join-Path $PSScriptRoot 'target\release' }
        Copy-Item (Join-Path $outRel 'Vespera.exe') (Join-Path $stageBin 'Vespera.exe') -Force
        Copy-Item (Join-Path $outRel 'litewall-lock-svc.exe') (Join-Path $stageBin 'Vespera.LockSvc.exe') -Force
        Copy-Item (Join-Path $outRel 'litewall_lock_tap.dll') (Join-Path $stageBin 'Vespera.LockTap.dll') -Force

        # Verify pins BEFORE stopping or overwriting the existing installation
        Test-Sha256Pins $stageBin
        Stop-ExistingVespera $InstallDir
        foreach ($name in @('Vespera.exe', 'Vespera.LockSvc.exe', 'Vespera.LockTap.dll')) {
            Copy-Item (Join-Path $stageBin $name) (Join-Path $InstallDir $name) -Force
        }
        foreach ($srcDoc in @(
            'LICENSE',
            'NOTICE',
            'README.md',
            'packaging\rust\RUST_THIRD_PARTY_NOTICES.md',
            'packaging\rust\THIRD_PARTY_NOTICES.md',
            'crates\smooth-shapes\LICENSE-MIT',
            'crates\smooth-shapes\LICENSE-APACHE',
            'uninstall.ps1'
        )) {
            $p = Join-Path $PSScriptRoot $srcDoc
            if (Test-Path $p) {
                Copy-Item $p (Join-Path $InstallDir (Split-Path -Leaf $p)) -Force
            }
        }
    } else {
        $apiUrl = if ($ReleaseTag -eq 'latest') {
            "https://api.github.com/repos/$Repo/releases/latest"
        } else {
            "https://api.github.com/repos/$Repo/releases/tags/$ReleaseTag"
        }
        Write-Step "Fetching release metadata from $apiUrl ..."
        $headers = @{ 'User-Agent' = 'Vespera-Setup/1.0' }
        $release = Invoke-RestMethod -Uri $apiUrl -Headers $headers -TimeoutSec 30
        $zipAsset = $release.assets | Where-Object { $_.name -eq 'Vespera-windows-x64.zip' } | Select-Object -First 1
        $sumAsset = $release.assets | Where-Object { $_.name -eq 'SHA256SUMS.txt' } | Select-Object -First 1
        if (-not $zipAsset) {
            throw "Release '$($release.tag_name)' does not contain Vespera-windows-x64.zip. Try .\setup.ps1 -FromSource."
        }
        if (-not $sumAsset -and -not $AllowUnverified) {
            throw "Release '$($release.tag_name)' is missing SHA256SUMS.txt. Refusing unverified install (pass -AllowUnverified to override)."
        }

        $zipPath = Join-Path $tempRoot 'Vespera-windows-x64.zip'
        Write-Step "Downloading $($zipAsset.name) ($($release.tag_name))..."
        Invoke-WebRequest -Uri $zipAsset.browser_download_url -OutFile $zipPath -Headers $headers -TimeoutSec 120 -UseBasicParsing

        $expectedHashes = @{}
        if ($sumAsset) {
            $sumPath = Join-Path $tempRoot 'SHA256SUMS.txt'
            Invoke-WebRequest -Uri $sumAsset.browser_download_url -OutFile $sumPath -Headers $headers -TimeoutSec 60 -UseBasicParsing
            foreach ($line in Get-Content -LiteralPath $sumPath) {
                if ($line -match '^\s*([0-9a-fA-F]{64})\s+\*?(.+?)\s*$') {
                    $expectedHashes[$Matches[2]] = $Matches[1].ToLowerInvariant()
                }
            }
            foreach ($req in @('Vespera-windows-x64.zip', 'Vespera.exe', 'Vespera.LockSvc.exe', 'Vespera.LockTap.dll')) {
                if (-not $expectedHashes.ContainsKey($req) -and -not $AllowUnverified) {
                    throw "SHA256SUMS.txt is missing required entry '$req'. Refusing unverified install."
                }
            }
            if ($expectedHashes.ContainsKey('Vespera-windows-x64.zip')) {
                $actualZip = (Get-FileHash -LiteralPath $zipPath -Algorithm SHA256).Hash.ToLowerInvariant()
                if ($actualZip -ne $expectedHashes['Vespera-windows-x64.zip']) {
                    throw "SHA-256 mismatch on Vespera-windows-x64.zip (expected $($expectedHashes['Vespera-windows-x64.zip']), got $actualZip)."
                }
                Write-Step 'Verified zip SHA-256 checksum.'
            }
        } else {
            Write-Warning 'Installing without SHA256SUMS.txt (-AllowUnverified specified); verifying embedded binary pins only.'
        }

        $extractDir = Join-Path $tempRoot 'extract'
        Expand-Archive -LiteralPath $zipPath -DestinationPath $extractDir -Force
        $binRoot = $extractDir
        if (Test-Path (Join-Path $extractDir 'Vespera\Vespera.exe')) {
            $binRoot = Join-Path $extractDir 'Vespera'
        }
        foreach ($name in @('Vespera.exe', 'Vespera.LockSvc.exe', 'Vespera.LockTap.dll')) {
            $candidate = Join-Path $binRoot $name
            if (-not (Test-Path $candidate)) {
                throw "Downloaded archive missing $name."
            }
            if ($expectedHashes.ContainsKey($name)) {
                $actual = (Get-FileHash -LiteralPath $candidate -Algorithm SHA256).Hash.ToLowerInvariant()
                if ($actual -ne $expectedHashes[$name]) {
                    throw "SHA-256 mismatch on $name."
                }
            }
        }

        # Verify embedded cross-binary pins BEFORE stopping or overwriting the existing install
        Test-Sha256Pins $binRoot
        Stop-ExistingVespera $InstallDir
        foreach ($name in @('Vespera.exe', 'Vespera.LockSvc.exe', 'Vespera.LockTap.dll')) {
            Copy-Item (Join-Path $binRoot $name) (Join-Path $InstallDir $name) -Force
        }
        foreach ($doc in @(
            'LICENSE',
            'NOTICE',
            'README.md',
            'RUST_THIRD_PARTY_NOTICES.md',
            'THIRD_PARTY_NOTICES.md',
            'LICENSE-MIT',
            'LICENSE-APACHE',
            'build-identity.json'
        )) {
            $docSrc = Join-Path $binRoot $doc
            if (Test-Path $docSrc) {
                Copy-Item $docSrc (Join-Path $InstallDir $doc) -Force
            }
        }
        if (-not [string]::IsNullOrWhiteSpace($PSScriptRoot)) {
            $uninstSrc = Join-Path $PSScriptRoot 'uninstall.ps1'
            if (Test-Path $uninstSrc) {
                Copy-Item $uninstSrc (Join-Path $InstallDir 'uninstall.ps1') -Force
            }
        }
    }

    $vesperaExe = Join-Path $InstallDir 'Vespera.exe'

    # Optional wallpaper picker on first run if user did not pass -Wallpaper
    $chosenWall = $Wallpaper
    $configPath = Join-Path $dataDir 'config.json'
    if ([string]::IsNullOrWhiteSpace($chosenWall) -and -not (Test-Path $configPath) -and -not $SkipWallpaperPicker -and [Environment]::UserInteractive) {
        $owner = $null
        try {
            Add-Type -AssemblyName System.Windows.Forms
            $owner = New-Object System.Windows.Forms.Form
            $owner.TopMost = $true
            $owner.StartPosition = 'Manual'
            $owner.Location = New-Object System.Drawing.Point(-32000, -32000)
            $owner.Size = New-Object System.Drawing.Size(1, 1)
            $owner.ShowInTaskbar = $false
            $owner.Show()
            $owner.Activate()
            $dlg = New-Object System.Windows.Forms.OpenFileDialog
            $dlg.Title = 'Vespera - Pick a wallpaper (Cancel to choose later in Settings)'
            $dlg.Filter = 'Wallpapers (*.mp4;*.mkv;*.webm;*.mov;*.gif;*.png;*.jpg;*.jpeg)|*.mp4;*.mkv;*.webm;*.mov;*.gif;*.png;*.jpg;*.jpeg|All files (*.*)|*.*'
            if ($dlg.ShowDialog($owner) -eq [System.Windows.Forms.DialogResult]::OK) {
                $chosenWall = $dlg.FileName
            }
        } catch {
            Write-Warning "Skipping wallpaper picker: $($_.Exception.Message)"
        } finally {
            if ($owner) {
                $owner.Close()
                $owner.Dispose()
            }
        }
    }

    if (-not (Test-Path $configPath)) {
        $wallType = 'none'
        $active = $false
        $wallPath = ''
        $posterPath = ''
        if (-not [string]::IsNullOrWhiteSpace($chosenWall) -and (Test-Path $chosenWall)) {
            $wallPath = (Resolve-Path -LiteralPath $chosenWall).Path
            $ext = [System.IO.Path]::GetExtension($wallPath).ToLowerInvariant()
            $wallType = if ($ext -in @('.mp4', '.mkv', '.webm', '.mov')) { 'video' } elseif ($ext -eq '.gif') { 'gif' } else { 'image' }
            if ($wallType -eq 'video') {
                $posterDir = Join-Path $dataDir 'posters'
                New-Item -ItemType Directory -Path $posterDir -Force | Out-Null
                $candPoster = Join-Path $posterDir 'setup-poster.png'
                $previewJson = Join-Path $tempRoot 'preview.json'
                try {
                    & $vesperaExe --preview $wallPath $candPoster $previewJson | Out-Null
                } catch {}
                if (Test-Path $candPoster) {
                    $posterPath = $candPoster
                    $active = $true
                } else {
                    Write-Warning 'Could not generate initial video poster; starting with no active wallpaper. Pick the video inside Vespera Settings.'
                    $wallType = 'none'
                    $wallPath = ''
                    $posterPath = ''
                    $active = $false
                }
            } else {
                $active = $true
            }
        }
        $cfg = @{
            schema = 1
            active = $active
            type = $wallType
            path = $wallPath
            poster = $posterPath
            fit = 'fill'
            monitor_mode = 'per-monitor'
            rotation = 0
            settings = @{
                fps_cap = 30
                audio = @{ muted = $true; volume = 0 }
                behavior = @{
                    decode_mode = 'cpu'
                    app_open_style = 'camera_shutter'
                }
                visual = @{ sharpness = 0 }
            }
        }
        Write-JsonNoBom $configPath $cfg
        Write-Step "Created portable config at $configPath (decode_mode=cpu, app_open_style=camera_shutter)."
    } else {
        Write-Step "Keeping existing config at $configPath."
    }

    $radialPath = Join-Path $dataDir 'radial-wheel.json'
    if (-not (Test-Path $radialPath)) {
        Write-JsonNoBom $radialPath (New-PortableRadialConfig $vesperaExe)
        Write-Step "Created auto-detected radial hubs at $radialPath."
    } else {
        Write-Step "Keeping existing radial hubs at $radialPath."
    }

    $widgetsPath = Join-Path $dataDir 'widgets.json'
    if (-not (Test-Path $widgetsPath)) {
        Write-JsonNoBom $widgetsPath @{
            schema = 1
            enabled = $false
            global_locked = $false
            widgets = @()
        }
        Write-Step "Created default widgets config at $widgetsPath."
    }

    # Start Menu shortcut
    try {
        $ws = New-Object -ComObject WScript.Shell
        $sc = $ws.CreateShortcut($startMenuLnk)
        $sc.TargetPath = $vesperaExe
        $sc.WorkingDirectory = $InstallDir
        $sc.Description = 'Vespera desktop environment'
        $sc.Save()
        Write-Step "Created Start Menu shortcut: $startMenuLnk"
    } catch {
        Write-Warning "Could not create Start Menu shortcut: $($_.Exception.Message)"
    }

    # Scheduled logon task
    if (-not $NoStartup) {
        try {
            $userName = [System.Security.Principal.WindowsIdentity]::GetCurrent().Name
            $action = New-ScheduledTaskAction -Execute $vesperaExe -Argument '--autostart' -WorkingDirectory $InstallDir
            $trigger = New-ScheduledTaskTrigger -AtLogOn -User $userName
            $principal = New-ScheduledTaskPrincipal -UserId $userName -LogonType Interactive -RunLevel Limited
            $settings = New-ScheduledTaskSettingsSet -AllowStartIfOnBatteries -DontStopIfGoingOnBatteries -ExecutionTimeLimit (New-TimeSpan -Seconds 0) -RestartCount 3 -RestartInterval (New-TimeSpan -Minutes 1)
            Register-ScheduledTask -TaskName $taskName -Action $action -Trigger $trigger -Principal $principal -Settings $settings -Force | Out-Null
            Write-Step "Registered logon task '\$taskName'."
        } catch {
            Write-Warning "Could not register scheduled task '\$taskName': $($_.Exception.Message)"
        }
    }

    if (-not $NoLaunch) {
        Write-Step 'Launching Vespera...'
        Start-Process -FilePath $vesperaExe -WorkingDirectory $InstallDir | Out-Null
    }

    $uninstHint = if (Test-Path (Join-Path $InstallDir 'uninstall.ps1')) {
        "powershell -ExecutionPolicy Bypass -File `"$(Join-Path $InstallDir 'uninstall.ps1')`""
    } else {
        'Run .\uninstall.ps1'
    }

    Write-Host ''
    Write-Host 'Vespera is installed.' -ForegroundColor Green
    Write-Host "  App:       $vesperaExe"
    Write-Host "  Config:    $dataDir"
    Write-Host '  Settings:  Click the Vespera icon or run Vespera.exe --settings'
    Write-Host '  Files:     Run Vespera.exe --files'
    Write-Host '  Hubs:      Press Ctrl+Alt+Space or hover the right-edge hub orbs'
    Write-Host "  Uninstall: $uninstHint"
} finally {
    if (Test-Path $tempRoot) {
        Remove-Item -LiteralPath $tempRoot -Recurse -Force -ErrorAction SilentlyContinue
    }
}
