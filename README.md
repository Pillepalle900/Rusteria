<img src="logo.png" width="128" alt="Rusteria logo">

# Rusteria

A small web browser for Windows, written in Rust: native Win32 interface, pages rendered by Microsoft WebView2.

## Memory

**Under 10 MB idle, under 50 MB with 3 tabs open.**

| | Rusteria | Chrome 159 |
|---|---|---|
| Idle, new tab page | 1.6 MB | 160–240 MB |
| 3 tabs (Wikipedia, rust-lang.org, GitHub) | 4–20 MB | 235–370 MB |

Measured on one Windows 11 PC with fresh profiles, within the first minute after start, Chrome without extensions. Figures are the private working set of all processes together, the RAM actually in use. Rusteria gets there by suspending background tabs and continuously handing unused memory back to Windows; the memory reserved in total is higher (about 350–370 MB with 3 tabs, Chrome about 390–640 MB).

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

## License

Free and open source under the [MIT license](LICENSE). `WebView2Loader.dll` is from Microsoft and has its own license.
