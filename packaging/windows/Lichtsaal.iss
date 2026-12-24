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

[Code]
// Lichtsaal starts setup with /UPDATEFROM when it updates itself. The name
// belongs to a mutex that lives as long as the running app.
function UpdateFrom: String;
begin
  Result := ExpandConstant('{param:UPDATEFROM|}');
end;

function InitializeSetup: Boolean;
var
  Waited: Integer;
begin
  Result := True;
  if UpdateFrom = '' then
    exit;
  Waited := 0;
  while CheckForMutexes(UpdateFrom) do
  begin
    if Waited >= 60000 then
    begin
      Result := False;
      exit;
    end;
    Sleep(200);
    Waited := Waited + 200;
  end;
end;

// Open the app again even if the update failed. It compares its version and
// says so. A restart after success comes from here as well.
procedure DeinitializeSetup;
var
  App: String;
  Code: Integer;
begin
  if (UpdateFrom = '') or CheckForMutexes(UpdateFrom) then
    exit;
  App := AddBackslash(ExpandConstant('{param:DIR|}')) + 'Lichtsaal.exe';
  Exec(App, '--lichtsaal-update-restart', ExtractFileDir(App), SW_SHOWNORMAL, ewNoWait, Code);
end;

[Run]
Filename: "{app}\Lichtsaal.exe"; Description: "Open Lichtsaal"; Flags: nowait postinstall skipifsilent
