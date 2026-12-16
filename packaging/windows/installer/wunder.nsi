Unicode true

!include "MUI2.nsh"
!include "FileFunc.nsh"
!include "LogicLib.nsh"
!include "Sections.nsh"
!include "StrFunc.nsh"
!include "WinMessages.nsh"
!include "WinVer.nsh"
!include "nsDialogs.nsh"
!include "x64.nsh"

${Using:StrFunc} UnStrRep
${Using:StrFunc} StrStr
${Using:StrFunc} UnStrStr

!ifndef AppVersion
  !define AppVersion "0.0.0"
!endif
!ifndef VersionInfoVersion
  !define VersionInfoVersion "0.0.0.0"
!endif
!ifndef OutputFile
  !define OutputFile "wunder-setup.exe"
!endif
!ifndef PackCompression
  !define PackCompression "lzma"
!endif
!ifndef ModernWindows
  !define ModernWindows "0"
!endif

Name "心舰 Wunder"
OutFile "${OutputFile}"
InstallDir "$PROFILE\.wunder"
RequestExecutionLevel user
BrandingText "Wunder Desktop Installer"
ShowInstDetails show
ShowUninstDetails show
SetOverwrite on
AllowSkipFiles off
; WriteUninstaller reads from the end of the data block. A solid stream
; would decode even unselected/cached components just to reach it.
!if "${PackCompression}" == "none"
  SetCompress off
!else
  SetCompressor ${PackCompression}
!endif
!if "${PackCompression}" == "lzma"
  SetCompressorDictSize 8
!endif
VIProductVersion "${VersionInfoVersion}"
VIAddVersionKey "ProductName" "心舰 Wunder"
VIAddVersionKey "ProductVersion" "${AppVersion}"
VIAddVersionKey "FileVersion" "${VersionInfoVersion}"
VIAddVersionKey "FileDescription" "心舰 Wunder 安装程序"
VIAddVersionKey "LegalCopyright" "wunder"

!define MUI_ICON "eva01-head.ico"
!define MUI_UNICON "eva01-head.ico"
!define MUI_WELCOMEFINISHPAGE_BITMAP "wizard-banner.bmp"
!define MUI_DIRECTORYPAGE_TEXT_TOP "请选择心舰的安装目录，该目录也是用户数据目录。"
!define MUI_FINISHPAGE_RUN "$INSTDIR\bin\wunder-desktop.exe"
!define MUI_FINISHPAGE_RUN_TEXT "启动桌面版"
!define MUI_FINISHPAGE_RUN_FUNCTION LaunchDesktop

Page custom ComponentsPageCreate ComponentsPageLeave
!insertmacro MUI_PAGE_DIRECTORY
!insertmacro MUI_PAGE_INSTFILES
!insertmacro MUI_PAGE_FINISH
!insertmacro MUI_UNPAGE_INSTFILES
!insertmacro MUI_LANGUAGE "SimpChinese"

Var TaskSpec
Var SelectedComponents
Var UninstallComponents

!include "install-steps.nsh"
!include "components-page-vars.generated.nsh"

Function NormalizePathEntry
  Exch $0
  Push $1
  ${Do}
    StrLen $1 $0
    ${If} $1 <= 1
      ${ExitDo}
    ${EndIf}
    StrCpy $1 $0 1 -1
    ${If} $1 == "\"
      StrCpy $0 $0 -1
    ${Else}
      ${ExitDo}
    ${EndIf}
  ${Loop}
  Pop $1
  Exch $0
FunctionEnd

; HWND_BROADCAST applies the timeout per window. Notify only Explorer,
; which supplies the environment to newly launched programs.
!macro RefreshUserEnvironment
  FindWindow $0 "Shell_TrayWnd"
  ${If} $0 == 0
    System::Call 'user32::GetShellWindow() p .r0'
  ${EndIf}
  ${If} $0 != 0
    System::Call 'user32::SendMessageTimeoutW(p r0, i ${WM_WININICHANGE}, p 0, w "Environment", i 0x0002, i 300, p 0) p .r0'
  ${EndIf}
!macroend

Function AddAppToUserPath
  Push "$INSTDIR\bin"
  Call NormalizePathEntry
  Pop $R0
  ReadRegStr $R1 HKCU "Environment" "Path"
  StrLen $R2 $R1
  ${If} $R2 >= 1000
    SetDetailsPrint both
    DetailPrint "用户 PATH 过长，未自动修改；请手动添加 $R0"
    SetDetailsPrint none
    Return
  ${EndIf}
  StrCpy $R2 ";$R1;"
  StrCpy $R3 ";$R0;"
  ${StrStr} $R4 $R2 $R3
  ${If} $R4 == ""
    StrCpy $R3 ";$R0\;"
    ${StrStr} $R4 $R2 $R3
  ${EndIf}
  ${If} $R4 != ""
    Return
  ${EndIf}
  ${If} $R1 != ""
    StrCpy $R2 $R1 1 -1
    ${If} $R2 != ";"
      StrCpy $R1 "$R1;"
    ${EndIf}
  ${EndIf}
  WriteRegExpandStr HKCU "Environment" "Path" "$R1$R0"
  !insertmacro RefreshUserEnvironment
