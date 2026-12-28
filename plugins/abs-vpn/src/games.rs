//! Windows: игры из магазинов. В меню «Пуск» их нет: ярлык игры из Steam — это ссылка
//! `steam://`, по ней не узнать, какой файл запустится. Поэтому список спрашиваем у самих
//! магазинов: у Steam и Epic — их файлы, у остальных — список установленных программ Windows.
//!
//! Игры из приложения Xbox в меню «Пуск» есть: это программы из Microsoft Store.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde_json::Value;
use windows_registry::{CURRENT_USER, Key, LOCAL_MACHINE};

/// Игра: её папка, название и файл со значком, если магазин его назвал.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Game {
    pub folder: String,
    pub name: String,
    pub icon: Option<String>,
}

/// Списки установленных программ: общие для компьютера и свой у каждого человека.
const UNINSTALL: [&str; 2] = [
    r"SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall",
    r"SOFTWARE\WOW6432Node\Microsoft\Windows\CurrentVersion\Uninstall",
];
/// Файлы магазинов маленькие: больше — это не они.
const MAX_FILE: u64 = 4 * 1024 * 1024;
/// Общие библиотеки, которые Steam ставит вместе с играми.
const STEAM_LIBRARIES: &str = "228980";

fn read(path: &Path) -> Option<String> {
    let size = std::fs::metadata(path).ok()?.len();
    if size > MAX_FILE {
        return None;
    }
    String::from_utf8(std::fs::read(path).ok()?).ok()
}

/// Файлы папки с такими именами.
fn files(folder: &Path, fits: impl Fn(&str) -> bool) -> Vec<PathBuf> {
    let Ok(list) = std::fs::read_dir(folder) else {
        return Vec::new();
    };
    list.flatten()
        .filter(|file| file.file_name().to_str().is_some_and(&fits))
        .map(|file| file.path())
        .collect()
}

/// Строки вида `"имя" "значение"` из файлов Steam, по порядку. Вложенность не важна:
/// нужные нам поля стоят раньше одноимённых.
fn pairs(text: &str) -> Vec<(String, String)> {
    text.lines()
        .filter_map(|line| {
            let mut words = Vec::new();
            let mut word: Option<String> = None;
            let mut chars = line.chars();
            while let Some(c) = chars.next() {
                match (&mut word, c) {
                    (None, '"') => word = Some(String::new()),
                    (None, _) => {}
                    (Some(_), '"') => words.extend(word.take()),
                    (Some(text), '\\') => text.extend(chars.next()),
                    (Some(text), c) => text.push(c),
                }
            }
            let mut words = words.into_iter();
            Some((words.next()?, words.next()?))
        })
        .collect()
}

fn first<'a>(pairs: &'a [(String, String)], name: &str) -> Option<&'a str> {
    pairs
        .iter()
        .find(|(key, _)| key.eq_ignore_ascii_case(name))
        .map(|(_, value)| value.as_str())
}

/// Папки, куда человек ставит игры из Steam: они бывают на разных дисках.
fn steam_libraries(text: &str) -> Vec<String> {
    pairs(text)
        .into_iter()
        // В старых файлах вместо `path` стоит номер.
        .filter(|(key, value)| {
            key.eq_ignore_ascii_case("path")
                || key.parse::<u32>().is_ok() && value.contains(['\\', '/'])
        })
        .map(|(_, path)| path)
        .collect()
}

/// Номер, название и папка игры из файла `appmanifest_*.acf`. `None` — игра ещё не установлена.
fn steam_game(text: &str) -> Option<(String, String, String)> {
    let pairs = pairs(text);
    let id = first(&pairs, "appid")?;
    let installed = first(&pairs, "StateFlags")?.parse::<u32>().ok()? & 4 != 0;
    let folder = first(&pairs, "installdir")?;
    let name = first(&pairs, "name")?;
    // Имя папки, а не путь куда-то ещё.
    let plain = !folder.is_empty() && !folder.contains(['\\', '/', ':']) && folder != "..";
    (installed && plain && id != STEAM_LIBRARIES).then(|| (id.into(), name.into(), folder.into()))
}

