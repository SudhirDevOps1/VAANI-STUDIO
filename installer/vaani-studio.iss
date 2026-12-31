; Vaani Studio installer (Inno Setup 6). Run from the repository root:
;   iscc installer\vaani-studio.iss
; Requires the release build at target\release\vaani-studio.exe
#define AppName "Vaani Studio"
#define AppVersion "0.1.0"
#define AppPublisher "Vaani Studio"
#define AppExe "..\..\target\release\vaani-studio.exe"

[Setup]
AppId={{7D3B9F0A-5C6E-4B2A-9F1D-3A7C2E9B41E5}
AppName={#AppName}
AppVersion={#AppVersion}
AppPublisher={#AppPublisher}
DefaultDirName={autopf}\{#AppName}
DefaultGroupName={#AppName}
UninstallDisplayIcon={app}\vaani-studio.exe
OutputDir=..\..\target\installer
OutputBaseFilename=VaaniStudio-Setup-{#AppVersion}
Compression=lzma2
SolidCompression=yes
ArchitecturesInstallIn64BitMode=x64compatible
PrivilegesRequired=lowest
LicenseFile=..\..\LICENSE

[Files]
Source: "{#AppExe}"; DestDir: "{app}"; Flags: ignoreversion

[Icons]
Name: "{group}\{#AppName}"; Filename: "{app}\vaani-studio.exe"
Name: "{group}\Uninstall {#AppName}"; Filename: "{uninstallexe}"

[Run]
Filename: "{app}\vaani-studio.exe"; Description: "Launch {#AppName}"; Flags: nowait postinstall skipifsilent

[UninstallDelete]
; Models and the database stay in %LOCALAPPDATA%\Vaani until the user removes them.
Type: filesandordirs; Name: "{app}\logs"
