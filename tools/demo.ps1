# Starts Mail with two made-up accounts on local demo servers. Nothing leaves this PC, and the
# settings and mail of the real app are not touched.
#   tools\demo.ps1 [-Messages 5000] [-Release] [-DebugPort 9333] [-Fresh]
param([int]$Messages = 60, [switch]$Release, [int]$DebugPort = 0, [switch]$Fresh, [string]$Dir = "$env:TEMP\mail-demo")
$ErrorActionPreference = 'Stop'
$root = Split-Path $PSScriptRoot
$kind = if ($Release) { 'release' } else { 'debug' }
$bin = "$root\target\x86_64-pc-windows-msvc\$kind"
if ($Fresh -and (Test-Path $Dir)) { Remove-Item -Recurse -Force $Dir }
New-Item -ItemType Directory -Force $Dir | Out-Null
if (-not (Test-Path "$Dir\settings.toml")) { Copy-Item "$PSScriptRoot\demo-settings.toml" "$Dir\settings.toml" }
$server = Start-Process "$bin\demo.exe" -ArgumentList $Messages -WindowStyle Hidden -PassThru
$env:MAIL_HOME = $Dir
$env:MAIL_PASSWORD = 'demo'
if ($DebugPort) { $env:WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS = "--remote-debugging-port=$DebugPort" }
try {
    $app = Start-Process "$bin\Mail.exe" -PassThru
    "server $($server.Id) app $($app.Id)"
    $app.WaitForExit()
} finally {
    if (-not $server.HasExited) { $server.Kill() }
    Remove-Item Env:MAIL_HOME, Env:MAIL_PASSWORD, Env:WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS -ErrorAction SilentlyContinue
}
