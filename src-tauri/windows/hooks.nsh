; Windows installer hooks (bundle > windows > nsis > installerHooks).
;
; Up to 0.2.1 the app was published as "Kodecta". Tauri remembers the install
; folder under Software\<publisher>\<product>, and its reinstall page hands that
; folder to the old uninstaller. With the publisher now "Möbius" that entry is
; missing on machines that had 0.2.x, so the default "Uninstall before
; installing" upgrade would fail with "unable to uninstall". Carry the old entry
; over before the first page shows, and drop it once the install is done.

; Tauri includes this file before it defines PRODUCTNAME and MANUPRODUCTKEY, so
; the function below has to spell them out. NSIS_HOOK_POSTINSTALL is expanded
; after those defines and fails the build if the two ever disagree.
!define MOBIUS_PRODUCTNAME "Möbius"
!define MOBIUS_PRODUCTKEY "Software\Möbius\${MOBIUS_PRODUCTNAME}"
!define MOBIUS_OLD_PRODUCTKEY "Software\Kodecta\${MOBIUS_PRODUCTNAME}"

Var MobiusOldInstallDir

; None of Tauri's hooks run before the reinstall page, so this uses MUI's own
; callback from .onGUIInit, which runs after .onInit has set the registry
; context and the install folder. Silent installs show no pages and never run
; the old uninstaller, so they do not need it.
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

!macro NSIS_HOOK_POSTINSTALL
  !if "${MOBIUS_PRODUCTKEY}" != "${MANUPRODUCTKEY}"
    !error "hooks.nsh: MOBIUS_PRODUCTKEY (${MOBIUS_PRODUCTKEY}) no longer matches Tauri's MANUPRODUCTKEY (${MANUPRODUCTKEY})"
  !endif
  DeleteRegKey SHCTX "${MOBIUS_OLD_PRODUCTKEY}"
  DeleteRegKey /ifempty SHCTX "Software\Kodecta"
!macroend
