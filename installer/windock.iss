; WinDock installer (Inno Setup 6). Build:
;   cargo build --release
;   ISCC.exe installer\windock.iss          -> target\dist\WinDock-Setup-<version>.exe
;
; Installs per user (no administrator rights needed) into %LOCALAPPDATA%\Programs\WinDock.
; Uninstalling quits WinDock (which brings the Windows taskbar back) and removes its
; start-with-Windows entries; settings in %APPDATA%\WinDock are kept unless the user asks.

#define AppName "WinDock"
#define AppVersion "0.1.0"
#define AppPublisher "WinDock contributors"
#define AppURL "https://github.com/sinanpha/windock"
#define AppExe "windock.exe"

[Setup]
AppId={{6C1F3E2A-9B47-4D8E-A2B5-57D0C3E1F4A9}
AppName={#AppName}
AppVersion={#AppVersion}
AppVerName={#AppName} {#AppVersion}
AppPublisher={#AppPublisher}
AppPublisherURL={#AppURL}
AppSupportURL={#AppURL}/issues
AppUpdatesURL={#AppURL}/releases
DefaultDirName={localappdata}\Programs\{#AppName}
DisableDirPage=auto
DisableProgramGroupPage=yes
PrivilegesRequired=lowest
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
MinVersion=10.0.22000
OutputDir=..\target\dist
OutputBaseFilename=WinDock-Setup-{#AppVersion}
UninstallDisplayIcon={app}\{#AppExe}
UninstallDisplayName={#AppName}
Compression=lzma2/max
SolidCompression=yes
WizardStyle=modern
CloseApplications=no
VersionInfoVersion={#AppVersion}
VersionInfoDescription={#AppName} Setup - macOS-style Dock and Menu Bar for Windows 11

[Languages]
Name: "en"; MessagesFile: "compiler:Default.isl"
Name: "ko"; MessagesFile: "compiler:Languages\Korean.isl"

[CustomMessages]
en.AutoStart=Start WinDock when I sign in to Windows
ko.AutoStart=Windows에 로그인할 때 WinDock 시작
en.Launch=Start WinDock now
ko.Launch=지금 WinDock 시작
en.RemoveSettings=Also delete your WinDock settings (pinned apps, tray layout)?
ko.RemoveSettings=WinDock 설정(고정된 앱, 트레이 배치)도 삭제할까요?

[Tasks]
Name: "autostart"; Description: "{cm:AutoStart}"

[Files]
Source: "..\target\release\{#AppExe}"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\LICENSE"; DestDir: "{app}"; Flags: ignoreversion skipifsourcedoesntexist

[Icons]
; same path and name as WinDock's own "Start menu shortcut" setting, so the two agree
Name: "{userprograms}\{#AppName}"; Filename: "{app}\{#AppExe}"

[Registry]
Root: HKCU; Subkey: "Software\Microsoft\Windows\CurrentVersion\Run"; ValueType: string; ValueName: "WinDock"; ValueData: """{app}\{#AppExe}"""; Tasks: autostart; Flags: uninsdeletevalue

[Run]
Filename: "{app}\{#AppExe}"; Description: "{cm:Launch}"; Flags: nowait postinstall skipifsilent

[UninstallRun]
Filename: "{app}\{#AppExe}"; Parameters: "--quit"; Flags: runhidden waituntilterminated; RunOnceId: "QuitWinDock"

[Code]
const
  RunKey = 'Software\Microsoft\Windows\CurrentVersion\Run';

{ True when WinDock's administrator start-up task runs this copy (not another one, such as a
  developer build). Reads the task's program with PowerShell, since schtasks prints UTF-16 XML. }
function TaskIsOurs(): Boolean;
var
  Code: Integer;
  Tmp: String;
  Lines: TArrayOfString;
begin
  Result := False;
  Tmp := AddBackslash(GetTempDir()) + 'windock-task.txt';
  if Exec('powershell.exe',
      '-NoProfile -NonInteractive -Command "try { (Get-ScheduledTask -TaskName WinDock -ErrorAction Stop).Actions[0].Execute | Set-Content -Encoding UTF8 -LiteralPath ''' + Tmp + ''' } catch { exit 1 }"',
      '', SW_HIDE, ewWaitUntilTerminated, Code) and (Code = 0) and LoadStringsFromFile(Tmp, Lines) and (GetArrayLength(Lines) > 0) then
    Result := CompareText(RemoveQuotes(Trim(Lines[0])), ExpandConstant('{app}\{#AppExe}')) = 0;
end;

{ Quit a running WinDock before files are replaced (it restores the Windows taskbar). }
function PrepareToInstall(var NeedsRestart: Boolean): String;
var
  Code: Integer;
  Exe: String;
begin
  Result := '';
  Exe := ExpandConstant('{app}\{#AppExe}');
  if FileExists(Exe) then
  begin
    Exec(Exe, '--quit', '', SW_HIDE, ewWaitUntilTerminated, Code);
    Sleep(1500);
  end;
end;

procedure CurUninstallStepChanged(CurUninstallStep: TUninstallStep);
var
  Code: Integer;
  Value: String;
begin
  if CurUninstallStep = usUninstall then
  begin
    { "Start with Windows" set from WinDock's own settings, when it starts this copy }
    if RegQueryStringValue(HKCU, RunKey, 'WinDock', Value) and
       (Pos(Lowercase(ExpandConstant('{app}\{#AppExe}')), Lowercase(Value)) > 0) then
      RegDeleteValue(HKCU, RunKey, 'WinDock');
    { the administrator start-up task needs administrator rights to delete: ask only for ours }
    if TaskIsOurs() then
      ShellExec('runas', ExpandConstant('{sys}\schtasks.exe'), '/Delete /TN WinDock /F', '', SW_HIDE, ewWaitUntilTerminated, Code);
  end;
  if CurUninstallStep = usPostUninstall then
  begin
    if DirExists(ExpandConstant('{userappdata}\WinDock')) and
       (SuppressibleMsgBox(CustomMessage('RemoveSettings'), mbConfirmation, MB_YESNO or MB_DEFBUTTON2, IDNO) = IDYES) then
      DelTree(ExpandConstant('{userappdata}\WinDock'), True, True, True);
  end;
end;
