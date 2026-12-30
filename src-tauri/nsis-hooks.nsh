!macro NSIS_HOOK_POSTINSTALL
  SetShellVarContext current
  ; Register PDF Studio in Windows "Open with" and Default Apps without changing the current default .pdf handler
  WriteRegStr SHELL_CONTEXT "Software\Classes\PDFStudio.pdf" "" "PDF Studio"
  WriteRegStr SHELL_CONTEXT "Software\Classes\PDFStudio.pdf" "FriendlyAppName" "PDF Studio"
  WriteRegStr SHELL_CONTEXT "Software\Classes\PDFStudio.pdf\DefaultIcon" "" "$INSTDIR\pdf-studio.exe,0"
  WriteRegStr SHELL_CONTEXT "Software\Classes\PDFStudio.pdf\shell" "" "Open"
  WriteRegStr SHELL_CONTEXT "Software\Classes\PDFStudio.pdf\shell\open" "" "Open"
  WriteRegStr SHELL_CONTEXT "Software\Classes\PDFStudio.pdf\shell\open\command" "" "$\"$INSTDIR\pdf-studio.exe$\" $\"%1$\""

  WriteRegStr SHELL_CONTEXT "Software\Classes\.pdf\OpenWithProgids" "PDFStudio.pdf" ""
  WriteRegStr SHELL_CONTEXT "Software\Classes\Applications\pdf-studio.exe" "FriendlyAppName" "PDF Studio"
  WriteRegStr SHELL_CONTEXT "Software\Classes\Applications\pdf-studio.exe\DefaultIcon" "" "$INSTDIR\pdf-studio.exe,0"
  WriteRegStr SHELL_CONTEXT "Software\Classes\Applications\pdf-studio.exe\shell\open\command" "" "$\"$INSTDIR\pdf-studio.exe$\" $\"%1$\""
  WriteRegStr SHELL_CONTEXT "Software\Classes\Applications\pdf-studio.exe\SupportedTypes" ".pdf" "application/pdf"

  WriteRegStr SHELL_CONTEXT "Software\PDF Studio\Capabilities" "ApplicationName" "PDF Studio"
  WriteRegStr SHELL_CONTEXT "Software\PDF Studio\Capabilities" "ApplicationDescription" "PDF Studio PDF Editor"
  WriteRegStr SHELL_CONTEXT "Software\PDF Studio\Capabilities\FileAssociations" ".pdf" "PDFStudio.pdf"
  WriteRegStr SHELL_CONTEXT "Software\RegisteredApplications" "PDF Studio" "Software\PDF Studio\Capabilities"

  WriteRegStr SHELL_CONTEXT "Software\Microsoft\Windows\CurrentVersion\App Paths\pdf-studio.exe" "" "$INSTDIR\pdf-studio.exe"
  WriteRegStr SHELL_CONTEXT "Software\Microsoft\Windows\CurrentVersion\App Paths\pdf-studio.exe" "Path" "$INSTDIR"

  System::Call 'shell32::SHChangeNotify(i 0x08000000, i 0, i 0, i 0)'
!macroend

!macro NSIS_HOOK_PREUNINSTALL
  SetShellVarContext current
  DeleteRegKey SHELL_CONTEXT "Software\Classes\PDFStudio.pdf"
  DeleteRegValue SHELL_CONTEXT "Software\Classes\.pdf\OpenWithProgids" "PDFStudio.pdf"
  DeleteRegKey SHELL_CONTEXT "Software\Classes\Applications\pdf-studio.exe"
  DeleteRegKey SHELL_CONTEXT "Software\PDF Studio"
  DeleteRegValue SHELL_CONTEXT "Software\RegisteredApplications" "PDF Studio"
  DeleteRegKey SHELL_CONTEXT "Software\Microsoft\Windows\CurrentVersion\App Paths\pdf-studio.exe"
  System::Call 'shell32::SHChangeNotify(i 0x08000000, i 0, i 0, i 0)'
!macroend
