Unicode true
ManifestDPIAware true
RequestExecutionLevel user

!include "MUI2.nsh"

!define UNINSTALL_KEY "Software\Microsoft\Windows\CurrentVersion\Uninstall\Converter"

Name "Converter"
OutFile "..\..\dist\Converter-${VERSION}-setup.exe"
InstallDir "$LOCALAPPDATA\Programs\Converter"
VIProductVersion "${VERSION}.0"
VIAddVersionKey "ProductName" "Converter"
VIAddVersionKey "FileDescription" "Converter Setup"
VIAddVersionKey "FileVersion" "${VERSION}"
VIAddVersionKey "ProductVersion" "${VERSION}"
VIAddVersionKey "LegalCopyright" "Copyright (c) 2026 ethanilott"

!define MUI_ICON "icon.ico"
!define MUI_UNICON "icon.ico"
!define MUI_WELCOMEFINISHPAGE_BITMAP "banner.bmp"
!define MUI_FINISHPAGE_RUN "$INSTDIR\converter.exe"
!insertmacro MUI_PAGE_INSTFILES
!insertmacro MUI_PAGE_FINISH
!insertmacro MUI_UNPAGE_CONFIRM
!insertmacro MUI_UNPAGE_INSTFILES
!insertmacro MUI_LANGUAGE "English"

Section
  SetOutPath $INSTDIR
  File "..\..\target\x86_64-pc-windows-gnu\release\converter.exe"
  CreateShortcut "$SMPROGRAMS\Converter.lnk" "$INSTDIR\converter.exe"
  WriteUninstaller "$INSTDIR\uninstall.exe"
  WriteRegStr HKCU "${UNINSTALL_KEY}" "DisplayName" "Converter"
  WriteRegStr HKCU "${UNINSTALL_KEY}" "DisplayVersion" "${VERSION}"
  WriteRegStr HKCU "${UNINSTALL_KEY}" "DisplayIcon" "$INSTDIR\converter.exe"
  WriteRegStr HKCU "${UNINSTALL_KEY}" "Publisher" "ethanilott"
  WriteRegStr HKCU "${UNINSTALL_KEY}" "UninstallString" '"$INSTDIR\uninstall.exe"'
  WriteRegStr HKCU "${UNINSTALL_KEY}" "QuietUninstallString" '"$INSTDIR\uninstall.exe" /S'
SectionEnd

Section "Uninstall"
  ExecWait '"$INSTDIR\converter.exe" --remove-menu'
  Delete "$INSTDIR\converter.exe"
  Delete "$INSTDIR\uninstall.exe"
  RMDir "$INSTDIR"
  Delete "$SMPROGRAMS\Converter.lnk"
  DeleteRegKey HKCU "${UNINSTALL_KEY}"
SectionEnd
