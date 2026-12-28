; RankPeek Rust 版 NSIS 安装脚本（第三轮工位7）
;
; 参考旧版 RP 1.6.1（electron-builder NSIS）行为：
; - 每用户安装（HKCU，无需管理员；旧版 electron-builder 默认 perMachine=false）
; - 静默安装 /S、安装目录 /D=<dir>（NSIS 内置）
; - 卸载**不删除**用户数据（旧版 nsis.deleteAppDataOnUninstall=false）：
;   用户数据在 %LOCALAPPDATA%\RankPeek-Rust（新版）与 %APPDATA%\RankPeek（旧版数据只读），
;   安装目录只放程序本体，卸载脚本不碰这两个目录。
; - 开始菜单/桌面快捷方式、卸载信息写 HKCU Uninstall 键。
;
; 可覆盖 define（scripts/install-build.ps1 传入）：
;   VERSION / STAGING_EXE / OUT_FILE / EXE_SHA256 / COMMIT / DELIVERY_ID / BUILD_TIME / ICON_PATH
;   TEST_REGISTRY    = 隔离测试变体：HKCU 键改写到 Software\RankPeek-InstallTest + Uninstall\RankPeek-InstallTest，
;                      不读写真实 Software\RankPeek / Uninstall\RankPeek（避免污染真实注册表/旧版记录）
;   SHORTCUTS_SANDBOX = 隔离测试变体：快捷方式写到 $INSTDIR\shortcuts-sandbox（不碰真实桌面/开始菜单），
;                      仍走与实际相同的 CreateShortcut/卸载删除代码路径（可验目标/图标/中文路径）
;   SKIPSHORTCUTS   = 可选：完全不创建快捷方式（保留兼容；测试变体现用 SHORTCUTS_SANDBOX）
;   SKIP_TASK_CLEANUP = 隔离测试变体：卸载时不碰计划任务（避免删掉旧版正在用的 RankPeekElevated）
;
; 编译（离线，makensis 来自 electron-builder 缓存）：
;   makensis.exe /DVERSION=2.0.0 /DSTAGING_EXE=build\staging\rankpeek.exe /DOUT_FILE=dist\RankPeek-Setup-2.0.0.exe installer\rankpeek.nsi

Unicode true
SetCompressor /SOLID lzma
SetCompressorDictSize 64

!include "MUI2.nsh"
!include "FileFunc.nsh"

!ifndef VERSION
  !define VERSION "2.0.0"
!endif
!ifndef STAGING_EXE
  !define STAGING_EXE "build\staging\rankpeek.exe"
!endif
!ifndef OUT_FILE
  !define OUT_FILE "dist\RankPeek-Setup-${VERSION}.exe"
!endif
!ifndef EXE_SHA256
  !define EXE_SHA256 "unknown"
!endif
!ifndef COMMIT
  !define COMMIT "unknown"
!endif
!ifndef DELIVERY_ID
  !define DELIVERY_ID "unknown"
!endif
!ifndef BUILD_TIME
  !define BUILD_TIME "unknown"
!endif
!ifndef ICON_PATH
  !define ICON_PATH "build\rankpeek.ico"
!endif

!define PRODUCT_NAME "RankPeek"
!define PRODUCT_PUBLISHER "RankPeek"
; 测试变体使用独立注册表键（不污染真实 HKCU\Software\RankPeek 与旧版卸载信息）。
!ifdef TEST_REGISTRY
  !define APP_REG_KEY "Software\RankPeek-InstallTest"
  !define UNINSTALL_KEY "Software\Microsoft\Windows\CurrentVersion\Uninstall\RankPeek-InstallTest"
!else
  !define APP_REG_KEY "Software\RankPeek"
  !define UNINSTALL_KEY "Software\Microsoft\Windows\CurrentVersion\Uninstall\RankPeek"
!endif

; 快捷方式目标：生产=真实开始菜单/桌面；测试变体=安装目录下沙箱（同一 CreateShortcut 代码路径）。
!ifdef SHORTCUTS_SANDBOX
  !define SM_UNINSTALL_DIR "$INSTDIR\shortcuts-sandbox"
  !define SM_LNK "$INSTDIR\shortcuts-sandbox\RankPeek.lnk"
  !define SM_UNINSTALL_LNK "$INSTDIR\shortcuts-sandbox\卸载 RankPeek.lnk"
  !define DESKTOP_LNK "$INSTDIR\shortcuts-sandbox\桌面 RankPeek.lnk"
