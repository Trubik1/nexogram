param(
    [string]$ApkPath = "D:\NexogramAndroid\Nexogram-S25U-arm64.apk",
    [string]$ServerUrl = "https://nexogram.onrender.com",
    [string]$SyncToken = $env:SYNC_AUTH_TOKEN,
    [int]$VersionCode = 73036,
    [string]$VersionName = "13.2.2",
    [string]$Changelog = "Новая сборка Nexogram с автообновлением, анимациями и исправлениями.",
    [string]$DownloadUrl = "",
    [string]$BotToken = $env:NEXOBOT_TOKEN,
    [string]$ChatId = $env:NEXOBOT_CHAT_ID
)

$ErrorActionPreference = "Stop"
$ServerUrl = $ServerUrl.TrimEnd('/')

if (-not $SyncToken) {
    throw "SYNC_AUTH_TOKEN is required (pass -SyncToken or set `$env:SYNC_AUTH_TOKEN)"
}

$headers = @{
    "Authorization" = "Bearer $SyncToken"
}

if (-not $DownloadUrl) {
    if (-not (Test-Path $ApkPath)) {
        throw "APK not found: $ApkPath"
    }
    Write-Host "Uploading $ApkPath to $ServerUrl/api/v1/app/upload ..."
    $uploadResp = Invoke-RestMethod -Method Post -Uri "$ServerUrl/api/v1/app/upload" -Headers $headers -InFile $ApkPath -ContentType "application/octet-stream"
    $DownloadUrl = $uploadResp.downloadUrl
    Write-Host "Uploaded! downloadUrl = $DownloadUrl"
}

$meta = @{
    versionCode = $VersionCode
    versionName = $VersionName
    downloadUrl = $DownloadUrl
    changelog   = $Changelog
} | ConvertTo-Json -Depth 3

Write-Host "Publishing release metadata to $ServerUrl/api/v1/app/publish ..."
$pubResp = Invoke-RestMethod -Method Post -Uri "$ServerUrl/api/v1/app/publish" -Headers $headers -Body $meta -ContentType "application/json; charset=utf-8"
Write-Host "Published versionCode=$($pubResp.versionCode) versionName=$($pubResp.versionName)"

if ($BotToken) {
    if (-not $ChatId) {
        $updates = Invoke-RestMethod -Method Get -Uri "https://api.telegram.org/bot$BotToken/getUpdates"
        $last = $updates.result | Select-Object -Last 1
        if ($last -and $last.message -and $last.message.chat) {
            $ChatId = [string]$last.message.chat.id
        }
    }
    if ($ChatId) {
        $fullUrl = if ($DownloadUrl.StartsWith("/")) { "$ServerUrl$DownloadUrl" } else { $DownloadUrl }
        $tgBody = @{
            chat_id      = $ChatId
            text         = "🚀 Вышло обновление Nexogram $VersionName (#$VersionCode)`n`n$Changelog`n`nОткройте Nexogram — обновление установится автоматически, или скачайте вручную:"
            reply_markup = @{
                inline_keyboard = @(
                    @(
                        @{
                            text = "⬇️ Скачать Nexogram APK"
                            url  = $fullUrl
                        }
                    )
                )
            }
        } | ConvertTo-Json -Depth 5
        Invoke-RestMethod -Method Post -Uri "https://api.telegram.org/bot$BotToken/sendMessage" -Body $tgBody -ContentType "application/json; charset=utf-8" | Out-Null
        Write-Host "Telegram notification sent to chat_id=$ChatId"
    } else {
        Write-Warning "BotToken set, but ChatId not found. Send /start to your bot first or pass -ChatId."
    }
}
