; BBVoxi Windows 安装版（Inno Setup 6）
;
; 与便携版共用同一份 Rust 主程序（..\dist\BBVoxi.exe）、同一个版本号、同一个 GitHub Release。
; 默认按当前用户安装到 LocalAppData\Programs\BBVoxi（PrivilegesRequired=lowest，不需要管理员权限），
; 用户数据统一保存在 Roaming AppData\BBVoxi：安装、升级、卸载都不会删除或改写它。
; 安装时在 {app} 写入独立标记文件 BBVoxi.install（由 [Files] 跟踪，卸载时随程序文件自动删除），
; 程序据此识别自己是安装版并只下载 BBVoxi-Setup.exe 进行覆盖升级。

#ifndef AppVersion
  #define AppVersion "0.0.0"
#endif
; 中文界面语言文件（标准 Inno Setup 自带）；若 CI/本机安装缺该文件，可用 /DLangFile=compiler:Default.isl 回退
#ifndef LangFile
  #define LangFile "compiler:Languages\ChineseSimplified.isl"
#endif

#define AppName "BBVoxi"
#define AppPublisher "HaiSeaman"
#define AppExeName "BBVoxi.exe"
#define InstallMarkerName "BBVoxi.install"
#define SingleInstanceMutex "BBVoxi_SingleInstance"

