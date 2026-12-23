; The installer for Windows: for the user who runs it, without administrator
; rights, so that the app can update itself the same way.
;
;   /S               without windows
;   /WAITFOR=<pid>   wait for this process first (the app that is updated)
;   /RELAUNCH        start the app at the end, also with /S
;   /D=<directory>   where to; the last one, without quotes
;
; windows.py passes VERSION, NUMBERS (four of them), SOURCE, OUTPUT, ICON, ARCH.

Unicode true
!include MUI2.nsh
!include LogicLib.nsh
!include FileFunc.nsh
!include x64.nsh
!include WinVer.nsh

!define NAME "waveterm-next"
!define PROGRAM "waveterm-next.exe"
!define UNINSTALL "Software\Microsoft\Windows\CurrentVersion\Uninstall\${NAME}"
!define WEBVIEW "Microsoft\EdgeUpdate\Clients\{F3017226-FE2A-4295-8BDF-00C3A9A7E4C5}"
!define WEBVIEW_SETUP "https://go.microsoft.com/fwlink/p/?LinkId=2124703"
!define SYNCHRONIZE 0x00100000
!define PATIENCE 30000

Name "${NAME}"
OutFile "${OUTPUT}"
InstallDir "$LOCALAPPDATA\Programs\${NAME}"
InstallDirRegKey HKCU "Software\${NAME}" "InstallDir"
RequestExecutionLevel user
SetCompressor /SOLID lzma
ManifestDPIAware true
BrandingText "${NAME} ${VERSION}"

VIProductVersion "${NUMBERS}"
VIAddVersionKey "ProductName" "${NAME}"
VIAddVersionKey "ProductVersion" "${VERSION}"
VIAddVersionKey "FileVersion" "${VERSION}"
VIAddVersionKey "FileDescription" "${NAME} installer"
VIAddVersionKey "LegalCopyright" "Apache-2.0"

!define MUI_ICON "${ICON}"
!define MUI_UNICON "${ICON}"
!define MUI_FINISHPAGE_RUN "$INSTDIR\${PROGRAM}"
!insertmacro MUI_PAGE_DIRECTORY
!insertmacro MUI_PAGE_INSTFILES
!insertmacro MUI_PAGE_FINISH
!insertmacro MUI_UNPAGE_CONFIRM
!insertmacro MUI_UNPAGE_INSTFILES
!insertmacro MUI_LANGUAGE "English"

Function .onInit
  ; GPUI draws with Direct3D 11 and ConPTY came with this version.
  ${IfNot} ${AtLeastWin10}
    MessageBox MB_ICONSTOP "${NAME} needs Windows 10 or newer." /SD IDOK
    Abort
  ${EndIf}
  !if "${ARCH}" == "arm64"
    ${IfNot} ${IsNativeARM64}
      MessageBox MB_ICONSTOP "This installer is for ARM processors." /SD IDOK
      Abort
    ${EndIf}
  !else
    ${IfNot} ${RunningX64}
      MessageBox MB_ICONSTOP "${NAME} needs a 64-bit Windows." /SD IDOK
      Abort
    ${EndIf}
  !endif
FunctionEnd

; A program that runs cannot be written over. Whoever is updated ends by itself;
; anybody else is asked to quit it.
!macro WAIT_FOR_APP
  ${GetParameters} $0
  ${GetOptions} $0 "/WAITFOR=" $1
  ${IfNot} ${Errors}
    System::Call 'kernel32::OpenProcess(i ${SYNCHRONIZE}, i 0, i r1) p .r2'
    ${If} $2 P<> 0
      System::Call 'kernel32::WaitForSingleObject(p r2, i ${PATIENCE})'
      System::Call 'kernel32::CloseHandle(p r2)'
    ${EndIf}
  ${EndIf}
  ${If} ${FileExists} "$INSTDIR\${PROGRAM}"
    StrCpy $3 0
    ${Do}
      ClearErrors
      FileOpen $2 "$INSTDIR\${PROGRAM}" a
      ${IfNot} ${Errors}
        FileClose $2
        ${ExitDo}
      ${EndIf}
      ${If} ${Silent}
        IntOp $3 $3 + 1
        ${If} $3 > 100
          SetErrorLevel 2
          Abort "${NAME} is still running"
        ${EndIf}
        Sleep 100
      ${Else}
        MessageBox MB_RETRYCANCEL|MB_ICONEXCLAMATION "${NAME} is running. Quit it to go on." IDRETRY +2
        Abort
      ${EndIf}
    ${Loop}
  ${EndIf}
!macroend

