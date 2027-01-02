param(
    [string]$BinaryDirectory='target\release',
    [string]$SignedDirectory='',
    [Parameter(Mandatory=$true)][string]$Destination,
    [string]$Version='1.0.0',
    [string]$ScreenshotDirectory='',
    [string]$ReportFile='',
    [switch]$IncludeCursors
)
$ErrorActionPreference='Stop'
$root=(Resolve-Path "$PSScriptRoot\..\..").Path; Set-Location $root
if(Test-Path -LiteralPath $Destination){throw 'Fresh package directory required'}
$out=(New-Item -ItemType Directory -Path $Destination -Force).FullName
$base=Split-Path $out -Leaf
if($base -notmatch '^[A-Za-z0-9._-]+$'){throw 'Destination must end in a safe path segment'}
$archiveName="$base-windows-x64.zip"
$commit=(git rev-parse HEAD).Trim()
if($commit -notmatch '^[a-f0-9]{40}$'){throw 'A full git commit is required'}
$dirty=(git status --porcelain --untracked-files=no | Measure-Object).Count -gt 0
$rustc=(rustc --version)
$cargo=(cargo --version)

if($SignedDirectory){
    Copy-Item -LiteralPath (Join-Path $SignedDirectory 'Vespera.exe') -Destination (Join-Path $out 'Vespera.exe')
    $signedTap=Join-Path $SignedDirectory 'Vespera.TaskbarTap.dll'
    if(Test-Path -LiteralPath $signedTap){Copy-Item -LiteralPath $signedTap -Destination (Join-Path $out 'Vespera.TaskbarTap.dll')}
    $signedLockTap=Join-Path $SignedDirectory 'Vespera.LockTap.dll'
    if(Test-Path -LiteralPath $signedLockTap){Copy-Item -LiteralPath $signedLockTap -Destination (Join-Path $out 'Vespera.LockTap.dll')}
    $signedLockSvc=Join-Path $SignedDirectory 'Vespera.LockSvc.exe'
    if(Test-Path -LiteralPath $signedLockSvc){Copy-Item -LiteralPath $signedLockSvc -Destination (Join-Path $out 'Vespera.LockSvc.exe')}
}else{
    Copy-Item -LiteralPath (Join-Path $BinaryDirectory 'Vespera.exe') -Destination (Join-Path $out 'Vespera.exe')
    $optTap=Join-Path $BinaryDirectory 'litewall_taskbar_tap.dll'
    if(Test-Path -LiteralPath $optTap){Copy-Item -LiteralPath $optTap -Destination (Join-Path $out 'Vespera.TaskbarTap.dll')}
    Copy-Item -LiteralPath (Join-Path $BinaryDirectory 'litewall_lock_tap.dll') -Destination (Join-Path $out 'Vespera.LockTap.dll')
    Copy-Item -LiteralPath (Join-Path $BinaryDirectory 'litewall-lock-svc.exe') -Destination (Join-Path $out 'Vespera.LockSvc.exe')
}
foreach($name in @('README.txt','INSTALL.md','KNOWN_LIMITATIONS.md','THIRD_PARTY_NOTICES.md','RUST_THIRD_PARTY_NOTICES.md','RELEASE_NOTES.md')){
    Copy-Item -LiteralPath (Join-Path 'packaging\rust' $name) -Destination (Join-Path $out $name)
}
if($IncludeCursors){
    $optCursors=Join-Path 'packaging\rust' 'Vespera.Cursors.pak'
    if(Test-Path -LiteralPath $optCursors){
        Copy-Item -LiteralPath $optCursors -Destination (Join-Path $out 'Vespera.Cursors.pak')
    }
}
if($ReportFile){Copy-Item -LiteralPath $ReportFile -Destination (Join-Path $out 'RUST_PORT_REPORT.md')}
if($ScreenshotDirectory){
    foreach($name in @('wallpaper.png','playlists.png','preferences.png')){
        $source=Join-Path $ScreenshotDirectory $name
        if(Test-Path -LiteralPath $source){Copy-Item -LiteralPath $source -Destination (Join-Path $out $name)}
    }
}
foreach($name in @('Vespera.exe','Vespera.LockTap.dll','Vespera.LockSvc.exe','Vespera.TaskbarTap.dll')){
    $path=Join-Path $out $name
    if(-not (Test-Path -LiteralPath $path)){continue}
    $info=(Get-Item $path).VersionInfo
    if($info.ProductVersion -ne $Version){throw "$name version '$($info.ProductVersion)' does not match $Version"}
}
$forbidden=@(Get-ChildItem -LiteralPath $out -File | Where-Object {($_.Extension -iin @('.pdb','.lib','.exp','.cmd','.bat','.ps1','.vbs','.js','.hta')) -or ($_.Extension -ieq '.dll' -and $_.Name -ine 'Vespera.TaskbarTap.dll' -and $_.Name -ine 'Vespera.LockTap.dll')})
if($forbidden.Count){throw "Forbidden script, development, or redistributable payload present: $($forbidden.Name -join ', ')"}
$identity=[ordered]@{
    product='Vespera'
    version=$Version
    commit=$commit
    channel='release'
    architecture='x64'
    source_flavor='Rust'
    rustc=$rustc
    cargo=$cargo
    worktree_dirty=$dirty
    author='Vespera Contributors'
    copyright='Copyright (c) 2026 Vespera Contributors (GPL-3.0-only)'
    repository='https://github.com/AhmedXHussain/vespera'
    support_url='https://github.com/AhmedXHussain/vespera/issues'
    generated_utc=[DateTime]::UtcNow.ToString('o')
}
$identity|ConvertTo-Json -Depth 4|Set-Content -LiteralPath (Join-Path $out 'build-identity.json') -Encoding UTF8
$files=@(Get-ChildItem -LiteralPath $out -File|Sort-Object Name|ForEach-Object {[ordered]@{name=$_.Name;bytes=$_.Length;sha256=(Get-FileHash -LiteralPath $_.FullName -Algorithm SHA256).Hash}})
$manifest=[ordered]@{
    product='Vespera'
    version=$Version
    commit=$commit
    package_root=$base
    archive=$archiveName
    source_flavor='Rust'
    architecture='x64'
    signing=$(if($SignedDirectory){'signed'}else{'unsigned'})
    fault_hooks=$false
    rust_port=$true
    standalone_runtime=$true
    build=$identity
    files=$files
}
$manifest|ConvertTo-Json -Depth 8|Set-Content -LiteralPath (Join-Path $out 'package.json') -Encoding UTF8
$zip=Join-Path (Split-Path $out -Parent) $archiveName
Add-Type -AssemblyName System.IO.Compression,System.IO.Compression.FileSystem
if(Test-Path -LiteralPath $zip){Remove-Item -LiteralPath $zip -Force}
$archive=[IO.Compression.ZipFile]::Open($zip,[IO.Compression.ZipArchiveMode]::Create)
try{
    foreach($file in Get-ChildItem -LiteralPath $out -File -Recurse){
        $relative=$file.FullName.Substring($out.Length).TrimStart('\','/').Replace('\','/')
        [void][IO.Compression.ZipFileExtensions]::CreateEntryFromFile($archive,$file.FullName,"$base/$relative",[IO.Compression.CompressionLevel]::Optimal)
    }
}finally{$archive.Dispose()}
Write-Output $zip
