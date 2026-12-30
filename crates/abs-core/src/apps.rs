//! Какие приложения идут через VPN: выбор человека на экране «Приложения».
//!
//! Приложение, которое идёт через VPN, живёт по правилам владельца и по выбору сайтов (`sites`),
//! остальные — так, будто VPN нет. Отмеченному приложению можно дать свою локацию (`places`):
//! оно работает так, будто на главной выбрана она, и выбор сайтов на него не действует.
//!
//! У каждого режима свой список. С общим списком смена режима переворачивала бы смысл: банк,
//! который пустили мимо VPN, стал бы единственным приложением внутри него.
//!
//! Как выбор становится правилами ядра на Windows — в `split`. На Android его исполняет система.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::Secret;
use crate::ipc::valid_server_id;
use crate::prepare::Platform;
use crate::sites::Picks;

/// Столько приложений в списке не бывает: длиннее — файл испорчен.
const MAX_APPS: usize = 2_000;
const MAX_ID: usize = 255;
/// Самый длинный путь к программе Windows, в байтах UTF-8.
const MAX_PATH: usize = 2_000;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Mode {
    /// «Все, кроме выбранных»: отмеченные идут мимо VPN.
    #[default]
    Except,
    /// «Только выбранные»: через VPN идут отмеченные, остальные — мимо.
    Only,
}

/// Настройка целиком: то же, что `Apps` в `src/vpn/types.ts`.
///
/// Приложение Android — имя пакета. Программа Windows — одно из трёх:
/// - папка с чертой на конце (`C:\Program Files\Mozilla Firefox\`): всё, что из неё запущено;
/// - один файл (`D:\Tools\app.exe`);
/// - программа из Microsoft Store: её семейство (`Name_8wekyb3d8bbwe`), потому что папка
///   у каждой версии своя.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Apps {
    pub mode: Mode,
    /// Отмеченные в режиме «Все, кроме выбранных».
    pub except: BTreeSet<String>,
    /// Отмеченные в режиме «Только выбранные».
    pub only: BTreeSet<String>,
    /// Своя локация приложения: id сервера. Общая для обоих режимов.
    pub places: BTreeMap<String, String>,
}

/// Выбор для туннеля: режим и список только этого режима, а с ним — выбор сайтов.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Choice {
    pub mode: Mode,
    pub apps: BTreeSet<String>,
    /// Windows: папки, где выбранные программы держат своих помощников. Помощник идёт туда же,
    /// куда и сама программа, а в счёт не входит: человек его не выбирал.
    pub helpers: BTreeSet<String>,
    /// Windows: папки внутри выбранных, где лежат чужие программы, — игры внутри Steam.
    /// Каждую из них человек отмечает отдельно.
    pub apart: BTreeSet<String>,
    /// Своя локация приложения или помощника: id сервера. Остальные идут, как велит режим.
    pub places: BTreeMap<String, String>,
    pub sites: Picks,
}

/// Выбор вместе с элементами подписки для его локаций: всё, что нужно туннелю.
#[derive(Debug, Clone, Default)]
pub struct Chosen {
    pub choice: Choice,
    /// По id сервера, без изменений. Локации, которой в подписке больше нет, нет и здесь.
    pub servers: BTreeMap<String, Secret<Value>>,
}

/// Имя пакета Android. Список уходит построчно, поэтому ничего, кроме этих знаков, в нём нет.
fn valid_package(id: &str) -> bool {
    (1..=MAX_ID).contains(&id.len())
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'.')
}

/// Семейство программы из Microsoft Store: имя и 13 знаков издателя.
fn valid_family(id: &str) -> bool {
    id.split_once('_').is_some_and(|(name, publisher)| {
        (1..=64).contains(&name.len())
            && name
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-')
            && publisher.len() == 13
            && publisher.bytes().all(|b| b.is_ascii_alphanumeric())
    })
}

