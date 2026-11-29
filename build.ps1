# Builds dist\Zooompile.exe, a single self-contained program.
#   .\build.ps1             build
#   .\build.ps1 -Install    build, copy to %LOCALAPPDATA%\Programs\Zooompile and add a Start menu entry
param([switch]$Install)
$ErrorActionPreference = 'Stop'
Set-Location $PSScriptRoot

# A running copy would keep the .exe locked.
Get-Process zooompile -ErrorAction SilentlyContinue | Stop-Process -Force

cargo build --release
if ($LASTEXITCODE -ne 0) { throw "cargo build failed" }

New-Item -ItemType Directory -Force dist | Out-Null
Copy-Item target\release\zooompile.exe dist\Zooompile.exe -Force
Write-Host "Built $PSScriptRoot\dist\Zooompile.exe"

if ($Install) {
    $folder = Join-Path $env:LOCALAPPDATA 'Programs\Zooompile'
    New-Item -ItemType Directory -Force $folder | Out-Null
    $exe = Join-Path $folder 'Zooompile.exe'
    Copy-Item dist\Zooompile.exe $exe -Force
    $link = Join-Path ([Environment]::GetFolderPath('Programs')) 'Zooompile.lnk'
    $shortcut = (New-Object -ComObject WScript.Shell).CreateShortcut($link)
    $shortcut.TargetPath = $exe
    $shortcut.Description = 'Select an area, copy its text, cycle your clipboard history'
    $shortcut.Save()
    Write-Host "Installed to $exe (Start menu: Zooompile)"
}
