; Foxy's Windows setup program (Inno Setup 7). Per-machine, to Program Files\Foxy, as administrator: the same layout as
; packaging/dev-install.ps1, plus an uninstaller. Built by packaging/make-setup.ps1:
;   ISCC.exe /DVersion=<version> /DSrc=<folder with the exes, DLLs and geo\> /DRepo=<repo root> /O<output> foxy.iss
; Silent: foxy-setup-<version>-win-x64.exe /VERYSILENT /SUPPRESSMSGBOXES (what foxy-updater runs).

#ifndef Version
  #error Pass /DVersion=<version>
#endif

[Setup]
AppId={{6F0C4A1E-8D0B-4C39-9F2E-F0C5A7E1F0C5}
AppName=Foxy
AppVersion={#Version}
AppVerName=Foxy {#Version}
AppPublisher=Foxynet
AppPublisherURL=https://github.com/foxynetapp/desktop
AppSupportURL=https://github.com/foxynetapp/desktop/issues
DefaultDirName={autopf}\Foxy
; fixed: uninstall removes the whole folder
DisableDirPage=yes
DisableProgramGroupPage=yes
DisableWelcomePage=no
InfoBeforeFile={#Repo}\packaging\windows\system-changes.txt
PrivilegesRequired=admin
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
MinVersion=10.0.17763
ChangesEnvironment=yes
; the service and the app are stopped by PrepareToInstall
CloseApplications=no
OutputBaseFilename=foxy-setup-{#Version}-win-x64
#ifdef Icon
SetupIconFile={#Icon}
#endif
UninstallDisplayIcon={app}\foxy.exe
UninstallDisplayName=Foxy
Compression=lzma2/max
SolidCompression=yes
WizardStyle=modern
SetupLogging=yes

[Messages]
WelcomeLabel2=This will install Foxy {#Version} on your computer.%n%nFoxy installs a Windows service (FoxyService) that runs as SYSTEM, a network driver, and Windows Firewall and filtering rules. The next page lists every change.

[Tasks]
Name: path; Description: "Add foxyctl (the command-line tool) to the system PATH"
Name: desktopicon; Description: "{cm:CreateDesktopIcon}"; GroupDescription: "{cm:AdditionalIcons}"; Flags: unchecked

[Dirs]
Name: "{app}\logs"

[Files]
Source: "{#Src}\foxy.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#Src}\foxyctl.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#Src}\foxy-service.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#Src}\foxy-probe.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#Src}\foxy-updater.exe"; DestDir: "{app}"; Flags: ignoreversion
; the engine library (Xray, sing-box, amneziawg-go)
Source: "{#Src}\*.dll"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#Src}\geo\*.dat"; DestDir: "{app}\geo"; Flags: ignoreversion
Source: "{#Repo}\LICENSE"; DestDir: "{app}"; DestName: "LICENSE.txt"; Flags: ignoreversion
Source: "{#Repo}\crates\app\assets\notices.txt"; DestDir: "{app}"; DestName: "THIRD-PARTY-NOTICES.txt"; Flags: ignoreversion

[Icons]
Name: "{autoprograms}\Foxy"; Filename: "{app}\foxy.exe"
Name: "{autodesktop}\Foxy"; Filename: "{app}\foxy.exe"; Tasks: desktopicon

[Registry]
Root: HKLM; Subkey: "SYSTEM\CurrentControlSet\Control\Session Manager\Environment"; ValueType: expandsz; ValueName: "Path"; ValueData: "{olddata};{app}"; Tasks: path; Check: NotOnPath

[Run]
; the logs folder: SYSTEM and Administrators only (the service grants read to the accounts that run Foxy)
Filename: "{sys}\icacls.exe"; Parameters: """{app}\logs"" /inheritance:r /grant:r *S-1-5-18:(OI)(CI)F *S-1-5-32-544:(OI)(CI)F"; Flags: runhidden waituntilterminated
; registers and starts FoxyService; on an upgrade, starts it again
Filename: "{app}\foxy-service.exe"; Parameters: "install"; Flags: runhidden waituntilterminated
Filename: "{app}\foxy.exe"; Description: "{cm:LaunchProgram,Foxy}"; Flags: postinstall nowait skipifsilent runasoriginaluser
; a silent upgrade starts the app it closed, which reconnects through the held kill-switch block (the in-app updater
; passes /NOLAUNCH=1: it starts the app itself)
Filename: "{app}\foxy.exe"; Flags: nowait runasoriginaluser; Check: RelaunchAfterSilentUpgrade

[UninstallDelete]
; what the service and the engines wrote: logs, downloaded geo files, assets, the RAS phonebook
Type: filesandordirs; Name: "{app}"
Type: filesandordirs; Name: "{commonappdata}\Foxy"

[Code]
const
  EnvKey = 'SYSTEM\CurrentControlSet\Control\Session Manager\Environment';

var
  RemoveUserData, AppWasRunning: Boolean;

function Run(const Exe, Params: String): Integer;
begin
  if not Exec(Exe, Params, '', SW_HIDE, ewWaitUntilTerminated, Result) then
    Result := -1;
end;

{ Path entries compared without a trailing backslash, case-insensitively }
function OnPath(const Path, Dir: String): Boolean;
begin
  Result := Pos(';' + Uppercase(RemoveBackslashUnlessRoot(Dir)) + ';', ';' + Uppercase(Path) + ';') > 0;
end;

function NotOnPath: Boolean;
var
  Path: String;
begin
  if not RegQueryStringValue(HKLM, EnvKey, 'Path', Path) then
    Path := '';
  Result := not OnPath(Path, ExpandConstant('{app}'));
end;

procedure RemoveFromPath(const Dir: String);
var
  Path, Entry, Rest, Kept: String;
  P: Integer;
begin
  if not RegQueryStringValue(HKLM, EnvKey, 'Path', Path) then
    exit;
  Rest := Path;
  Kept := '';
  while Rest <> '' do
  begin
    P := Pos(';', Rest);
    if P = 0 then
    begin
      Entry := Rest;
      Rest := '';
    end else
    begin
      Entry := Copy(Rest, 1, P - 1);
      Delete(Rest, 1, P);
    end;
    if (Entry <> '') and (CompareText(RemoveBackslashUnlessRoot(Entry), RemoveBackslashUnlessRoot(Dir)) <> 0) then
    begin
      if Kept <> '' then
        Kept := Kept + ';';
      Kept := Kept + Entry;
    end;
  end;
  if Kept <> Path then
    RegWriteExpandStringValue(HKLM, EnvKey, 'Path', Kept);
end;

{ Stops what runs from the install folder, so an upgrade can replace it. Control code 129 first: that stop keeps
  the kill switch's block (if on), so nothing leaks until the new version reconnects; the service started again
  after the copy reports it. }
procedure StopFoxy;
begin
  Run(ExpandConstant('{sys}\sc.exe'), 'control FoxyService 129');
  Run(ExpandConstant('{sys}\net.exe'), 'stop FoxyService /y');
  { taskkill: 0 when it ended something }
  AppWasRunning := Run(ExpandConstant('{sys}\taskkill.exe'), '/F /IM foxy.exe') = 0;
  Run(ExpandConstant('{sys}\taskkill.exe'), '/F /IM foxy-probe.exe /IM foxyctl.exe');
  Sleep(1000);
end;

function RelaunchAfterSilentUpgrade: Boolean;
begin
  Result := WizardSilent and AppWasRunning and (ExpandConstant('{param:NOLAUNCH|0}') <> '1');
end;

function PrepareToInstall(var NeedsRestart: Boolean): String;
begin
  StopFoxy;
  Result := '';
end;

procedure CurUninstallStepChanged(CurUninstallStep: TUninstallStep);
var
  Code: Integer;
begin
  if CurUninstallStep = usUninstall then
  begin
    { after Uninstall's own "Are you sure"; /SUPPRESSMSGBOXES answers No }
    RemoveUserData := SuppressibleMsgBox('Also remove your Foxy servers, settings and logs (the Foxy folder in your AppData\Local)?' + #13#10#13#10 + 'Choose No to keep them for a later install.', mbConfirmation, MB_YESNO or MB_DEFBUTTON2, IDNO) = IDYES;
    Run(ExpandConstant('{sys}\taskkill.exe'), '/F /IM foxy.exe /IM foxy-probe.exe /IM foxyctl.exe');
    { the service, the kill switch's filtering rules and the tunnel's firewall rule }
    Code := Run(ExpandConstant('{app}\foxy-service.exe'), 'uninstall');
    if Code <> 0 then
      SuppressibleMsgBox('Removing the Foxy service failed (code ' + IntToStr(Code) + '). Run "foxy-service.exe uninstall" as administrator from the Foxy folder before deleting it.', mbError, MB_OK, IDOK);
    { the folder of the user signed in to this session, not the elevated account's: an administrator may have
      approved this uninstall for a standard user }
    if RemoveUserData and (Run(ExpandConstant('{app}\foxy-service.exe'), 'remove-user-data') <> 0) then
      SuppressibleMsgBox('Foxy couldn''t tell whose settings to remove, so it left them. They are in the Foxy folder in AppData\Local of the account that used Foxy; delete it there if you want them gone.', mbInformation, MB_OK, IDOK);
    RemoveFromPath(ExpandConstant('{app}'));
  end;
end;
