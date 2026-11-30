param(
    [string]$DistDir = "clients/web/dist"
)

$ErrorActionPreference = "Stop"
$Root = Split-Path -Parent $PSScriptRoot
$TargetDist = Join-Path $Root $DistDir
$BridgeSrc = Join-Path $Root "desktop-overlay\nexogram-bridge.js"

Copy-Item -Path $BridgeSrc -Destination (Join-Path $TargetDist "nexogram-bridge.js") -Force

$IndexHtml = Join-Path $TargetDist "index.html"
$html = Get-Content $IndexHtml -Raw
if ($html -notmatch "nexogram-bridge\.js") {
    $html = $html -replace "</body>", "<script src=`"./nexogram-bridge.js`"></script></body>"
    Set-Content -Path $IndexHtml -Value $html -Encoding UTF8 -NoNewline
    Write-Host "Injected nexogram-bridge.js into $IndexHtml" -ForegroundColor Green
}
