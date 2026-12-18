# Saves a screenshot of the running pabrica window. Reads pixels only: no keys, no clicks.
# Usage: pwsh -File screenshot.ps1 -Out C:\path\shot.png [-ProcessId 1234]
param(
    [Parameter(Mandatory)] [string] $Out,
    [int] $ProcessId
)

$proc = if ($ProcessId) { Get-Process -Id $ProcessId } else {
    Get-Process pabrica -ErrorAction Stop | Where-Object MainWindowHandle -ne 0 | Select-Object -First 1
}
if (-not $proc -or $proc.MainWindowHandle -eq 0) { throw "No pabrica window found." }

Add-Type @'
using System; using System.Runtime.InteropServices;
public class PabricaShot {
    [DllImport("user32.dll")] public static extern bool GetWindowRect(IntPtr h, out Rect r);
    [DllImport("user32.dll")] public static extern bool PrintWindow(IntPtr h, IntPtr dc, uint flags);
    public struct Rect { public int Left, Top, Right, Bottom; }
}
'@
Add-Type -AssemblyName System.Drawing

$rect = New-Object PabricaShot+Rect
[PabricaShot]::GetWindowRect($proc.MainWindowHandle, [ref]$rect) | Out-Null
$bmp = New-Object System.Drawing.Bitmap ($rect.Right - $rect.Left), ($rect.Bottom - $rect.Top)
$g = [System.Drawing.Graphics]::FromImage($bmp)
$dc = $g.GetHdc()
# Flag 2 (PW_RENDERFULLCONTENT) captures GPU-drawn content too.
[PabricaShot]::PrintWindow($proc.MainWindowHandle, $dc, 2) | Out-Null
$g.ReleaseHdc($dc)
$bmp.Save($Out)
"Saved $Out from pid $($proc.Id)"