; Browser panes are drawn by Microsoft's WebView2, which Windows 11 has and
; Windows 10 may not. $0 is empty when it is missing.
Function FindWebView
  SetRegView 32
  ReadRegStr $0 HKLM "SOFTWARE\${WEBVIEW}" "pv"
  SetRegView 64
  ${If} $0 == ""
  ${OrIf} $0 == "0.0.0.0"
    ReadRegStr $0 HKCU "Software\${WEBVIEW}" "pv"
  ${EndIf}
  ${If} $0 == "0.0.0.0"
    StrCpy $0 ""
  ${EndIf}
FunctionEnd

Section "Install"
  SetRegView 64
  !insertmacro WAIT_FOR_APP

  ; What an older version had and this one has not must not stay.
  RMDir /r "$INSTDIR\bin"
  RMDir /r "$INSTDIR\schema"
  RMDir /r "$INSTDIR\tsunamiscaffold"
  RMDir /r "$INSTDIR\licenses"
  SetOutPath "$INSTDIR"
  ClearErrors
  File /r "${SOURCE}\*.*"
  ${If} ${Errors}
    SetErrorLevel 2
    Abort "The files could not be written"
  ${EndIf}
  WriteUninstaller "$INSTDIR\uninstall.exe"

  Call FindWebView
  ${If} $0 == ""
    DetailPrint "Fetching Microsoft's WebView2 for the browser panes"
    nsExec::ExecToLog 'curl.exe --fail --location --silent --show-error --output "$PLUGINSDIR\webview2.exe" "${WEBVIEW_SETUP}"'
    Pop $1
    ${If} $1 == "0"
      ExecWait '"$PLUGINSDIR\webview2.exe" /silent /install' $1
    ${EndIf}
    Call FindWebView
    ${If} $0 == ""
      MessageBox MB_ICONINFORMATION "Microsoft's WebView2 could not be installed, so browser panes will stay empty. You can install it later from Microsoft's website." /SD IDOK
    ${EndIf}
  ${EndIf}

  CreateShortcut "$SMPROGRAMS\${NAME}.lnk" "$INSTDIR\${PROGRAM}"
  ; An update does not bring back a shortcut that somebody removed.
  ReadRegStr $1 HKCU "${UNINSTALL}" "DisplayVersion"
  ${If} $1 == ""
    CreateShortcut "$DESKTOP\${NAME}.lnk" "$INSTDIR\${PROGRAM}"
  ${EndIf}

  WriteRegStr HKCU "Software\${NAME}" "InstallDir" "$INSTDIR"
  WriteRegStr HKCU "${UNINSTALL}" "DisplayName" "${NAME}"
  WriteRegStr HKCU "${UNINSTALL}" "DisplayVersion" "${VERSION}"
  WriteRegStr HKCU "${UNINSTALL}" "DisplayIcon" "$INSTDIR\${PROGRAM}"
  WriteRegStr HKCU "${UNINSTALL}" "Publisher" "petronijus"
  WriteRegStr HKCU "${UNINSTALL}" "URLInfoAbout" "https://github.com/petronijus/waveterm-next"
  WriteRegStr HKCU "${UNINSTALL}" "InstallLocation" "$INSTDIR"
  WriteRegStr HKCU "${UNINSTALL}" "UninstallString" '"$INSTDIR\uninstall.exe"'
  WriteRegStr HKCU "${UNINSTALL}" "QuietUninstallString" '"$INSTDIR\uninstall.exe" /S'
  WriteRegDWORD HKCU "${UNINSTALL}" "NoModify" 1
  WriteRegDWORD HKCU "${UNINSTALL}" "NoRepair" 1
  ${GetSize} "$INSTDIR" "/S=0K" $1 $2 $3
  WriteRegDWORD HKCU "${UNINSTALL}" "EstimatedSize" $1

  ${GetParameters} $1
  ClearErrors
  ${GetOptions} $1 "/RELAUNCH" $2
  ${IfNot} ${Errors}
    Exec '"$INSTDIR\${PROGRAM}"'
  ${EndIf}
SectionEnd

; The programs only. Terminals, settings and history stay in their directories.
Section "Uninstall"
  SetRegView 64
  !insertmacro WAIT_FOR_APP
  RMDir /r "$INSTDIR\bin"
  RMDir /r "$INSTDIR\schema"
  RMDir /r "$INSTDIR\tsunamiscaffold"
  RMDir /r "$INSTDIR\licenses"
  Delete "$INSTDIR\package"
  Delete "$INSTDIR\${PROGRAM}"
  Delete "$INSTDIR\uninstall.exe"
  RMDir "$INSTDIR"
  Delete "$SMPROGRAMS\${NAME}.lnk"
  Delete "$DESKTOP\${NAME}.lnk"
  DeleteRegKey HKCU "${UNINSTALL}"
  DeleteRegKey HKCU "Software\${NAME}"
SectionEnd
