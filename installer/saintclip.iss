; Inno Setup Skript fuer saintclip.
; Baut mit scripts\build-installer.ps1: saintclip-<Version>-setup.exe
;
; Per-User-Installation ohne Admin nach %LOCALAPPDATA%\Programs\saintclip.
; Einstellungen (%APPDATA%\saintclip\config.json) und Clips (Videos\saintclip)
; werden vom Installer und vom Deinstaller nicht angefasst.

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
Name: "german"; MessagesFile: "compiler:Languages\German.isl"
Name: "english"; MessagesFile: "compiler:Default.isl"

[Tasks]
Name: "desktopicon"; Description: "Desktop-Verknüpfung erstellen"; GroupDescription: "Zusätzliche Verknüpfungen:"; Flags: unchecked
Name: "autostart"; Description: "Beim Windows-Start im Tray starten (Hotkeys F9/F10, F11 Screenshot, F12 lange Aufnahme, F8 Lesezeichen sind bereit)"; GroupDescription: "Startverhalten:"; Flags: checkedonce

[Files]
Source: "..\target\release\{#AppExe}"; DestDir: "{app}"; Flags: ignoreversion

[Icons]
Name: "{autoprograms}\{#AppName}"; Filename: "{app}\{#AppExe}"; IconFilename: "{app}\{#AppExe}"
Name: "{autodesktop}\{#AppName}"; Filename: "{app}\{#AppExe}"; IconFilename: "{app}\{#AppExe}"; Tasks: desktopicon

[Run]
Filename: "{app}\{#AppExe}"; Description: "{#AppName} starten"; Flags: nowait postinstall skipifsilent

[Code]
const
  RunKey = 'Software\Microsoft\Windows\CurrentVersion\Run';
  RunValue = 'saintclip';

var
  PrevAutostart: Boolean;

// Ganz am Anfang (vor dem Deinstallieren einer alten Version) den bisherigen
// Autostart-Zustand merken. Der alte Deinstaller entfernt den Run-Eintrag.
function InitializeSetup(): Boolean;
var
  Existing: String;
begin
  PrevAutostart := RegQueryStringValue(HKEY_CURRENT_USER, RunKey, RunValue, Existing)
    and (Existing <> '');
  Result := True;
end;

// Autostart-Eintrag (HKCU, kein Admin) passend zur Aufgabe setzen oder loeschen.
// Nach einem Update bleibt Autostart an, wenn er vorher an war.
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

// Deinstallation: Autostart-Eintrag entfernen; Config und Clips bleiben liegen.
function InitializeUninstall(): Boolean;
begin
  RegDeleteValue(HKEY_CURRENT_USER, RunKey, RunValue);
  if not UninstallSilent then
    MsgBox('saintclip wird deinstalliert.' + #13#10 + #13#10 +
      'Ihre Einstellungen, Favoriten und Logs (%APPDATA%\saintclip) sowie Ihre Clips ' +
      'und Screenshots (%USERPROFILE%\Videos\saintclip) bleiben erhalten.',
      mbInformation, MB_OK);
  Result := True;
end;
