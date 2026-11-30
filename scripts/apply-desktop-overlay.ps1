param(
    [string]$DesktopDir = "clients/desktop",
    [string]$GramCoreHeader = "crates/gram-core/include/gram_core.h"
)

$ErrorActionPreference = "Stop"
$Root = Split-Path -Parent $PSScriptRoot
$OverlayDir = Join-Path $Root "desktop-overlay"
$TargetDesktop = Join-Path $Root $DesktopDir

Write-Host "Applying Nexogram overlay to $TargetDesktop..." -ForegroundColor Cyan

# 1. Copy overlay C++ files and gram_core.h
$SyncDest = Join-Path $TargetDesktop "Telegram\SourceFiles\ayu\features\gram_sync"
New-Item -ItemType Directory -Force -Path $SyncDest | Out-Null
Copy-Item -Path (Join-Path $OverlayDir "Telegram\SourceFiles\ayu\features\gram_sync\*") -Destination $SyncDest -Force
Copy-Item -Path (Join-Path $Root $GramCoreHeader) -Destination (Join-Path $SyncDest "gram_core.h") -Force

# 2. Rebrand version.h -> Nexogram
$VersionFile = Join-Path $TargetDesktop "Telegram\SourceFiles\core\version.h"
if (Test-Path $VersionFile) {
    $v = Get-Content $VersionFile -Raw
    $v = $v -replace '"AyuGram for Windows"_cs', '"Nexogram for Windows"_cs'
    $v = $v -replace '"AyuGram Desktop"_cs', '"Nexogram Desktop"_cs'
    $v = $v -replace '"AyuGram"_cs', '"Nexogram"_cs'
    Set-Content -Path $VersionFile -Value $v -Encoding UTF8 -NoNewline
    Write-Host "Rebranded version.h to Nexogram." -ForegroundColor Green
}

# 3. Register gram_sync_bridge in Telegram/CMakeLists.txt if not already present
$CmakeFile = Join-Path $TargetDesktop "Telegram\CMakeLists.txt"
if (Test-Path $CmakeFile) {
    $c = Get-Content $CmakeFile -Raw
    if ($c -notmatch "gram_sync_bridge.cpp") {
        $c = $c -replace "ayu/ayu_worker\.cpp", "ayu/ayu_worker.cpp`n        ayu/features/gram_sync/gram_sync_bridge.cpp`n        ayu/features/gram_sync/gram_sync_bridge.h"
        Set-Content -Path $CmakeFile -Value $c -Encoding UTF8 -NoNewline
        Write-Host "Registered gram_sync_bridge in CMakeLists.txt." -ForegroundColor Green
    }
}

Write-Host "Nexogram desktop overlay applied!" -ForegroundColor Cyan
