# Лицензия и чужие части

Copyright (C) 2026 ABS VPN

This program is free software: you can redistribute it and/or modify it under the terms of the GNU General Public License, version 3, as published by the Free Software Foundation. It is distributed in the hope that it will be useful, but WITHOUT ANY WARRANTY; without even the implied warranty of MERCHANTABILITY or FITNESS FOR A PARTICULAR PURPOSE. See [LICENSE](LICENSE) for details.

## Additional permission under GNU GPL version 3 section 7

If you modify this Program, or any covered work, by linking or combining it with Wintun (or a modified version of that library), containing parts covered by the terms of the Wintun Prebuilt Binaries License, the licensors of this Program grant you additional permission to convey the resulting work.

## Название и логотип

По пункту 7(e) GPL-3.0 лицензия не даёт прав на название «ABS VPN», логотип и иконки приложения (`assets/logo`, `src-tauri/icons`, `plugins/abs-vpn/android/src/main/res/drawable/abs_mark.xml` и такие же файлы в `src-tauri/gen/android`). Их можно использовать, чтобы собрать неизменённую версию для себя.

Распространяете свою версию — смените название, иконку, имя пакета, домены и ключ подписи обновлений в `config/app.json`.

## Чужие части

| Что | Лицензия | Как используется |
| --- | --- | --- |
| [Xray-core](https://github.com/XTLS/Xray-core) | MPL-2.0 | Изменён один файл: `core/patches/xray-doh-stall.patch`. Собран с изменённой uTLS. На Windows — отдельная программа |
| [libXray](https://github.com/XTLS/libXray) | MIT | Файлы без изменений, собран с изменёнными Xray-core и uTLS. Ядро для Android |
| [uTLS](https://github.com/refraction-networking/utls) | BSD-3-Clause | Библиотека внутри ядра, изменена: `core/patches/utls-firefox-158.patch` |
| [Wintun](https://www.wintun.net) | Prebuilt Binaries License | Без изменений, драйвер загружает Xray. Исходный код открыт под GPL-2.0, готовый файл с подписью — под своей лицензией |
| [RoscomVPN geosite](https://github.com/anotherboringhuman/roscomvpn-geosite), [geoip](https://github.com/hydraponique/roscomvpn-geoip) | MIT | Списки сайтов и адресов |
| [domain-list-community](https://github.com/v2fly/domain-list-community) | MIT | Домены сервисов на экране «Сайты», `crates/abs-core/data/services.txt` |
| [Simple Icons](https://github.com/simple-icons/simple-icons) | CC0-1.0 | Значки сервисов, `assets/services`, кроме нарисованных нами (`"icon": "own"` в `config/services.json`). Сами знаки принадлежат владельцам сервисов |
| [flag-icons](https://github.com/lipis/flag-icons) | MIT | Флаги, `assets/flags` |
| [Onest](https://fonts.google.com/specimen/Onest), [JetBrains Mono](https://github.com/JetBrains/JetBrainsMono) | OFL-1.1 | Шрифты |

Xray-core, libXray и Wintun в репозитории не лежат: их скачивает и собирает `scripts/fetch.mjs`. Полный список библиотек с авторами и текстами лицензий — `src/licenses.json`, он же в приложении на экране «О приложении».