fn steam(icons: &BTreeMap<String, String>) -> Vec<Game> {
    let home = LOCAL_MACHINE
        .open(r"SOFTWARE\WOW6432Node\Valve\Steam")
        .and_then(|key| key.get_string("InstallPath"))
        .or_else(|_| {
            CURRENT_USER
                .open(r"Software\Valve\Steam")
                .and_then(|key| key.get_string("SteamPath"))
        });
    let Ok(home) = home else {
        return Vec::new();
    };
    let list = Path::new(&home).join(r"steamapps\libraryfolders.vdf");
    let mut libraries = vec![home];
    libraries.extend(read(&list).iter().flat_map(|text| steam_libraries(text)));
    let mut games = Vec::new();
    for library in libraries {
        let apps = Path::new(&library).join("steamapps");
        for file in files(&apps, |name| {
            name.starts_with("appmanifest_") && name.ends_with(".acf")
        }) {
            let Some((id, name, folder)) = read(&file).and_then(|text| steam_game(&text)) else {
                continue;
            };
            if let Some(folder) = apps.join("common").join(folder).to_str() {
                games.push(Game {
                    folder: folder.into(),
                    name,
                    icon: icons.get(&id).cloned(),
                });
            }
        }
    }
    games
}

/// Игра из файла `*.item` магазина Epic Games. Дополнения лежат в папке самой игры.
fn epic_game(text: &str) -> Option<Game> {
    let item: Value = serde_json::from_str(text).ok()?;
    let field = |name: &str| item[name].as_str().filter(|text| !text.is_empty());
    let main = field("MainGameAppName");
    if item["bIsIncompleteInstall"].as_bool() == Some(true)
        || main.is_some() && main != field("AppName")
    {
        return None;
    }
    Some(Game {
        folder: field("InstallLocation")?.into(),
        name: field("DisplayName")?.into(),
        icon: None,
    })
}

fn epic() -> Vec<Game> {
    let Some(data) = std::env::var_os("ProgramData") else {
        return Vec::new();
    };
    let folder = Path::new(&data).join(r"Epic\EpicGamesLauncher\Data\Manifests");
    files(&folder, |name| name.ends_with(".item"))
        .iter()
        .filter_map(|file| epic_game(&read(file)?))
        .collect()
}

/// Запись из списка установленных программ.
#[derive(Debug, Default)]
struct Entry {
    key: String,
    name: String,
    folder: String,
    icon: String,
    publisher: String,
    uninstall: String,
}

impl Entry {
    fn read(list: &Key, key: String) -> Option<Self> {
        let entry = list.open(&key).ok()?;
        let text = |name: &str| {
            let text = entry.get_string(name).unwrap_or_default();
            text.trim().trim_matches('"').to_string()
        };
        Some(Self {
            name: text("DisplayName"),
            folder: text("InstallLocation"),
            icon: text("DisplayIcon"),
            publisher: text("Publisher"),
            uninstall: entry.get_string("UninstallString").unwrap_or_default(),
            key,
        })
    }

    /// Номер игры, если её поставил Steam. Название и папку точнее знает он сам, а здесь — значок.
    fn steam(&self) -> Option<&str> {
        self.key.strip_prefix("Steam App ")
    }

