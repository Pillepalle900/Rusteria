# Builds to target\release. Usage: .\build.ps1   or   .\build.ps1 test
$w = Get-Item "$env:LOCALAPPDATA\Microsoft\WinGet\Packages\BrechtSanders.WinLibs*\mingw64\bin" -ErrorAction SilentlyContinue | Select-Object -First 1
if ($w) { $env:PATH = "$($w.FullName);$env:PATH" }
elseif (-not (Get-Command dlltool -ErrorAction SilentlyContinue)) { Write-Host 'WinLibs is missing: winget install BrechtSanders.WinLibs.POSIX.MSVCRT'; exit 1 }
if ($args) { cargo @args } else { cargo build --release }
exit $LASTEXITCODE
