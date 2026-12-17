param(
    [switch]$RebuildDebug
)

$ErrorActionPreference = "Stop"
$env:JAVA_HOME = "D:\NexogramAndroid\jdk"
$env:ANDROID_HOME = "D:\NexogramAndroid\sdk"
$env:ANDROID_SDK_ROOT = "D:\NexogramAndroid\sdk"
$env:ANDROID_AVD_HOME = "D:\NexogramAndroid\avd"
$env:GRADLE_USER_HOME = "D:\NexogramAndroid\gradle"

$adb = "$env:LOCALAPPDATA\Android\platform-tools\adb.exe"
$emulator = "D:\NexogramAndroid\sdk\emulator\emulator.exe"

$running = & $adb devices | Select-String "emulator-"
if (-not $running) {
    Write-Host "Starting nexogram_test AVD..."
    Start-Process -FilePath $emulator -ArgumentList "-avd", "nexogram_test", "-gpu", "host", "-no-audio"
    & $adb wait-for-device
    for ($i = 0; $i -lt 45; $i++) {
        $boot = & $adb shell getprop sys.boot_completed 2>$null
        if ($boot -eq "1") { break }
        Start-Sleep -Seconds 2
    }
}

if ($RebuildDebug) {
    Push-Location "D:\NexogramAndroid\exteraGram"
    & "D:\NexogramAndroid\gradle\wrapper\dists\gradle-9.4.1-bin\5ls6cemch0545urkufsnobscvn\gradle-9.4.1\bin\gradle.bat" :TMessagesProj:assembleLiteX64Debug --build-cache --max-workers=8
    Pop-Location
}

$apk = Get-ChildItem "D:\NexogramAndroid\exteraGram\TMessagesProj\build\outputs\apk\liteX64\debug\*.apk" -ErrorAction SilentlyContinue | Select-Object -First 1 -ExpandProperty FullName
if ($apk) {
    Write-Host "Installing $apk ..."
    & $adb -s emulator-5554 install -r $apk
    & $adb -s emulator-5554 shell monkey -p com.nexogram.messenger -c android.intent.category.LAUNCHER 1 | Out-Null
}
Write-Host "Stand ready on emulator-5554!"
