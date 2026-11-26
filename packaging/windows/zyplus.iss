; Inno Setup script for the Zyplus Windows installer.
;
;   iscc /DAppVersion=0.5.0 /DSourceExe=C:\path\zyplus-gpui.exe /DOutDir=C:\out ^
;        /DOutName=Zyplus_0.5.0_windows-x64-setup packaging\windows\zyplus.iss
;
; SourceExe points to the cargo-built zyplus-gpui.exe; the installer renames it
; to Zyplus.exe in {app}. Per-user install by default (no admin prompt); the
; dialog lets the user choose all-users instead.
;
; Tasks:
;   desktopicon - Create a desktop shortcut (unchecked by default).
;   addtopath   - Add {app} to HKCU\Environment\Path (checked by default,
;                 per-user installs only; skipped in all-users admin mode).
;
; Shell integration (HKA, removed on uninstall):
;   - File associations ("Open with" / Default apps) for .md, .markdown, .mkd,
;     .mdown, .txt, .csv, .tsv, .json via Zyplus.File and Applications\Zyplus.exe.
;   - Folder context menu ("Open with Zyplus") on Directory\shell\Zyplus ("%1")
;     and Directory\Background\shell\Zyplus ("%V").

#ifndef AppVersion
  #define AppVersion "0.0.0"
#endif
#ifndef SourceExe
  #define SourceExe "..\..\target\release\zyplus-gpui.exe"
#endif
#ifndef OutDir
  #define OutDir "..\..\target\installer"
#endif
#ifndef OutName
  #define OutName "Zyplus_setup"
#endif

; Windows binary version resources require strictly numeric major.minor.patch
; values; strip any semver pre-release suffix (e.g. "-beta.1") for those fields.
#define HyphenPos Pos("-", AppVersion)
#if HyphenPos > 0
  #define NumericVersion Copy(AppVersion, 1, HyphenPos - 1)
#else
  #define NumericVersion AppVersion
#endif

