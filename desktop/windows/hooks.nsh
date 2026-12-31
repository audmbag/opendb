; The installer of Tauri only adds the files of a version and only removes those of its own. The names of the assets
; change with every version: the ones of the previous versions would pile up, then outlive the app.

!macro NSIS_HOOK_PREINSTALL
  ; Only where the app is already installed: the person may have chosen a folder that holds something else. The app is
  ; closed first, for it would lose its pages if the installation stopped here.
  ${If} ${FileExists} "$INSTDIR\${MAINBINARYNAME}.exe"
    !insertmacro CheckIfAppIsRunning "$INSTDIR\${MAINBINARYNAME}.exe" "${PRODUCTNAME}"
    RMDir /r "$INSTDIR\public\build"
  ${EndIf}
!macroend

!macro NSIS_HOOK_PREUNINSTALL
  !insertmacro CheckIfAppIsRunning "$INSTDIR\${MAINBINARYNAME}.exe" "${PRODUCTNAME}"
  RMDir /r "$INSTDIR\public\build"
!macroend
