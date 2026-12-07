; Remove directory links themselves. NSIS RMDir /r follows junctions.
Function un.RemoveWorkbenchData
  Exch $0
  Push $1
  Push $2
  Push $3
  System::Call 'kernel32::GetFileAttributesW(w r0) i.r3'
  ${If} $3 <> -1
    IntOp $1 $3 & 0x10
    ${If} $1 = 0
      Delete "$0"
    ${Else}
      IntOp $1 $3 & 0x400
      ${If} $1 = 0
        ClearErrors
        FindFirst $1 $2 "$0\*"
        find_next_entry:
        IfErrors finish_entries
          ${If} $2 != "."
          ${AndIf} $2 != ".."
            Push "$0\$2"
            Call un.RemoveWorkbenchData
          ${EndIf}
          ClearErrors
          FindNext $1 $2
          Goto find_next_entry
        finish_entries:
        FindClose $1
      ${EndIf}
      RMDir "$0"
    ${EndIf}
  ${EndIf}
  Pop $3
  Pop $2
  Pop $1
  Pop $0
FunctionEnd

!macro NSIS_HOOK_POSTUNINSTALL
  ${If} $DeleteAppDataCheckboxState = 1
  ${AndIf} $UpdateMode <> 1
    Push "$INSTDIR\data"
    Call un.RemoveWorkbenchData
    System::Call 'kernel32::GetFileAttributesW(w "$INSTDIR\data") i.r0'
    ${If} $0 <> -1
      SetErrorLevel 1
      IfSilent +2
      MessageBox MB_ICONEXCLAMATION|MB_OK "无法完整清理 $INSTDIR\data。请关闭占用该目录的程序。"
    ${EndIf}
    RMDir "$INSTDIR"
  ${EndIf}
!macroend