[Setup]
AppId={{F4C857C7-833E-425A-A0AE-3F6D340CD8DE}
AppName=Zyplus
AppVersion={#AppVersion}
AppVerName=Zyplus {#AppVersion}
AppPublisher=Fankrits
AppPublisherURL=https://github.com/Fankrits/zyplus-editor
AppSupportURL=https://github.com/Fankrits/zyplus-editor
AppUpdatesURL=https://github.com/Fankrits/zyplus-editor/releases
AppComments=A markdown editor that gets out of the way
DefaultDirName={autopf}\Zyplus
DefaultGroupName=Zyplus
DisableProgramGroupPage=yes
PrivilegesRequired=lowest
PrivilegesRequiredOverridesAllowed=dialog
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
MinVersion=10.0.17763
SetupIconFile=..\..\assets\app-icons\icon.ico
UninstallDisplayIcon={app}\Zyplus.exe
UninstallDisplayName=Zyplus
VersionInfoVersion={#NumericVersion}
VersionInfoTextVersion={#AppVersion}
VersionInfoProductName=Zyplus
VersionInfoProductVersion={#NumericVersion}
VersionInfoProductTextVersion={#AppVersion}
VersionInfoDescription=Zyplus
VersionInfoCompany=Fankrits
VersionInfoCopyright=Copyright (c) fankrits. MIT licensed.
OutputDir={#OutDir}
OutputBaseFilename={#OutName}
Compression=lzma2
SolidCompression=yes
CloseApplications=yes
RestartApplications=no
SetupLogging=yes
WizardStyle=modern
WizardImageFile=wizard-image.bmp
WizardSmallImageFile=wizard-small.bmp
WizardImageBackColor=$FFFFFF
WizardSmallImageBackColor=$FFFFFF
WizardImageStretch=no
ChangesAssociations=yes
ChangesEnvironment=yes

[Tasks]
Name: "desktopicon"; Description: "Create a &desktop shortcut"; Flags: unchecked
Name: "addtopath"; Description: "Add Zyplus to &PATH (current user)"; Check: not IsAdminInstallMode

[InstallDelete]
; Remove the legacy executable name left behind by earlier installs.
Type: files; Name: "{app}\zyplus-gpui.exe"

[Files]
Source: "{#SourceExe}"; DestDir: "{app}"; DestName: "Zyplus.exe"; Flags: ignoreversion
Source: "..\..\assets\app-icons\icon.ico"; DestDir: "{app}"; DestName: "zyplus.ico"; Flags: ignoreversion

[Registry]
; File types. "Open with" lists Zyplus for each extension; the user (not the
; installer) picks the default in Settings > Default apps, which Windows 10/11
; protects. HKA is HKCU for a per-user install and HKLM for an all-users one.
Root: HKA; Subkey: "Software\Classes\Zyplus.File"; ValueType: string; ValueName: ""; ValueData: "Zyplus document"; Flags: uninsdeletekey
Root: HKA; Subkey: "Software\Classes\Zyplus.File\DefaultIcon"; ValueType: string; ValueName: ""; ValueData: "{app}\zyplus.ico"
Root: HKA; Subkey: "Software\Classes\Zyplus.File\shell\open\command"; ValueType: string; ValueName: ""; ValueData: """{app}\Zyplus.exe"" ""%1"""
Root: HKA; Subkey: "Software\Classes\.md\OpenWithProgids"; ValueType: string; ValueName: "Zyplus.File"; ValueData: ""; Flags: uninsdeletevalue
Root: HKA; Subkey: "Software\Classes\.markdown\OpenWithProgids"; ValueType: string; ValueName: "Zyplus.File"; ValueData: ""; Flags: uninsdeletevalue
Root: HKA; Subkey: "Software\Classes\.mkd\OpenWithProgids"; ValueType: string; ValueName: "Zyplus.File"; ValueData: ""; Flags: uninsdeletevalue
Root: HKA; Subkey: "Software\Classes\.mdown\OpenWithProgids"; ValueType: string; ValueName: "Zyplus.File"; ValueData: ""; Flags: uninsdeletevalue
Root: HKA; Subkey: "Software\Classes\.txt\OpenWithProgids"; ValueType: string; ValueName: "Zyplus.File"; ValueData: ""; Flags: uninsdeletevalue
Root: HKA; Subkey: "Software\Classes\.csv\OpenWithProgids"; ValueType: string; ValueName: "Zyplus.File"; ValueData: ""; Flags: uninsdeletevalue
Root: HKA; Subkey: "Software\Classes\.tsv\OpenWithProgids"; ValueType: string; ValueName: "Zyplus.File"; ValueData: ""; Flags: uninsdeletevalue
Root: HKA; Subkey: "Software\Classes\.json\OpenWithProgids"; ValueType: string; ValueName: "Zyplus.File"; ValueData: ""; Flags: uninsdeletevalue
; App Paths and Applications registration so "Open with" and Run/Shell show
; "Zyplus" with its icon rather than a bare filename.
Root: HKA; Subkey: "Software\Microsoft\Windows\CurrentVersion\App Paths\Zyplus.exe"; ValueType: string; ValueName: ""; ValueData: "{app}\Zyplus.exe"; Flags: uninsdeletekey
Root: HKA; Subkey: "Software\Microsoft\Windows\CurrentVersion\App Paths\Zyplus.exe"; ValueType: string; ValueName: "Path"; ValueData: "{app}"
Root: HKA; Subkey: "Software\Classes\Applications\Zyplus.exe"; ValueType: string; ValueName: "FriendlyAppName"; ValueData: "Zyplus"; Flags: uninsdeletekey
Root: HKA; Subkey: "Software\Classes\Applications\Zyplus.exe\DefaultIcon"; ValueType: string; ValueName: ""; ValueData: "{app}\Zyplus.exe,0"
Root: HKA; Subkey: "Software\Classes\Applications\Zyplus.exe\shell\open\command"; ValueType: string; ValueName: ""; ValueData: """{app}\Zyplus.exe"" ""%1"""
Root: HKA; Subkey: "Software\Classes\Applications\Zyplus.exe\SupportedTypes"; ValueType: string; ValueName: ".md"; ValueData: ""; Flags: uninsdeletekey
Root: HKA; Subkey: "Software\Classes\Applications\Zyplus.exe\SupportedTypes"; ValueType: string; ValueName: ".markdown"; ValueData: ""
Root: HKA; Subkey: "Software\Classes\Applications\Zyplus.exe\SupportedTypes"; ValueType: string; ValueName: ".mkd"; ValueData: ""
Root: HKA; Subkey: "Software\Classes\Applications\Zyplus.exe\SupportedTypes"; ValueType: string; ValueName: ".mdown"; ValueData: ""
Root: HKA; Subkey: "Software\Classes\Applications\Zyplus.exe\SupportedTypes"; ValueType: string; ValueName: ".txt"; ValueData: ""
Root: HKA; Subkey: "Software\Classes\Applications\Zyplus.exe\SupportedTypes"; ValueType: string; ValueName: ".csv"; ValueData: ""
Root: HKA; Subkey: "Software\Classes\Applications\Zyplus.exe\SupportedTypes"; ValueType: string; ValueName: ".tsv"; ValueData: ""
Root: HKA; Subkey: "Software\Classes\Applications\Zyplus.exe\SupportedTypes"; ValueType: string; ValueName: ".json"; ValueData: ""
; Folder context menus ("Open with Zyplus") on folder items and folder backgrounds.
Root: HKA; Subkey: "Software\Classes\Directory\shell\Zyplus"; ValueType: string; ValueName: ""; ValueData: "Open with Zyplus"; Flags: uninsdeletekey
Root: HKA; Subkey: "Software\Classes\Directory\shell\Zyplus"; ValueType: string; ValueName: "Icon"; ValueData: "{app}\Zyplus.exe,0"
Root: HKA; Subkey: "Software\Classes\Directory\shell\Zyplus\command"; ValueType: string; ValueName: ""; ValueData: """{app}\Zyplus.exe"" ""%1"""
Root: HKA; Subkey: "Software\Classes\Directory\Background\shell\Zyplus"; ValueType: string; ValueName: ""; ValueData: "Open with Zyplus"; Flags: uninsdeletekey
Root: HKA; Subkey: "Software\Classes\Directory\Background\shell\Zyplus"; ValueType: string; ValueName: "Icon"; ValueData: "{app}\Zyplus.exe,0"
Root: HKA; Subkey: "Software\Classes\Directory\Background\shell\Zyplus\command"; ValueType: string; ValueName: ""; ValueData: """{app}\Zyplus.exe"" ""%V"""
; Makes Zyplus appear by name in Settings > Default apps.
Root: HKA; Subkey: "Software\Zyplus\Capabilities"; ValueType: string; ValueName: "ApplicationName"; ValueData: "Zyplus"; Flags: uninsdeletekey
Root: HKA; Subkey: "Software\Zyplus\Capabilities"; ValueType: string; ValueName: "ApplicationDescription"; ValueData: "A markdown editor that gets out of the way"
Root: HKA; Subkey: "Software\Zyplus\Capabilities\FileAssociations"; ValueType: string; ValueName: ".md"; ValueData: "Zyplus.File"
Root: HKA; Subkey: "Software\Zyplus\Capabilities\FileAssociations"; ValueType: string; ValueName: ".markdown"; ValueData: "Zyplus.File"
Root: HKA; Subkey: "Software\Zyplus\Capabilities\FileAssociations"; ValueType: string; ValueName: ".mkd"; ValueData: "Zyplus.File"
Root: HKA; Subkey: "Software\Zyplus\Capabilities\FileAssociations"; ValueType: string; ValueName: ".mdown"; ValueData: "Zyplus.File"
Root: HKA; Subkey: "Software\Zyplus\Capabilities\FileAssociations"; ValueType: string; ValueName: ".txt"; ValueData: "Zyplus.File"
Root: HKA; Subkey: "Software\Zyplus\Capabilities\FileAssociations"; ValueType: string; ValueName: ".csv"; ValueData: "Zyplus.File"
Root: HKA; Subkey: "Software\Zyplus\Capabilities\FileAssociations"; ValueType: string; ValueName: ".tsv"; ValueData: "Zyplus.File"
Root: HKA; Subkey: "Software\Zyplus\Capabilities\FileAssociations"; ValueType: string; ValueName: ".json"; ValueData: "Zyplus.File"
Root: HKA; Subkey: "Software\RegisteredApplications"; ValueType: string; ValueName: "Zyplus"; ValueData: "Software\Zyplus\Capabilities"; Flags: uninsdeletevalue

[Icons]
Name: "{autoprograms}\Zyplus"; Filename: "{app}\Zyplus.exe"; IconFilename: "{app}\Zyplus.exe"
Name: "{autodesktop}\Zyplus"; Filename: "{app}\Zyplus.exe"; IconFilename: "{app}\Zyplus.exe"; Tasks: desktopicon

[Run]
Filename: "{app}\Zyplus.exe"; Description: "Launch Zyplus"; Flags: nowait postinstall skipifsilent

[Code]
// Maintain the install directory on the current user's PATH (HKCU\Environment\Path).
// HKCU-only by design: skipped when IsAdminInstallMode is true so an all-users
// install never modifies only the elevated administrator account's per-user PATH.
const
  EnvKey = 'Environment';

function NormalizePathEntry(const Entry: String): String;
var
  S: String;
begin
  S := Trim(Entry);
  if (Length(S) >= 2) and (S[1] = '"') and (S[Length(S)] = '"') then
    S := Trim(Copy(S, 2, Length(S) - 2));
  if S <> '' then
    S := RemoveBackslashUnlessRoot(S);
  Result := Uppercase(S);
end;

function PathContainsDir(const Paths, Dir: String): Boolean;
var
  Target, Remaining, Segment: String;
  Sep: Integer;
begin
  Result := False;
  Target := NormalizePathEntry(Dir);
  if Target = '' then
    exit;
  Remaining := Paths;
  while Remaining <> '' do
  begin
    Sep := Pos(';', Remaining);
    if Sep > 0 then
    begin
      Segment := Copy(Remaining, 1, Sep - 1);
      Delete(Remaining, 1, Sep);
    end
    else
    begin
      Segment := Remaining;
      Remaining := '';
    end;
    if NormalizePathEntry(Segment) = Target then
    begin
      Result := True;
      exit;
    end;
  end;
end;

procedure AddToPath(const Dir: String);
var
  CleanDir, Paths: String;
begin
  if IsAdminInstallMode then
    exit;
  CleanDir := RemoveBackslashUnlessRoot(Trim(Dir));
  if CleanDir = '' then
    exit;
  if not RegQueryStringValue(HKCU, EnvKey, 'Path', Paths) then
    Paths := '';
  if PathContainsDir(Paths, CleanDir) then
    exit;
  while (Paths <> '') and (Paths[Length(Paths)] = ';') do
    Delete(Paths, Length(Paths), 1);
  if Paths = '' then
    Paths := CleanDir
  else
    Paths := Paths + ';' + CleanDir;
  RegWriteExpandStringValue(HKCU, EnvKey, 'Path', Paths);
end;

procedure RemoveFromPath(const Dir: String);
var
  Target, Paths, Remaining, Segment, Rebuilt: String;
  Sep: Integer;
  Changed: Boolean;
begin
  if IsAdminInstallMode then
    exit;
  Target := NormalizePathEntry(Dir);
  if Target = '' then
    exit;
  if not RegQueryStringValue(HKCU, EnvKey, 'Path', Paths) then
    exit;
  if Paths = '' then
    exit;
  Remaining := Paths;
  Rebuilt := '';
  Changed := False;
  while Remaining <> '' do
  begin
    Sep := Pos(';', Remaining);
    if Sep > 0 then
    begin
      Segment := Copy(Remaining, 1, Sep - 1);
      Delete(Remaining, 1, Sep);
    end
    else
    begin
      Segment := Remaining;
      Remaining := '';
    end;
    if NormalizePathEntry(Segment) = Target then
    begin
      Changed := True;
    end
    else if Segment <> '' then
    begin
      if Rebuilt <> '' then
        Rebuilt := Rebuilt + ';';
      Rebuilt := Rebuilt + Segment;
    end;
  end;
  if Changed then
    RegWriteExpandStringValue(HKCU, EnvKey, 'Path', Rebuilt);
end;

procedure CurStepChanged(CurStep: TSetupStep);
begin
  if CurStep = ssPostInstall then
  begin
    if not IsAdminInstallMode then
    begin
      if WizardIsTaskSelected('addtopath') then
        AddToPath(ExpandConstant('{app}'))
      else
        RemoveFromPath(ExpandConstant('{app}'));
    end;
  end;
end;

procedure CurUninstallStepChanged(CurUninstallStep: TUninstallStep);
begin
  if CurUninstallStep = usPostUninstall then
  begin
    if not IsAdminInstallMode then
      RemoveFromPath(ExpandConstant('{app}'));
  end;
end;