FunctionEnd

Function un.RemoveAppFromUserPath
  StrCpy $R0 "$INSTDIR\bin"
  ReadRegStr $R1 HKCU "Environment" "Path"
  StrLen $R2 $R1
  ${If} $R2 >= 1000
    DetailPrint "用户 PATH 过长，未自动修改；请手动移除 $R0"
    Return
  ${EndIf}
  StrCpy $R2 ";$R1;"
  StrCpy $R3 ";$R0;"
  ${UnStrRep} $R4 $R2 $R3 ";"
  StrCpy $R3 ";$R0\;"
  ${UnStrRep} $R4 $R4 $R3 ";"
  ${If} $R4 == $R2
    Return
  ${EndIf}
  StrCpy $R4 $R4 "" 1
  StrCpy $R4 $R4 -1
  WriteRegExpandStr HKCU "Environment" "Path" "$R4"
  !insertmacro RefreshUserEnvironment
FunctionEnd

!include "payload.generated.nsi"
!include "components-page.generated.nsh"

Function ApplyTaskSelection
!include "tasks.generated.nsh"
FunctionEnd

Function AppendSelectedComponents
!include "selected-components.generated.nsh"
FunctionEnd

Function MergeInstalledComponents
!include "merge-components.generated.nsh"
FunctionEnd

Function un.RemoveSelectedComponents
!include "uninstall-components.generated.nsh"
FunctionEnd

Function LaunchDesktop
  SectionGetFlags ${SEC_DESKTOP} $0
  IntOp $0 $0 & ${SF_SELECTED}
  ${If} $0 != 0
    Exec "$INSTDIR\bin\wunder-desktop.exe"
  ${EndIf}
FunctionEnd

Function .onInit
  ReadRegStr $R1 HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\Wunder" "InstallLocation"
  ${IfNot} ${Errors}
    StrCpy $INSTDIR $R1
  ${EndIf}

!if "${ModernWindows}" == "1"
  ${IfNot} ${AtLeastWin10}
    MessageBox MB_ICONSTOP|MB_OK "此安装包需要 Windows 10 或更高版本。" /SD IDOK
    Abort
  ${EndIf}
  ${IfNot} ${RunningX64}
    MessageBox MB_ICONSTOP|MB_OK "此安装包需要 64 位 Windows。" /SD IDOK
    Abort
  ${EndIf}
!else
  ${IfNot} ${AtLeastWin7}
    MessageBox MB_ICONSTOP|MB_OK "此安装包需要 Windows 7 SP1 或更高版本。" /SD IDOK
    Abort
  ${EndIf}
  ${If} ${IsWin7}
    ${WinVerGetServicePackLevel} $0
    ${If} $0 < 1
      MessageBox MB_ICONSTOP|MB_OK "Windows 7 需要先安装 Service Pack 1。" /SD IDOK
      Abort
    ${EndIf}
  ${EndIf}
!endif

  ${GetParameters} $R0
  StrCpy $Repair ${BST_UNCHECKED}
  ClearErrors
  ${GetOptions} $R0 "/REPAIR" $R1
  ${IfNot} ${Errors}
    StrCpy $Repair ${BST_CHECKED}
  ${EndIf}
  ClearErrors
  ${GetOptions} $R0 "/DIR=" $R1
  ${IfNot} ${Errors}
    StrCpy $INSTDIR $R1
  ${EndIf}
  ClearErrors
  ${GetOptions} $R0 "/TASKS=" $TaskSpec
  ${IfNot} ${Errors}
    Call ApplyTaskSelection
  ${EndIf}
  ${StrStr} $R1 $R0 "/VERYSILENT"
  ${If} $R1 != ""
    SetSilent silent
  ${EndIf}
  ${StrStr} $R1 $R0 "/SILENT"
  ${If} $R1 != ""
    SetSilent silent
  ${EndIf}
FunctionEnd

