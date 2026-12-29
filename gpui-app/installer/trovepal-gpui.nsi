; =============================================================================
; TrovePal Tools (GPUI) 独立安装器 · NSIS 3
;
; 与 mygo/Wails3 生成链解耦:gpui 没有 wails3 task windows:package,
; 这是一份手写 NSIS 脚本,由 scripts/release-installer.ps1 用 -D 传参编译。
;
; 约定(与 mygo build/installer.nsh 语义对齐):
;   - per-user 安装(HKCU 注册表,%LOCALAPPDATA%\Programs),全程免 UAC
;   - 安装/卸载前先杀运行中的实例(exe 被锁会装一半失败)
;   - 注册 trovepal:// 协议(应用启动时也会自注册,这里保证安装即生效)
;   - 卸载清卸载注册表/协议/自启 Run 值;用户数据默认保留,卸载页勾选或
;     静默 /DELETEUSERDATA 才删 %LOCALAPPDATA%\TrovePalTools
;
; 编译参数(全部必传,由 ps1 拼):
;   -DVERSION=1.0.2
;   -DEXE_SRC=<target/release/trovepal-tools-gpui.exe 绝对路径>
;   -DICON_SRC=<app.ico 绝对路径>
;   -DOUT_FILE=<产物 setup.exe 绝对路径>
; =============================================================================

Unicode true
ManifestDPIAware true
RequestExecutionLevel user

!define PRODUCT_NAME "TrovePal Tools"
!define PRODUCT_EXE "TrovePal Tools.exe"
!define UNINSTALL_EXE "Uninstall TrovePal Tools.exe"
; 注册表键名带 Gpui 后缀:与未来其他线区分,单实例互斥本身不依赖文件名
!define REG_UNINST "Software\Microsoft\Windows\CurrentVersion\Uninstall\TrovePalToolsGpui"
!define REG_CLASS "Software\Classes\trovepal"
!define REG_RUN "Software\Microsoft\Windows\CurrentVersion\Run"
!define REG_STARTUP_APPROVED "Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\Run"

!ifndef VERSION
  !define VERSION "0.0.0"
!endif
!ifndef EXE_SRC
  !error "EXE_SRC 未定义:由 scripts/release-installer.ps1 编译"
!endif
!ifndef ICON_SRC
  !error "ICON_SRC 未定义"
!endif
!ifndef OUT_FILE
  !error "OUT_FILE 未定义"
!endif

!include "MUI2.nsh"
!include "FileFunc.nsh"
!include "LogicLib.nsh"
!include "nsDialogs.nsh"

Name "${PRODUCT_NAME} ${VERSION}"
BrandingText "TrovePal"
OutFile "${OUT_FILE}"
; 默认目录;有旧安装时 InstallDirRegKey 用注册表里的 InstallLocation;/D= 优先级最高
InstallDir "$LOCALAPPDATA\Programs\TrovePalTools"
InstallDirRegKey HKCU "${REG_UNINST}" "InstallLocation"

SetCompressor /SOLID lzma
ShowInstDetails hide
ShowUnInstDetails hide

!define MUI_ICON "${ICON_SRC}"
!define MUI_UNICON "${ICON_SRC}"
!define MUI_ABORTWARNING

!insertmacro MUI_PAGE_COMPONENTS
!insertmacro MUI_PAGE_DIRECTORY
!insertmacro MUI_PAGE_INSTFILES
!define MUI_FINISHPAGE_RUN "$INSTDIR\${PRODUCT_EXE}"
!insertmacro MUI_PAGE_FINISH

!insertmacro MUI_UNPAGE_CONFIRM
UninstPage custom un.DataPage un.DataPageLeave
!insertmacro MUI_UNPAGE_INSTFILES

!insertmacro MUI_LANGUAGE "SimpChinese"
!insertmacro MUI_LANGUAGE "English"

LangString SecDesktop ${LANG_SIMPCHINESE} "桌面快捷方式"
LangString SecDesktop ${LANG_ENGLISH} "Desktop shortcut"

