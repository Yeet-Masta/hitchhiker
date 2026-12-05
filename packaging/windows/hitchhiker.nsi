; Hitchhiker's Windows installer. Built by package.ps1, which passes
; VERSION, SOURCE (the portable folder to install), ICON and OUTFILE.
;
; Installs for the current user only, under %LOCALAPPDATA%\Programs, so it
; needs no administrator rights. Settings, watch progress and the saved
; sign-in live in %APPDATA%\hitchhiker and survive an uninstall.

Unicode true
!include "MUI2.nsh"

!define UNINSTALL_KEY "Software\Microsoft\Windows\CurrentVersion\Uninstall\Hitchhiker"

Name "Hitchhiker"
OutFile "${OUTFILE}"
RequestExecutionLevel user
InstallDir "$LOCALAPPDATA\Programs\Hitchhiker"
InstallDirRegKey HKCU "Software\Hitchhiker" "InstallDir"
SetCompressor /SOLID lzma
BrandingText "Hitchhiker ${VERSION}"

!define MUI_ICON "${ICON}"
!define MUI_UNICON "${ICON}"
!define MUI_ABORTWARNING
!define MUI_FINISHPAGE_RUN "$INSTDIR\hitchhiker.exe"
!define MUI_FINISHPAGE_RUN_TEXT "Start Hitchhiker"

!insertmacro MUI_PAGE_DIRECTORY
!insertmacro MUI_PAGE_INSTFILES
!insertmacro MUI_PAGE_FINISH
!insertmacro MUI_UNPAGE_CONFIRM
!insertmacro MUI_UNPAGE_INSTFILES
!insertmacro MUI_LANGUAGE "English"

VIProductVersion "${VERSION}.0"
VIAddVersionKey "ProductName" "Hitchhiker"
VIAddVersionKey "FileDescription" "Hitchhiker installer"
VIAddVersionKey "FileVersion" "${VERSION}"
VIAddVersionKey "ProductVersion" "${VERSION}"
VIAddVersionKey "LegalCopyright" ""

Section "Hitchhiker"
  SetOutPath "$INSTDIR"
  File /r "${SOURCE}\*"
  WriteUninstaller "$INSTDIR\uninstall.exe"
  CreateShortcut "$SMPROGRAMS\Hitchhiker.lnk" "$INSTDIR\hitchhiker.exe"

  WriteRegStr HKCU "Software\Hitchhiker" "InstallDir" "$INSTDIR"
  WriteRegStr HKCU "${UNINSTALL_KEY}" "DisplayName" "Hitchhiker"
  WriteRegStr HKCU "${UNINSTALL_KEY}" "DisplayVersion" "${VERSION}"
  WriteRegStr HKCU "${UNINSTALL_KEY}" "DisplayIcon" "$INSTDIR\hitchhiker.exe"
  WriteRegStr HKCU "${UNINSTALL_KEY}" "InstallLocation" "$INSTDIR"
  WriteRegStr HKCU "${UNINSTALL_KEY}" "UninstallString" '"$INSTDIR\uninstall.exe"'
  WriteRegDWORD HKCU "${UNINSTALL_KEY}" "NoModify" 1
  WriteRegDWORD HKCU "${UNINSTALL_KEY}" "NoRepair" 1
SectionEnd

Section "Uninstall"
  ; Only what the installer put there: the folder may have been one the
  ; person chose, with other files in it.
  Delete "$SMPROGRAMS\Hitchhiker.lnk"
  Delete "$INSTDIR\hitchhiker.exe"
  Delete "$INSTDIR\av*.dll"
  Delete "$INSTDIR\sw*.dll"
  Delete "$INSTDIR\README.md"
  RMDir /r "$INSTDIR\licenses"
  Delete "$INSTDIR\uninstall.exe"
  RMDir "$INSTDIR"

  DeleteRegKey HKCU "${UNINSTALL_KEY}"
  DeleteRegKey HKCU "Software\Hitchhiker"
SectionEnd