Section "-Finalize"
  !insertmacro BeginStep inventory "保存组件记录和启动脚本"
  CreateDirectory "$INSTDIR\bin"
  StrCpy $SelectedComponents ""
  Call AppendSelectedComponents
  StrCpy $UninstallComponents ""
  ClearErrors
  FileOpen $0 "$INSTDIR\bin\wunder-install-components.txt" r
  ${IfNot} ${Errors}
    FileRead $0 $UninstallComponents
    FileClose $0
  ${EndIf}
  ClearErrors
  Call MergeInstalledComponents
  FileOpen $0 "$INSTDIR\bin\wunder-install-components.txt" w
  IfErrors metadata_error
  FileWrite $0 "$SelectedComponents"
  FileClose $0
  IfErrors metadata_error

  SectionGetFlags ${SEC_DESKTOP} $0
  IntOp $0 $0 & ${SF_SELECTED}
  ${If} $0 != 0
    FileOpen $0 "$INSTDIR\bin\desktop.cmd" w
    IfErrors metadata_error
    FileWrite $0 '@echo off$\r$\nstart "" "%~dp0wunder-desktop.exe" %*$\r$\n'
    FileClose $0
    IfErrors metadata_error
  ${EndIf}
  Call FinishStep

  SectionGetFlags ${SEC_CLI} $0
  IntOp $0 $0 & ${SF_SELECTED}
  ${If} $0 != 0
    !insertmacro BeginStep path "更新用户 PATH"
    Call AddAppToUserPath
    Call FinishStep
  ${EndIf}

  !insertmacro BeginStep uninstaller "写入卸载程序"
  WriteUninstaller "$INSTDIR\unins000.exe"
  IfErrors metadata_error
  Call FinishStep
  !insertmacro BeginStep registry "登记卸载信息"
  WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\Wunder" "DisplayName" "心舰 Wunder ${AppVersion}"
  WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\Wunder" "DisplayVersion" "${AppVersion}"
  WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\Wunder" "Publisher" "wunder"
  WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\Wunder" "DisplayIcon" "$INSTDIR\bin\wunder-desktop.exe"
  WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\Wunder" "InstallLocation" "$INSTDIR"
  WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\Wunder" "UninstallString" '"$INSTDIR\unins000.exe"'
  WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\Wunder" "QuietUninstallString" '"$INSTDIR\unins000.exe" /S'
  WriteRegDWORD HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\Wunder" "NoModify" 1
  WriteRegDWORD HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\Wunder" "NoRepair" 1
  IfErrors metadata_error
  Call FinishStep
  !insertmacro BeginStep shortcuts "更新快捷方式"
  CreateDirectory "$SMPROGRAMS\心舰"
  SetOutPath "$INSTDIR"
  CreateShortCut "$SMPROGRAMS\心舰\卸载心舰.lnk" "$INSTDIR\unins000.exe"
  ${If} ${SectionIsSelected} ${SEC_DESKTOP}
    CreateShortCut "$DESKTOP\wunder 桌面版.lnk" "$INSTDIR\bin\wunder-desktop.exe"
    CreateShortCut "$SMPROGRAMS\心舰\wunder 桌面版.lnk" "$INSTDIR\bin\wunder-desktop.exe"
  ${EndIf}
  ${If} ${SectionIsSelected} ${SEC_CLI}
    SetOutPath "$INSTDIR\workspace"
    CreateShortCut "$SMPROGRAMS\心舰\wunder 命令行.lnk" "$INSTDIR\bin\wunder-cli.exe"
  ${EndIf}
  Call FinishStep
  Call FinishInstall
  Goto finalize_done
metadata_error:
  MessageBox MB_ICONSTOP|MB_OK "$StepLabel 失败，请检查目录权限和磁盘空间后重试。" /SD IDOK
  Abort
finalize_done:
SectionEnd

Function un.onInit
  ${GetParameters} $R0
  ${UnStrStr} $R1 $R0 "/VERYSILENT"
  ${If} $R1 != ""
    SetSilent silent
  ${EndIf}
  ${UnStrStr} $R1 $R0 "/SILENT"
  ${If} $R1 != ""
    SetSilent silent
  ${EndIf}
FunctionEnd

Section "Uninstall"
  Call un.RemoveAppFromUserPath
  FileOpen $0 "$INSTDIR\bin\wunder-install-components.txt" r
  ${IfNot} ${Errors}
    FileRead $0 $UninstallComponents
    FileClose $0
    Call un.RemoveSelectedComponents
  ${EndIf}
  RMDir /r "$INSTDIR\opt\node"
  RMDir /r "$INSTDIR\opt\remotion"
  RMDir /r "$INSTDIR\bin"
  Delete "$INSTDIR\.wunder-home"
  Delete "$DESKTOP\wunder 桌面版.lnk"
  Delete "$SMPROGRAMS\心舰\wunder 桌面版.lnk"
  Delete "$SMPROGRAMS\心舰\wunder 命令行.lnk"
  Delete "$SMPROGRAMS\心舰\卸载心舰.lnk"
  RMDir "$SMPROGRAMS\心舰"
  DeleteRegKey HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\Wunder"
  RMDir "$INSTDIR\opt"
  RMDir "$INSTDIR"
SectionEnd
