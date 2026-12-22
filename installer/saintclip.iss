; Inno Setup script for saintclip.
; Build with scripts\build-installer.ps1: saintclip-<Version>-setup.exe
;
; Per-user installation without admin rights into %LOCALAPPDATA%\Programs\saintclip.
; Settings (%APPDATA%\saintclip\config.json) and clips (Videos\saintclip)
; are never touched by the installer or the uninstaller.

#ifndef AppVersion
  #define AppVersion "0.1.1"
#endif

#define AppName "saintclip"
#define AppExe "saintclip.exe"
#define AppPublisher "saintclip"
#define AppURL "https://github.com/renderdrx-cmd/saintclip"

[Setup]
AppId={{B7E4C1A2-9D3F-4E65-8C2A-5F1D0A6B3E77}
AppName={#AppName}
AppVersion={#AppVersion}
AppVerName={#AppName} {#AppVersion}
AppPublisher={#AppPublisher}
AppPublisherURL={#AppURL}
AppSupportURL={#AppURL}
DefaultDirName={localappdata}\Programs\{#AppName}
DefaultGroupName={#AppName}
DisableDirPage=yes
DisableProgramGroupPage=yes
PrivilegesRequired=lowest
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
OutputDir=..\dist
OutputBaseFilename=saintclip-{#AppVersion}-setup
SetupIconFile=..\assets\saintclip.ico
UninstallDisplayIcon={app}\{#AppExe}
UninstallDisplayName={#AppName}
Compression=lzma2
SolidCompression=yes
WizardStyle=modern
AppMutex=saintclip-single
CloseApplications=yes
CloseApplicationsFilter=saintclip.exe
RestartApplications=no
MinVersion=10.0
LanguageDetectionMethod=uilanguage

[Languages]
Name: "english"; MessagesFile: "compiler:Default.isl"

[Tasks]
Name: "desktopicon"; Description: "Create a desktop shortcut"; GroupDescription: "Additional shortcuts:"; Flags: unchecked
Name: "autostart"; Description: "Start in the tray when Windows starts (hotkeys F9/F10, F11 screenshot, F12 long recording, F8 bookmark are ready)"; GroupDescription: "Startup behavior:"; Flags: checkedonce

[Files]
Source: "..\target\release\{#AppExe}"; DestDir: "{app}"; Flags: ignoreversion

[Icons]
Name: "{autoprograms}\{#AppName}"; Filename: "{app}\{#AppExe}"; IconFilename: "{app}\{#AppExe}"
Name: "{autodesktop}\{#AppName}"; Filename: "{app}\{#AppExe}"; IconFilename: "{app}\{#AppExe}"; Tasks: desktopicon

[Run]
Filename: "{app}\{#AppExe}"; Description: "Start {#AppName}"; Flags: nowait postinstall skipifsilent
Filename: "{app}\{#AppExe}"; Parameters: "--tray"; Flags: nowait; Check: RestartInTray
Filename: "{app}\{#AppExe}"; Flags: nowait; Check: RestartNormal

[Code]
const
  RunKey = 'Software\Microsoft\Windows\CurrentVersion\Run';
  RunValue = 'saintclip';

var
  PrevAutostart: Boolean;

// Update started by the app itself (`/AUTOUPDATE=1`): start the app again
// after the silent install. `/TRAY=1` restarts it hidden in the tray.
function IsAutoUpdate(): Boolean;
begin
  Result := ExpandConstant('{param:AUTOUPDATE|0}') = '1';
end;

function RestartInTray(): Boolean;
begin
  Result := IsAutoUpdate() and (ExpandConstant('{param:TRAY|0}') = '1');
end;

function RestartNormal(): Boolean;
begin
  Result := IsAutoUpdate() and (ExpandConstant('{param:TRAY|0}') <> '1');
end;

// Ask the running saintclip to exit through its normal tray exit path.
// Never wait for that helper process: old versions do not know --exit and
// would start the app instead. After a short wait, fall back to taskkill if
// the app is still running. Works for silent and normal installs.
procedure CloseRunningSaintclip();
var
  Exe: String;
  Taskkill: String;
  ResultCode: Integer;
begin
  Exe := ExpandConstant('{localappdata}\Programs\{#AppName}\{#AppExe}');
  if FileExists(Exe) then
  begin
    Exec(Exe, '--exit', '', SW_HIDE, ewNoWait, ResultCode);
    Sleep(2000);
    // Current session mutex plus the old 0.1.0 mutex name.
    if CheckForMutexes('saintclip-single,Local\saintclip-single-instance') then
    begin
      Taskkill := ExpandConstant('{sys}\taskkill.exe');
      Exec(Taskkill, '/IM saintclip.exe /F', '', SW_HIDE, ewWaitUntilTerminated, ResultCode);
      Sleep(750);
    end;
  end;
end;

// Remember the previous autostart state at the very beginning (before an old
// version is uninstalled). The old uninstaller removes the Run entry.
function InitializeSetup(): Boolean;
var
  Existing: String;
begin
  PrevAutostart := RegQueryStringValue(HKEY_CURRENT_USER, RunKey, RunValue, Existing)
    and (Existing <> '');
  CloseRunningSaintclip();
  Result := True;
end;

function PrepareToInstall(var NeedsRestart: Boolean): String;
begin
  CloseRunningSaintclip();
  Result := '';
end;

// Set or delete the autostart entry (HKCU, no admin) according to the task.
// After an update autostart stays on when it was on before.
procedure CurStepChanged(CurStep: TSetupStep);
begin
  if CurStep = ssPostInstall then
  begin
    if WizardIsTaskSelected('autostart') or PrevAutostart then
      RegWriteStringValue(HKEY_CURRENT_USER, RunKey, RunValue,
        '"' + ExpandConstant('{app}\saintclip.exe') + '" --tray')
    else
      RegDeleteValue(HKEY_CURRENT_USER, RunKey, RunValue);
  end;
end;

// Uninstall: remove the autostart entry; config and clips stay.
function InitializeUninstall(): Boolean;
begin
  RegDeleteValue(HKEY_CURRENT_USER, RunKey, RunValue);
  if not UninstallSilent then
    MsgBox('saintclip is being uninstalled.' + #13#10 + #13#10 +
      'Your settings, favorites and logs (%APPDATA%\saintclip) as well as your clips ' +
      'and screenshots (%USERPROFILE%\Videos\saintclip) are kept.',
      mbInformation, MB_OK);
  Result := True;
end;
