$OutDir = "E:\NexogramOut\Telegram"
$TotalApprox = 2200
$StartTime = Get-Date
$StartCount = (Get-ChildItem $OutDir -Recurse -Filter "*.obj" -ErrorAction SilentlyContinue | Where-Object { $_.FullName -like "*\Debug\*" } | Measure-Object).Count

while ($true) {
    $done = (Get-ChildItem $OutDir -Recurse -Filter "*.obj" -ErrorAction SilentlyContinue | Where-Object { $_.FullName -like "*\Debug\*" } | Measure-Object).Count
    $pct = [math]::Min(99, [math]::Round(($done / $TotalApprox) * 100, 1))
    $elapsed = ((Get-Date) - $StartTime).TotalSeconds
    $delta = $done - $StartCount

    $etaText = "считаем..."
    if ($delta -gt 5 -and $elapsed -gt 5) {
        $rate = $delta / $elapsed
        $remSec = [math]::Max(0, ($TotalApprox - $done) / $rate)
        $etaMin = [math]::Round($remSec / 60, 1)
        $etaText = "~$etaMin мин"
    }

    $exe = Get-Item "E:\NexogramOut\Debug\AyuGram.exe" -ErrorAction SilentlyContinue
    if ($exe -and $exe.Length -gt 50MB) {
        Write-Progress -Activity "Сборка Nexogram Debug (M.2 SSD)" -Status "Готово! AyuGram.exe собран ($([math]::Round($exe.Length/1MB,1)) MB)" -PercentComplete 100
        Write-Host "`nГОТОВО! AyuGram.exe (Debug) собран." -ForegroundColor Green
        break
    }

    Write-Progress -Activity "Сборка Nexogram Debug (M.2 SSD)" -Status "$done / ~$TotalApprox файлов ($pct%) | Осталось: $etaText" -PercentComplete $pct
    Start-Sleep -Seconds 3
}
