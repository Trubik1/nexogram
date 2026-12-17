@echo off
echo Downloading/Running Visual Studio 2022 Build Tools to D:\VS2022 ...
if not exist "D:\NexogramBuild\vs_BuildTools.exe" (
    powershell -Command "Invoke-WebRequest -Uri 'https://aka.ms/vs/17/release/vs_BuildTools.exe' -OutFile 'D:\NexogramBuild\vs_BuildTools.exe'"
)
"D:\NexogramBuild\vs_BuildTools.exe" --passive --wait --norestart --installPath "D:\VS2022" --add Microsoft.VisualStudio.Workload.VCTools --add Microsoft.VisualStudio.Component.VC.ATLMFC --add Microsoft.VisualStudio.Component.Windows11SDK.26100 --includeRecommended
echo Exit code: %errorlevel%
pause
