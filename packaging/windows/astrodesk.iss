; Installer di AstroDesk per Windows (Inno Setup 6.3 o successivo).
; Dalla radice del progetto, dopo "cargo build --release":
;   ISCC /DAppVersion=1.3.0 packaging\windows\astrodesk.iss
; Installazione silenziosa per tutti: setup.exe /VERYSILENT /ALLUSERS /TASKS="service,autostart"

#ifndef AppVersion
  #error Manca la versione: ISCC /DAppVersion=x.y.z
#endif
#ifndef SourceExe
  #define SourceExe "..\..\target\release\astrodesk.exe"
#endif

[Setup]
; Non cambiare mai l'AppId: serve a riconoscere gli aggiornamenti
AppId={{8F3C2A71-5B9E-4D0A-9C64-2E1F7B8A4D35}
AppName=AstroDesk
AppVersion={#AppVersion}
AppVerName=AstroDesk {#AppVersion}
AppPublisher=astroplanet04
AppPublisherURL=https://github.com/astroplanet04/AstroDesk
AppSupportURL=https://github.com/astroplanet04/AstroDesk/issues
VersionInfoVersion={#AppVersion}
; Di norma solo per l'utente corrente, senza amministratore; a scelta per tutti
PrivilegesRequired=lowest
PrivilegesRequiredOverridesAllowed=dialog commandline
; {autopf}: %LOCALAPPDATA%\Programs per l'utente, Program Files per tutti
DefaultDirName={autopf}\AstroDesk
DisableProgramGroupPage=yes
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
MinVersion=10.0
SetupIconFile=..\..\crates\app\assets\icon.ico
UninstallDisplayIcon={app}\AstroDesk.exe
UninstallDisplayName=AstroDesk
OutputDir=..\..\dist
OutputBaseFilename=AstroDesk-windows-x86_64-setup
Compression=lzma2/max
SolidCompression=yes
; Tema chiaro o scuro come Windows (da Inno Setup 6.6)
#if Ver >= 0x06060000
WizardStyle=modern dynamic
#else
WizardStyle=modern
#endif
ShowLanguageDialog=no
; La chiusura di AstroDesk la fa il codice in fondo
CloseApplications=no

[Languages]
Name: "it"; MessagesFile: "compiler:Languages\Italian.isl"
Name: "en"; MessagesFile: "compiler:Default.isl"

[CustomMessages]
it.Autostart=Avvia con Windows
en.Autostart=Start with Windows
it.Service=Installa il servizio per l'accesso non presidiato
en.Service=Install the service for unattended access
it.ServiceFailed=Il servizio non è stato installato. AstroDesk funziona comunque.
en.ServiceFailed=The service could not be installed. AstroDesk still works.

[Tasks]
Name: "desktopicon"; Description: "{cm:CreateDesktopIcon}"; GroupDescription: "{cm:AdditionalIcons}"; Flags: unchecked
Name: "autostart"; Description: "{cm:Autostart}"; Flags: unchecked
Name: "service"; Description: "{cm:Service}"; Flags: unchecked; Check: IsAdminInstallMode

[Files]
Source: "{#SourceExe}"; DestDir: "{app}"; DestName: "AstroDesk.exe"; Flags: ignoreversion
Source: "..\..\LICENSE"; DestDir: "{app}"; DestName: "LICENSE.txt"; Flags: ignoreversion
Source: "..\..\dist\THIRD_PARTY_LICENSES.txt"; DestDir: "{app}"; Flags: ignoreversion skipifsourcedoesntexist

[Icons]
Name: "{autoprograms}\AstroDesk"; Filename: "{app}\AstroDesk.exe"
Name: "{autodesktop}\AstroDesk"; Filename: "{app}\AstroDesk.exe"; Tasks: desktopicon

[Run]
; Stessa voce che scrive l'app dalle Impostazioni, nel profilo di chi ha avviato il setup
Filename: "{sys}\reg.exe"; Parameters: "add HKCU\Software\Microsoft\Windows\CurrentVersion\Run /v AstroDesk /d ""\""{app}\AstroDesk.exe\"" --background"" /f"; Flags: runhidden runasoriginaluser; Tasks: autostart
Filename: "{app}\AstroDesk.exe"; Description: "{cm:LaunchProgram,AstroDesk}"; Flags: nowait postinstall skipifsilent

[UninstallDelete]
; Resto dell'aggiornamento automatico dell'app
Type: files; Name: "{app}\AstroDesk.exe.old"

[Code]
const
  RunKey = 'Software\Microsoft\Windows\CurrentVersion\Run';
  ServicesKey = 'SYSTEM\CurrentControlSet\Services';

var
  StoppedServices: TArrayOfString;

function InstalledExe: String;
begin
  Result := ExpandConstant('{app}\AstroDesk.exe');
end;

{ Chiude solo le copie avviate da quel percorso: versioni portatili e di prova non si toccano }
procedure CloseAstroDesk(Exe: String);
var
  Path, Script: String;
  ResultCode: Integer;
begin
  Path := Exe;
  StringChangeEx(Path, '''', '''''', True);
  Script := '$q = Get-Process -Name AstroDesk -ErrorAction SilentlyContinue | Where-Object { $_.Path -eq ''' + Path + ''' }; ' +
    'if ($q) { $q | ForEach-Object { [void]$_.CloseMainWindow() }; ' +
    '$q | Wait-Process -Timeout 3 -ErrorAction SilentlyContinue; ' +
    '$q | Stop-Process -Force -ErrorAction SilentlyContinue; ' +
    '$q | Wait-Process -Timeout 10 -ErrorAction SilentlyContinue }';
  Exec(ExpandConstant('{sys}\WindowsPowerShell\v1.0\powershell.exe'),
    '-NoProfile -NonInteractive -Command "' + Script + '"', '', SW_HIDE, ewWaitUntilTerminated, ResultCode);
end;

{ Servizi di Windows che lanciano questo exe, qualunque nome abbiano }
function FindServices(Exe: String): TArrayOfString;
var
  Names: TArrayOfString;
  Image: String;
  I, N: Integer;
begin
  SetArrayLength(Result, 0);
  if not RegGetSubkeyNames(HKLM, ServicesKey, Names) then
    exit;
  for I := 0 to GetArrayLength(Names) - 1 do
    if RegQueryStringValue(HKLM, ServicesKey + '\' + Names[I], 'ImagePath', Image) then
      if Pos(Lowercase(Exe), Lowercase(Image)) > 0 then
      begin
        N := GetArrayLength(Result);
        SetArrayLength(Result, N + 1);
        Result[N] := Names[I];
      end;
end;

{ Ferma i servizi e restituisce solo quelli che erano davvero attivi }
function StopServices(Exe: String): TArrayOfString;
var
  Found: TArrayOfString;
  I, N, ResultCode: Integer;
begin
  SetArrayLength(Result, 0);
  Found := FindServices(Exe);
  for I := 0 to GetArrayLength(Found) - 1 do
    if Exec(ExpandConstant('{sys}\net.exe'), 'stop "' + Found[I] + '" /y', '', SW_HIDE, ewWaitUntilTerminated, ResultCode) then
      if ResultCode = 0 then
      begin
        N := GetArrayLength(Result);
        SetArrayLength(Result, N + 1);
        Result[N] := Found[I];
      end;
end;

{ Riavvia i servizi fermati, anche se l'installazione è andata male }
procedure StartStoppedServices;
var
  I, ResultCode: Integer;
begin
  for I := 0 to GetArrayLength(StoppedServices) - 1 do
    Exec(ExpandConstant('{sys}\net.exe'), 'start "' + StoppedServices[I] + '"', '', SW_HIDE, ewWaitUntilTerminated, ResultCode);
  SetArrayLength(StoppedServices, 0);
end;

function IsOurAutostart(Root: Integer; Key, Exe: String): Boolean;
var
  Value: String;
begin
  Result := False;
  if RegQueryStringValue(Root, Key, 'AstroDesk', Value) then
    Result := Pos(Lowercase(Exe), Lowercase(Value)) > 0;
end;

{ Toglie l'avvio automatico solo se punta alla copia installata; per tutti: ogni utente connesso }
procedure RemoveAutostart(Exe: String);
var
  Users: TArrayOfString;
  I: Integer;
begin
  if IsOurAutostart(HKCU, RunKey, Exe) then
    RegDeleteValue(HKCU, RunKey, 'AstroDesk');
  if IsAdminInstallMode and RegGetSubkeyNames(HKU, '', Users) then
    for I := 0 to GetArrayLength(Users) - 1 do
      if IsOurAutostart(HKU, Users[I] + '\' + RunKey, Exe) then
        RegDeleteValue(HKU, Users[I] + '\' + RunKey, 'AstroDesk');
end;

{ Aggiornamento: se l'avvio automatico è stato spento dall'app, non va riacceso da solo }
procedure CurPageChanged(CurPageID: Integer);
begin
  if (CurPageID = wpSelectTasks) and not WizardSilent then
    if FileExists(InstalledExe) and not IsOurAutostart(HKCU, RunKey, InstalledExe) then
      WizardSelectTasks('!autostart');
end;

function PrepareToInstall(var NeedsRestart: Boolean): String;
begin
  if IsAdminInstallMode then
    StoppedServices := StopServices(InstalledExe);
  CloseAstroDesk(InstalledExe);
  Result := '';
end;

procedure CurStepChanged(CurStep: TSetupStep);
var
  ResultCode: Integer;
  Ok: Boolean;
begin
  if CurStep <> ssPostInstall then
    exit;
  if WizardIsTaskSelected('service') then
  begin
    Ok := Exec(InstalledExe, '--install-service', '', SW_SHOWNORMAL, ewWaitUntilTerminated, ResultCode);
    if not Ok or (ResultCode <> 0) then
      SuppressibleMsgBox(CustomMessage('ServiceFailed'), mbError, MB_OK, IDOK);
  end;
  StartStoppedServices;
end;

procedure DeinitializeSetup;
begin
  StartStoppedServices;
end;

procedure CurUninstallStepChanged(CurUninstallStep: TUninstallStep);
var
  Exe: String;
  ResultCode: Integer;
begin
  if CurUninstallStep <> usUninstall then
    exit;
  Exe := InstalledExe;
  if IsAdminInstallMode then
  begin
    StopServices(Exe);
    CloseAstroDesk(Exe);
    Exec(Exe, '--uninstall-service', '', SW_SHOWNORMAL, ewWaitUntilTerminated, ResultCode);
  end
  else if GetArrayLength(FindServices(Exe)) > 0 then
    { Servizio aggiunto dall'app a un'installazione per utente: qui serve l'amministratore }
    ShellExec('runas', Exe, '--uninstall-service', '', SW_SHOWNORMAL, ewWaitUntilTerminated, ResultCode);
  CloseAstroDesk(Exe);
  RemoveAutostart(Exe);
end;