    /// Это игра, а не её магазин и не обычная программа: у каждого магазина свой вид записей.
    fn game(&self) -> bool {
        let uninstall = self.uninstall.to_ascii_lowercase();
        let gog = |key: &str| {
            key.strip_suffix("_is1")
                .is_some_and(|id| !id.is_empty() && id.bytes().all(|b| b.is_ascii_digit()))
        };
        !self.name.is_empty()
            && !self.folder.is_empty()
            && (self.key.starts_with("EpicGames-")
                || self.key.starts_with("Riot Game ")
                    && !self.key.starts_with("Riot Game Riot_Client")
                || self.key.starts_with("Uplay Install ")
                || self.key.starts_with("AmazonGames/")
                || gog(&self.key) && self.publisher.to_ascii_lowercase().starts_with("gog")
                || uninstall.contains("battle.net") && uninstall.contains("--uid=")
                || uninstall.contains(r"\eainstaller\")
                || uninstall.contains("rockstar games") && uninstall.contains("uninstall="))
    }
}

fn entries() -> Vec<Entry> {
    let mut list = Vec::new();
    for root in [LOCAL_MACHINE, CURRENT_USER] {
        for path in UNINSTALL {
            let Ok(key) = root.open(path) else { continue };
            let Ok(names) = key.keys() else { continue };
            list.extend(names.filter_map(|name| Entry::read(&key, name)));
        }
    }
    list
}

/// Файл значка из записи: в ней бывает ещё номер картинки, `game.exe,0`.
fn icon_file(icon: &str) -> Option<String> {
    let file = icon.rsplit_once(',').map_or(icon, |(file, number)| {
        if number.trim().parse::<i32>().is_ok() {
            file
        } else {
            icon
        }
    });
    let file = file.trim_matches('"').replace('/', r"\");
    let lower = file.to_ascii_lowercase();
    ((lower.ends_with(".ico") || lower.ends_with(".exe")) && Path::new(&file).is_file())
        .then_some(file)
}

/// Все найденные игры. Папка может и не существовать, а игра — встретиться дважды.
pub fn games() -> Vec<Game> {
    let entries = entries();
    let icons: BTreeMap<String, String> = entries
        .iter()
        .filter_map(|entry| Some((entry.steam()?.to_string(), icon_file(&entry.icon)?)))
        .collect();
    let mut games = steam(&icons);
    games.extend(epic());
    games.extend(entries.into_iter().filter(Entry::game).map(|entry| Game {
        icon: icon_file(&entry.icon),
        folder: entry.folder,
        name: entry.name,
    }));
    for game in &mut games {
        game.name = game.name.replace(['®', '™', '©'], "").trim().to_string();
    }
    games.retain(|game| !game.name.is_empty());
    games
}

#[cfg(test)]
mod tests {
    use super::*;

    const MANIFEST: &str = "\"AppState\"\n{\n\t\"appid\"\t\t\"730\"\n\t\"name\"\t\t\"Counter-Strike 2\"\n\t\"StateFlags\"\t\t\"6\"\n\t\"installdir\"\t\t\"Counter-Strike Global Offensive\"\n\t\"UserConfig\"\n\t{\n\t\t\"name\"\t\t\"other\"\n\t}\n}\n";

    #[test]
    fn reads_a_game_of_steam() {
        assert_eq!(
            steam_game(MANIFEST),
            Some((
                "730".into(),
                "Counter-Strike 2".into(),
                "Counter-Strike Global Offensive".into()
            ))
        );
        for (from, to) in [
            // Ещё скачивается.
            ("\"6\"", "\"1026\""),
            ("\"6\"", "\"?\""),
            // Общие библиотеки, а не игра.
            ("\"730\"", "\"228980\""),
            // Чужая папка вместо папки игры.
            (
                "Counter-Strike Global Offensive",
                r"..\\..\\..\\Program Files",
            ),
            ("Counter-Strike Global Offensive", ".."),
        ] {
            let text = MANIFEST.replace(from, to);
            assert_ne!(text, MANIFEST);
            assert_eq!(steam_game(&text), None, "{to}");
        }
        assert_eq!(steam_game("мусор \" \"\" \"\\"), None);
    }

    #[test]
    fn steam_keeps_games_on_several_disks() {
        let new = "\"libraryfolders\"\n{\n\"0\"\n{\n\"path\"\t\t\"C:\\\\Steam\"\n\"apps\"\n{\n\"730\"\t\t\"123456\"\n}\n}\n\"1\"\n{\n\"path\"\t\t\"H:\\\\Игры\"\n}\n}";
        assert_eq!(steam_libraries(new), [r"C:\Steam", r"H:\Игры"]);
        let old = "\"LibraryFolders\"\n{\n\"TimeNextStatsReport\"\t\"1\"\n\"1\"\t\t\"D:\\\\SteamLibrary\"\n}";
        assert_eq!(steam_libraries(old), [r"D:\SteamLibrary"]);
    }

    #[test]
    fn reads_a_game_of_epic() {
        let item = |main: &str, unfinished: bool| {
            serde_json::json!({ "DisplayName": "Игра", "InstallLocation": r"D:\Epic\Game",
                "AppName": "abc", "MainGameAppName": main, "bIsIncompleteInstall": unfinished })
            .to_string()
        };
        let game = Game {
            folder: r"D:\Epic\Game".into(),
            name: "Игра".into(),
            icon: None,
        };
        assert_eq!(epic_game(&item("abc", false)), Some(game.clone()));
        assert_eq!(epic_game(&item("", false)), Some(game));
        assert_eq!(epic_game(&item("main", false)), None, "дополнение");
        assert_eq!(epic_game(&item("abc", true)), None, "не докачана");
        assert_eq!(epic_game("[1"), None);
    }

    #[test]
    fn tells_games_from_programs() {
        let entry = |key: &str, publisher: &str, uninstall: &str| Entry {
            key: key.into(),
            name: "Игра".into(),
            folder: r"D:\Game".into(),
            publisher: publisher.into(),
            uninstall: uninstall.into(),
            icon: String::new(),
        };
        for (key, publisher, uninstall) in [
            ("EpicGames-Fortnite", "", ""),
            ("Riot Game valorant.live", "Riot Games, Inc", ""),
            ("Uplay Install 5595", "Ubisoft", ""),
            ("1207658924_is1", "GOG.com", r#""D:\Game\unins000.exe""#),
            (
                "Diablo IV",
                "Blizzard Entertainment",
                r#""C:\ProgramData\Battle.net\Agent\Blizzard Uninstaller.exe" --lang=ruRU --uid=fenris --displayname="Diablo IV""#,
            ),
            (
                "{0A1B}",
                "Electronic Arts",
                r#""C:\Program Files\Common Files\EAInstaller\Game\Cleanup.exe" uninstall_game"#,
            ),
            (
                "{5EFC}",
                "Rockstar Games",
                r#""C:\Program Files\Rockstar Games\Launcher\Launcher.exe" -enableFullMode -uninstall=gta5"#,
            ),
        ] {
            assert!(entry(key, publisher, uninstall).game(), "{key}");
        }
        for (key, publisher, uninstall) in [
            ("Riot Game Riot_Client.", "Riot Games, Inc", ""),
            (
                "7-Zip",
                "Igor Pavlov",
                r"C:\Program Files\7-Zip\Uninstall.exe",
            ),
            ("Git_is1", "The Git Development Community", ""),
            // Название и папку игр из Steam знает он сам.
            ("Steam App 730", "Valve", "steam.exe steam://uninstall/730"),
            (
                "Battle.net",
                "Blizzard Entertainment",
                r"C:\ProgramData\Battle.net\Agent\Blizzard Uninstaller.exe",
            ),
        ] {
            assert!(!entry(key, publisher, uninstall).game(), "{key}");
        }
        let mut nowhere = entry("EpicGames-Fortnite", "", "");
        nowhere.folder.clear();
        assert!(!nowhere.game());
    }

    /// Игры этого компьютера. Их может и не быть: проверяем, что чтение не падает.
    #[test]
    fn reads_this_computer() {
        for game in games() {
            assert!(!game.name.is_empty() && !game.folder.is_empty());
            assert!(game.icon.is_none_or(|icon| Path::new(&icon).is_file()));
        }
    }
}
