; Inno Setup script for saintclip.
; Build with scripts\build-installer.ps1: saintclip-<Version>-setup.exe
;
; Per-user installation without admin rights into %LOCALAPPDATA%\Programs\saintclip.
; Settings (%APPDATA%\saintclip\config.json) and clips (Videos\saintclip)
; are never touched by the installer or the uninstaller.

#ifndef AppVersion
  #define AppVersion "0.1.0"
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
CloseApplications=yes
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

[Code]
const
  RunKey = 'Software\Microsoft\Windows\CurrentVersion\Run';
  RunValue = 'saintclip';

var
  PrevAutostart: Boolean;

// Remember the previous autostart state at the very beginning (before an old
// version is uninstalled). The old uninstaller removes the Run entry.
function InitializeSetup(): Boolean;
var
  Existing: String;
begin
  PrevAutostart := RegQueryStringValue(HKEY_CURRENT_USER, RunKey, RunValue, Existing)
    and (Existing <> '');
  Result := True;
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
