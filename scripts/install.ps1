# Builds the Windows app and installs it for this user, in %LOCALAPPDATA%\Programs\WhatsApp Rune
# with a Start menu shortcut, replacing the copy that is there. A running copy is closed first
# and opened again afterwards.
#
#   powershell -ExecutionPolicy Bypass -File scripts\install.ps1
$ErrorActionPreference = "Stop"
Set-Location (Join-Path $PSScriptRoot "..")

$Name = "WhatsApp Rune"
$Dest = Join-Path $env:LOCALAPPDATA "Programs\$Name"
$Target = Join-Path $Dest "$Name.exe"

& (Join-Path $PSScriptRoot "bundle.ps1")
if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }

$Running = Get-Process | Where-Object { $_.Path -eq $Target }
if ($Running) {
    Write-Host "Closing $Name..."
    $Running | ForEach-Object { $_.CloseMainWindow() | Out-Null }
    # Give it up to 10 seconds to close on its own.
    $Running | Wait-Process -Timeout 10 -ErrorAction SilentlyContinue
    if (Get-Process | Where-Object { $_.Path -eq $Target }) {
        Write-Error "$Name did not close. Close it, then run this again."
    }
}

New-Item -ItemType Directory -Force -Path $Dest | Out-Null
Copy-Item "target\bundle\$Name.exe" $Target -Force

$Shortcut = Join-Path ([Environment]::GetFolderPath("Programs")) "$Name.lnk"
$Shell = New-Object -ComObject WScript.Shell
$Link = $Shell.CreateShortcut($Shortcut)
$Link.TargetPath = $Target
$Link.WorkingDirectory = $Dest
$Link.Save()

Write-Host "Installed $Target"
if ($Running) { Start-Process $Target }