; 卸载页:是否一并删除用户数据(%LOCALAPPDATA%\TrovePalTools)
LangString unDataTitle ${LANG_SIMPCHINESE} "用户数据"
LangString unDataTitle ${LANG_ENGLISH} "User Data"
LangString unDataSub ${LANG_SIMPCHINESE} "选择卸载时要一并删除的内容"
LangString unDataSub ${LANG_ENGLISH} "Choose what to remove along with the program"
LangString unDataCheck ${LANG_SIMPCHINESE} "删除用户数据（配置、语言包缓存、字体、模组配置备份、日志）。游戏目录内的汉化文件不受影响。"
LangString unDataCheck ${LANG_ENGLISH} "Delete user data (config, language-pack cache, fonts, mod-config backups, logs). Translation files inside the game folder are not affected."

Var DeleteUserData
Var DeleteUserDataChk
Var DeleteUserDataDialog

; 杀实例:三个名字都杀——安装名(TrovePal Tools.exe)、构建产物名
; (TrovePalTools.exe,用户可能直接跑过 target 下的裸 exe)、改名前的旧产物名
; (trovepal-tools-gpui.exe,存量裸 exe 用户)。
; 用 nsExec 而非 ExecWait:taskkill 是控制台程序,ExecWait 会各弹一个真控制台
; 窗口(安装时闪黑框),nsExec 隐藏控制台静默执行。退出码 128=进程不存在,忽略。
!macro KillInstances
  nsExec::Exec 'taskkill /IM "${PRODUCT_EXE}" /F'
  Pop $R0
  nsExec::Exec 'taskkill /IM "TrovePalTools.exe" /F'
  Pop $R1
  nsExec::Exec 'taskkill /IM "trovepal-tools-gpui.exe" /F'
  Pop $R2
  Sleep 800
!macroend

; 静默卸载旧版 Wails/Go 安装(应用内直升归位/覆盖安装共存场景):
; 读旧卸载条目(Uninstall\TrovePalTools)定位旧目录 —— 注意旧 wails 安装器
; **不写 InstallLocation**,要回退到 DisplayIcon(剥引号 + 取父目录,FileFunc 的
; ${GetParent})。有旧卸载器就静默跑它(它会删旧目录+旧键),没有卸载器
; (非正规安装)则删键+删目录。目录等于 $INSTDIR(自己)时跳过。
!macro UninstallLegacyWails
  ReadRegStr $R3 HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\TrovePalTools" "InstallLocation"
  StrCmp $R3 "" 0 legacy_haveloc
    ReadRegStr $R3 HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\TrovePalTools" "DisplayIcon"
    StrCmp $R3 "" legacy_done
    StrCpy $R0 $R3 1
    StrCmp $R0 '"' 0 legacy_strip_done
      StrCpy $R3 $R3 -1 1
    legacy_strip_done:
    ${GetParent} $R3 $R3
  legacy_haveloc:
  StrCmp $R3 "" legacy_done
  StrCmp $R3 "$INSTDIR" legacy_done
  IfFileExists "$R3\uninstall.exe" 0 legacy_no_uninst
    ExecWait '"$R3\uninstall.exe" /S'
    Sleep 1500
    Goto legacy_done
  legacy_no_uninst:
    DeleteRegKey HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\TrovePalTools"
    IfFileExists "$R3\TrovePalTools.exe" 0 legacy_done
      RMDir /r "$R3"
  legacy_done:
!macroend

Function .onInit
  !insertmacro KillInstances
  !insertmacro UninstallLegacyWails
FunctionEnd

; 卸载器入口:解析 /DELETEUSERDATA 开关(静默卸载不弹页,默认保留数据,
; 脚本/测试用开关显式删)。交互模式走下面的自定义勾选页。
Function un.onInit
  ${GetParameters} $R0
  ${GetOptions} $R0 "/DELETEUSERDATA" $R1
  IfErrors +2 0
    StrCpy $DeleteUserData "1"
FunctionEnd

; 卸载页:勾选=连用户数据一起删(默认不勾=保留,破坏性操作保守处理)
; nsDialogs 三件套缺一不可:Create → 建控件 → Show;缺 Show 页面会被跳过
Function un.DataPage
  !insertmacro MUI_HEADER_TEXT "$(unDataTitle)" "$(unDataSub)"
  nsDialogs::Create 1018
  Pop $DeleteUserDataDialog
  ${If} $DeleteUserDataDialog == error
    Abort
  ${EndIf}
  ${NSD_CreateCheckbox} 0 20u 100% 24u "$(unDataCheck)"
  Pop $DeleteUserDataChk
  nsDialogs::Show
FunctionEnd

