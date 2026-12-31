# Development only, for Windows. Fills a private server with simulated agents, so that
# sng can be tried out by hand without any AI account:
#
#   cargo build --release --workspace
#   powershell -ExecutionPolicy Bypass -File tools\stage.ps1 [-Count 20] [-Sng PATH -Actor PATH]
#   %TEMP%\sng-stage\open.cmd                                in Windows Terminal
#   powershell -ExecutionPolicy Bypass -File tools\stage.ps1 -Stop
#
# Every key an agent receives ends up in keys.log there, as NUMBER|key.
param([int]$Count = 20, [string]$Sng = "", [string]$Actor = "", [string]$Mood = "crew", [switch]$Stop)
$ErrorActionPreference = "Stop"
$root = Split-Path -Parent $PSScriptRoot
$dir = Join-Path $env:TEMP "sng-stage"
if (-not $Sng) { $Sng = Join-Path $root "target\release\sng.exe" }
$Sng = (Resolve-Path $Sng).Path
if (-not $Actor) { $Actor = Join-Path $root "target\release\actor.exe" }
Remove-Item Env:SNG_PANE -ErrorAction SilentlyContinue
$env:SNG_DIR = Join-Path $dir "run"
$env:SNG_CONFIG = Join-Path $dir "config.toml"
$env:SNG_BIN = $Sng

if (Test-Path $env:SNG_DIR) { & $Sng stop --forget }
if ($Stop) { return }

New-Item -ItemType Directory -Force (Join-Path $dir "bin") | Out-Null
Set-Content -Encoding ascii -Path $env:SNG_CONFIG -Value 'fx = "high"'
$env:KEYS = Join-Path $dir "keys.log"
New-Item -ItemType File -Force $env:KEYS | Out-Null
foreach ($name in "claude", "codex") { Copy-Item -Force $Actor (Join-Path $dir "bin\$name.exe") }

$places = "api", "web", "infra", "billing", "search", "mobile", "ml-train", "docs", "auth", "gateway", "etl", "admin", "edge", "cms", "crm", "bi", "ops", "lab", "sdk", "cli"
for ($i = 1; $i -le $Count; $i++) {
    $place = Join-Path $dir $places[($i - 1) % $places.Count]
    New-Item -ItemType Directory -Force $place | Out-Null
    $env:ACT = if ($i % 3 -eq 2) { "codex" } else { "claude" }
    $env:SEED = "$i"
    $env:MOOD = $Mood
    & $Sng new --cwd $place -- (Join-Path $dir "bin\$($env:ACT).exe") | Out-Null
    if ($LASTEXITCODE -ne 0) { throw "agent $i did not start" }
}
Set-Content -Encoding ascii -Path (Join-Path $dir "open.cmd") -Value @(
    "@echo off",
    "set SNG_PANE=",
    "set SNG_DIR=$($env:SNG_DIR)",
    "set SNG_CONFIG=$($env:SNG_CONFIG)",
    "`"$Sng`" %*"
)
Write-Output "$Count simulated agents are running. Open them with:  $(Join-Path $dir 'open.cmd')"
