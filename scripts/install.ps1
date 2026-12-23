# AjelixCode CLI installer for Windows (PowerShell)
# Usage: irm https://console.ajelix.com/install.ps1 | iex
$ErrorActionPreference = 'Stop'

$Repo = if ($env:AJELIX_REPO) { $env:AJELIX_REPO } else { 'AjelixAI/Ajelix-Code' }
$InstallDir = Join-Path $env:LOCALAPPDATA 'Ajelix\bin'
$Target = Join-Path $InstallDir 'ajelix.exe'
$Url = "https://github.com/$Repo/releases/latest/download/ajelix-windows-x86_64.exe"

Write-Host "Installing AjelixCode CLI from $Url ..." -ForegroundColor Cyan
New-Item -ItemType Directory -Force -Path $InstallDir | Out-Null

$Tmp = "$Target.download"
$Old = "$Target.old"
Remove-Item -Force -ErrorAction SilentlyContinue $Old
Invoke-WebRequest -Uri $Url -OutFile $Tmp -UseBasicParsing
try {
    Move-Item -Force $Tmp $Target -ErrorAction Stop
} catch {
    # If ajelix.exe is currently running, Windows blocks overwriting it directly
    # but permits renaming the running binary to ajelix.exe.old first.
    if (Test-Path $Target) {
        Move-Item -Force $Target $Old
    }
    Move-Item -Force $Tmp $Target
}

# Add to User PATH if not already present
$UserPath = [Environment]::GetEnvironmentVariable('Path', 'User')
$Parts = @($UserPath -split ';' | Where-Object { $_ -and $_.Trim() -ne '' })
if ($Parts -notcontains $InstallDir) {
    $NewPath = (@($Parts) + $InstallDir) -join ';'
    [Environment]::SetEnvironmentVariable('Path', $NewPath, 'User')
    $env:Path = "$env:Path;$InstallDir"
    Write-Host "Added $InstallDir to User PATH." -ForegroundColor Green
}

Write-Host "Installed AjelixCode CLI to $Target" -ForegroundColor Green
Write-Host "Run 'ajelix' in any project folder (restart terminal if 'ajelix' is not yet recognized)."
