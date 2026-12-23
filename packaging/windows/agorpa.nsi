; AGORPA by CAX: per-user Windows installer (no administrator needed).
; Built by build-installer.ps1, which passes these defines:
;   VERSION, OUTFILE, ROOT (repo folder), BINDIR (folder with the release programs),
;   EXTID (Chrome extension development ID), and optionally
;   STOREID (Chrome Web Store ID), THIRDPARTY (path of THIRD-PARTY.txt), WITH_TRAY,
;   EULA (path of the licence text shown on a "License Agreement" page; the page is left
;   out when it is not given, and NSIS skips it in silent mode anyway).
; The icon is ${ROOT}\brand\agorpa\agorpa.ico; it is left out (NSIS default icon) if missing.
; Silent switches: /S  /D=<folder>  /NOAUTOSTART (leave out the start-at-sign-in entry)  /DELETEDATA (uninstaller only).
; Everything is written under the current user (HKCU, %LOCALAPPDATA%, the user's Start menu).
Unicode true
!include "MUI2.nsh"
!include "LogicLib.nsh"
!include "FileFunc.nsh"

!insertmacro GetParameters
!insertmacro GetOptions
!insertmacro GetSize
!insertmacro un.GetParameters
!insertmacro un.GetOptions

!define APPNAME "AGORPA"
!define UNKEY "Software\Microsoft\Windows\CurrentVersion\Uninstall\AGORPA"
!define RUNKEY "Software\Microsoft\Windows\CurrentVersion\Run"
!define HOSTNAME "org.cax.agorpa"
!define TRAYCLASS "AgorpaTrayWindow"
!define LOGFILE "$TEMP\agorpa-setup.log"

Name "${APPNAME}"
OutFile "${OUTFILE}"
InstallDir "$LOCALAPPDATA\Programs\AGORPA"
InstallDirRegKey HKCU "${UNKEY}" "InstallLocation"
RequestExecutionLevel user
SetCompressor /SOLID lzma
ManifestDPIAware true
BrandingText "AGORPA by CAX"
; Four numbers only: 0.1.0 -> 0.1.0.0 and 0.1.0-rc.1 -> 0.1.0.1 (build-installer.ps1 passes it).
!ifndef VERSION_NUM
  !define VERSION_NUM "${VERSION}.0"
!endif
VIProductVersion "${VERSION_NUM}"
VIAddVersionKey "ProductName" "AGORPA by CAX"
VIAddVersionKey "CompanyName" "CAX"
VIAddVersionKey "FileDescription" "AGORPA installer"
VIAddVersionKey "FileVersion" "${VERSION}"
VIAddVersionKey "LegalCopyright" "Copyright 2026 CAX"
!if /FileExists "${ROOT}\brand\agorpa\agorpa.ico"
  !define MUI_ICON "${ROOT}\brand\agorpa\agorpa.ico"
  !define MUI_UNICON "${ROOT}\brand\agorpa\agorpa.ico"
!endif

Var NoAutostart
Var DeleteData

!define MUI_ABORTWARNING
!ifdef EULA
  !insertmacro MUI_PAGE_LICENSE "${EULA}"
!endif
!insertmacro MUI_PAGE_DIRECTORY
!ifdef WITH_TRAY
  !insertmacro MUI_PAGE_COMPONENTS
!endif
!insertmacro MUI_PAGE_INSTFILES
!ifdef WITH_TRAY
  !define MUI_FINISHPAGE_RUN "$INSTDIR\agorpa-tray.exe"
!else
  !define MUI_FINISHPAGE_RUN "$INSTDIR\agorpa-window.exe"
!endif
!define MUI_FINISHPAGE_RUN_TEXT "Start AGORPA now"
!insertmacro MUI_PAGE_FINISH
!insertmacro MUI_UNPAGE_CONFIRM
!insertmacro MUI_UNPAGE_INSTFILES
!insertmacro MUI_LANGUAGE "English"

; Is it running? Adds its name to the list in $1 (uses $0).
!macro ADD_IF_RUNNING un exe
  Push "${exe}"
  Call ${un}IsRunning
  Pop $0
  ${If} $0 == 1
    ${If} $1 == ""
      StrCpy $1 "${exe}"
    ${Else}
      StrCpy $1 "$1, ${exe}"
    ${EndIf}
  ${EndIf}
!macroend

; ---- helpers, defined twice (installer and uninstaller) -------------------------------

; Log: Push a line, Call Log. The file is %TEMP%\agorpa-setup.log (read it after a silent run).
!macro DEFINE_HELPERS un
Function ${un}Log
  Exch $0
  Push $1
  FileOpen $1 "${LOGFILE}" a
  FileSeek $1 0 END
  FileWrite $1 "$0$\r$\n"
  FileClose $1
  Pop $1
  Pop $0
FunctionEnd

; Push a program name, Call IsRunning; pops "1" when this user has it running, else "0".
; Two checks, combined: (1) tasklist by name for the current user only (another user's copy
; does not block us); (2) the program in the install folder cannot be opened for writing
; (Windows locks a running .exe). If tasklist itself fails, that is logged and check (2)
; alone decides: a locked file in the install folder is exactly what would break us.
Function ${un}IsRunning
  Exch $0
  Push $1
  Push $2
  Push $3
  Push $4
  Push $5
  Push $6
  Push $7
  StrCpy $5 0
  ReadEnvStr $1 "USERDOMAIN"
  ReadEnvStr $2 "USERNAME"
  nsExec::ExecToStack 'tasklist /NH /FO CSV /FI "IMAGENAME eq $0" /FI "USERNAME eq $1\$2"'
  Pop $3
  Pop $6
  ; exit code is "error" or "timeout" when it did not run: compare as text, not as a number
  ${If} $3 != 0
    Push "tasklist did not run ($3) for $0: relying on the file lock check."
    Call ${un}Log
    Goto scandone
  ${EndIf}
  ; the CSV line holds the name in quotes when the program is running
  StrCpy $4 '"$0"'
  StrLen $2 $4
  StrCpy $1 0
  scan:
    StrCpy $7 $6 $2 $1
    ${If} $7 == $4
      StrCpy $5 1
      Goto scandone
    ${EndIf}
    ${If} $7 == ""
      Goto scandone
    ${EndIf}
    IntOp $1 $1 + 1
    Goto scan
  scandone:
  ${If} ${FileExists} "$INSTDIR\$0"
    ClearErrors
    FileOpen $1 "$INSTDIR\$0" a
    ${If} ${Errors}
      StrCpy $5 1
    ${Else}
      FileClose $1
    ${EndIf}
  ${EndIf}
  StrCpy $0 $5
  Pop $7
  Pop $6
  Pop $5
  Pop $4
  Pop $3
  Pop $2
  Pop $1
  Exch $0
FunctionEnd

; Stop for good: $R8 = log line, $R9 = text for the message box. Exit code 3, nothing changed.
; Quit (not Abort) because this runs inside a Section, where Abort would leave the exit code
; at NSIS' own "aborted" value; SetErrorLevel + Quit is the documented way to pick the code.
; shortcut: not run here (no Windows); the CI check "exit code 3" is what proves it.
Function ${un}Refuse
  Push $R8
  Call ${un}Log
  MessageBox MB_OK|MB_ICONSTOP "$R9" /SD IDOK
  SetErrorLevel 3
  Quit
FunctionEnd

; Called at the start of the real work (after the user confirmed, never from onInit).
; 1. Chrome (agorpa-chrome-host.exe) and AI clients (agorpa-mcp.exe) keep their programs alive:
;    never asked to quit, never killed. If either runs, stop with a clear message (3 s grace).
; 2. Ask the tray to quit politely (WM_CLOSE), wait up to 10 seconds for agorpad, the tray
;    and the window to be gone. Never kills anything. If they stay, stop with a message.
; Stopping = exit code 3 in silent mode, the reason in %TEMP%\agorpa-setup.log, nothing changed.
Function ${un}QuitApp
  Push $0
  Push $1
  Push $2
  StrCpy $2 0
  held:
    StrCpy $1 ""
    !insertmacro ADD_IF_RUNNING "${un}" "agorpa-chrome-host.exe"
    !insertmacro ADD_IF_RUNNING "${un}" "agorpa-mcp.exe"
    ${If} $1 == ""
      Goto heldok
    ${EndIf}
    ${If} $2 >= 3
      StrCpy $R8 "FAILED: $1 is running (kept alive by Chrome or an AI assistant). Nothing was changed. Close Chrome / your AI assistant, then try again."
      StrCpy $R9 "AGORPA cannot continue: $1 is in use by Chrome or an AI assistant.$\r$\n$\r$\nClose Chrome / your AI assistant, then try again. Nothing was changed."
      Call ${un}Refuse
    ${EndIf}
    Sleep 1000
    IntOp $2 $2 + 1
    Goto held
  heldok:
  FindWindow $0 "${TRAYCLASS}"
  ${If} $0 = 0
    ; a hidden message-only window is not found by FindWindow
    System::Call 'user32::FindWindowExW(p -3, p 0, w "${TRAYCLASS}", p 0) p .r0'
  ${EndIf}
  ${If} $0 <> 0
    Push "Asking the AGORPA tray to quit (WM_CLOSE)."
    Call ${un}Log
    System::Call 'user32::PostMessageW(p r0, i 0x10, p 0, p 0) i .r1'
  ${EndIf}
  StrCpy $2 0
  check:
    StrCpy $1 ""
    !insertmacro ADD_IF_RUNNING "${un}" "agorpad.exe"
    !insertmacro ADD_IF_RUNNING "${un}" "agorpa-tray.exe"
    !insertmacro ADD_IF_RUNNING "${un}" "agorpa-window.exe"
    ${If} $1 == ""
      Goto ok
    ${EndIf}
    ${If} $2 >= 10
      StrCpy $R8 "FAILED: $1 is still running after 10 seconds. Nothing was changed. Quit AGORPA from its tray icon, then run this again."
      StrCpy $R9 "AGORPA is still running ($1).$\r$\n$\r$\nQuit it from its icon in the tray (near the clock), then run this again. Nothing was changed."
      Call ${un}Refuse
    ${EndIf}
    Sleep 1000
    IntOp $2 $2 + 1
    Goto check
  ok:
  Pop $2
  Pop $1
  Pop $0
FunctionEnd
!macroend
!insertmacro DEFINE_HELPERS ""
!insertmacro DEFINE_HELPERS "un."

; Push a string, Call EscapeBackslashes: pops it with every \ doubled (for the JSON manifest).
Function EscapeBackslashes
  Exch $0
  Push $1
  Push $2
  Push $3
  StrCpy $1 ""
  StrCpy $2 0
  loop:
    StrCpy $3 $0 1 $2
    ${If} $3 == ""
      Goto done
    ${EndIf}
    ${If} $3 == "\"
      StrCpy $1 "$1\\"
    ${Else}
      StrCpy $1 "$1$3"
    ${EndIf}
    IntOp $2 $2 + 1
    Goto loop
  done:
  StrCpy $0 $1
  Pop $3
  Pop $2
  Pop $1
  Exch $0
FunctionEnd

; ---- installer ------------------------------------------------------------------------



Section "-AGORPA" SecMain
  ; upgrade over a running copy: ask it to quit first (here, after the user confirmed, so that
  ; merely opening the installer and cancelling never stops AGORPA)
  Call QuitApp
  SetOutPath "$INSTDIR"
  File "${BINDIR}\agorpad.exe"
  File "${BINDIR}\agorpa-window.exe"
  File "${BINDIR}\agorpa-chrome-host.exe"
  File "${BINDIR}\agorpa-mcp.exe"
  !ifdef WITH_TRAY
    File "${BINDIR}\agorpa-tray.exe"
  !endif
  File "${ROOT}\LICENSE"
  !ifdef THIRDPARTY
    File "${THIRDPARTY}"
  !endif
  SetOutPath "$INSTDIR\chrome-helper"
  File /r "${ROOT}\chrome-helper\*.*"
  SetOutPath "$INSTDIR"

  ; The native-messaging manifest: Chrome starts the host only for the listed extensions.
  Push "$INSTDIR\agorpa-chrome-host.exe"
  Call EscapeBackslashes
  Pop $R0
  StrCpy $R1 '"chrome-extension://${EXTID}/"'
  !ifdef STOREID
    StrCpy $R1 '$R1,"chrome-extension://${STOREID}/"'
  !endif
  ; Chrome requires UTF-8 (no BOM). FileWrite would write the ANSI code page, which breaks
  ; a path with a letter such as the e in Zoe-with-diaeresis, so convert to UTF-8 and write the bytes.
  StrCpy $R2 '{"name":"${HOSTNAME}","description":"AGORPA by CAX","path":"$R0","type":"stdio","allowed_origins":[$R1]}$\n'
  System::Call 'kernel32::WideCharToMultiByte(i 65001, i 0, w r12, i -1, p 0, i 0, p 0, p 0) i .r1'
  System::Alloc $1
  Pop $2
  System::Call 'kernel32::WideCharToMultiByte(i 65001, i 0, w r12, i -1, p r2, i r1, p 0, p 0) i .r3'
  IntOp $1 $1 - 1
  FileOpen $4 "$INSTDIR\${HOSTNAME}.json" w
  System::Call 'kernel32::WriteFile(p r4, p r2, i r1, *i .r5, p 0) i .r6'
  FileClose $4
  System::Free $2
  ${If} $3 = 0
  ${OrIf} $6 = 0
    Push "FAILED: could not write the native-messaging manifest (convert $3, write $6)."
    Call Log
    MessageBox MB_OK|MB_ICONSTOP "AGORPA could not write its Chrome manifest." /SD IDOK
    SetErrorLevel 4
    Quit
  ${EndIf}

  ; Chrome, Chromium and Edge find the host through these per-user keys.
  WriteRegStr HKCU "Software\Google\Chrome\NativeMessagingHosts\${HOSTNAME}" "" "$INSTDIR\${HOSTNAME}.json"
  WriteRegStr HKCU "Software\Chromium\NativeMessagingHosts\${HOSTNAME}" "" "$INSTDIR\${HOSTNAME}.json"
  WriteRegStr HKCU "Software\Microsoft\Edge\NativeMessagingHosts\${HOSTNAME}" "" "$INSTDIR\${HOSTNAME}.json"

  ; Offer the Web Store extension to Chrome. NOT verified: whether Chrome honours this
  ; per-user (HKCU) key; the documented one is HKLM\...\Wow6432Node, which needs admin and
  ; is deliberately not used. Needs a real-Chrome check (docs/wp13-installer.md).
  !ifdef STOREID
    WriteRegStr HKCU "Software\Google\Chrome\Extensions\${STOREID}" "update_url" "https://clients2.google.com/service/update2/crx"
  !endif

  ; The shortcut shows the program's own icon. shortcut: no AppUserModelID on it (stock NSIS
  ; has no plug-in for that), so the window does not set one either: Windows then groups the
  ; taskbar button with the shortcut by program path. See docs/wp13-windows-polish.md.
  CreateShortcut "$SMPROGRAMS\AGORPA.lnk" "$INSTDIR\agorpa-window.exe"

  WriteUninstaller "$INSTDIR\uninstall.exe"
  ${GetSize} "$INSTDIR" "/S=0K" $0 $1 $2
  WriteRegStr HKCU "${UNKEY}" "DisplayName" "AGORPA by CAX"
  WriteRegStr HKCU "${UNKEY}" "DisplayVersion" "${VERSION}"
  WriteRegStr HKCU "${UNKEY}" "Publisher" "CAX"
  WriteRegStr HKCU "${UNKEY}" "InstallLocation" "$INSTDIR"
  WriteRegStr HKCU "${UNKEY}" "UninstallString" '"$INSTDIR\uninstall.exe"'
  WriteRegStr HKCU "${UNKEY}" "DisplayIcon" "$INSTDIR\agorpa-window.exe,0"
  WriteRegDWORD HKCU "${UNKEY}" "NoModify" 1
  WriteRegDWORD HKCU "${UNKEY}" "NoRepair" 1
  WriteRegDWORD HKCU "${UNKEY}" "EstimatedSize" $0
  Push "Installed ${VERSION} to $INSTDIR"
  Call Log
