#define AppDir "{localappdata}\Programs\DittoRs-Quick"

[Setup]
AppId=DittoRs.Quick
AppName=DittoRs
AppVersion={#AppVersion}
AppPublisher=DittoRs
AppPublisherURL=https://github.com/maoxiao0314/DittoRs
AppSupportURL=https://github.com/maoxiao0314/DittoRs/issues
VersionInfoVersion={#AppVersion}
PrivilegesRequired=lowest
#if Arch == "arm64"
ArchitecturesAllowed=arm64
ArchitecturesInstallIn64BitMode=arm64
#else
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
#endif
DefaultDirName={#AppDir}
DisableWelcomePage=yes
DisableDirPage=yes
DisableProgramGroupPage=yes
DisableReadyPage=yes
DisableFinishedPage=yes
UsePreviousTasks=no
ShowLanguageDialog=no
CloseApplications=yes
RestartApplications=no
SetupIconFile=assets\dittors.ico
WizardSmallImageFile=assets\wizard.png
WizardSizePercent=100
UninstallDisplayIcon={app}\dittors.exe
Compression=zip/1
OutputDir=.
OutputBaseFilename=DittoRs-{#AppVersion}-windows-{#Arch}-setup

[Languages]
Name: "en"; MessagesFile: "compiler:Default.isl"
Name: "zh"; MessagesFile: "compiler:Languages\ChineseSimplified.isl"

[LangOptions]
zh.DialogFontName=Microsoft YaHei UI
zh.DialogFontSize=9

[Messages]
en.WizardSelectTasks=Install DittoRs
zh.WizardSelectTasks=安装 DittoRs
en.SelectTasksDesc=For this Windows account only
zh.SelectTasksDesc=仅为当前 Windows 账户安装
en.SelectTasksLabel2=Your history and settings stay in your profile, even after uninstalling.
zh.SelectTasksLabel2=历史记录和设置保存在当前账户下，卸载后仍会保留。
en.ButtonNext=&Install
zh.ButtonNext=安装(&I)

[CustomMessages]
en.HasMSI=DittoRs is installed with Windows Installer. To switch, quit DittoRs and uninstall the MSI in Settings > Apps first. Your history and settings are kept.
zh.HasMSI=检测到已安装的 DittoRs MSI 版。切换前，请先从托盘退出 DittoRs，在“设置 → 应用”中卸载旧版。历史和设置会保留。
en.Occupied=This folder belongs to another installation. Quit and remove that installation first.
zh.Occupied=此目录中已有其他安装。请先退出并移除该安装。
en.Newer=You already have a newer version of DittoRs.
zh.Newer=已安装的 DittoRs 版本更高。
en.Startup=Start DittoRs when I sign in
zh.Startup=登录时启动 DittoRs
en.Launch=Open DittoRs after installation
zh.Launch=安装完成后打开 DittoRs

[Tasks]
Name: "desktopicon"; Description: "{cm:CreateDesktopIcon}"; Flags: unchecked
Name: "autostart"; Description: "{cm:Startup}"; Flags: unchecked; Check: CanManageStartup
Name: "launch"; Description: "{cm:Launch}"

[Files]
Source: "dittors.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "dittors-cli.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "LICENSE"; DestDir: "{app}"
Source: "README.md"; DestDir: "{app}"
Source: "README_zh.md"; DestDir: "{app}"
Source: "CHANGELOG.md"; DestDir: "{app}"
Source: "docs\windows-config.example.toml"; DestDir: "{app}\docs"

[Icons]
Name: "{userprograms}\DittoRs"; Filename: "{app}\dittors.exe"; Flags: uninsneveruninstall; Check: not FileExists(ExpandConstant('{userprograms}\DittoRs.lnk'))
Name: "{userdesktop}\DittoRs"; Filename: "{app}\dittors.exe"; Flags: uninsneveruninstall; Tasks: desktopicon; Check: not FileExists(ExpandConstant('{userdesktop}\DittoRs.lnk'))

[Registry]
Root: HKCU; Subkey: "Software\Microsoft\Windows\CurrentVersion\Run"; ValueType: string; ValueName: "DittoRs"; ValueData: """{app}\dittors.exe"""; Tasks: autostart; Flags: createvalueifdoesntexist

[Run]
Filename: "{app}\dittors.exe"; Tasks: launch; Flags: nowait skipifsilent

[Code]
const
  RunKey = 'Software\Microsoft\Windows\CurrentVersion\Run';
  UninstallKey = 'Software\Microsoft\Windows\CurrentVersion\Uninstall\DittoRs.Quick_is1';
  DesktopLink = '{userdesktop}\DittoRs.lnk';

function OwnsShortcut(Path: String): Boolean;
var
  Shell, Link: Variant;
begin
  Result := False;
  if FileExists(ExpandConstant(Path)) then
    try
      Shell := CreateOleObject('WScript.Shell');
      Link := Shell.CreateShortcut(ExpandConstant(Path));
      Result := CompareText(Link.TargetPath, ExpandConstant('{#AppDir}\dittors.exe')) = 0;
    except
      Log('Cannot verify shortcut owner. Leaving the shortcut unchanged.');
    end;
end;

function OwnsStartup: Boolean;
var
  Command, Exe: String;
begin
  Exe := ExpandConstant('{#AppDir}\dittors.exe');
  Result := RegQueryStringValue(HKCU, RunKey, 'DittoRs', Command) and
    ((CompareText(Copy(Command + ' ', 1, Length(Exe) + 3), '"' + Exe + '" ') = 0)
      or (CompareText(Command, Exe) = 0));
end;

function CanManageStartup: Boolean;
begin
  Result := not RegValueExists(HKCU, RunKey, 'DittoRs') or OwnsStartup;
end;

function InitializeSetup: Boolean;
begin
  Result := not RegValueExists(HKCU64, 'Software\DittoRS', 'InstallDir');
  if not Result then
    SuppressibleMsgBox(CustomMessage('HasMSI'), mbError, MB_OK, IDOK);
end;

function PrepareToInstall(var NeedsRestart: Boolean): String;
var
  DisplayVersion: String;
  Previous, Incoming: Int64;
begin
  if (CompareText(ExpandConstant('{app}'), ExpandConstant('{#AppDir}')) <> 0)
      or FileExists(ExpandConstant('{app}\portable.flag')) then
    Result := CustomMessage('Occupied')
  else if RegQueryStringValue(HKCU64, UninstallKey, 'DisplayVersion', DisplayVersion) then begin
    if StrToVersion(DisplayVersion, Previous) and StrToVersion('{#AppVersion}', Incoming)
        and (ComparePackedVersion(Previous, Incoming) > 0) then
      Result := CustomMessage('Newer');
  end else if FileExists(ExpandConstant('{#AppDir}\dittors.exe'))
      or FileExists(ExpandConstant('{app}\dittors-cli.exe')) then
    Result := CustomMessage('Occupied');
end;

function TasksSpecified: Boolean;
var
  I: Integer;
begin
  Result := True;
  for I := 1 to ParamCount do
    if Pos('/TASKS=', Uppercase(ParamStr(I))) = 1 then Exit;
  Result := False;
end;

procedure CurPageChanged(CurPageID: Integer);
begin
  if (CurPageID <> wpSelectTasks) or TasksSpecified then Exit;
  if OwnsShortcut(DesktopLink) then WizardSelectTasks('desktopicon');
  if OwnsStartup then WizardSelectTasks('autostart');
end;

procedure CurStepChanged(CurStep: TSetupStep);
begin
  if (CurStep = ssPostInstall) and (not WizardSilent or TasksSpecified) then begin
    if not WizardIsTaskSelected('autostart') and OwnsStartup then RegDeleteValue(HKCU, RunKey, 'DittoRs');
    if not WizardIsTaskSelected('desktopicon') and OwnsShortcut(DesktopLink) then DeleteFile(ExpandConstant(DesktopLink));
  end;
end;

procedure CurUninstallStepChanged(CurUninstallStep: TUninstallStep);
begin
  if CurUninstallStep = usUninstall then begin
    if OwnsStartup then RegDeleteValue(HKCU, RunKey, 'DittoRs');
    if OwnsShortcut(DesktopLink) then DeleteFile(ExpandConstant(DesktopLink));
    if OwnsShortcut('{userprograms}\DittoRs.lnk') then DeleteFile(ExpandConstant('{userprograms}\DittoRs.lnk'));
  end;
end;
