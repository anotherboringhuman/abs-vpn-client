# ABS VPN

Клиент сервиса [ABS VPN](https://absvpn.top) для Windows и Android. Вставляете ключ и подключаетесь одной кнопкой. Внутри нет рекламы, оплаты, регистрации и сбора статистики.

*Open-source client of the ABS VPN service for Windows and Android, built with Tauri 2, Rust, Kotlin and Xray-core. It works only with ABS VPN access keys. The documentation is in Russian.*

## Скачать

| Система | Файл |
| --- | --- |
| Windows 10 и 11, 64-бит | [Установщик](https://download.another.cool/app/ABS-VPN-windows-setup.exe) |
| Android 8 и новее | [APK](https://download.another.cool/app/ABS-VPN-android.apk) |
| Старые 32-битные Android | [APK](https://download.another.cool/app/ABS-VPN-android-armv7.apk) |

Ключ можно получить в [боте](https://t.me/abs_vpnbot). С ключами других сервисов приложение не работает.

### Файлы собирает GitHub

Настоящие версии собирает не наш компьютер, а GitHub: из кода с меткой версии, по открытому описанию [release.yml](.github/workflows/release.yml). Журнал каждой сборки виден всем во вкладке [Actions](https://github.com/anotherboringhuman/abs-vpn-client/actions), файлы лежат в [Releases](https://github.com/anotherboringhuman/abs-vpn-client/releases) и такие же — на сайте. К каждому GitHub прикладывает подписанное подтверждение, из какого коммита он собран. Проверить скачанный файл можно программой [GitHub CLI](https://cli.github.com):

```powershell
gh attestation verify ABS-VPN-windows-setup.exe -R anotherboringhuman/abs-vpn-client
```

APK подписаны одним и тем же ключом. SHA-256 его сертификата:

```
402b042666031b6b397654753bc339cf65418b72c7f4af888f530a61c7e2fb9d
```

## Что проверить в коде в первую очередь

| Вопрос | Где смотреть |
| --- | --- |
| Какие сайты идут через VPN, а какие напрямую | `config/app.json` → `routing`, описание — [docs/core.md](docs/core.md), «Правила для сайтов» |
| Кто отвечает на DNS-запросы | `config/app.json` → `dns`, [docs/core.md](docs/core.md), «DNS» |
| Что происходит при обрыве VPN | [docs/core.md](docs/core.md), «Kill Switch на Windows»: там же написано, чего он не делает |
| Как хранится ключ | `src-tauri/src/subscription.rs`: DPAPI на Windows, Keystore на Android |
| Что попадает в отчёт для поддержки | `crates/abs-core/src/report.rs`: ссылки, ключи и адреса вырезаются |
| Что может служба Windows | [docs/architecture.md](docs/architecture.md), «Windows» |

### Куда приложение обращается само

- **Домен подписки** — список серверов. Вместе с ключом уходят случайный id устройства, система, её версия и модель устройства: по ним сервис считает устройства.
- **Файл `app.json`** в трёх местах — действующие домены и новая версия. Ни ключа, ни id в этом запросе нет, подпись файла проверяется ([docs/app-json.md](docs/app-json.md)).
- **GitHub** — раз в сутки списки сайтов и адресов для маршрутов, только при включённом VPN.
- **Проверочные адреса** (Google и Cloudflare) — работает ли VPN; по первому измеряется и задержка серверов (`config/app.json` → `probe`).

## Сборка

Нужны Node.js 24 или новее и Rust. Для Android — ещё Java 21, Android SDK и NDK. Собирать на Windows: установщик и часть тестов работают только там. Папку проекта держите неглубоко, например `C:\abs-vpn-client`: иначе сборка Android упрётся в предел Windows на длину пути.

```powershell
npm ci
```

```powershell
node scripts/fetch.mjs
```

```powershell
npm run check
```

```powershell
npm run build:windows
```

```powershell
npm run build:android
```

`fetch.mjs` скачивает официальные релизы Xray-core и libXray и сверяет SHA-256 с `core/versions.json`. Сами `xray.exe` и `libXray.aar` он собирает из кода тех же релизов с правками из `core/patches`: поиск адресов сайтов не застывает на минуту, если соединение с DNS оборвалось молча, и новый отпечаток Firefox. Для этого нужен Git, а Go скрипт скачает сам в `~/.abs-vpn/core-build`; первый раз это занимает несколько минут. Готовые файлы появляются в `release/`.

Без ключей подписи получается тестовая сборка «ABS VPN Test». Она ставится рядом с настоящей и ей не мешает. Собранный вами файл не совпадёт с официальным байт в байт: у него другое название и другая подпись.

## Как устроено

| Папка | Что там |
| --- | --- |
| `src/` | Интерфейс: React и TypeScript |
| `src-tauri/` | Оболочка: окно, трей, подписка, обновления |
| `crates/abs-core/` | Логика без сети и системы: разбор подписки, подготовка конфига |
| `crates/abs-service/` | Служба Windows: ядро, туннель, Kill Switch |
| `crates/abs-probe/`, `crates/abs-geo/` | Проверка серверов, обновление списков |
| `plugins/abs-vpn/` | VPN на Android (Kotlin) и связь со службой на Windows |
| `scripts/` | Сборка, проверки и эталон подготовки конфига |
| `samples/` | Выдуманные примеры подписки для тестов |

Подробнее — [docs/architecture.md](docs/architecture.md), [docs/core.md](docs/core.md) и [docs/subscription.md](docs/subscription.md). «Владелец» в документах и комментариях — тот, кто ведёт сервис ABS VPN.

## Нашли уязвимость

Напишите [мне в личку](https://t.me/anotherboringhuman), а не в открытые Issues.

## Лицензия

Код — [GPL-3.0](LICENSE). Можно изучать, менять и распространять, но изменённую версию нужно распространять с открытым кодом и под той же лицензией. Название и логотип под неё не попадают. Условия и чужие части — в [NOTICE.md](NOTICE.md).
