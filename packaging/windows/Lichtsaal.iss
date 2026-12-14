; Per-user install. Only packaged files belong to setup. The library and
; user settings live outside the installation directory.
[Setup]
AppId=com.krydix.Lichtsaal
AppName=Lichtsaal
AppVersion={#ProductVersion}
AppPublisher=Lichtsaal
AppPublisherURL=https://github.com/Krydix/Lichtsaal
VersionInfoVersion={#ProductVersion}.0
DefaultDirName={localappdata}\Programs\Lichtsaal
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
PrivilegesRequired=lowest
DisableProgramGroupPage=yes
UninstallDisplayIcon={app}\Lichtsaal.exe
OutputBaseFilename=Lichtsaal-windows-x64-setup
Compression=lzma2/fast
SolidCompression=yes
WizardStyle=modern
CloseApplications=yes
RestartApplications=no
SetupLogging=yes

[Files]
Source: "{#PackageDir}\*"; DestDir: "{app}"; Flags: ignoreversion recursesubdirs createallsubdirs

[Icons]
Name: "{autoprograms}\Lichtsaal"; Filename: "{app}\Lichtsaal.exe"

[Run]
Filename: "{app}\Lichtsaal.exe"; Description: "Open Lichtsaal"; Flags: nowait postinstall skipifsilent
