; Parts of the Windows installer that Tauri's template runs (`installerHooks`).
;
; The app offers to open PDFs, but it must not become the program for them. Tauri's
; template (`FileAssociation.nsh`) writes our file type `signxline.pdf` into the default
; value of `Software\Classes\.pdf`, and what was there into the value
; `signxline.pdf_backup`. Windows uses the default value where the user has made no choice
; of their own. These hooks give it back, and list the app under "Open with" instead. The
; name is that of the association in `tauri.conf.json`.

!define PDF_KEY "Software\Classes\.pdf"
!define PDF_TYPE "signxline.pdf"

; If the default value is our type, puts the backup there, or nothing if there is none.
; Any other default value stays.
!macro GIVE_PDF_BACK
  Push $R0
  ReadRegStr $R0 SHCTX "${PDF_KEY}" ""
  ${If} $R0 == "${PDF_TYPE}"
    ReadRegStr $R0 SHCTX "${PDF_KEY}" "${PDF_TYPE}_backup"
    ${If} $R0 == ""
    ${OrIf} $R0 == "${PDF_TYPE}"
      DeleteRegValue SHCTX "${PDF_KEY}" ""
    ${Else}
      WriteRegStr SHCTX "${PDF_KEY}" "" "$R0"
    ${EndIf}
  ${EndIf}
  Pop $R0
!macroend

; Our type is there now only if an earlier installation broke off before the next hook.
; The template would then write it over the backup.
!macro NSIS_HOOK_PREINSTALL
  !insertmacro GIVE_PDF_BACK
!macroend

; After the template has registered the type.
!macro NSIS_HOOK_POSTINSTALL
  !insertmacro GIVE_PDF_BACK
  DeleteRegValue SHCTX "${PDF_KEY}" "${PDF_TYPE}_backup"
  WriteRegStr SHCTX "${PDF_KEY}\OpenWithProgids" "${PDF_TYPE}" ""
!macroend

; The template now restores the backup. So that must be what is there today, which
; another program may have written since.
!macro NSIS_HOOK_PREUNINSTALL
  !insertmacro GIVE_PDF_BACK
  Push $R0
  ReadRegStr $R0 SHCTX "${PDF_KEY}" ""
  WriteRegStr SHCTX "${PDF_KEY}" "${PDF_TYPE}_backup" "$R0"
  Pop $R0
!macroend

; Nothing of the app stays, and no empty default, which would hide the system's. The keys
; stay, because `DeleteRegKey /ifempty` looks for other keys only, and not for values.
!macro NSIS_HOOK_POSTUNINSTALL
  Push $R0
  DeleteRegValue SHCTX "${PDF_KEY}" "${PDF_TYPE}_backup"
  DeleteRegValue SHCTX "${PDF_KEY}\OpenWithProgids" "${PDF_TYPE}"
  ReadRegStr $R0 SHCTX "${PDF_KEY}" ""
  ${If} $R0 == ""
  ${OrIf} $R0 == "${PDF_TYPE}"
    DeleteRegValue SHCTX "${PDF_KEY}" ""
  ${EndIf}
  Pop $R0
!macroend
