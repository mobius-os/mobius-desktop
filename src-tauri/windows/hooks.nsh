; Windows installer hooks (bundle > windows > nsis > installerHooks).
;
; Up to 0.2.1 the app was published as "Kodecta". Tauri remembers the install
; folder under Software\<publisher>\<product>, and its reinstall page hands that
; folder to the old uninstaller. With the publisher now "Möbius" that entry is
; missing on machines that had 0.2.x, so the default "Uninstall before
; installing" upgrade would fail with "unable to uninstall", and a silent
; upgrade would install a second copy in the default folder. Carry the old entry
; over before anything is installed, and drop it once the install is done.

; Tauri includes this file before it defines PRODUCTNAME and MANUPRODUCTKEY, so
; the function below has to spell them out. NSIS_HOOK_POSTINSTALL is expanded
; after those defines and fails the build if the two ever disagree.
!define MOBIUS_PRODUCTNAME "Möbius"
!define MOBIUS_PRODUCTKEY "Software\Möbius\${MOBIUS_PRODUCTNAME}"
!define MOBIUS_OLD_PRODUCTKEY "Software\Kodecta\${MOBIUS_PRODUCTNAME}"
!define MOBIUS_SCRIPTS "${__FILEDIR__}/../../scripts"

Var MobiusOldInstallDir
Var MobiusDefaultInstallDir

; None of Tauri's hooks run before the reinstall page, so the GUI calls this
; from MUI's own callback in .onGUIInit, which runs after .onInit has set the
; registry context and the install folder. Silent installs (/S) skip
; .onGUIInit, so NSIS_HOOK_PREINSTALL below calls it for them before any file
; is written. Once the new entry exists it does nothing, so it is safe to reach
; twice.
!define MUI_CUSTOMFUNCTION_GUIINIT MobiusCarryOverInstallFolder
Function MobiusCarryOverInstallFolder
  ReadRegStr $MobiusOldInstallDir SHCTX "${MOBIUS_PRODUCTKEY}" ""
  ${If} $MobiusOldInstallDir == ""
    ReadRegStr $MobiusOldInstallDir SHCTX "${MOBIUS_OLD_PRODUCTKEY}" ""
    ${If} $MobiusOldInstallDir != ""
      WriteRegStr SHCTX "${MOBIUS_PRODUCTKEY}" "" $MobiusOldInstallDir
      ; .onInit could not find the old folder either, so it chose the default;
      ; follow the old one unless /D= picked another.
      ${If} $INSTDIR == "$LOCALAPPDATA\${MOBIUS_PRODUCTNAME}"
        StrCpy $INSTDIR $MobiusOldInstallDir
      ${EndIf}
    ${EndIf}
  ${EndIf}
FunctionEnd

; Runs at the top of the Install section, right after SetOutPath $INSTDIR.
!macro NSIS_HOOK_PREINSTALL
  ${If} ${Silent}
    StrCpy $MobiusDefaultInstallDir $INSTDIR
    Call MobiusCarryOverInstallFolder
    ${If} $INSTDIR != $MobiusDefaultInstallDir
      ; SetOutPath already created the default folder; install into the old
      ; one instead and remove the default again if it is still empty.
      SetOutPath $INSTDIR
      RMDir $MobiusDefaultInstallDir
    ${EndIf}
  ${EndIf}
!macroend

!macro NSIS_HOOK_POSTINSTALL
  !if "${MOBIUS_PRODUCTKEY}" != "${MANUPRODUCTKEY}"
    !error "hooks.nsh: MOBIUS_PRODUCTKEY (${MOBIUS_PRODUCTKEY}) no longer matches Tauri's MANUPRODUCTKEY (${MANUPRODUCTKEY})"
  !endif
  DeleteRegKey SHCTX "${MOBIUS_OLD_PRODUCTKEY}"
  DeleteRegKey /ifempty SHCTX "Software\Kodecta"

  ; Tauri's own !uninstfinalize signs the uninstaller, but NSIS ignores it when
  ; that fails. This one runs after it and stops the build ("= 0").
  !if "${UNINSTALLERSIGNCOMMAND}" != ""
    !uninstfinalize 'sh "${MOBIUS_SCRIPTS}/check-windows-signing.sh" "%1"' = 0
  !endif
!macroend
