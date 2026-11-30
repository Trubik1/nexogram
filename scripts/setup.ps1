$ErrorActionPreference = "Stop"
$Root = Split-Path -Parent $PSScriptRoot
Set-Location $Root

Write-Host "=== Nexogram 1-Click Installer ===" -ForegroundColor Cyan

# Refresh PATH so cargo & WinLibs are available
$env:PATH = [System.Environment]::GetEnvironmentVariable("Path","Machine") + ";" + [System.Environment]::GetEnvironmentVariable("Path","User")

if (-not (Get-Command cargo -ErrorAction SilentlyContinue)) {
    Write-Host "Rust not found. Installing Rust (GNU toolchain)..." -ForegroundColor Yellow
    $rustup = "$env:TEMP\rustup-init.exe"
    Invoke-WebRequest -Uri "https://win.rustup.rs/x86_64" -OutFile $rustup
    & $rustup -y --default-toolchain stable-x86_64-pc-windows-gnu
    Remove-Item $rustup -ErrorAction SilentlyContinue
    $env:PATH = "$env:USERPROFILE\.cargo\bin;$env:PATH"
}

$EnvFile = Join-Path $Root ".env"
if (-not (Test-Path $EnvFile)) {
    $bytes = New-Object byte[] 24
    [System.Security.Cryptography.RandomNumberGenerator]::Create().GetBytes($bytes)
    $token = [Convert]::ToBase64String($bytes) -replace '[+/=]',''

    Write-Host "`nCreating .env automatically..." -ForegroundColor Green
    $apiId = Read-Host "TG_API_ID (press Enter to use default Desktop ID 2040)"
    if ([string]::IsNullOrWhiteSpace($apiId)) {
        $apiId = "2040"
        $apiHash = "b18441a1ff607e10a989891a5462e627"
    } else {
        $apiHash = Read-Host "TG_API_HASH"
    }

    @"
BIND_ADDR=0.0.0.0:8080
DATABASE_URL=sqlite://gram_sync.db?mode=rwc
SYNC_AUTH_TOKEN=$token
TG_API_ID=$apiId
TG_API_HASH=$apiHash
TG_SESSION_PATH=gram_watcher.session
VAULT_CHANNEL_ID=
VAULT_ARCHIVE_ALL=false
"@ | Set-Content -Path $EnvFile -Encoding UTF8
    Write-Host "Generated .env with SYNC_AUTH_TOKEN=$token" -ForegroundColor Green
}

# Load .env into current process environment
Get-Content $EnvFile | ForEach-Object {
    if ($_ -match '^\s*([^#=]+?)\s*=\s*(.*)\s*$') {
        [System.Environment]::SetEnvironmentVariable($matches[1], $matches[2], "Process")
    }
}

Write-Host "`nBuilding gram-sync-server (release)..." -ForegroundColor Cyan
cargo build --release -p gram-sync-server

$Exe = Join-Path $Root "target\release\gram-sync-server.exe"
$SessionFile = Join-Path $Root $env:TG_SESSION_PATH
if (-not (Test-Path $SessionFile) -or (Get-Item $SessionFile).Length -le 64) {
    Write-Host "`nLogging into Telegram to create watcher session..." -ForegroundColor Yellow
    & $Exe --login
    if ($LASTEXITCODE -ne 0) {
        Write-Host "`nTelegram login failed! Fix the error above and run setup.bat again." -ForegroundColor Red
        exit 1
    }
}

if (Test-Path (Join-Path $Root $env:TG_SESSION_PATH)) {
    $b64 = [Convert]::ToBase64String([IO.File]::ReadAllBytes((Join-Path $Root $env:TG_SESSION_PATH)))
    @"
=== Copy these Environment Variables to Render ===
SYNC_AUTH_TOKEN=$($env:SYNC_AUTH_TOKEN)
TG_API_ID=$($env:TG_API_ID)
TG_API_HASH=$($env:TG_API_HASH)
TG_SESSION_B64=$b64
"@ | Set-Content -Path (Join-Path $Root "render_env_ready.txt") -Encoding UTF8
    Write-Host "`nSaved Render variables to render_env_ready.txt!" -ForegroundColor Green
}

Write-Host "`nStarting local server at http://localhost:8080 ..." -ForegroundColor Cyan
Start-Process "http://localhost:8080"
& $Exe