[Setup]
AppId={{6E1B9F14-2C5D-4A87-9E33-8F0C6D2A7B51}
AppName={#AppName}
AppVersion={#AppVersion}
AppVerName={#AppName} {#AppVersion}
AppPublisher={#AppPublisher}
VersionInfoVersion={#AppVersion}
VersionInfoProductName={#AppName}
VersionInfoDescription={#AppName} Setup
DefaultDirName={localappdata}\Programs\{#AppName}
DefaultGroupName={#AppName}
DisableProgramGroupPage=yes
DisableDirPage=auto
PrivilegesRequired=lowest
OutputDir=..\dist
OutputBaseFilename=BBVoxi-Setup
SetupIconFile=..\assets\icon.ico
UninstallDisplayIcon={app}\{#AppExeName}
UninstallDisplayName={#AppName}
Compression=lzma2/max
SolidCompression=yes
WizardStyle=modern
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
; 旧进程的退出由程序自己的更新流程完成，安装程序在 InitializeSetup 里等旧进程真正退出
; 并释放单实例互斥量，不交给 Restart Manager 强行关闭（避免打断正在进行的录音/未保存改动）。
CloseApplications=no
RestartApplications=no

[Languages]
Name: "chinesesimplified"; MessagesFile: "{#LangFile}"

[Tasks]
Name: "desktopicon"; Description: "创建桌面快捷方式"; GroupDescription: "附加任务："; Flags: unchecked

[Files]
Source: "..\dist\{#AppExeName}"; DestDir: "{app}"; Flags: ignoreversion
; 安装版标记：随安装文件一起安装并进入卸载日志，卸载时自动删除
Source: "{#InstallMarkerName}"; DestDir: "{app}"; Flags: ignoreversion

[Icons]
Name: "{autoprograms}\{#AppName}\{#AppName}"; Filename: "{app}\{#AppExeName}"
Name: "{autodesktop}\{#AppName}"; Filename: "{app}\{#AppExeName}"; Tasks: desktopicon

[Run]
; 交互安装结束后的「启动 BBVoxi」勾选项（静默安装时跳过）
Filename: "{app}\{#AppExeName}"; Parameters: "--updated --settings"; Description: "启动 {#AppName}"; Flags: nowait postinstall skipifsilent
; 自动更新（/UPDATEMODE=1 且 /RESTARTAPP=1 静默安装）：安装完成后由安装程序拉起新版本
; （带 --updated 等旧实例完全退场）
Filename: "{app}\{#AppExeName}"; Parameters: "--updated --settings"; Flags: nowait skipifnotsilent; Check: ShouldAutoRestart

[UninstallDelete]
Type: files; Name: "{app}\{#AppExeName}.rollback"
Type: files; Name: "{app}\{#AppExeName}.rollback.tmp"
; 插件程序目录属于程序文件（用户插件配置在 Roaming AppData 下，不受影响）
Type: filesandordirs; Name: "{app}\plugins"
Type: dirifempty; Name: "{app}"

[Code]
const
  OLD_PROCESS_SYNCHRONIZE = $00100000;
  OLD_PROCESS_WAIT_OBJECT_0 = 0;
  EXE_FILE_GENERIC_WRITE = $40000000;
  EXE_FILE_SHARE_READ = $00000001;
  EXE_FILE_SHARE_WRITE = $00000002;
  EXE_FILE_SHARE_DELETE = $00000004;
  EXE_FILE_OPEN_EXISTING = 3;
  EXE_FILE_ATTRIBUTE_NORMAL = $80;

function OpenProcess(dwDesiredAccess, dwInheritHandle, dwProcessId: Longword): Longword;
  external 'OpenProcess@kernel32.dll stdcall setuponly';
function WaitForSingleObject(hHandle, dwMilliseconds: Longword): Longword;
  external 'WaitForSingleObject@kernel32.dll stdcall setuponly';
function CreateFileW(lpFileName: String; dwDesiredAccess, dwShareMode, lpSecurityAttributes, dwCreationDisposition, dwFlagsAndAttributes, hTemplateFile: Longword): Longword;
  external 'CreateFileW@kernel32.dll stdcall setuponly';
function CloseHandle(hObject: Longword): Longword;
  external 'CloseHandle@kernel32.dll stdcall setuponly';

var
  InstallStarted, InstallFinished: Boolean;
  BackupPath, ExePath: String;

function IsSilentUpdate(): Boolean;
begin
  Result := ExpandConstant('{param:UPDATEMODE|0}') = '1';
end;

function ShouldAutoRestart(): Boolean;
begin
  Result := IsSilentUpdate() and (ExpandConstant('{param:RESTARTAPP|0}') = '1');
end;

function WaitForProcessExit(Pid: Longword; TimeoutMs: Integer): Boolean;
var
  H: Longword;
  ElapsedMs, WaitMs: Integer;
begin
  if Pid = 0 then begin
    Result := True;
    Exit;
  end;
  H := OpenProcess(OLD_PROCESS_SYNCHRONIZE, 0, Pid);
  if H = 0 then begin
    // 打不开通常说明该进程已经退出（同用户进程正常应能打开）
    Result := True;
    Exit;
  end;
  Result := False;
  ElapsedMs := 0;
  while ElapsedMs < TimeoutMs do begin
    if TimeoutMs - ElapsedMs > 100 then
      WaitMs := 100
    else
      WaitMs := TimeoutMs - ElapsedMs;
    if WaitForSingleObject(H, WaitMs) = OLD_PROCESS_WAIT_OBJECT_0 then begin
      Result := True;
      Break;
    end;
    ElapsedMs := ElapsedMs + WaitMs;
  end;
  CloseHandle(H);
end;

function WaitForOldInstanceExit(TimeoutMs: Integer): Boolean;
var
  Pid: Longword;
  ElapsedMs: Integer;
begin
  Pid := StrToIntDef(ExpandConstant('{param:OLDPID|0}'), 0);
  // 先等待调用方传入的旧 BBVoxi 进程真正退出（进程对象 signaled 才算退出）；
  // 单靠单实例互斥量释放不足以证明进程映像已解除对 EXE 文件的占用。
  if not WaitForProcessExit(Pid, TimeoutMs) then begin
    Result := False;
    Exit;
  end;
  // 再确认单实例互斥量已释放（未传 OLDPID 时也靠这里兼容旧调用）
  ElapsedMs := 0;
  while CheckForMutexes('{#SingleInstanceMutex}') and (ElapsedMs < TimeoutMs) do begin
    Sleep(100);
    ElapsedMs := ElapsedMs + 100;
  end;
  Result := not CheckForMutexes('{#SingleInstanceMutex}');
end;

function WaitForFileWritable(FileName: String; TimeoutMs: Integer): Boolean;
var
  H: Longword;
  ElapsedMs: Integer;
begin
  Result := True;
  if not FileExists(FileName) then
    Exit;
  ElapsedMs := 0;
  while True do begin
    // 以写权限打开（允许共享读写删）：仍在运行的 EXE 映像或杀软占用会失败；
    // 成功即说明可以覆盖升级，立即关闭句柄，不修改文件。
    H := CreateFileW(FileName, EXE_FILE_GENERIC_WRITE,
      EXE_FILE_SHARE_READ or EXE_FILE_SHARE_WRITE or EXE_FILE_SHARE_DELETE,
      0, EXE_FILE_OPEN_EXISTING, EXE_FILE_ATTRIBUTE_NORMAL, 0);
    if H <> Longword(-1) then begin
      CloseHandle(H);
      Result := True;
      Exit;
    end;
    if ElapsedMs >= TimeoutMs then begin
      Result := False;
      Exit;
    end;
    Sleep(100);
    ElapsedMs := ElapsedMs + 100;
  end;
end;

function InitializeSetup(): Boolean;
begin
  Result := True;
  if IsSilentUpdate() then
  begin
    // 自动更新：等旧 BBVoxi 真正退出并释放单实例锁后再继续；等待超时就中止本次安装，
    // 不强行关闭旧进程、不改动现有安装目录。
    if not WaitForOldInstanceExit(60000) then
      Result := False;
  end
  else if CheckForMutexes('{#SingleInstanceMutex}') then
  begin
    MsgBox('BBVoxi 正在运行，请先从系统托盘右键退出 BBVoxi，再重新运行安装程序。', mbError, MB_OK);
    Result := False;
  end;
end;

// 文件安装前（向导/静默安装已确定安装目录之后）：
// 1) 等待旧 EXE 不再被占用（进程退出/杀软扫描的瞬时占用）；超时中止，不覆盖任何文件；
// 2) 先完整备份旧 EXE（临时文件 → 改名），备份失败中止安装，绝不冒险覆盖。
function PrepareToInstall(var NeedsRestart: Boolean): String;
var
  TmpPath: String;
begin
  Result := '';
  NeedsRestart := False;
  ExePath := ExpandConstant('{app}\{#AppExeName}');
  BackupPath := ExePath + '.rollback';
  if not FileExists(ExePath) then
    Exit;
  if not WaitForFileWritable(ExePath, 15000) then begin
    Result := '升级失败：BBVoxi.exe 仍被其他程序占用，当前版本未改动。请关闭占用程序后重新更新。';
    Exit;
  end;
  TmpPath := BackupPath + '.tmp';
  DeleteFile(TmpPath);
  if not FileCopy(ExePath, TmpPath, False) then begin
    DeleteFile(TmpPath);
    Result := '升级失败：无法备份旧版本 BBVoxi.exe，当前版本未改动。请检查磁盘空间或安装目录权限后重试。';
    Exit;
  end;
  DeleteFile(BackupPath);
  if not RenameFile(TmpPath, BackupPath) then begin
    DeleteFile(TmpPath);
    Result := '升级失败：无法保存旧版本备份，当前版本未改动。请检查安装目录权限后重试。';
    Exit;
  end;
  InstallStarted := True;
  InstallFinished := False;
end;

procedure CurStepChanged(CurStep: TSetupStep);
begin
  if CurStep = ssPostInstall then
  begin
    InstallFinished := True;
    DeleteFile(BackupPath);
    DeleteFile(BackupPath + '.tmp');
  end;
end;

procedure DeinitializeSetup();
begin
  if InstallStarted and not InstallFinished then
  begin
    if FileExists(BackupPath) then
    begin
      // 只有恢复成功才删除备份；恢复失败必须保留 .rollback 供手动恢复
      if FileCopy(BackupPath, ExePath, False) then
        DeleteFile(BackupPath);
    end;
  end;
  if BackupPath <> '' then
    DeleteFile(BackupPath + '.tmp');
end;

procedure CurUninstallStepChanged(CurUninstallStep: TUninstallStep);
var
  RunValue: String;
begin
  if CurUninstallStep = usUninstall then
  begin
    // 清理本程序写入 HKCU Run 的开机自启项（仅当它指向当前安装目录的 BBVoxi.exe，
    // 不误删便携版或其它位置的自启项）。绝不触碰 Roaming AppData 下的用户数据。
    if RegQueryStringValue(HKCU, 'Software\Microsoft\Windows\CurrentVersion\Run', 'BBVoxi', RunValue) then
    begin
      if Pos(Lowercase(ExpandConstant('{app}\{#AppExeName}')), Lowercase(RunValue)) > 0 then
        RegDeleteValue(HKCU, 'Software\Microsoft\Windows\CurrentVersion\Run', 'BBVoxi');
    end;
  end;
end;
