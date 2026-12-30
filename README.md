<img src="logo.png" width="128" alt="Rusteria logo">

# Rusteria

A small web browser for Windows, written in Rust: native Win32 interface, pages rendered by Microsoft WebView2.

## Run

Run `Rusteria-Setup.exe`, or without installing: keep `rusteria.exe` and `WebView2Loader.dll` in the same folder and start `rusteria.exe`.
Requires the WebView2 runtime (included in Windows 11).

Settings, bookmarks and history are stored in `%LOCALAPPDATA%\Rusteria`.

## Build

Requires Rust (GNU toolchain, `x86_64-pc-windows-gnu`) and WinLibs:

```powershell
winget install BrechtSanders.WinLibs.POSIX.MSVCRT
.\build.ps1        # result: target\release
.\build.ps1 test   # run the tests
```

Installer (needs [Inno Setup 6](https://jrsoftware.org/isinfo.php)): run `ISCC.exe installer.iss` after the build, result: `Rusteria-Setup.exe`.
