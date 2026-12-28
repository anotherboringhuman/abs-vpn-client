; Установщик Windows: служба ABS VPN ставится вместе с приложением и убирается вместе с ним.
; Служба сама умеет "install", "stop" и "uninstall" (crates/abs-service/src/service.rs).
; Файл в UTF-8 с BOM: иначе NSIS испортит русский текст.

; Обновление поверх идёт так: останавливаем службу, старые файлы отодвигаем (*.old), новые ложатся
; на пустое место, служба ставится и удаляет старые. Писать прямо поверх нельзя: через секунду
; после остановки Windows сама открывает файл ядра, и установка обрывалась на полпути
; (crates/abs-service/src/swap.rs). Любая неудача возвращает прежнюю версию.
Var AbsAside       ; 1 — старые файлы отодвинуты
Var AbsOldVersion  ; версия в списке программ до обновления
Var AbsUninstKey

; Возвращает прежние файлы и запускает прежнюю службу.
Function AbsRollback
  StrCpy $AbsAside 0
  SetOutPath $TEMP
  nsExec::Exec '"$PLUGINSDIR\abs-setup.exe" restore "$INSTDIR"'
  Pop $0
  nsExec::Exec '"$INSTDIR\abs-service.exe" install'
  Pop $0
  StrCmp $AbsOldVersion "" +2 0
    WriteRegStr SHCTX "$AbsUninstKey" "DisplayVersion" $AbsOldVersion
FunctionEnd

; Установка оборвалась посередине, например кончилось место на диске.
Function .onInstFailed
  StrCmp $AbsAside "1" 0 +2
    Call AbsRollback
FunctionEnd

; Что делать, когда обновить не вышло и прежняя версия уже на месте. Обновлялись из приложения —
; молча открываем его снова: пока висит вопрос, VPN был бы выключен. Иначе говорим человеку.
!macro ABS_NOT_UPDATED
  ${If} $PassiveMode = 1
  ${OrIf} ${Silent}
    SetAutoClose true
    Return
  ${EndIf}
  ${If} $LANGUAGE = 1049
    MessageBox MB_OK|MB_ICONEXCLAMATION "Не получилось обновить: файлы ABS VPN заняты другой программой. Прежняя версия осталась на месте. Перезагрузите компьютер и запустите установку ещё раз."
  ${Else}
    MessageBox MB_OK|MB_ICONEXCLAMATION "The update failed: another program is using ABS VPN files. The previous version is still in place. Restart your computer and run the installer again."
  ${EndIf}
  Abort
!macroend

!macro NSIS_HOOK_PREINSTALL
  StrCpy $AbsAside 0
  StrCpy $AbsUninstKey "${UNINSTKEY}"
  ReadRegStr $AbsOldVersion SHCTX "${UNINSTKEY}" "DisplayVersion"
  ${If} ${FileExists} "$INSTDIR\abs-service.exe"
  ${OrIf} ${FileExists} "$INSTDIR\abs-service.exe.old"
    ; Сначала тот же вопрос «закройте приложение», что установщик задаст и сам: если человек
    ; откажется, служба останется нетронутой.
    !insertmacro CheckIfAppIsRunning "$INSTDIR\${MAINBINARYNAME}.exe" "${PRODUCTNAME}"
    ; Останавливает и отодвигает новая служба: прежняя этого может ещё не уметь.
    InitPluginsDir
    File "/oname=$PLUGINSDIR\abs-setup.exe" "${TAURIDIR}\..\target\release\abs-service.exe"
    nsExec::Exec '"$PLUGINSDIR\abs-setup.exe" prepare "$INSTDIR"'
    Pop $0
    ${If} $0 != "0"
      ; Файлы остались на месте. Возвращаем службу, если её успели остановить.
      nsExec::Exec '"$INSTDIR\abs-service.exe" install'
      Pop $0
      !insertmacro ABS_NOT_UPDATED
    ${EndIf}
    StrCpy $AbsAside 1
    ; Только теперь, когда служба остановлена, открываем папку: пока служба работает от имени
    ; системы, её файлы никто другой менять не должен. Права — по наследству от родительской
    ; папки. В POSTINSTALL служба снова закроет папку на запись.
    nsExec::Exec '"$SYSDIR\icacls.exe" "$INSTDIR" /reset /T /C /Q'
    Pop $0
  ${EndIf}
  ; Не записался файл — без вопросов дальше: в POSTINSTALL служба сверит файлы и не примет такую
  ; установку.
  SetOverwrite try
