; The Windows installer: per user, no admin. Built by package.ps1, which passes VERSION, SRC (the
; release folder), OUT, SIZE_KB and, to try it beside a real Bunshn, PRODUCT.
Unicode True
; The default zlib compression stays: NSIS's LZMA module is under the CPL (CLAUDE.md licence rule).
!include MUI2.nsh

!ifndef PRODUCT
  !define PRODUCT "Bunshn"
!endif
!define UNKEY "Software\Microsoft\Windows\CurrentVersion\Uninstall\${PRODUCT}"

Name "${PRODUCT}"
OutFile "${OUT}"
RequestExecutionLevel user
InstallDir "$LOCALAPPDATA\Programs\${PRODUCT}"
InstallDirRegKey HKCU "${UNKEY}" "InstallLocation"  ; an update goes where the last one went

!define MUI_ICON "${__FILEDIR__}\..\..\crates\bunshn-desktop\assets\icon\bunshn.ico"
!define MUI_UNICON "${MUI_ICON}"
!define MUI_FINISHPAGE_RUN "$INSTDIR\bunshn-desktop.exe"
!insertmacro MUI_PAGE_COMPONENTS
!insertmacro MUI_PAGE_INSTFILES
!insertmacro MUI_PAGE_FINISH
!insertmacro MUI_UNPAGE_CONFIRM
!insertmacro MUI_UNPAGE_INSTFILES
!insertmacro MUI_LANGUAGE "English"

; A running Bunshn (the desktop hides in the tray, its server goes on) locks its programs. Only the
; processes that run from $INSTDIR are looked for and stopped, never others of the same name.
!define FIND "$$d = $$env:BUNSHN_DIR; $$p = @(Get-CimInstance Win32_Process | Where-Object { $$_.ExecutablePath -in (Join-Path $$d 'bunshn-desktop.exe'), (Join-Path $$d 'bunshn-server.exe') })"
; The desktop first: the server it started then ends by itself.
!define STOP "$$p | Where-Object Name -eq 'bunshn-desktop.exe' | ForEach-Object { Stop-Process -Id $$_.ProcessId -Force }; $$s = @($$p | Where-Object Name -eq 'bunshn-server.exe' | ForEach-Object ProcessId); if ($$s) { Wait-Process -Id $$s -Timeout 5; Stop-Process -Id $$s -Force }; if ($$p) { Wait-Process -Id @($$p.ProcessId) -Timeout 10 }"

!macro CLOSE_RUNNING un
Function ${un}CloseRunning
  System::Call 'Kernel32::SetEnvironmentVariable(t "BUNSHN_DIR", t "$INSTDIR")'
  nsExec::Exec `"$SYSDIR\WindowsPowerShell\v1.0\powershell.exe" -NoProfile -NonInteractive -Command "${FIND}; if ($$p) { exit 10 }"`
  Pop $0
  ${If} $0 == 10
    MessageBox MB_OKCANCEL|MB_ICONEXCLAMATION "${PRODUCT} is running. It will be closed, with the agents it runs." /SD IDOK IDOK stop
    SetErrorLevel 2
    Abort
    stop:
    nsExec::Exec `"$SYSDIR\WindowsPowerShell\v1.0\powershell.exe" -NoProfile -NonInteractive -Command "$$ErrorActionPreference = 'SilentlyContinue'; ${FIND}; ${STOP}"`
    Pop $0
  ${EndIf}
FunctionEnd
!macroend
!insertmacro CLOSE_RUNNING ""
!insertmacro CLOSE_RUNNING "un."

Section "${PRODUCT}"
  SectionIn RO
  Call CloseRunning
  RMDir /r "$INSTDIR\.update"  ; what an update of Bunshn itself left (its update.rs)
  SetOutPath "$INSTDIR"
  SetOverwrite try
  ClearErrors
  File "${SRC}\bunshn-desktop.exe"
  File "${SRC}\bunshn-server.exe"
  File /r "${SRC}\licences"
  ${If} ${Errors}
    MessageBox MB_OK|MB_ICONSTOP "Some files could not be written. Quit ${PRODUCT} and run the installer again." /SD IDOK
    SetErrorLevel 2
    Abort
  ${EndIf}
  WriteUninstaller "$INSTDIR\uninstall.exe"
  CreateShortcut "$SMPROGRAMS\${PRODUCT}.lnk" "$INSTDIR\bunshn-desktop.exe"

  WriteRegStr HKCU "${UNKEY}" "DisplayName" "${PRODUCT}"
  WriteRegStr HKCU "${UNKEY}" "DisplayVersion" "${VERSION}"
  WriteRegStr HKCU "${UNKEY}" "DisplayIcon" "$INSTDIR\bunshn-desktop.exe,0"
  WriteRegStr HKCU "${UNKEY}" "Publisher" "Bunshn"
  WriteRegStr HKCU "${UNKEY}" "InstallLocation" "$INSTDIR"
  WriteRegStr HKCU "${UNKEY}" "UninstallString" '"$INSTDIR\uninstall.exe"'
  WriteRegStr HKCU "${UNKEY}" "QuietUninstallString" '"$INSTDIR\uninstall.exe" /S'
  WriteRegDWORD HKCU "${UNKEY}" "EstimatedSize" ${SIZE_KB}
  WriteRegDWORD HKCU "${UNKEY}" "NoModify" 1
  WriteRegDWORD HKCU "${UNKEY}" "NoRepair" 1
SectionEnd

Section /o "Desktop shortcut"
  CreateShortcut "$DESKTOP\${PRODUCT}.lnk" "$INSTDIR\bunshn-desktop.exe"
  WriteRegDWORD HKCU "${UNKEY}" "DesktopShortcut" 1
SectionEnd

; Removes what was installed, file by file: the folder may hold other things, and the threads and
; settings in %APPDATA%\bunshn stay.
Section "Uninstall"
  Call un.CloseRunning
  ClearErrors
  Delete "$INSTDIR\bunshn-desktop.exe"
  Delete "$INSTDIR\bunshn-server.exe"
  ${If} ${Errors}
    MessageBox MB_OK|MB_ICONSTOP "The programs could not be removed. Quit ${PRODUCT} and uninstall again." /SD IDOK
    SetErrorLevel 2
    Abort
  ${EndIf}
  RMDir /r "$INSTDIR\.update"
  ; All of them: an update may have brought others than this uninstaller knows.
  Delete "$INSTDIR\licences\*.*"
  RMDir "$INSTDIR\licences"
  Delete "$INSTDIR\uninstall.exe"
  RMDir "$INSTDIR"
  Delete "$SMPROGRAMS\${PRODUCT}.lnk"
  ReadRegDWORD $0 HKCU "${UNKEY}" "DesktopShortcut"
  ${If} $0 == 1
    Delete "$DESKTOP\${PRODUCT}.lnk"
  ${EndIf}
  DeleteRegKey HKCU "${UNKEY}"
SectionEnd