!else
  !define SM_UNINSTALL_DIR "$SMPROGRAMS\RankPeek"
  !define SM_LNK "$SMPROGRAMS\RankPeek\RankPeek.lnk"
  !define SM_UNINSTALL_LNK "$SMPROGRAMS\RankPeek\卸载 RankPeek.lnk"
  !define DESKTOP_LNK "$DESKTOP\RankPeek.lnk"
!endif

Name "${PRODUCT_NAME}"
OutFile "${OUT_FILE}"
; 测试变体默认安装目录放 $TEMP 沙箱：即便 /D 无效发生回退，也绝不落到真实 %LOCALAPPDATA%\Programs\RankPeek。
!ifdef TEST_REGISTRY
  InstallDir "$TEMP\RankPeek-InstallTest-Default"
!else
  InstallDir "$LOCALAPPDATA\Programs\RankPeek"
!endif
InstallDirRegKey HKCU "${APP_REG_KEY}" "InstallDir"
RequestExecutionLevel user
BrandingText "${PRODUCT_NAME}"

VIProductVersion "${VERSION}.0"
VIAddVersionKey "ProductName" "${PRODUCT_NAME}"
VIAddVersionKey "CompanyName" "${PRODUCT_PUBLISHER}"
VIAddVersionKey "FileDescription" "${PRODUCT_NAME} 安装程序"
VIAddVersionKey "FileVersion" "${VERSION}"
VIAddVersionKey "ProductVersion" "${VERSION}"
VIAddVersionKey "LegalCopyright" "AGPL-3.0-or-later"

!define MUI_ABORTWARNING
!if /FileExists "${ICON_PATH}"
  !define MUI_ICON "${ICON_PATH}"
  !define MUI_UNICON "${ICON_PATH}"
!endif

!insertmacro MUI_PAGE_WELCOME
!insertmacro MUI_PAGE_DIRECTORY
!insertmacro MUI_PAGE_INSTFILES
!define MUI_FINISHPAGE_RUN "$INSTDIR\rankpeek.exe"
!insertmacro MUI_PAGE_FINISH

!insertmacro MUI_UNPAGE_CONFIRM
!insertmacro MUI_UNPAGE_INSTFILES

!insertmacro MUI_LANGUAGE "SimpChinese"
!insertmacro MUI_LANGUAGE "English"