/// Имя папки или файла в пути Windows.
fn valid_part(part: &str) -> bool {
    !part.is_empty()
        && !part.ends_with([' ', '.'])
        && !part.chars().any(|c| {
            c.is_control() || matches!(c, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|')
        })
}

/// Папки и файл полного пути после диска или сетевой папки. `None` — это не полный путь Windows.
fn parts(path: &str) -> Option<Vec<&str>> {
    let (rest, skip) = if let Some(share) = path.strip_prefix(r"\\") {
        (share, 2)
    } else {
        let mut chars = path.chars();
        if !chars.next()?.is_ascii_uppercase() {
            return None;
        }
        (chars.as_str().strip_prefix(r":\")?, 0)
    };
    let list: Vec<&str> = rest
        .strip_suffix('\\')
        .unwrap_or(rest)
        .split('\\')
        .collect();
    (list.len() > skip && list.iter().all(|part| valid_part(part))).then(|| list[skip..].to_vec())
}

fn is(part: &str, names: &[&str]) -> bool {
    names.iter().any(|name| name.eq_ignore_ascii_case(part))
}

/// `Office16`: Word, Excel и остальные лежат в одной папке.
fn office(folder: &str) -> bool {
    folder
        .to_ascii_lowercase()
        .strip_prefix("office")
        .is_some_and(|rest| !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_digit()))
}

/// Папка, в которой лежат разные программы: целиком её выбирать нельзя, вместе с одной
/// программой мимо VPN ушли бы и чужие. Сюда же относится всё, что внутри Windows.
pub fn shared_folder(folder: &str) -> bool {
    let Some(list) = parts(folder) else {
        return true;
    };
    let [top, rest @ ..] = list.as_slice() else {
        return true;
    };
    if list.last().is_some_and(|last| office(last)) || is(top, &["Windows"]) {
        return true;
    }
    if is(
        top,
        &["Program Files", "Program Files (x86)", "ProgramData"],
    ) {
        return match rest {
            [] => true,
            [one] => is(one, &["Common Files", "WindowsApps", "Microsoft"]),
            _ => false,
        };
    }
    if is(top, &["Users"]) {
        // Users\<имя>\…: сам профиль и папки, куда складывают всё подряд.
        return match rest {
            [] | [_] => true,
            [_, one] => is(
                one,
                &["AppData", "Desktop", "Documents", "Downloads", "OneDrive"],
            ),
            [_, data, _] => is(data, &["AppData"]),
            [_, data, _, one] => {
                is(data, &["AppData"]) && is(one, &["Programs", "Microsoft", "Packages", "Temp"])
            }
            _ => false,
        };
    }
    rest.is_empty() && is(top, &["Games", "Programs", "Tools", "Soft", "Temp"])
}

/// Папка версии (`app-1.2.3`, `141.0.1`, `version-9f3a…`): меняется с каждым обновлением.
fn versioned(folder: &str) -> bool {
    let name = folder.to_ascii_lowercase();
    if let Some(hash) = name.strip_prefix("version-")
        && hash.len() >= 8
        && hash.bytes().all(|b| b.is_ascii_hexdigit())
    {
        return true;
    }
    let number = ["app-", "version-", "v"]
        .iter()
        .find_map(|prefix| name.strip_prefix(prefix))
        .unwrap_or(&name);
    number.starts_with(|c: char| c.is_ascii_digit())
        && number.contains('.')
        && number
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_'))
}

/// Имя последней папки или файла.
fn last_part(path: &str) -> &str {
    let path = path.trim_end_matches('\\');
    path.rsplit('\\').next().unwrap_or(path)
}

/// Папка, в которой лежит файл или другая папка, — с чертой на конце.
fn parent(path: &str) -> Option<&str> {
    let path = path.strip_suffix('\\').unwrap_or(path);
    path.rfind('\\').map(|end| &path[..=end])
}

/// Под каким именем запомнить программу из меню «Пуск» по пути к её файлу.
///
/// Обычно это папка целиком: у программ есть помощники (страницы в Steam открывает другой файл),
/// а новая версия ложится в соседнюю папку. Если в папке лежат и чужие программы — один файл.
pub fn program_id(exe: &str) -> String {
    let Some(mut folder) = parent(exe).filter(|folder| !shared_folder(folder)) else {
        return exe.to_string();
    };
    while let Some(up) = parent(folder).filter(|up| !shared_folder(up)) {
        let name = folder[up.len()..].trim_end_matches('\\');
        let inner = [
            "bin", "binaries", "win32", "win64", "32bit", "64bit", "x64", "x86",
        ];
        // Так лежит сам Epic Games. А папка `Portal` у Steam — это игра.
        let epic = is(name, &["portal"]) && last_part(up).eq_ignore_ascii_case("launcher");
        // Выше — уже все игры Steam сразу.
        let shelf = up.to_ascii_lowercase().ends_with(r"\steamapps\common\");
        if shelf || !is(name, &inner) && !epic && !versioned(name) {
            break;
        }
        folder = up;
    }
    folder.to_string()
}

/// Где внутри папки магазина лежат игры. Они в списке отдельными строками, поэтому выбор самого
/// магазина на них не действует. Папка `games` бывает у кого угодно, поэтому её смотрим
/// только у тех, кто складывает туда игры.
pub fn game_shelves(folder: &str) -> &'static [&'static str] {
    let last = last_part(folder);
    if is(last, &["GOG Galaxy"]) {
        &["Games"]
    } else if is(last, &["Ubisoft Game Launcher"]) {
        &["games"]
    } else {
        &[r"steamapps\common"]
    }
}

/// Имена папок и файлов, по которым программу не узнать: общие слова и компании, у которых
/// в одной папке лежат разные программы.
const COMMON_NAMES: &[&str] = &[
    "adobe",
    "app",
    "application",
    "applications",
    "apps",
    "bin",
    "cef",
    "client",
    "current",
    "game",
    "games",
    "google",
    "helper",
    "jetbrains",
    "launcher",
    "live",
    "microsoft",
    "mozilla",
    "nvidia",
    "packages",
    "program",
    "programs",
    "python",
    "setup",
    "temp",
    "tools",
    "update",
    "updater",
    "versions",
    "yandex",
];

/// По такому имени папки или файла человек программу не узнает.
pub fn common_name(name: &str) -> bool {
    is(name, COMMON_NAMES)
}

/// Как может называться папка с данными этой программы в профиле человека: так же, как её
/// собственная папка или как файл в ней, если он назван похоже (`AnthropicClaude\claude.exe` —
/// `Claude`). Туда программы скачивают своих помощников. `files` — файлы `.exe` из её папки.
pub fn data_names<'a>(folder: &str, files: impl IntoIterator<Item = &'a str>) -> BTreeSet<String> {
    let last = last_part(folder).to_lowercase();
    // Одно имя начинается или кончается другим. Слово в середине или из пары букв ничего не значит.
    let alike = |a: &str, b: &str| b.len() >= 4 && (a.starts_with(b) || a.ends_with(b));
    files
        .into_iter()
        .map(str::to_lowercase)
        .filter_map(|file| file.strip_suffix(".exe").map(ToString::to_string))
        .filter(|stem| alike(&last, stem) || alike(stem, &last))
        .chain([last.clone()])
        .filter(|name| valid_part(name) && !common_name(name))
        .collect()
}

/// Программа Windows в том виде, в каком её примет служба. Служба эти пути только сравнивает
/// с путями работающих программ, сама ничего по ним не открывает.
pub fn valid_program(id: &str) -> bool {
    if id.len() > MAX_PATH {
        return false;
    }
    if !id.contains('\\') {
        return valid_family(id);
    }
    if id.ends_with('\\') {
        return !shared_folder(id);
    }
    parts(id).is_some_and(|list| {
        list.last().is_some_and(|file| {
            let file = file.to_ascii_lowercase();
            file.len() > 4 && file.ends_with(".exe")
        })
    })
}

fn valid(platform: Platform, id: &str) -> bool {
    match platform {
        Platform::Windows => valid_program(id),
        Platform::Android => valid_package(id),
    }
}

impl Apps {
    /// Список нынешнего режима.
    pub fn chosen(&self) -> &BTreeSet<String> {
        match self.mode {
            Mode::Except => &self.except,
            Mode::Only => &self.only,
        }
    }

    pub fn choice(&self) -> Choice {
        Choice {
            mode: self.mode,
            apps: self.chosen().clone(),
            places: self
                .places
                .iter()
                .filter(|(id, _)| self.chosen().contains(*id))
                .map(|(id, server)| (id.clone(), server.clone()))
                .collect(),
            ..Choice::default()
        }
    }

    /// Убирает то, что не похоже на приложение этой системы.
    #[must_use]
    pub fn clean(self, platform: Platform) -> Self {
        let clean = |list: BTreeSet<String>| -> BTreeSet<String> {
            list.into_iter()
                .filter(|id| valid(platform, id))
                .take(MAX_APPS)
                .collect()
        };
        let (except, only) = (clean(self.except), clean(self.only));
        let mut places = self.places;
        places.retain(|id, server| {
            (except.contains(id) || only.contains(id)) && valid_server_id(server)
        });
        Self {
            mode: self.mode,
            except,
            only,
            places,
        }
    }
}

impl Choice {
    /// Служба Windows проверяет выбор сама: в канал может написать любая программа.
    pub fn valid_programs(&self) -> bool {
        let folder = |id: &String| id.ends_with('\\') && valid_program(id);
        let inside = |id: &String| {
            let mut chosen = self.apps.iter().chain(&self.helpers);
            chosen.any(|app| {
                app.ends_with('\\') && id.len() > app.len() && id.starts_with(app.as_str())
            })
        };
        // У программы бывает несколько папок, и каждая записана ещё и короткими именами.
        self.apps.len() <= MAX_APPS
            && self.helpers.len() + self.apart.len() <= 4 * MAX_APPS
            && self.apps.iter().all(|id| valid_program(id))
            && self.helpers.iter().all(folder)
            && self.apart.iter().all(|id| folder(id) && inside(id))
            && self.places.iter().all(|(id, server)| {
                (self.apps.contains(id) || self.helpers.contains(id)) && valid_server_id(server)
            })
    }

    /// Ничего не выбрано: ни приложений, ни сайтов.
    pub fn is_empty(&self) -> bool {
        self.apps.is_empty() && self.sites.sites.is_empty()
    }

    /// Нужно ли правилам знать, где в конфиге VPN: для сайтов и для локации «как на главной».
    pub fn wants_exit(&self) -> bool {
        !self.sites.sites.is_empty() || !self.places.is_empty()
    }

    /// Локации, которые понадобятся туннелю: их элементы подписки нужны вместе с главным.
    pub fn servers(&self) -> BTreeSet<&str> {
        let places = self.places.values().chain(self.sites.places.values());
        places.map(String::as_str).collect()
    }

    /// Android: правила для туннеля, режим и по приложению на строку. Приложение со своей локацией
    /// идёт через VPN, поэтому в «Все, кроме выбранных» его здесь нет. Пустая строка — через VPN
    /// идут все. Так же отвечает «Только выбранные» без единого приложения: иначе мимо VPN пошло бы
    /// всё, а человек видел бы «Защищено».
    pub fn rules(&self) -> String {
        let past = |id: &&String| self.mode == Mode::Only || !self.places.contains_key(*id);
        let mut apps = self.apps.iter().filter(past).peekable();
        if apps.peek().is_none() {
            return String::new();
        }
        let mode = match self.mode {
            Mode::Except => "except",
            Mode::Only => "only",
        };
        apps.fold(mode.to_string(), |text, id| format!("{text}\n{id}"))
    }
}

/// Что стоит в туннеле на самом деле. `None` — ничего не выбрано или выбор не подействовал.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Done {
    pub apps: Option<Split>,
    pub sites: Option<Split>,
}