!macroend

!macro NSIS_HOOK_POSTINSTALL
  SetOverwrite on
  ; Ставит службу или обновляет уже стоящую и запускает её. Файлы ядра она сверяет сама.
  StrCpy $0 "нет файла"
  ${If} ${FileExists} "$INSTDIR\${MAINBINARYNAME}.exe"
  ${AndIf} ${FileExists} "$INSTDIR\abs-service.exe"
    nsExec::Exec '"$INSTDIR\abs-service.exe" install'
    Pop $0
  ${EndIf}
  ${If} $0 != "0"
    ${If} $AbsAside = 1
      Call AbsRollback
      !insertmacro ABS_NOT_UPDATED
    ${ElseIf} $LANGUAGE = 1049
      MessageBox MB_OK|MB_ICONEXCLAMATION "Служба ABS VPN не установилась, VPN не включится. Перезагрузите компьютер и запустите установку ещё раз."
    ${Else}
      MessageBox MB_OK|MB_ICONEXCLAMATION "The ABS VPN service was not installed, the VPN will not start. Restart your computer and run the installer again."
    ${EndIf}
  ${EndIf}
  StrCpy $AbsAside 0
!macroend

!macro NSIS_HOOK_PREUNINSTALL
  !insertmacro CheckIfAppIsRunning "$INSTDIR\${MAINBINARYNAME}.exe" "${PRODUCTNAME}"
  ; Останавливает VPN и удаляет службу: адаптер и маршруты исчезают вместе с ядром,
  ; а правила Kill Switch служба снимает сама (это же делает и "stop"). Интернет открыт.
  nsExec::Exec '"$INSTDIR\abs-service.exe" uninstall'
  Pop $0
  ; Журнал службы.
  RMDir /r "$INSTDIR\logs"
  ; Скачанные геобазы.
  RMDir /r "$INSTDIR\geo"
  ; Запуск с системой: саму запись Run убирает установщик Tauri, а отметка диспетчера задач
  ; «включено/отключено» осталась бы. При обновлении её не трогаем.
  ${If} $UpdateMode <> 1
    DeleteRegValue HKCU "Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\Run" "${PRODUCTNAME}"
  ${EndIf}
!macroend

!macro NSIS_HOOK_POSTUNINSTALL
  ; Файл ядра мог быть занят самой Windows ещё пару секунд после остановки: пробуем до 10 секунд.
  StrCpy $0 0
  ${DoWhile} $0 < 20
    ; Только свои файлы: в папке может лежать и что-то чужое.
    Delete "$INSTDIR\core\xray.exe"
    Delete "$INSTDIR\core\wintun.dll"
    Delete "$INSTDIR\abs-service.exe"
    Delete "$INSTDIR\${MAINBINARYNAME}.exe"
    ; Остались от обновления, если были заняты.
    Delete "$INSTDIR\core\xray.exe.old"
    Delete "$INSTDIR\core\wintun.dll.old"
    Delete "$INSTDIR\core\geoip.dat.old"
    Delete "$INSTDIR\core\geosite.dat.old"
    Delete "$INSTDIR\core\LICENSE-Xray.txt.old"
    Delete "$INSTDIR\core\LICENSE-Wintun.txt.old"
    Delete "$INSTDIR\abs-service.exe.old"
    Delete "$INSTDIR\uninstall.exe.old"
    Delete "$INSTDIR\${MAINBINARYNAME}.exe.old"
    RMDir "$INSTDIR\core"
    RMDir "$INSTDIR"
    ${IfNot} ${FileExists} "$INSTDIR\core\xray.exe"
    ${AndIfNot} ${FileExists} "$INSTDIR\core\xray.exe.old"
    ${AndIfNot} ${FileExists} "$INSTDIR\abs-service.exe"
    ${AndIfNot} ${FileExists} "$INSTDIR\${MAINBINARYNAME}.exe"
      ${ExitDo}
    ${EndIf}
    Sleep 500
    IntOp $0 $0 + 1
  ${Loop}
!macroend