Function un.DataPageLeave
  ${NSD_GetState} $DeleteUserDataChk $DeleteUserData
FunctionEnd

; 主程序(固定项)
Section "${PRODUCT_NAME}" SecCore
  SectionIn RO
  SetOutPath "$INSTDIR"
  File "/oname=${PRODUCT_EXE}" "${EXE_SRC}"

  ; trovepal:// 协议(与 core/nav.rs 的启动自注册同构)
  DeleteRegKey HKCU "${REG_CLASS}"
  WriteRegStr HKCU "${REG_CLASS}" "" "URL:${PRODUCT_NAME}"
  WriteRegStr HKCU "${REG_CLASS}" "URL Protocol" ""
  WriteRegStr HKCU "${REG_CLASS}\DefaultIcon" "" '"$INSTDIR\${PRODUCT_EXE}",0'
  WriteRegStr HKCU "${REG_CLASS}\shell\open\command" "" '"$INSTDIR\${PRODUCT_EXE}" "%1"'

  ; 「设置-应用」里的卸载条目
  WriteRegStr HKCU "${REG_UNINST}" "DisplayName" "${PRODUCT_NAME}"
  WriteRegStr HKCU "${REG_UNINST}" "DisplayVersion" "${VERSION}"
  WriteRegStr HKCU "${REG_UNINST}" "Publisher" "TrovePal"
  WriteRegStr HKCU "${REG_UNINST}" "InstallLocation" "$INSTDIR"
  WriteRegStr HKCU "${REG_UNINST}" "DisplayIcon" '"$INSTDIR\${PRODUCT_EXE}"'
  WriteRegStr HKCU "${REG_UNINST}" "UninstallString" '"$INSTDIR\${UNINSTALL_EXE}"'
  WriteRegDWORD HKCU "${REG_UNINST}" "NoModify" 1
  WriteRegDWORD HKCU "${REG_UNINST}" "NoRepair" 1
  ${GetSize} "$INSTDIR" "/S=0K" $R2 $R3 $R4
  IntFmt $R2 "0x%08X" $R2
  WriteRegDWORD HKCU "${REG_UNINST}" "EstimatedSize" $R2
SectionEnd

Section "$(SecDesktop)" SecDesktop
  CreateShortcut "$DESKTOP\${PRODUCT_NAME}.lnk" "$INSTDIR\${PRODUCT_EXE}"
SectionEnd

; 隐藏节:开始菜单 + 卸载器(最后写)
Section "-StartMenuUninstaller"
  CreateDirectory "$SMPROGRAMS\${PRODUCT_NAME}"
  CreateShortcut "$SMPROGRAMS\${PRODUCT_NAME}\${PRODUCT_NAME}.lnk" "$INSTDIR\${PRODUCT_EXE}"
  CreateShortcut "$SMPROGRAMS\${PRODUCT_NAME}\Uninstall.lnk" "$INSTDIR\${UNINSTALL_EXE}"
  WriteUninstaller "$INSTDIR\${UNINSTALL_EXE}"
SectionEnd

Section "Uninstall"
  !insertmacro KillInstances
  Delete "$INSTDIR\${PRODUCT_EXE}"
  Delete "$INSTDIR\${UNINSTALL_EXE}"
  RMDir "$INSTDIR"
  Delete "$DESKTOP\${PRODUCT_NAME}.lnk"
  RMDir /r "$SMPROGRAMS\${PRODUCT_NAME}"
  DeleteRegKey HKCU "${REG_UNINST}"
  DeleteRegKey HKCU "${REG_CLASS}"
  ; 清理自启 Run 值与 StartupApproved 禁用标记（兼容旧 mygo 线值名）
  DeleteRegValue HKCU "${REG_RUN}" "${PRODUCT_NAME}"
  DeleteRegValue HKCU "${REG_RUN}" "trovepal-tools"
  DeleteRegValue HKCU "${REG_STARTUP_APPROVED}" "${PRODUCT_NAME}"
  ; 用户数据 %LOCALAPPDATA%\TrovePalTools(配置/缓存/字体/模组配置备份):
  ; 默认保留,卸载页勾选「删除用户数据」或静默传 /DELETEUSERDATA 才删
  ${If} $DeleteUserData == "1"
    RMDir /r "$LOCALAPPDATA\TrovePalTools"
  ${EndIf}
SectionEnd
