Unicode True
!include "MUI2.nsh"
!include "LogicLib.nsh"

!ifndef VERSION
  !define VERSION "0.4.1"
!endif
!ifndef ROOT
  !define ROOT ".."
!endif
!ifndef EXEDIR
  !define EXEDIR "target/release"
!endif
!ifndef OUTFILE
  !define OUTFILE "../dist-installers/MomentOCR_${VERSION}_x64-setup.exe"
!endif

Name "须臾OCR"
OutFile "${OUTFILE}"
InstallDir "$PROGRAMFILES64\MomentOCR"
InstallDirRegKey HKLM "Software\MomentOCR" "InstallDir"
RequestExecutionLevel admin
SetCompressor /SOLID lzma

!define MUI_ICON "${ROOT}\icons\icon.ico"
!define MUI_UNICON "${ROOT}\icons\icon.ico"
!define MUI_WELCOMEFINISHPAGE_BITMAP "${ROOT}\windows\installer-sidebar.bmp"
!define MUI_UNWELCOMEFINISHPAGE_BITMAP "${ROOT}\windows\installer-sidebar.bmp"
!define MUI_HEADERIMAGE
!define MUI_HEADERIMAGE_BITMAP "${ROOT}\windows\installer-header.bmp"
!define MUI_HEADERIMAGE_UNBITMAP "${ROOT}\windows\installer-header.bmp"
!define MUI_ABORTWARNING

!insertmacro MUI_PAGE_WELCOME
!insertmacro MUI_PAGE_DIRECTORY
!insertmacro MUI_PAGE_INSTFILES
!define MUI_FINISHPAGE_RUN "$INSTDIR\moment-ocr.exe"
!define MUI_FINISHPAGE_RUN_TEXT "启动 须臾OCR"
!insertmacro MUI_PAGE_FINISH

!insertmacro MUI_UNPAGE_CONFIRM
!insertmacro MUI_UNPAGE_INSTFILES

!insertmacro MUI_LANGUAGE "SimpChinese"
!insertmacro MUI_LANGUAGE "English"

Section "须臾OCR"
  nsExec::Exec 'powershell -NoProfile -Command "Stop-Process -Force -ErrorAction SilentlyContinue -Name moment-ocr"'
  Pop $0
  nsExec::Exec 'powershell -NoProfile -Command "Stop-Process -Force -ErrorAction SilentlyContinue -Id (Get-Process llama-server -ErrorAction SilentlyContinue | Where-Object Path -eq \"$INSTDIR\resources\llama-runtime\llama-server.exe\").Id"'
  Pop $0

  Delete "$INSTDIR\moment-overlay-renderer.exe"
  Delete "$INSTDIR\moment_ocr_lib.dll"

  SetOutPath "$INSTDIR"
  File "${EXEDIR}\moment-ocr.exe"

  SetOutPath "$INSTDIR\scripts"
  File "${ROOT}\scripts\*.py"

  !if /FileExists "${ROOT}\resources\llama-runtime\llama-server.exe"
    SetOutPath "$INSTDIR\resources\llama-runtime"
    File /r "${ROOT}\resources\llama-runtime\*.*"
  !endif
  !if /FileExists "${ROOT}\resources\python-runtime\python-runtime.zip"
    SetOutPath "$INSTDIR\resources\python-runtime"
    File "${ROOT}\resources\python-runtime\python-runtime.zip"
  !endif

  WriteUninstaller "$INSTDIR\uninstall.exe"

  CreateDirectory "$SMPROGRAMS\须臾OCR"
  CreateShortcut "$SMPROGRAMS\须臾OCR\须臾OCR.lnk" "$INSTDIR\moment-ocr.exe"
  CreateShortcut "$SMPROGRAMS\须臾OCR\卸载 须臾OCR.lnk" "$INSTDIR\uninstall.exe"

  WriteRegStr HKLM "Software\MomentOCR" "InstallDir" "$INSTDIR"
  WriteRegStr HKLM "Software\Microsoft\Windows\CurrentVersion\Uninstall\MomentOCR" "DisplayName" "须臾OCR"
  WriteRegStr HKLM "Software\Microsoft\Windows\CurrentVersion\Uninstall\MomentOCR" "DisplayVersion" "${VERSION}"
  WriteRegStr HKLM "Software\Microsoft\Windows\CurrentVersion\Uninstall\MomentOCR" "Publisher" "MomentOCR"
  WriteRegStr HKLM "Software\Microsoft\Windows\CurrentVersion\Uninstall\MomentOCR" "DisplayIcon" "$INSTDIR\moment-ocr.exe"
  WriteRegStr HKLM "Software\Microsoft\Windows\CurrentVersion\Uninstall\MomentOCR" "InstallLocation" "$INSTDIR"
  WriteRegStr HKLM "Software\Microsoft\Windows\CurrentVersion\Uninstall\MomentOCR" "UninstallString" "$\"$INSTDIR\uninstall.exe$\""
  WriteRegDWORD HKLM "Software\Microsoft\Windows\CurrentVersion\Uninstall\MomentOCR" "NoModify" 1
  WriteRegDWORD HKLM "Software\Microsoft\Windows\CurrentVersion\Uninstall\MomentOCR" "NoRepair" 1
SectionEnd

Section "Uninstall"
  nsExec::Exec 'powershell -NoProfile -Command "Stop-Process -Force -ErrorAction SilentlyContinue -Name moment-ocr"'
  Pop $0
  nsExec::Exec 'powershell -NoProfile -Command "Stop-Process -Force -ErrorAction SilentlyContinue -Id (Get-Process llama-server -ErrorAction SilentlyContinue | Where-Object Path -eq \"$INSTDIR\resources\llama-runtime\llama-server.exe\").Id"'
  Pop $0

  RMDir /r "$INSTDIR\scripts"
  RMDir /r "$INSTDIR\resources"
  Delete "$INSTDIR\moment-ocr.exe"
  Delete "$INSTDIR\moment-overlay-renderer.exe"
  Delete "$INSTDIR\moment_ocr_lib.dll"
  Delete "$INSTDIR\uninstall.exe"
  RMDir "$INSTDIR"

  Delete "$SMPROGRAMS\须臾OCR\须臾OCR.lnk"
  Delete "$SMPROGRAMS\须臾OCR\卸载 须臾OCR.lnk"
  RMDir "$SMPROGRAMS\须臾OCR"

  DeleteRegKey HKLM "Software\Microsoft\Windows\CurrentVersion\Uninstall\MomentOCR"
  DeleteRegKey HKLM "Software\MomentOCR"
SectionEnd
