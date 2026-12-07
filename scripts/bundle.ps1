# Builds the Windows app: target\bundle\WhatsApp Rune.exe, with its icon and manifest inside,
# and target\bundle\WhatsApp-Rune-<version>-windows-x64.zip holding it. scripts\install.ps1
# builds it and installs it for this user.
#
#   powershell -ExecutionPolicy Bypass -File scripts\bundle.ps1
#
# Building needs the MSVC build tools (rc.exe from the Windows SDK puts the icon in), and NASM
# for the TLS library, or AWS_LC_SYS_PREBUILT_NASM=1.
$ErrorActionPreference = "Stop"
Set-Location (Join-Path $PSScriptRoot "..")

$Name = "WhatsApp Rune"
$Exe = "whatsapp-rune.exe"
$Version = (Select-String -Path Cargo.toml -Pattern '^version = "(.*)"' | Select-Object -First 1).Matches[0].Groups[1].Value

# The Rust rust-toolchain.toml names: an older compiler can't build Rune.
$Toolchain = (Select-String -Path rust-toolchain.toml -Pattern '^channel = "(.*)"' | Select-Object -First 1).Matches[0].Groups[1].Value
if (Get-Command rustup -ErrorAction SilentlyContinue) {
    rustup toolchain install $Toolchain --profile minimal --component clippy --component rustfmt
    if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
}

cargo build --release
if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }

$Bundle = "target\bundle"
New-Item -ItemType Directory -Force -Path $Bundle | Out-Null
$App = Join-Path $Bundle "$Name.exe"
Copy-Item "target\release\$Exe" $App -Force

$Zip = Join-Path $Bundle "WhatsApp-Rune-$Version-windows-x64.zip"
if (Test-Path $Zip) { Remove-Item $Zip }
Compress-Archive -Path $App -DestinationPath $Zip
Write-Host "Built $App and $Zip"
