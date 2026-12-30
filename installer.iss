; Builds Rusteria-Setup.exe with Inno Setup 6: ISCC.exe installer.iss   (after build.ps1)
#ifndef Bin
  #define Bin "target\release"
#endif

[Setup]
; Never change AppId: updates and the uninstaller find the program by it.
AppId=Rusteria
AppName=Rusteria
AppVersion=0.1.0
DefaultDirName={autopf}\Rusteria
DisableProgramGroupPage=yes
PrivilegesRequired=lowest
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
SetupIconFile=app.ico
UninstallDisplayIcon={app}\rusteria.exe
OutputDir=.
OutputBaseFilename=Rusteria-Setup
WizardStyle=modern

[Languages]
Name: "en"; MessagesFile: "compiler:Default.isl"
Name: "de"; MessagesFile: "compiler:Languages\German.isl"

[Tasks]
Name: "desktopicon"; Description: "{cm:CreateDesktopIcon}"

[Files]
Source: "{#Bin}\rusteria.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#Bin}\WebView2Loader.dll"; DestDir: "{app}"; Flags: ignoreversion

[Icons]
Name: "{autoprograms}\Rusteria"; Filename: "{app}\rusteria.exe"
Name: "{autodesktop}\Rusteria"; Filename: "{app}\rusteria.exe"; Tasks: desktopicon

[Run]
Filename: "{app}\rusteria.exe"; Description: "{cm:LaunchProgram,Rusteria}"; Flags: nowait postinstall skipifsilent