SectionEnd

!ifdef WITH_TRAY
; Start with Windows: the tray program, which starts the service hidden. Ticked by default.
Section "Start AGORPA when I sign in" SecAuto
  WriteRegStr HKCU "${RUNKEY}" "AGORPA" '"$INSTDIR\agorpa-tray.exe"'
SectionEnd
!endif

Function .onInit
  ; "Start AGORPA when I sign in" is a ticked box on the components page. Silent installs keep
  ; the default (ticked); /NOAUTOSTART unticks it.
  StrCpy $NoAutostart 0
  ${GetParameters} $0
  ClearErrors
  ${GetOptions} $0 "/NOAUTOSTART" $1
  ${IfNot} ${Errors}
    StrCpy $NoAutostart 1
  ${EndIf}
  !ifdef WITH_TRAY
    ${If} $NoAutostart = 1
      SectionSetFlags ${SecAuto} 0
    ${EndIf}
  !endif
  Push "Setup ${VERSION} starting, folder $INSTDIR"
  Call Log
FunctionEnd

; ---- uninstaller ----------------------------------------------------------------------

Function un.onInit
  StrCpy $DeleteData 0
  ${un.GetParameters} $0
  ClearErrors
  ${un.GetOptions} $0 "/DELETEDATA" $1
  ${IfNot} ${Errors}
    StrCpy $DeleteData 1
  ${EndIf}
  Push "Uninstall starting, folder $INSTDIR"
  Call un.Log
