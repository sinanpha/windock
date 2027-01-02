; Glasspier installer (Inno Setup 6). Build:
;   cargo build --release
;   ISCC.exe installer\glasspier.iss          -> target\dist\Glasspier-Setup-<version>.exe
;
; Installs per user (no administrator rights needed) into %LOCALAPPDATA%\Programs\Glasspier.
; Uninstalling quits Glasspier (which brings the Windows taskbar back) and removes its
; start-with-Windows entries; settings in %APPDATA%\Glasspier are kept unless the user asks.

#define AppName "Glasspier"
#define AppVersion "0.2.0"
#define AppPublisher "Glasspier contributors"
#define AppURL "https://github.com/sinanpha/glasspier"
#define AppExe "glasspier.exe"

[Setup]
; The same as when this was called WinDock (until 0.1.7), so that it updates it, in its folder.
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
OutputBaseFilename=Glasspier-Setup-{#AppVersion}
UninstallDisplayIcon={app}\{#AppExe}
UninstallDisplayName={#AppName}
; What WinDock's setup noted for uninstalling would run windock.exe, which is gone: an error message.
UninstallLogMode=overwrite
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
en.AutoStart=Start Glasspier when I sign in to Windows
ko.AutoStart=Windows에 로그인할 때 Glasspier 시작
en.Launch=Start Glasspier now
ko.Launch=지금 Glasspier 시작
en.RemoveSettings=Also delete your Glasspier settings (pinned apps, tray layout)?
ko.RemoveSettings=Glasspier 설정(고정된 앱, 트레이 배치)도 삭제할까요?

[Tasks]
Name: "autostart"; Description: "{cm:AutoStart}"

[Dirs]
; (noted anew by every update, when the folder is there already)
Name: "{app}"; Flags: uninsalwaysuninstall

[Files]
Source: "..\target\release\{#AppExe}"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\LICENSE"; DestDir: "{app}"; Flags: ignoreversion skipifsourcedoesntexist

[InstallDelete]
Type: files; Name: "{app}\windock.exe"
Type: files; Name: "{userprograms}\WinDock.lnk"

[Icons]
; same path and name as Glasspier's own "Start menu shortcut" setting, so the two agree
Name: "{userprograms}\{#AppName}"; Filename: "{app}\{#AppExe}"

[Registry]
Root: HKCU; Subkey: "Software\Microsoft\Windows\CurrentVersion\Run"; ValueType: string; ValueName: "Glasspier"; ValueData: """{app}\{#AppExe}"""; Tasks: autostart; Flags: uninsdeletevalue

[Run]
Filename: "{app}\{#AppExe}"; Description: "{cm:Launch}"; Flags: nowait postinstall skipifsilent

[UninstallRun]
; (before anything is deleted; brings the taskbar back also when Glasspier was ended or crashed)
Filename: "{app}\{#AppExe}"; Parameters: "--quit"; Flags: runhidden waituntilterminated; RunOnceId: "QuitGlasspier"

[Code]
const
  RunKey = 'Software\Microsoft\Windows\CurrentVersion\Run';

{ True when the administrator start-up task Name runs the program Exe of this copy (not another
  one, such as a developer build). Reads the task's program with PowerShell, since schtasks prints
  UTF-16 XML. }
function TaskRuns(Name, Exe: String): Boolean;
var
  Code: Integer;
  Tmp: String;
  Lines: TArrayOfString;
begin
  Result := False;
  Tmp := AddBackslash(GetTempDir()) + 'glasspier-task.txt';
  DeleteFile(Tmp);
  if Exec('powershell.exe',
      '-NoProfile -NonInteractive -Command "try { (Get-ScheduledTask -TaskName ' + Name + ' -ErrorAction Stop).Actions[0].Execute | Set-Content -Encoding UTF8 -LiteralPath ''' + Tmp + ''' } catch { exit 1 }"',
      '', SW_HIDE, ewWaitUntilTerminated, Code) and (Code = 0) and LoadStringsFromFile(Tmp, Lines) and (GetArrayLength(Lines) > 0) then
    Result := CompareText(RemoveQuotes(Trim(Lines[0])), ExpandConstant('{app}\') + Exe) = 0;
  DeleteFile(Tmp);
end;

{ Quit what is running before files are replaced (it restores the Windows taskbar). }
function PrepareToInstall(var NeedsRestart: Boolean): String;
var
  Code: Integer;
  Exe: String;
begin
  Result := '';
  Exe := ExpandConstant('{app}\{#AppExe}');
  if not FileExists(Exe) then
    Exe := ExpandConstant('{app}\windock.exe');
  if FileExists(Exe) then
  begin
    Exec(Exe, '--quit', '', SW_HIDE, ewWaitUntilTerminated, Code);
    Sleep(1500);
  end;
end;

procedure CurStepChanged(CurStep: TSetupStep);
var
  Code: Integer;
  Exe: String;
begin
  { WinDock's administrator start-up task would start a program that is gone. To make ours needs
    administrator rights: without them it starts with normal rights, rather than not at all. }
  if (CurStep = ssPostInstall) and TaskRuns('WinDock', 'windock.exe') then
  begin
    Exe := ExpandConstant('{app}\{#AppExe}');
    if not (Exec(Exe, '--move-startup', '', SW_HIDE, ewWaitUntilTerminated, Code) and (Code = 0)) then
      RegWriteStringValue(HKCU, RunKey, 'Glasspier', '"' + Exe + '"');
  end;
end;

procedure DeleteStartUp(Name, Exe: String);
var
  Code: Integer;
  Value: String;
begin
  { "Start with Windows" set from the program's own settings, when it starts this copy }
  if RegQueryStringValue(HKCU, RunKey, Name, Value) and
     (Pos(Lowercase(ExpandConstant('{app}\') + Exe), Lowercase(Value)) > 0) then
    RegDeleteValue(HKCU, RunKey, Name);
  { the administrator start-up task needs administrator rights to delete: ask only for ours }
  if TaskRuns(Name, Exe) then
    ShellExec('runas', ExpandConstant('{sys}\schtasks.exe'), '/Delete /TN ' + Name + ' /F', '', SW_HIDE, ewWaitUntilTerminated, Code);
end;

procedure CurUninstallStepChanged(CurUninstallStep: TUninstallStep);
begin
  if CurUninstallStep = usUninstall then
  begin
    DeleteStartUp('Glasspier', '{#AppExe}');
    DeleteStartUp('WinDock', 'windock.exe');
  end;
  if CurUninstallStep = usPostUninstall then
  begin
    if DirExists(ExpandConstant('{userappdata}\Glasspier')) and
       (SuppressibleMsgBox(CustomMessage('RemoveSettings'), mbConfirmation, MB_YESNO or MB_DEFBUTTON2, IDNO) = IDYES) then
    begin
      DelTree(ExpandConstant('{userappdata}\Glasspier'), True, True, True);
      DelTree(ExpandConstant('{userappdata}\WinDock'), True, True, True);
    end;
  end;
end;
