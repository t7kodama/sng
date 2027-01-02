# Runs in a console window of its own, for resize.ps1: changes the size of it under sng, and leaves
# sng. Then what was there before has to be there again, in a window of the new size that shows the
# cursor. Writes what is wrong to a file.
param([string]$Exe, [string]$How, [string]$Out)
$ErrorActionPreference = 'Stop'
trap { Set-Content $Out "error: $_"; exit 1 }
Add-Type -TypeDefinition @'
using System; using System.Runtime.InteropServices;
public static class Con {
  [StructLayout(LayoutKind.Sequential)] public struct Info { public short Width, Height, X, Y; public ushort Color; public short Left, Top, Right, Bottom, MaxX, MaxY; }
  [DllImport("kernel32.dll")] public static extern IntPtr GetConsoleWindow();
  [DllImport("kernel32.dll", CharSet = CharSet.Unicode)] static extern IntPtr CreateFileW(string name, uint access, uint share, IntPtr security, uint how, uint flags, IntPtr template);
  [DllImport("kernel32.dll")] static extern bool CloseHandle(IntPtr h);
  [DllImport("kernel32.dll")] static extern bool GetConsoleScreenBufferInfo(IntPtr h, out Info i);
  [DllImport("user32.dll")] public static extern bool ShowWindow(IntPtr w, int how);
  [DllImport("user32.dll")] public static extern bool SetWindowPos(IntPtr w, IntPtr after, int x, int y, int cx, int cy, uint flags);
  [DllImport("user32.dll")] public static extern bool PostMessageW(IntPtr w, uint message, IntPtr a, IntPtr b);
  // Of the buffer that is shown, whose ever it is.
  public static Info Look() {
    IntPtr h = CreateFileW("CONOUT$", 0xC0000000, 3, IntPtr.Zero, 3, 0, IntPtr.Zero);
    Info i; bool ok = GetConsoleScreenBufferInfo(h, out i); CloseHandle(h);
    if (!ok) throw new Exception("no console");
    return i;
  }
}
'@
function Show($i) { "window $($i.Right - $i.Left + 1)x$($i.Bottom - $i.Top + 1) at $($i.Left),$($i.Top), cursor $($i.X),$($i.Y), buffer $($i.Width)x$($i.Height)" }
# Lines that need fewer rows in a wider window, and a cursor that is not at the left.
[Console]::WindowWidth = 60
[Console]::BufferWidth = 60
foreach ($i in 1..200) { [Console]::WriteLine('x' * 90) }
[Console]::Write('y' * 50)
$first = [Con]::Look()
$sng = Start-Process $Exe -NoNewWindow -PassThru
Start-Sleep 4
$window = [Con]::GetConsoleWindow()
if ($How -eq 'maximize') { [void][Con]::ShowWindow($window, 3) } else { [void][Con]::SetWindowPos($window, 0, 0, 0, 300, 250, 0x16) }
Start-Sleep 2
$under = [Con]::Look()
[void][Con]::PostMessageW($window, 0x100, 0x51, 0) # q
$left = $sng.WaitForExit(10000)
Start-Sleep 1
$now = [Con]::Look()
$wrong = @(
  if (-not $left) { 'sng is still there' }
  if ($under.Height -ne $under.Bottom - $under.Top + 1) { 'sng had no buffer of its own' }
  if ($now.Height -le $now.Bottom - $now.Top + 1) { 'not the buffer from before' }
  if ($under.Right - $under.Left -eq $first.Right - $first.Left) { 'the window did not change' }
  if ($now.Right - $now.Left -ne $under.Right - $under.Left -or $now.Bottom - $now.Top -ne $under.Bottom - $under.Top) { 'another size' }
  if ($now.X -lt $now.Left -or $now.X -gt $now.Right -or $now.Y -lt $now.Top -or $now.Y -gt $now.Bottom) { 'the cursor is not in the window' }
)
Set-Content $Out (@($(if ($wrong) { $wrong -join ', ' } else { 'fine' })) + "  before: $(Show $first)" + "  in sng: $(Show $under)" + "  after:  $(Show $now)")