/// Сколько приложений или сайтов туннель отличает от остальных.
/// Удалённые приложения Android и Microsoft Store сюда не попадают.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Split {
    pub mode: Mode,
    pub count: u32,
    /// Сколько из них идёт через свою локацию.
    #[serde(default)]
    pub placed: u32,
}

impl Split {
    /// Что-то идёт мимо VPN.
    pub const fn past(self) -> bool {
        matches!(self.mode, Mode::Only) || self.count > self.placed
    }
}

impl Done {
    pub const fn is_empty(self) -> bool {
        self.apps.is_none() && self.sites.is_none()
    }

    pub fn past(self) -> bool {
        self.apps.is_some_and(Split::past) || self.sites.is_some_and(Split::past)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn set(ids: &[&str]) -> BTreeSet<String> {
        ids.iter().map(ToString::to_string).collect()
    }

    #[test]
    fn everything_goes_through_the_vpn_until_something_is_chosen() {
        let mut apps = Apps::default();
        assert_eq!(apps.choice().rules(), "");
        // Режим переключили, а отметить ещё ничего не успели.
        apps.mode = Mode::Only;
        apps.except = set(&["ru.bank"]);
        assert_eq!(apps.choice().rules(), "");
    }

    #[test]
    fn each_mode_keeps_its_own_list() {
        let mut apps = Apps {
            mode: Mode::Except,
            except: set(&["ru.bank", "ru.a_2"]),
            only: set(&["org.messenger"]),
            ..Apps::default()
        };
        assert_eq!(apps.choice().rules(), "except\nru.a_2\nru.bank");
        apps.mode = Mode::Only;
        assert_eq!(apps.choice().rules(), "only\norg.messenger");
    }

    #[test]
    fn odd_names_never_reach_the_tunnel() {
        let apps = Apps {
            mode: Mode::Except,
            except: set(&["ru.bank", "", "a\nonly", "a b", "../x", &"x".repeat(256)]),
            only: set(&["org.messenger\n"]),
            ..Apps::default()
        }
        .clean(Platform::Android);
        assert_eq!(apps.except, set(&["ru.bank"]));
        assert!(apps.only.is_empty());
    }

    #[test]
    fn the_interface_and_the_file_use_the_same_words() {
        let text = r#"{"mode":"only","except":[],"only":["b","a","a"]}"#;
        let apps: Apps = serde_json::from_str(text).unwrap_or_default();
        assert_eq!((apps.mode, &apps.only), (Mode::Only, &set(&["a", "b"])));
        // Файл прошлой версии: настройки ещё не было.
        assert_eq!(
            serde_json::from_str::<Apps>("{}").ok(),
            Some(Apps::default())
        );
        let split = Split {
            mode: Mode::Except,
            count: 2,
            placed: 1,
        };
        assert_eq!(
            serde_json::to_string(&split).unwrap_or_default(),
            r#"{"mode":"except","count":2,"placed":1}"#
        );
    }

    #[test]
    fn programs_are_folders_files_or_store_apps() {
        for ok in [
            r"C:\Program Files\Mozilla Firefox\",
            r"C:\Users\Имя\AppData\Local\Discord\",
            r"D:\Steam\",
            r"D:\Моё\Программа 1.0\app.exe",
            r"C:\Windows\System32\curl.exe",
            r"\\server\share\tools\app.exe",
            "Microsoft.WindowsStore_8wekyb3d8bbwe",
        ] {
            assert!(valid_program(ok), "{ok}");
        }
        for bad in [
            "",
            "firefox",
            "firefox.exe",
            "self/",
            "Name_short",
            r"C:\",
            r"c:\Program Files\Mozilla Firefox\",
            r"C:\Windows\",
            r"C:\Windows\System32\",
            r"C:\Program Files\",
            r"C:\Program Files\WindowsApps\",
            r"C:\Users\Имя\",
            r"C:\Users\Имя\AppData\Local\",
            r"C:\Users\Имя\Downloads\",
            r"C:\Program Files\..\Windows\x.exe",
            r"C:\Program Files\\x.exe",
            r"C:\Tools/app.exe",
            r"C:\Tools\app.txt",
            r"C:\Tools\.exe",
            "C:\\Tools\\a\nb.exe",
            r"C:\Tools\a.exe:stream.exe",
            r"\\?\C:\Tools\app.exe",
            r"\\server\share\",
            r"\Device\HarddiskVolume3\app.exe",
            &format!(r"C:\{}\app.exe", "x".repeat(MAX_PATH)),
        ] {
            assert!(!valid_program(bad), "{bad}");
        }
        let choice = Choice {
            mode: Mode::Only,
            apps: set(&[r"D:\Steam\", "firefox"]),
            ..Choice::default()
        };
        assert!(!choice.valid_programs());
    }

    #[test]
    fn helpers_and_games_are_folders() {
        let choice = |helpers: &[&str], apart: &[&str]| Choice {
            mode: Mode::Except,
            apps: set(&[r"D:\Steam\", r"D:\Tools\app.exe", "Bank_8wekyb3d8bbwe"]),
            helpers: set(helpers),
            apart: set(apart),
            ..Choice::default()
        };
        assert!(
            choice(
                &[r"C:\Users\U\AppData\Local\Packages\Bank_8wekyb3d8bbwe\"],
                &[r"D:\Steam\steamapps\common\"]
            )
            .valid_programs()
        );
        // Та же папка короткими именами: игры отдельно и в ней.
        assert!(choice(&[r"D:\STEAM~1\"], &[r"D:\STEAM~1\STEAMA~1\common\"]).valid_programs());
        for bad in [
            choice(&["Bank_8wekyb3d8bbwe"], &[]),
            choice(&[r"D:\Data\app.exe"], &[]),
            // Чужое вместе с помощником мимо VPN не уходит.
            choice(&[r"C:\Users\U\AppData\Local\"], &[]),
            // Исключение из выбора бывает только внутри выбранного.
            choice(&[], &[r"D:\Steam\"]),
            choice(&[], &[r"D:\Other\common\"]),
            choice(&[], &[r"D:\Tools\app.exe\x\"]),
        ] {
            assert!(!bad.valid_programs(), "{bad:?}");
        }
    }

    #[test]
    fn data_folders_are_named_after_the_program() {
        let names = |folder: &str, files: &[&str]| data_names(folder, files.iter().copied());
        for (folder, files, expected) in [
            (
                r"C:\Users\U\AppData\Local\AnthropicClaude\",
                &["claude.exe", "Update.exe"][..],
                &["anthropicclaude", "claude"][..],
            ),
            (
                r"C:\Users\U\AppData\Local\Programs\PrismLauncher\",
                &["prismlauncher.exe", "prismlauncher_updater.exe"],
                &["prismlauncher", "prismlauncher_updater"],
            ),
            (
                r"C:\Program Files (x86)\Epic Games\Launcher\",
                &["EpicGamesLauncher.exe", "Launcher.exe"],
                &["epicgameslauncher"],
            ),
            // По таким именам нашлись бы чужие папки.
            (r"D:\Google\", &["google.exe"], &[]),
            (r"D:\Go\", &["google-search.exe", "gopher.exe"], &["go"]),
            (
                r"D:\My Discord Tools\",
                &["discord.exe"],
                &["my discord tools"],
            ),
            (
                r"C:\Program Files\Google\Chrome\Application\",
                &["chrome.exe", "app.exe"],
                &[],
            ),
        ] {
            assert_eq!(names(folder, files), set(expected), "{folder}");
        }
    }

    #[test]
    fn games_inside_a_store_are_separate() {
        assert_eq!(
            game_shelves(r"C:\Program Files (x86)\Steam\"),
            [r"steamapps\common"]
        );
        assert_eq!(
            game_shelves(r"C:\Program Files (x86)\GOG Galaxy\"),
            ["Games"]
        );
        assert_eq!(game_shelves(r"D:\Emulator\"), [r"steamapps\common"]);
    }

    #[test]
    fn a_program_is_remembered_by_its_folder() {
        for (exe, id) in [
            (
                r"C:\Program Files\Google\Chrome\Application\chrome.exe",
                r"C:\Program Files\Google\Chrome\Application\",
            ),
            (
                r"C:\Users\U\AppData\Local\GitHubDesktop\app-4.0.1\GitHubDesktop.exe",
                r"C:\Users\U\AppData\Local\GitHubDesktop\",
            ),
            (
                r"C:\Users\U\AppData\Local\Roblox\Versions\version-0f1e2d3c4b5a6978\Roblox.exe",
                r"C:\Users\U\AppData\Local\Roblox\Versions\",
            ),
            (
                r"C:\Program Files (x86)\Epic Games\Launcher\Portal\Binaries\Win64\Epic.exe",
                r"C:\Program Files (x86)\Epic Games\Launcher\",
            ),
            (r"D:\Steam\steam.exe", r"D:\Steam\"),
            // Игра так и называется — Portal, а рядом с ней лежат остальные.
            (
                r"D:\Steam\steamapps\common\Portal\hl2.exe",
                r"D:\Steam\steamapps\common\Portal\",
            ),
            (r"D:\GOG Games\Portal\hl2.exe", r"D:\GOG Games\Portal\"),
            (
                r"D:\Steam\steamapps\common\1.0.2\bin\game.exe",
                r"D:\Steam\steamapps\common\1.0.2\",
            ),
            // Рядом с `bin` у OBS лежит программа, которая показывает страницы.
            (r"D:\obs-studio\bin\64bit\obs64.exe", r"D:\obs-studio\"),
            // Вместе с этими программами в папке лежат чужие.
            (
                r"C:\Program Files\Microsoft Office\root\Office16\WINWORD.EXE",
                r"C:\Program Files\Microsoft Office\root\Office16\WINWORD.EXE",
            ),
            (r"C:\Windows\notepad.exe", r"C:\Windows\notepad.exe"),
            (r"C:\Users\U\Desktop\app.exe", r"C:\Users\U\Desktop\app.exe"),
            (r"D:\app.exe", r"D:\app.exe"),
            // Вверх поднимаемся, только пока папка своя.
            (r"D:\Games\141.0.1\app.exe", r"D:\Games\141.0.1\"),
        ] {
            assert_eq!(program_id(exe), id);
            assert!(valid_program(id), "{id}");
        }
        for (folder, expected) in [
            ("app-1.2.3", true),
            ("141.0.7390.55", true),
            ("v2.0", true),
            ("version-9f3a0c11aa", true),
            ("application", false),
            ("7-Zip", false),
            ("Python312", false),
            ("PyCharm 2026.1", false),
        ] {
            assert_eq!(versioned(folder), expected, "{folder}");
        }
    }

    #[test]
    fn each_system_keeps_its_own_kind_of_ids() {
        let apps = || Apps {
            mode: Mode::Except,
            except: set(&["ru.bank", r"D:\Steam\", "Bank_8wekyb3d8bbwe"]),
            ..Apps::default()
        };
        // Семейство Windows похоже на имя пакета. Вреда нет: такого приложения не найдётся.
        assert_eq!(
            apps().clean(Platform::Android).except,
            set(&["Bank_8wekyb3d8bbwe", "ru.bank"])
        );
        assert_eq!(
            apps().clean(Platform::Windows).except,
            set(&["Bank_8wekyb3d8bbwe", r"D:\Steam\"])
        );
    }
}
