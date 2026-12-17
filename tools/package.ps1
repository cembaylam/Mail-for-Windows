# Builds the installer: target\Mail-<version>-x64.msi   (needs: dotnet tool install -g wix --version 5.0.2)
#   tools\package.ps1 [-Install]
param([switch]$Install)
$ErrorActionPreference = 'Stop'
$root = Split-Path $PSScriptRoot
$version = (Select-String "$root\Cargo.toml" -Pattern '^version = "(.+)"').Matches[0].Groups[1].Value
$msi = "$root\target\Mail-$version-x64.msi"
Push-Location $root
try {
    cargo build --release -p mail-app
    if ($LASTEXITCODE) { throw 'The build failed.' }
    wix build installer\mail.wxs -arch x64 -d Version=$version -d "Root=$root" -d "Exe=$root\target\x86_64-pc-windows-msvc\release\Mail.exe" -pdbtype none -o $msi
    if ($LASTEXITCODE) { throw 'The package could not be built.' }
} finally { Pop-Location }
"Built $msi"
if ($Install) {
    $p = Start-Process msiexec -ArgumentList "/i `"$msi`" /qb /norestart /l*v `"$root\target\install.log`"" -Wait -PassThru
    if ($p.ExitCode) { throw "Installation ended with code $($p.ExitCode); see target\install.log" }
    'Installed. Look for Mail in the Start menu.'
}
