# Changes the size of a console window with sng in it, again and again. The console of Server 2022
# does not survive that by itself, like the one of Windows 10 (issue 11). Then leaves sng there.
param([string]$ConHost = 'conhost.exe', [int]$Times = 3)
if (-not $env:CI) { throw 'This changes the settings of your console. It is for CI.' }
$ErrorActionPreference = 'Stop'
Add-Type -Namespace Win -Name Api -MemberDefinition @'
[DllImport("user32.dll")] public static extern bool ShowWindow(IntPtr w, int how);
[DllImport("user32.dll")] public static extern bool SetWindowPos(IntPtr w, IntPtr after, int x, int y, int cx, int cy, uint flags);
'@
$exe = (Resolve-Path target\debug\sng.exe).Path
$env:SNG_DIR = Join-Path ([IO.Path]::GetTempPath()) 'sng-resize'
$env:SNG_CONFIG = "$env:SNG_DIR\config.toml"
New-Item -ItemType Directory -Force $env:SNG_DIR | Out-Null
"lang = ""ja""`nintro = false" | Set-Content -Encoding ascii $env:SNG_CONFIG
# A Japanese font makes signs wide.
if (-not (Test-Path HKCU:\Console)) { New-Item HKCU:\Console | Out-Null }
Set-ItemProperty HKCU:\Console FaceName (-join [char[]](0xFF2D, 0xFF33, 0x20, 0x30B4, 0x30B7, 0x30C3, 0x30AF))
Set-ItemProperty HKCU:\Console FontFamily 0x36 -Type DWord
Set-ItemProperty HKCU:\Console FontSize 0x100000 -Type DWord
$random = New-Object Random 5
# Ids are used again, so an older process may name the same parent.
function Get-Child($parent) { Get-CimInstance Win32_Process -Filter "ParentProcessId=$($parent.Id)" | Where-Object CreationDate -ge $parent.StartTime }
$failed = 0
foreach ($wrap in 1, 0) {
  Set-ItemProperty HKCU:\Console LineWrap $wrap -Type DWord
  foreach ($time in 1..$Times) {
    $console = Start-Process $ConHost -PassThru -ArgumentList "powershell.exe -NoProfile -Command ""& '$exe'"""
    $null = $console.Handle # keeps the exit code
    Start-Sleep 5
    $shell = Get-Process -Id (Get-Child $console).ProcessId
    $window = $shell.MainWindowHandle
    if ($window -eq 0) { throw 'no window' }
    for ($i = 0; $i -lt 80 -and -not $console.HasExited; $i++) {
      switch ($i % 4) {
        0 { [void][Win.Api]::ShowWindow($window, 3) } # maximize
        1 { [void][Win.Api]::ShowWindow($window, 9) } # restore
        default { [void][Win.Api]::SetWindowPos($window, 0, 0, 0, $random.Next(250, 1900), $random.Next(150, 1000), 0x16) }
      }
      Start-Sleep -Milliseconds (30 * $random.Next(0, 4))
    }
    Start-Sleep 1
    if ($console.HasExited) { $failed++; $result = 'the console is gone, 0x{0:X8}' -f $console.ExitCode }
    elseif (-not (Get-Child $shell)) { $failed++; $result = 'sng is gone' }
    else { $result = 'fine' }
    "wrap $wrap, time $time, $i changes: $result"
    Stop-Process -Id $shell.Id, $console.Id -Force -ErrorAction SilentlyContinue
  }
  foreach ($how in 'maximize', 'shrink') {
    $out = "$env:SNG_DIR\leave.txt"
    Remove-Item $out -ErrorAction SilentlyContinue
    $console = Start-Process $ConHost -PassThru -ArgumentList "powershell.exe -NoProfile -ExecutionPolicy Bypass -File ""$PSScriptRoot\leave.ps1"" -Exe ""$exe"" -How $how -Out ""$out"""
    if (-not $console.WaitForExit(60000)) { Stop-Process -Id $console.Id -Force }
    $result = if (Test-Path $out) { @(Get-Content $out) } else { 'no answer' }
    if ($result[0] -ne 'fine') { $failed++ }
    "wrap $wrap, leaving after $how`: $($result -join "`n")"
  }
}
& $exe stop
exit $failed
