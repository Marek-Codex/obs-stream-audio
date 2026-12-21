#ifndef MyAppVersion
  #define MyAppVersion "1.0.3"
#endif

#define MyAppName "OBS Stream Audio Suite"
#define MyAppPublisher "Plexus Forge (MarekCodex)"
#define MyAppURL "https://marekcodex.tv"
#define MyAppSupportURL "https://github.com/Marek-Codex/obs-stream-audio/issues"
#define MyAppUpdatesURL "https://github.com/Marek-Codex/obs-stream-audio/releases"
#define MyAppId "{{A7C4F91B-3E2D-4C8A-9B61-5D1E8F2A7C03}"
#define MyPluginDirName "obs-stream-audio"

[Setup]
AppId={#MyAppId}
AppName={#MyAppName}
AppVersion={#MyAppVersion}
AppPublisher={#MyAppPublisher}
AppPublisherURL={#MyAppURL}
AppSupportURL={#MyAppSupportURL}
AppUpdatesURL={#MyAppUpdatesURL}
LicenseFile=..\LICENSE
DefaultDirName={commonappdata}\obs-studio\plugins\{#MyPluginDirName}
DisableDirPage=yes
DisableProgramGroupPage=yes
; Keep ProgramData\obs-studio\plugins\obs-stream-audio\ completely clean (DLL + data only).
UninstallFilesDir={autopf}\{#MyAppName}
UninstallDisplayName={#MyAppName}
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
PrivilegesRequired=admin
WizardStyle=modern
Compression=lzma2/ultra64
SolidCompression=yes
OutputDir=..\dist
OutputBaseFilename=obs-stream-audio-{#MyAppVersion}-windows-x64-installer

[Files]
Source: "..\dist\stage\obs-stream-audio\obs-stream-audio.dll"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\dist\stage\obs-stream-audio\data\manifest.json"; DestDir: "{app}\data"; Flags: ignoreversion
Source: "..\dist\stage\README.md"; DestDir: "{autopf}\{#MyAppName}"; Flags: ignoreversion
Source: "..\dist\stage\LICENSE"; DestDir: "{autopf}\{#MyAppName}"; Flags: ignoreversion

[UninstallDelete]
Type: filesandordirs; Name: "{app}"
Type: filesandordirs; Name: "{autopf}\{#MyAppName}"

[Code]
function IsObsRunning(): Boolean;
var
  ResultCode: Integer;
begin
  Result := Exec(
    ExpandConstant('{cmd}'),
    '/C tasklist /FI "IMAGENAME eq obs64.exe" 2>nul | find /I "obs64.exe" >nul',
    '',
    SW_HIDE,
    ewWaitUntilTerminated,
    ResultCode
  ) and (ResultCode = 0);
end;

function WaitForObsClosed(ActionText: String; IsSilent: Boolean): Boolean;
begin
  while IsObsRunning() do
  begin
    if IsSilent then
    begin
      Result := False;
      Exit;
    end;
    if MsgBox(
      'OBS Studio is currently running.' + #13#10 + #13#10 +
      'Please close OBS Studio and click Retry to continue ' + ActionText + ', or Cancel to exit.',
      mbError,
      MB_RETRYCANCEL
    ) = IDCANCEL then
    begin
      Result := False;
      Exit;
    end;
  end;
  Result := True;
end;

function InitializeSetup(): Boolean;
var
  ExistingVer: String;
  ManualDll: String;
  UninstallKey: String;
  ObsDetected: Boolean;
  HasStandaloneVc: Boolean;
  HasStandaloneMb: Boolean;
begin
  Result := WaitForObsClosed('installing', WizardSilent());
  if not Result then
    Exit;

  HasStandaloneVc := DirExists(ExpandConstant('{commonappdata}\obs-studio\plugins\obs-vocal-clarity'));
  HasStandaloneMb := DirExists(ExpandConstant('{commonappdata}\obs-studio\plugins\obs-music-bed'));
  if (HasStandaloneVc or HasStandaloneMb) and (not WizardSilent()) then
  begin
    if MsgBox(
      'Standalone OBS Vocal Clarity and/or Music Bed plugin(s) were detected.' + #13#10 + #13#10 +
      'OBS Stream Audio Suite includes both filters with identical IDs, so all of your saved scene settings are preserved.' + #13#10 +
      'The conflicting standalone folder(s) will be removed during installation to prevent duplicate filter registrations.' + #13#10 + #13#10 +
      'Continue with migration?',
      mbConfirmation,
      MB_YESNO
    ) = IDNO then
    begin
      Result := False;
      Exit;
    end;
  end;

  UninstallKey := 'SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall\{A7C4F91B-3E2D-4C8A-9B61-5D1E8F2A7C03}_is1';
  ManualDll := ExpandConstant('{commonappdata}\obs-studio\plugins\{#MyPluginDirName}\obs-stream-audio.dll');

  if RegQueryStringValue(HKLM, UninstallKey, 'DisplayVersion', ExistingVer) then
  begin
    if not WizardSilent() then
    begin
      if ExistingVer = '{#MyAppVersion}' then
      begin
        if MsgBox(
          '{#MyAppName} v{#MyAppVersion} is already installed.' + #13#10 + #13#10 +
          'Do you want to repair/reinstall it?',
          mbConfirmation,
          MB_YESNO
        ) = IDNO then
        begin
          Result := False;
          Exit;
        end;
      end
      else
      begin
        if MsgBox(
          '{#MyAppName} v' + ExistingVer + ' is currently installed.' + #13#10 + #13#10 +
          'Do you want to upgrade/replace it with v{#MyAppVersion}?',
          mbConfirmation,
          MB_YESNO
        ) = IDNO then
        begin
          Result := False;
          Exit;
        end;
      end;
    end;
  end
  else if FileExists(ManualDll) and (not WizardSilent()) then
  begin
    if MsgBox(
      'An existing manual installation of Stream Audio Suite was detected in ProgramData.' + #13#10 + #13#10 +
      'Continue to upgrade it to a managed v{#MyAppVersion} installation?',
      mbConfirmation,
      MB_YESNO
    ) = IDNO then
    begin
      Result := False;
      Exit;
    end;
  end;

  ObsDetected := DirExists(ExpandConstant('{commonappdata}\obs-studio')) or
                 FileExists(ExpandConstant('{commonpf64}\obs-studio\bin\64bit\obs64.exe'));
  if (not ObsDetected) and (not WizardSilent()) then
  begin
    if MsgBox(
      'OBS Studio was not detected in its standard Windows location.' + #13#10 + #13#10 +
      'Continue installing into C:\ProgramData\obs-studio\plugins\ anyway?',
      mbConfirmation,
      MB_YESNO
    ) = IDNO then
    begin
      Result := False;
      Exit;
    end;
  end;

  Result := True;
end;

procedure RestoreStandaloneBackups();
var
  VcDir, MbDir, VcBak, MbBak: String;
  VcRestored, MbRestored: Boolean;
begin
  VcDir := ExpandConstant('{commonappdata}\obs-studio\plugins\obs-vocal-clarity');
  MbDir := ExpandConstant('{commonappdata}\obs-studio\plugins\obs-music-bed');
  VcBak := VcDir + '.__migrating_bak';
  MbBak := MbDir + '.__migrating_bak';
  if DirExists(VcBak) and (not DirExists(VcDir)) then
  begin
    VcRestored := RenameFile(VcBak, VcDir);
    if (not VcRestored) and (not WizardSilent()) then
      MsgBox('Could not restore standalone obs-vocal-clarity backup from ' + VcBak + '.', mbError, MB_OK);
  end;
  if DirExists(MbBak) and (not DirExists(MbDir)) then
  begin
    MbRestored := RenameFile(MbBak, MbDir);
    if (not MbRestored) and (not WizardSilent()) then
      MsgBox('Could not restore standalone obs-music-bed backup from ' + MbBak + '.', mbError, MB_OK);
  end;
end;

procedure CurStepChanged(CurStep: TSetupStep);
var
  VcDir, MbDir, VcBak, MbBak: String;
  VcMoved, MbMoved: Boolean;
begin
  VcDir := ExpandConstant('{commonappdata}\obs-studio\plugins\obs-vocal-clarity');
  MbDir := ExpandConstant('{commonappdata}\obs-studio\plugins\obs-music-bed');
  VcBak := VcDir + '.__migrating_bak';
  MbBak := MbDir + '.__migrating_bak';

  if CurStep = ssInstall then
  begin
    VcMoved := True;
    MbMoved := True;
    if DirExists(VcDir) then
    begin
      if DirExists(VcBak) then DelTree(VcBak, True, True, True);
      VcMoved := RenameFile(VcDir, VcBak);
      if not VcMoved then
        RaiseException('Failed to back up existing standalone obs-vocal-clarity directory: ' + VcDir);
    end;
    if DirExists(MbDir) then
    begin
      if DirExists(MbBak) then DelTree(MbBak, True, True, True);
      MbMoved := RenameFile(MbDir, MbBak);
      if not MbMoved then
      begin
        RestoreStandaloneBackups();
        RaiseException('Failed to back up existing standalone obs-music-bed directory: ' + MbDir);
      end;
    end;
  end
  else if CurStep = ssPostInstall then
  begin
    if FileExists(ExpandConstant('{app}\obs-stream-audio.dll')) and
       FileExists(ExpandConstant('{app}\data\manifest.json')) then
    begin
      if DirExists(VcBak) then DelTree(VcBak, True, True, True);
      if DirExists(MbBak) then DelTree(MbBak, True, True, True);
    end
    else
    begin
      RestoreStandaloneBackups();
    end;
  end;
end;

procedure DeinitializeSetup();
begin
  if not (FileExists(ExpandConstant('{app}\obs-stream-audio.dll')) and
          FileExists(ExpandConstant('{app}\data\manifest.json'))) then
  begin
    RestoreStandaloneBackups();
  end;
end;

function InitializeUninstall(): Boolean;
begin
  Result := WaitForObsClosed('uninstalling', UninstallSilent());
end;
