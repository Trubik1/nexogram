$p = Start-Process "E:\Nexogram\Nexogram.exe" -ArgumentList "-many","-workdir","E:\NexogramData" -WorkingDirectory "E:\Nexogram" -PassThru
Start-Sleep -Seconds 7
Add-Type @"
using System;
using System.Text;
using System.Drawing;
using System.Runtime.InteropServices;
public class WinCapI {
    public delegate bool EnumProc(IntPtr hWnd, IntPtr lParam);
    [DllImport("user32.dll")] public static extern bool EnumWindows(EnumProc lpEnumFunc, IntPtr lParam);
    [DllImport("user32.dll")] public static extern uint GetWindowThreadProcessId(IntPtr hWnd, out uint pid);
    [DllImport("user32.dll")] public static extern bool IsWindowVisible(IntPtr hWnd);
    [DllImport("user32.dll")] public static extern bool GetWindowRect(IntPtr hWnd, out RECT r);
    [DllImport("user32.dll")] public static extern bool PrintWindow(IntPtr hWnd, IntPtr hdcBlt, uint nFlags);
    public struct RECT { public int Left, Top, Right, Bottom; }
}
"@ -ReferencedAssemblies System.Drawing
$targetPid = $p.Id
[WinCapI]::EnumWindows({
    param($h, $l)
    [uint32]$wpid = 0
    [WinCapI]::GetWindowThreadProcessId($h, [ref]$wpid) | Out-Null
    if ($wpid -eq $targetPid -and [WinCapI]::IsWindowVisible($h)) {
        $r = New-Object WinCapI+RECT
        [WinCapI]::GetWindowRect($h, [ref]$r) | Out-Null
        $w = $r.Right - $r.Left; $ht = $r.Bottom - $r.Top
        if ($w -gt 300 -and $ht -gt 300) {
            $bmp = New-Object System.Drawing.Bitmap $w, $ht
            $g = [System.Drawing.Graphics]::FromImage($bmp)
            $hdc = $g.GetHdc()
            [WinCapI]::PrintWindow($h, $hdc, 2) | Out-Null
            $g.ReleaseHdc($hdc)
            $g.Dispose()
            $bmp.Save("C:\Users\artem\.gemini\antigravity\brain\9da702b6-69ef-4bc0-97e0-b4373f855c3b\nexogram_running.png", [System.Drawing.Imaging.ImageFormat]::Png)
            $bmp.Dispose()
        }
    }
    return $true
}, [IntPtr]::Zero) | Out-Null