Section "RankPeek" SEC_MAIN
  SectionIn RO
  SetOutPath "$INSTDIR"
  File "${STAGING_EXE}"
  ; 应用图标（安装器/快捷方式/卸载项使用；EXE 本体未内嵌图标资源时快捷方式仍显示正确图标）。
  !if /FileExists "${ICON_PATH}"
    File /oname=rankpeek.ico "${ICON_PATH}"
  !endif

  ; 写入失败保护：安装目录不可创建/不可写时 File 会静默失败，此处显式检查；
  ; 未落盘则清理并 Abort（SetErrorLevel 2），不写注册表/清单/卸载器，避免“静默假成功 + 注册表残留”。
  IfFileExists "$INSTDIR\rankpeek.exe" file_extract_ok file_extract_failed
  file_extract_failed:
    Delete "$INSTDIR\rankpeek.exe"
    Delete "$INSTDIR\rankpeek.ico"
    Delete "$INSTDIR\install-manifest.json"
    RMDir "$INSTDIR"
    SetErrorLevel 2
    Abort
  file_extract_ok:

  ; 安装清单（交付证据链：版本/提交/EXE 哈希，便于回溯装的是哪个构建）
  FileOpen $0 "$INSTDIR\install-manifest.json" w
  FileWrite $0 '{'
  FileWrite $0 '"product":"RankPeek",'
  FileWrite $0 '"version":"${VERSION}",'
  FileWrite $0 '"commit":"${COMMIT}",'
  FileWrite $0 '"deliveryId":"${DELIVERY_ID}",'
  FileWrite $0 '"exeSha256":"${EXE_SHA256}",'
  FileWrite $0 '"builtAt":"${BUILD_TIME}",'
  ; 只写 ASCII 安全字段（EXE 哈希/提交/版本/构建时间），路径字段会引入反斜杠转义问题，
  ; 交付证据链以 exeSha256 + commit 绑定，安装位置由 Uninstall 注册表项记录。
  FileWrite $0 '"userDataRoot":"LOCALAPPDATA/RankPeek-Rust"'
  FileWrite $0 '}'
  FileClose $0

  ; 卸载信息（HKCU，与旧版 per-user 安装一致）
  WriteRegStr HKCU "${APP_REG_KEY}" "InstallDir" "$INSTDIR"
  WriteRegStr HKCU "${UNINSTALL_KEY}" "DisplayName" "${PRODUCT_NAME}"
  WriteRegStr HKCU "${UNINSTALL_KEY}" "DisplayVersion" "${VERSION}"
  WriteRegStr HKCU "${UNINSTALL_KEY}" "Publisher" "${PRODUCT_PUBLISHER}"
  WriteRegStr HKCU "${UNINSTALL_KEY}" "DisplayIcon" "$INSTDIR\rankpeek.ico"
  WriteRegStr HKCU "${UNINSTALL_KEY}" "InstallLocation" "$INSTDIR"
  WriteRegStr HKCU "${UNINSTALL_KEY}" "UninstallString" '"$INSTDIR\Uninstall.exe"'
  WriteRegStr HKCU "${UNINSTALL_KEY}" "QuietUninstallString" '"$INSTDIR\Uninstall.exe" /S'
  WriteRegDWORD HKCU "${UNINSTALL_KEY}" "NoModify" 1
  WriteRegDWORD HKCU "${UNINSTALL_KEY}" "NoRepair" 1
  WriteUninstaller "$INSTDIR\Uninstall.exe"

  !ifndef SKIPSHORTCUTS
    CreateDirectory "${SM_UNINSTALL_DIR}"
    ; 快捷方式显式指定安装目录图标（IconFile/IconIndex），确保图标不依赖 EXE 内嵌资源。
    CreateShortcut "${SM_LNK}" "$INSTDIR\rankpeek.exe" "" "$INSTDIR\rankpeek.ico" 0
    CreateShortcut "${SM_UNINSTALL_LNK}" "$INSTDIR\Uninstall.exe" "" "$INSTDIR\rankpeek.ico" 0
    CreateShortcut "${DESKTOP_LNK}" "$INSTDIR\rankpeek.exe" "" "$INSTDIR\rankpeek.ico" 0
  !endif
SectionEnd

Section "Uninstall"
  !ifndef SKIPSHORTCUTS
    Delete "${DESKTOP_LNK}"
    Delete "${SM_LNK}"
    Delete "${SM_UNINSTALL_LNK}"
    RMDir "${SM_UNINSTALL_DIR}"
  !endif

  Delete "$INSTDIR\rankpeek.exe"
  Delete "$INSTDIR\install-manifest.json"
  Delete "$INSTDIR\rankpeek.ico"
  Delete "$INSTDIR\Uninstall.exe"
  ; 仅删本安装器拥有的程序文件；目录内用户/外来文件保留（RMDir 非递归，非空则保留）。
  RMDir "$INSTDIR"

  DeleteRegKey HKCU "${UNINSTALL_KEY}"
  DeleteRegKey HKCU "${APP_REG_KEY}"

  ; 提权计划任务清理（生产包；隔离测试变体跳过，避免删掉旧版在用任务）
  !ifndef SKIP_TASK_CLEANUP
    ExecWait 'schtasks /Delete /TN "RankPeekElevated" /F' $1
  !endif

  ; 用户数据保留（旧版 deleteAppDataOnUninstall=false）：
  ;   %LOCALAPPDATA%\RankPeek-Rust  新版用户数据（配置/日志/缓存）——不删
  ;   %APPDATA%\RankPeek            旧版用户数据（只读对照）——不删
  ; 这里刻意不做任何 Delete/RMDir 数据目录操作。
SectionEnd