FunctionEnd

; Delete a file; if it is still there afterwards (locked), schedule it for the next restart
; (/REBOOTOK) and log it, so that it is never silently left behind.
!macro DEL name
  Delete /REBOOTOK "$INSTDIR\${name}"
  ${If} ${FileExists} "$INSTDIR\${name}"
    Push "Could not remove ${name} now (in use); it is scheduled for removal at the next restart."
    Call un.Log
  ${EndIf}
!macroend

Section "Uninstall"
  ; only now, after the user confirmed: quit a running copy (exit code 3 if that is not possible)
  Call un.QuitApp

  ; 1. files first
  !insertmacro DEL "agorpad.exe"
  !insertmacro DEL "agorpa-window.exe"
  !insertmacro DEL "agorpa-chrome-host.exe"
  !insertmacro DEL "agorpa-mcp.exe"
  !insertmacro DEL "agorpa-tray.exe"
  !insertmacro DEL "LICENSE"
  !insertmacro DEL "THIRD-PARTY.txt"
  !insertmacro DEL "${HOSTNAME}.json"
  ; only our own sub-folder is removed recursively, never the install folder itself
  RMDir /r /REBOOTOK "$INSTDIR\chrome-helper"
  ${If} ${FileExists} "$INSTDIR\chrome-helper"
    Push "Could not remove the chrome-helper folder now; it is scheduled for removal at the next restart."
    Call un.Log
  ${EndIf}
  Delete "$SMPROGRAMS\AGORPA.lnk"

  ; 2. the user's data
  ; The user's data stays unless they say so (default: keep). Silent: /DELETEDATA.
  ${If} $DeleteData = 0
    MessageBox MB_YESNO|MB_ICONQUESTION|MB_DEFBUTTON2 "Also delete your AGORPA data (settings and history)?$\r$\n$\r$\nChoose No to keep it for a later reinstall." /SD IDNO IDNO keep
    StrCpy $DeleteData 1
    keep:
  ${EndIf}
  ${If} $DeleteData = 1
    RMDir /r "$APPDATA\agorpa"
    RMDir /r "$LOCALAPPDATA\agorpa"
    Push "Deleted the user's AGORPA data."
    Call un.Log
  ${Else}
    Push "Kept the user's AGORPA data."
    Call un.Log
  ${EndIf}

  Delete "$INSTDIR\uninstall.exe"
  RMDir "$INSTDIR"

  ; 3. registry last, after every file delete was attempted
  DeleteRegKey HKCU "Software\Google\Chrome\NativeMessagingHosts\${HOSTNAME}"
  DeleteRegKey HKCU "Software\Chromium\NativeMessagingHosts\${HOSTNAME}"
  DeleteRegKey HKCU "Software\Microsoft\Edge\NativeMessagingHosts\${HOSTNAME}"
  !ifdef STOREID
    DeleteRegKey HKCU "Software\Google\Chrome\Extensions\${STOREID}"
  !endif
  DeleteRegValue HKCU "${RUNKEY}" "AGORPA"
  DeleteRegKey HKCU "${UNKEY}"
  Push "Uninstalled."
  Call un.Log
SectionEnd
