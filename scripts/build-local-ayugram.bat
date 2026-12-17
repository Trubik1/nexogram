@echo off
call "D:\VS2022\VC\Auxiliary\Build\vcvars64.bat"
if %errorlevel% neq 0 (
    echo VS2022 not found at D:\VS2022! Run install-vs2022-d.bat as Administrator first.
    pause
    exit /b 1
)

set SCCACHE_DIR=D:\NexogramBuild\sccache
mkdir D:\NexogramBuild\sccache 2>nul

cd /d c:\Users\artem\Desktop\gram
rustup target add x86_64-pc-windows-msvc
cargo build --release -p gram-core --target x86_64-pc-windows-msvc
copy /Y target\x86_64-pc-windows-msvc\release\gram_core.dll.lib D:\NexogramBuild\tdesktop\Telegram\SourceFiles\ayu\features\gram_sync\gram_core.dll.lib

cd /d D:\NexogramBuild\tdesktop
if not exist "D:\NexogramBuild\Libraries\win64\cache_keys" (
    call Telegram\build\prepare\win.bat
    if %errorlevel% neq 0 exit /b 1
)

cd /d D:\NexogramBuild\tdesktop\Telegram
call configure.bat x64 -D TDESKTOP_API_ID=2040 -D TDESKTOP_API_HASH=b18441a1ff607e10a989891a5462e627 -D CMAKE_C_COMPILER_LAUNCHER=sccache -D CMAKE_CXX_COMPILER_LAUNCHER=sccache
cmake --build ..\out --config Release --target Telegram -- /m:12
copy /Y c:\Users\artem\Desktop\gram\target\x86_64-pc-windows-msvc\release\gram_core.dll D:\NexogramBuild\tdesktop\out\Release\gram_core.dll
sccache --show-stats
pause
