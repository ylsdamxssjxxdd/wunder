Var Repair
Var UiRepair
Var Digest
Var Marker
Var Probe
Var ProbeBytes
Var ProbeStamp
Var InstallStart
Var TimingLog
Var StepStart
Var StepName
Var StepLabel
Var StepAction

Function StartInstall
  SetDetailsPrint none
  System::Call 'kernel32::GetTickCount() i .r0'
  StrCpy $InstallStart $0
  SetOutPath "$INSTDIR"
  CreateDirectory "$INSTDIR\logs"
  FileOpen $TimingLog "$INSTDIR\logs\installer-timing.log" w
  ${IfNot} ${Errors}
    FileWrite $TimingLog "version=${AppVersion} modern=${ModernWindows} repair=$Repair$\r$\n"
  ${EndIf}
  ClearErrors
FunctionEnd

!macro BeginStep Key Label
  StrCpy $StepName "${Key}"
  StrCpy $StepLabel "${Label}"
  StrCpy $StepAction "done"
  System::Call 'kernel32::GetTickCount() i .r0'
  StrCpy $StepStart $0
  SetDetailsPrint both
  DetailPrint "正在处理：$StepLabel…"
  SetDetailsPrint none
  ${If} $TimingLog != ""
    FileWrite $TimingLog "begin $StepName$\r$\n"
  ${EndIf}
  ClearErrors
!macroend

Function FinishStep
  System::Call 'kernel32::GetTickCount() i .r0'
  IntOp $0 $0 - $StepStart
  ${If} $TimingLog != ""
    FileWrite $TimingLog "$StepName $StepAction $0 ms$\r$\n"
  ${EndIf}
  StrCpy $1 "完成"
  ${If} $StepAction == "skipped"
    StrCpy $1 "未变化，已跳过"
  ${ElseIf} $StepAction == "repaired"
    StrCpy $1 "已修复"
  ${ElseIf} $StepAction == "failed"
    StrCpy $1 "失败"
  ${EndIf}
  SetDetailsPrint both
  DetailPrint "$StepLabel：$1（$0 ms）"
  SetDetailsPrint none
  StrCpy $StepName ""
  ClearErrors
FunctionEnd

Function .onInstFailed
  ${If} $StepName != ""
    StrCpy $StepAction "failed"
    Call FinishStep
  ${EndIf}
  ${If} $TimingLog != ""
    FileClose $TimingLog
  ${EndIf}
FunctionEnd

Function FinishInstall
  StrCpy $StepName "total"
  StrCpy $StepLabel "安装总计"
  StrCpy $StepStart $InstallStart
  Call FinishStep
  ${If} $TimingLog != ""
    FileClose $TimingLog
    StrCpy $TimingLog ""
  ${EndIf}
  SetDetailsPrint both
FunctionEnd

; The hash describes the packaged tree. Check one installed entry point, not
; thousands of files. A repair deliberately bypasses the entire fast path.
Function ReadProbeStamp
  StrCpy $ProbeStamp ""
  ClearErrors
  FileOpen $0 "$Probe" r
  IfErrors done
  FileSeek $0 0 END $1
  FileClose $0
  GetFileTime "$Probe" $2 $3
  IfErrors done
  StrCmp $1 $ProbeBytes 0 done
  StrCpy $ProbeStamp "v1:${ModernWindows}:$Digest:$2:$3"
done:
  ClearErrors
FunctionEnd

Function CheckComponent
  StrCpy $StepAction "installed"
  ${If} $Repair == ${BST_CHECKED}
    StrCpy $StepAction "repaired"
    Goto replace
  ${EndIf}
  IfFileExists "$Marker" 0 replace
  Call ReadProbeStamp
  StrCmp $ProbeStamp "" replace
  FileOpen $0 "$Marker" r
  IfErrors replace
  FileRead $0 $1
  FileClose $0
  IfErrors replace
  StrCmp $1 $ProbeStamp 0 replace
  StrCpy $StepAction "skipped"
  Return
replace:
  ; Never let an interrupted repair leave a valid stamp for a partial tree.
  ClearErrors
  Delete "$Marker"
  IfFileExists "$Marker" 0 +2
    Call ComponentFailed
  ClearErrors
FunctionEnd

Function CommitComponent
  ${If} ${Errors}
    Call ComponentFailed
  ${EndIf}
  Call ReadProbeStamp
  ${If} $ProbeStamp == ""
    Call ComponentFailed
  ${EndIf}
  FileOpen $0 "$Marker" w
  IfErrors failed
  FileWrite $0 "$ProbeStamp"
  FileClose $0
  IfErrors failed
  Return
failed:
  Delete "$Marker"
  Call ComponentFailed
FunctionEnd

Function ComponentFailed
  MessageBox MB_ICONSTOP|MB_OK "无法更新 $StepLabel。请检查磁盘空间和目录权限，关闭正在使用该组件的程序后重试。" /SD IDOK
  Abort
FunctionEnd
