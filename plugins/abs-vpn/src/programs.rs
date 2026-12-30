//! Windows: программы для экрана «Приложения» — названия, значки и выбор файла вручную.
//!
//! Список — всё, что есть в меню «Пуск» (папка `shell:AppsFolder`): там и обычные программы,
//! и программы из Microsoft Store, с теми названиями и значками, которые человек знает. К ним —
//! игры из магазинов (`games`) и то, что работает прямо сейчас (`running`).
//! Под каким именем программу помнит приложение, решает `abs_core::apps::program_id`.
//!
//! Программа — это ещё и её помощники: другие файлы, которые она скачала в свою папку с данными
//! и запускает сама. Так устроен Claude: в интернет ходит и он, и его `claude.exe` из профиля.
//! Такие папки уходят службе вместе с выбором (`Choice::helpers`).

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};

use abs_core::apps::{
    Apps, Choice, Mode, common_name, data_names, game_shelves, program_id, valid_program,
};
use base64::Engine as _;
use base64::prelude::BASE64_STANDARD;
use windows::Win32::Foundation::{ERROR_CANCELLED, HWND, PROPERTYKEY, SIZE};
use windows::Win32::Graphics::Gdi::{
    BI_RGB, BITMAPINFO, BITMAPINFOHEADER, DIB_RGB_COLORS, DeleteObject, GetDC, GetDIBits, HBITMAP,
    ReleaseDC,
};
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx,
    CoTaskMemFree, CoUninitialize,
};
use windows::Win32::UI::Shell::Common::COMDLG_FILTERSPEC;
use windows::Win32::UI::Shell::{
    BHID_EnumItems, FOS_DONTADDTORECENT, FOS_FILEMUSTEXIST, FOS_FORCEFILESYSTEM, FOS_NOCHANGEDIR,
    FOS_PATHMUSTEXIST, FileOpenDialog, IEnumShellItems, IFileOpenDialog, IShellItem, IShellItem2,
    IShellItemImageFactory, SHCreateItemFromParsingName, SIGDN, SIGDN_FILESYSPATH,
    SIGDN_NORMALDISPLAY, SIGDN_PARENTRELATIVEPARSING, SIIGBF_ICONONLY,
};
use windows::core::{GUID, HRESULT, HSTRING, Interface as _, PWSTR};
use windows_sys::Win32::Storage::FileSystem::GetShortPathNameW;

use crate::games::{Game, games};
use crate::running::{Stranger, processes, strangers};
use crate::{Error, InstalledApp, Picked, Result};

/// Файл, который запускает ярлык.
const TARGET: PROPERTYKEY = PROPERTYKEY {
    fmtid: GUID::from_u128(0xb9b4b3fc_2b51_4a42_b5d8_324146afcf25),
    pid: 2,
};
const PACKAGE: GUID = GUID::from_u128(0x9f4c2855_9f79_4b39_a8d0_e1d42de1d5f3);
/// Папка программы из Microsoft Store.
const PACKAGE_PATH: PROPERTYKEY = PROPERTYKEY {
    fmtid: PACKAGE,
    pid: 15,
};
/// Её семейство: имя без версии.
const PACKAGE_FAMILY: PROPERTYKEY = PROPERTYKEY {
    fmtid: PACKAGE,
    pid: 17,
};
/// Название, которое дал файлу его автор.
const DESCRIPTION: PROPERTYKEY = PROPERTYKEY {
    fmtid: GUID::from_u128(0x0cef7d53_fa64_11d1_a203_0000f81fedee),
    pid: 3,
};

/// Всё, что есть в меню «Пуск».
const MENU: &str = "shell:AppsFolder";

/// Сторона значка: в строке он 28 точек, а экраны бывают и с двойным масштабом.
const ICON: i32 = 56;
/// Столько названий в одной строке списка, если у программ общая папка.
const NAMES_IN_ROW: usize = 3;
/// Где Steam держит игры внутри своей папки.
const STEAM_SHELF: &str = r"steamapps\common";
/// Где искать файл со значком игры: не глубже стольких папок и не больше стольких всего.
const ICON_DEPTH: usize = 4;
const ICON_FOLDERS: usize = 300;

/// Откуда брать значок программы: заполняется вместе со списком.
static ICONS: Mutex<BTreeMap<String, String>> = Mutex::new(BTreeMap::new());

fn failed(what: &'static str) -> impl Fn(windows::core::Error) -> Error {
    move |e| Error::Service(format!("{what}: код {:#010x}", e.code().0))
}

/// Оболочка Windows работает в отдельном потоке: в наших своего COM нет.
fn shell<T: Send + 'static>(work: impl FnOnce() -> Result<T> + Send + 'static) -> Result<T> {
    std::thread::Builder::new()
        .name("shell".into())
        .spawn(move || {
            // SAFETY: поток новый; закрывается COM в нём же, после всей работы.
            unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }
                .ok()
                .map_err(failed("COM"))?;
            let result = work();
            // SAFETY: пара к удачному вызову выше.
            unsafe { CoUninitialize() };
            result
        })
        .map_err(|e| Error::Service(format!("поток ({})", e.kind())))?
        .join()
        .unwrap_or_else(|_| Err(Error::Service("список программ не прочитался".into())))
}

/// Забирает строку, которую выделила Windows.
fn take(text: windows::core::Result<PWSTR>) -> Option<String> {
    let text = text.ok().filter(|text| !text.is_null())?;
    // SAFETY: строка от Windows оканчивается нулём; освобождаем её один раз, после копирования.
    unsafe {
        let copy = text.to_string().ok();
        CoTaskMemFree(Some(text.as_ptr().cast()));
        copy.filter(|copy| !copy.is_empty())
    }
}

fn name(item: &IShellItem, kind: SIGDN) -> Option<String> {
    // SAFETY: обычный вызов COM.
    take(unsafe { item.GetDisplayName(kind) })
}

fn property(item: &IShellItem2, key: &PROPERTYKEY) -> Option<String> {
    // SAFETY: key жив во время вызова.
    take(unsafe { item.GetString(key) })
}

fn item_at(path: &str) -> windows::core::Result<IShellItem> {
    // SAFETY: строка живёт до конца вызова.
    unsafe { SHCreateItemFromParsingName(&HSTRING::from(path), None) }
}

/// Полный путь с настоящими именами папок: таким его видит ядро, а для него важен и регистр букв.
fn real(path: &str) -> Option<String> {
    let full = Path::new(path).canonicalize().ok()?;
    let full = full.to_str()?;
    Some(match full.strip_prefix(r"\\?\UNC\") {
        Some(share) => format!(r"\\{share}"),
        None => full.strip_prefix(r"\\?\").unwrap_or(full).to_string(),
    })
}

/// То же для запомненной программы.
pub fn real_id(id: &str) -> String {
    if !id.contains('\\') {
        return id.to_string();
    }
    real(id)
        .map(|path| match id.ends_with('\\') {
            true => format!(r"{}\", path.trim_end_matches('\\')),
            false => path,
        })
        .filter(|path| valid_program(path))
        .unwrap_or_else(|| id.to_string())
}

/// Папка, которая есть на диске: с настоящими именами и чертой на конце.
fn real_folder(path: &Path) -> Option<String> {
    let path = real(path.to_str()?)?;
    let folder = format!(r"{}\", path.trim_end_matches('\\'));
    (Path::new(&folder).is_dir() && valid_program(&folder)).then_some(folder)
}

/// Та же папка короткими именами (`C:\PROGRA~2\STEAMA~1\`), если Windows их для неё завела.
fn short(folder: &str) -> Option<String> {
    let path = HSTRING::from(folder);
    let mut text = [0u16; 1024];
    // SAFETY: строка оканчивается нулём, размер места передан верно.
    let len = unsafe { GetShortPathNameW(path.as_ptr(), text.as_mut_ptr(), 1024) };
    let short = String::from_utf16(text.get(..len as usize)?).ok()?;
    (short != folder && valid_program(&short)).then_some(short)
}

/// Как ещё может быть записан путь к этой папке. Старые игры запускают друг друга по коротким
/// именам, а ядро сравнивает пути буква в букву. `base` — она сама или папка выше: длинной бывает
/// одна часть пути, а короткой другая.
fn aliases(folder: &str, base: &str) -> BTreeSet<String> {
    let depth = base.matches('\\').count();
    let rest = |path: &str| path.splitn(depth + 1, '\\').nth(depth).map(String::from);
    let bases = [Some(base.to_string()), short(base)];
    let rests = [rest(folder), short(folder).as_deref().and_then(rest)];
    bases
        .iter()
        .flatten()
        .flat_map(|base| {
            rests
                .iter()
                .flatten()
                .map(move |rest| format!("{base}{rest}"))
        })
        .filter(|path| valid_program(path))
        .collect()
}

/// Файлы `.exe` прямо в этой папке.
fn exe_files(folder: &str) -> Vec<String> {
    let Ok(list) = std::fs::read_dir(folder) else {
        return Vec::new();
    };
    list.flatten()
        .filter_map(|file| file.file_name().into_string().ok())
        .filter(|name| lower(name).ends_with(".exe"))
        .collect()
}

/// Папки с данными программ в профиле человека: имя папки → где она лежит.
struct Data(BTreeMap<String, Vec<PathBuf>>);

impl Data {
    /// Папки `AppData\Local` и `AppData\Roaming`, а внутри них — ещё и папки, названные
    /// по семейству программы из Microsoft Store: `Packages\Claude_…`, `Claude-Data\claude_…`.
    fn read() -> Self {
        let mut found: BTreeMap<String, Vec<PathBuf>> = BTreeMap::new();
        let folders = |parent: &Path| {
            let list = std::fs::read_dir(parent).into_iter().flatten().flatten();
            list.filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir()))
                .filter_map(|entry| Some((lower(entry.file_name().to_str()?), entry.path())))
                .collect::<Vec<_>>()
        };
        for root in ["LOCALAPPDATA", "APPDATA"] {
            let Some(root) = std::env::var_os(root) else {
                continue;
            };
            for (name, path) in folders(Path::new(&root)) {
                if name == "temp" {
                    continue;
                }
                for (inner, path) in folders(&path) {
                    if valid_program(&inner) {
                        found.entry(inner).or_default().push(path);
                    }
                }
                found.entry(name).or_default().push(path);
            }
        }
        Self(found)
    }

    /// Где эта программа держит помощников.
    fn helpers(&self, id: &str) -> BTreeSet<String> {
        let names = match (id.contains('\\'), id.ends_with('\\')) {
            (false, _) => [lower(id)].into(),
            (true, true) => data_names(id, exe_files(id).iter().map(String::as_str)),
            // Программа из общей папки: по имени одного файла её данные не узнать.
            (true, false) => BTreeSet::new(),
        };
        names
            .iter()
            .filter_map(|name| self.0.get(name))
            .flatten()
            .filter_map(|path| real_folder(path))
            .filter(|folder| !inside(folder, id) && !inside(id, folder))
            .collect()
    }
}

/// Папки с играми внутри папки магазина: игры отмечаются отдельно. `games` — папки игр,
/// которые уже стоят: магазин может держать их и там, где мы не ждём.
fn apart(id: &str, games: &BTreeSet<String>) -> BTreeSet<String> {
    if !id.ends_with('\\') {
        return BTreeSet::new();
    }
    let shelf = |shelf: &&str| {
        let path = Path::new(id).join(shelf);
        // В новом магазине этой папки ещё нет, но и первая игра с ним уйти не должна.
        let store = *shelf != STEAM_SHELF || Path::new(id).join("steam.exe").is_file();
        let future = || {
            let (up, last) = (path.parent()?, path.file_name()?.to_str()?);
            let up = real_folder(up).unwrap_or_else(|| format!(r"{}\", up.display()));
            store.then(|| format!(r"{up}{last}\"))
        };
        real_folder(&path).or_else(future)
    };
    let mut found: BTreeSet<String> = game_shelves(id)
        .iter()
        .filter_map(shelf)
        .filter(|shelf| shelf.starts_with(id))
        .collect();
    let others: Vec<String> = games
        .iter()
        .filter(|game| game.len() > id.len() && game.starts_with(id))
        .filter(|game| !found.iter().any(|shelf| game.starts_with(shelf)))
        .cloned()
        .collect();
    found.extend(others);
    found
}

/// Папки игр, которые сейчас установлены.
fn game_folders() -> BTreeSet<String> {
    let folder = |game: Game| real_folder(Path::new(&game.folder));
    games().into_iter().filter_map(folder).collect()
}

/// Выбор для службы. В «Только выбранных» не осталось ни одной программы (все удалены или лежат
/// на отключённом диске) — отдаём пустой список, и через VPN идут все: иначе мимо него пошло бы
/// всё, а человек видел бы «Защищено».
pub fn request(choice: &Choice) -> Choice {
    let without_apps = || Choice {
        mode: choice.mode,
        sites: choice.sites.clone(),
        ..Choice::default()
    };
    // Ничего не отмечено — искать нечего, а подключение этого ждёт.
    if choice.apps.is_empty() {
        return without_apps();
    }
    let store = |choice: &Choice| {
        let menu = shell(|| Ok(rows(menu()?)));
        // Меню не прочиталось: про удалённые из магазина служба знает и сама.
        menu.map_or(true, |rows| {
            rows.iter().any(|r| choice.apps.contains(&r.id))
        })
    };
    let alive = choice.mode != Mode::Only
        || choice.apps.iter().any(|id| present(id))
        || choice.apps.iter().any(|id| !id.contains('\\')) && store(choice);
    if !alive {
        return without_apps();
    }
    let apps: BTreeSet<String> = choice.apps.iter().map(|id| real_id(id)).collect();
    let places = choice.places.iter();
    let mut places: BTreeMap<String, String> = places
        .map(|(id, server)| (real_id(id), server.clone()))
        .collect();
    let (data, games) = (Data::read(), game_folders());
    let mut helpers = BTreeSet::new();
    for id in &apps {
        for helper in data.helpers(id) {
            follow(&mut places, &apps, &helper, id);
            helpers.insert(helper);
        }
    }
    let shelves = apps.iter().flat_map(|id| {
        let shelves = apart(id, &games).into_iter();
        shelves.flat_map(move |shelf| aliases(&shelf, id))
    });
    let shelves = shelves.collect();
    let folders: Vec<String> = apps.iter().chain(&helpers).cloned().collect();
    for folder in folders.iter().filter(|folder| folder.ends_with('\\')) {
        let bases = folders.iter().filter(|base| base.ends_with('\\'));
        for base in bases.filter(|base| folder.starts_with(base.as_str())) {
            for alias in aliases(folder, base) {
                follow(&mut places, &apps, &alias, folder);
                helpers.insert(alias);
            }
        }
    }
    // Помощник, которого выбрали отдельно, уже в списке.
    helpers.retain(|folder| !apps.contains(folder));
    Choice {
        mode: choice.mode,
        helpers,
        apart: shelves,
        apps,
        places,
        sites: choice.sites.clone(),
    }
}

/// Помощник идёт через ту же локацию, что и сама программа. Отмеченный отдельной строкой — нет:
/// у него своя дорога, и человек видит её на экране.
fn follow(
    places: &mut BTreeMap<String, String>,
    apps: &BTreeSet<String>,
    helper: &str,
    program: &str,
) {
    if !apps.contains(helper)
        && let Some(server) = places.get(program).cloned()
    {
        places.entry(helper.to_string()).or_insert(server);
    }
}

/// Обычная программа есть на диске.
fn present(id: &str) -> bool {
    id.contains('\\') && real(id).is_some()
}

fn lower(text: &str) -> String {
    text.to_lowercase()
}

fn inside(path: &str, folder: &str) -> bool {
    lower(path).starts_with(&lower(folder))
}

/// Папка самого приложения: оно всегда идёт через VPN, и выбирать его незачем.
fn own_folder() -> Option<String> {
    let exe = std::env::current_exe().ok()?;
    real(exe.parent()?.to_str()?).map(|path| format!(r"{path}\"))
}

/// Программа удаления: в меню «Пуск» они лежат рядом с самими программами.
fn uninstaller(exe: &str, name: &str) -> bool {
    let file = lower(exe.rsplit('\\').next().unwrap_or(exe));
    let name = lower(name);
    file.starts_with("unins")
        || file == "msiexec.exe"
        || ["uninstall ", "удалить ", "удаление "]
            .iter()
            .any(|word| name.starts_with(word))
}

/// Ярлык сайта, который открывается отдельным окном браузера: идёт туда же, куда и браузер.
fn web_app(exe: &str) -> bool {
    lower(exe).ends_with("_proxy.exe")
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Found {
    id: String,
    name: String,
    /// Главная программа папки, а не ярлык сайта.
    main: bool,
    /// Откуда брать значок. `None` — найдём файл в папке, когда понадобится.
    icon: Option<String>,
    /// Где на самом деле лежат файлы программы из Microsoft Store.
    package: Option<String>,
}

/// Что это за строка меню «Пуск». `None` — не программа или её здесь не показываем.
fn found(item: &IShellItem, own: Option<&str>) -> Option<Found> {
    let title = name(item, SIGDN_NORMALDISPLAY)?;
    let icon = format!(r"{MENU}\{}", name(item, SIGDN_PARENTRELATIVEPARSING)?);
    let details: IShellItem2 = item.cast().ok()?;
    let make = |id: String, main: bool, package: Option<String>| {
        valid_program(&id).then_some(Found {
            id,
            name: title.clone(),
            main,
            icon: Some(icon.clone()),
            package,
        })
    };
    if let Some(family) = property(&details, &PACKAGE_FAMILY) {
        let path = property(&details, &PACKAGE_PATH)?;
        // Части самой Windows (параметры, безопасность) здесь ни к чему.
        if lower(&path).contains(r"\windowsapps\") {
            return make(family, true, real(&path).map(|path| format!(r"{path}\")));
        }
        return make(format!(r"{}\", real(&path)?), true, None);
    }
    let target = property(&details, &TARGET)?;
    if !lower(&target).ends_with(".exe") || uninstaller(&target, &title) {
        return None;
    }
    let target = real(&target)?;
    if own.is_some_and(|own| inside(&target, own)) || inside(&target, r"C:\Windows\") {
        return None;
    }
    make(program_id(&target), !web_app(&target), None)
}

/// Игра из магазина — вся её папка: в интернет выходит не всегда тот файл, который запускают.
fn found_game(game: Game) -> Option<Found> {
    Some(Found {
        id: real_folder(Path::new(&game.folder))?,
        name: game.name,
        main: true,
        icon: game.icon,
        package: None,
    })
}

/// Меню «Пуск» и игры вместе. Ярлык из меню, который ведёт внутрь папки игры, — та же игра.
/// А если он назван как игра, но открывает её магазин (так у VALORANT), — это строка магазина
/// под чужим именем: когда у магазина есть и свой ярлык, хватит его.
fn with_games(menu: Vec<Found>, games: Vec<Found>) -> Vec<Found> {
    let same = |a: &Found, b: &Found| lower(&a.name) == lower(&b.name);
    let mut list: Vec<Found> = menu
        .iter()
        .filter(|one| {
            let part = |game: &Found| one.id.len() > game.id.len() && inside(&one.id, &game.id);
            let named = |game: &Found| one.id != game.id && same(one, game);
            let other = |two: &Found| two.id == one.id && !same(one, two);
            !games.iter().any(part) && !(games.iter().any(named) && menu.iter().any(other))
        })
        .cloned()
        .collect();
    list.extend(games);
    rows(list)
}

/// Общая папка — одна строка: по отдельности эти программы не разделить.
fn rows(found: Vec<Found>) -> Vec<Found> {
    let mut groups: BTreeMap<String, Vec<Found>> = BTreeMap::new();
    for one in found {
        groups.entry(one.id.clone()).or_default().push(one);
    }
    groups
        .into_values()
        .filter_map(|mut group| {
            if group.iter().any(|one| one.main) {
                group.retain(|one| one.main);
            }
            group.sort_by_key(|one| (one.name.chars().count(), one.name.clone()));
            let mut names: Vec<String> = Vec::new();
            for one in &group {
                // «Steam» и «Steam Support Center»: хватит первого.
                if !names.iter().any(|name| one.name.starts_with(name.as_str())) {
                    names.push(one.name.clone());
                }
            }
            let more = names.len() > NAMES_IN_ROW;
            names.truncate(NAMES_IN_ROW);
            let icon = group.iter().find_map(|one| one.icon.clone());
            let mut row = group.into_iter().next()?;
            row.icon = icon;
            row.name = names.join(", ") + if more { "…" } else { "" };
            Some(row)
        })
        .collect()
}

fn menu() -> Result<Vec<Found>> {
    let own = own_folder();
    let what = "меню «Пуск»";
    let folder = item_at(MENU).map_err(failed(what))?;
    // SAFETY: обычные вызовы COM; в `one` место ровно под одну строку.
    let items: IEnumShellItems =
        unsafe { folder.BindToHandler(None, &BHID_EnumItems) }.map_err(failed(what))?;
    let mut list = Vec::new();
    loop {
        let mut one = [None];
        // SAFETY: то же.
        if unsafe { items.Next(&mut one, None) }.is_err() {
            break;
        }
        let [Some(item)] = one else { break };
        list.extend(found(&item, own.as_deref()));
    }
    Ok(list)
}

/// Программа, которой нет в меню «Пуск»: вместе с путём, потому что название — это имя папки
/// или файла, и по нему одному не понять, о чём речь.
fn added(id: String) -> InstalledApp {
    InstalledApp {
        name: title(&id),
        path: Some(id.clone()),
        missing: !present(&id),
        from: None,
        games_apart: false,
        id,
    }
}

/// Чьи это файлы: папки строки списка и её помощников, а внутри них — папки с играми,
/// которые к ней не относятся.
struct Owner {
    folders: Vec<String>,
    apart: BTreeSet<String>,
}

impl Owner {
    fn new(id: &str, package: Option<String>, data: &Data, games: &BTreeSet<String>) -> Self {
        Self {
            folders: [id.to_string()]
                .into_iter()
                .filter(|id| id.contains('\\'))
                .chain(package)
                .chain(data.helpers(id))
                .collect(),
            apart: apart(id, games),
        }
    }

    /// Насколько точно файл относится к этой строке: длина самой длинной подошедшей папки.
    fn owns(&self, path: &str) -> Option<usize> {
        if self.apart.iter().any(|shelf| inside(path, shelf)) {
            return None;
        }
        let mine = |folder: &&String| match folder.ends_with('\\') {
            true => inside(path, folder),
            false => lower(path) == lower(folder),
        };
        self.folders.iter().filter(mine).map(String::len).max()
    }
}

/// Номер строки, к которой относится файл: папки бывают одна внутри другой.
fn owner(owners: &[Owner], path: &str) -> Option<usize> {
    owners
        .iter()
        .enumerate()
        .filter_map(|(row, owner)| Some((owner.owns(path)?, row)))
        .max()
        .map(|(_, row)| row)
}

/// Работающие программы, которых в списке нет. Части Windows, временные файлы установщиков
/// и сам ABS VPN — не то, что человек стал бы выбирать.
fn working(rows: &[InstalledApp], owners: &[Owner]) -> Vec<(InstalledApp, String)> {
    let own = own_folder();
    let skip = |path: &str| {
        let path = lower(path);
        !path.ends_with(".exe")
            || inside(&path, r"C:\Windows\")
            || path.contains(r"\windowsapps\")
            || path.contains(r"\appdata\local\temp\")
            || own.as_ref().is_some_and(|own| inside(&path, own))
    };
    let found = strangers(&processes(), |path| owner(owners, path), skip);
    let mut list: BTreeMap<String, (InstalledApp, String)> = BTreeMap::new();
    for Stranger { path, from } in found {
        let Some(path) = real(&path) else { continue };
        let id = program_id(&path);
        if !valid_program(&id) {
            continue;
        }
        let from: Vec<&str> = from
            .iter()
            .filter_map(|row| Some(rows.get(*row)?.name.as_str()))
            .take(NAMES_IN_ROW)
            .collect();
        let (app, _) = list.entry(id.clone()).or_insert_with(|| (added(id), path));
        if app.from.is_none() && !from.is_empty() {
            app.from = Some(from.join(", "));
        }
    }
    // Папка внутри папки другой такой же программы — та же программа.
    let ids: Vec<String> = list.keys().cloned().collect();
    list.retain(|id, _| !ids.iter().any(|up| up != id && inside(id, up)));
    list.into_values().collect()
}

fn title(id: &str) -> String {
    let last = id.trim_end_matches('\\').rsplit('\\').next().unwrap_or(id);
    if id.ends_with('\\') {
        // Папка `Application` ничего не говорит, а программа внутри знает своё имя.
        let inner = main_file(id).filter(|_| common_name(last));
        return inner
            .and_then(|file| description(&file))
            .unwrap_or_else(|| last.to_string());
    }
    description(id).unwrap_or_else(|| {
        let end = last.len().saturating_sub(4);
        last.get(..end).unwrap_or(last).to_string()
    })
}

/// Название, которое дал файлу его автор.
fn description(file: &str) -> Option<String> {
    let item: IShellItem2 = item_at(file).ok()?.cast().ok()?;
    let name = property(&item, &DESCRIPTION)?;
    let name = name.trim();
    (!name.is_empty()).then(|| name.to_string())
}

/// Программы компьютера: меню «Пуск», игры из магазинов, то, что человек добавил сам (`apps`),
/// и то, что работает сейчас.
/// Выбранной программы из Microsoft Store в меню нет — её удалили, и VPN о ней тоже не знает.
pub fn installed(apps: &Apps) -> Result<Vec<InstalledApp>> {
    let chosen: BTreeSet<String> = apps
        .except
        .iter()
        .chain(&apps.only)
        .filter(|id| id.contains('\\'))
        .cloned()
        .collect();
    shell(move || {
        let games: Vec<Found> = games().into_iter().filter_map(found_game).collect();
        let folders: BTreeSet<String> = games.iter().map(|game| game.id.clone()).collect();
        let list = with_games(menu()?, games);
        let mut icons: BTreeMap<String, String> = list
            .iter()
            .filter_map(|row| Some((row.id.clone(), row.icon.clone()?)))
            .collect();
        let known: BTreeSet<String> = list.iter().map(|row| row.id.clone()).collect();
        let data = Data::read();
        let mut owners = Vec::new();
        let mut apps = Vec::new();
        for row in list {
            let owner = Owner::new(&row.id, row.package, &data, &folders);
            apps.push(InstalledApp {
                games_apart: !owner.apart.is_empty(),
                id: row.id,
                name: row.name,
                path: None,
                missing: false,
                from: None,
            });
            owners.push(owner);
        }
        for id in chosen.into_iter().filter(|id| !known.contains(id)) {
            owners.push(Owner::new(&id, None, &data, &folders));
            apps.push(added(id));
        }
        for (app, file) in working(&apps, &owners) {
            icons.insert(app.id.clone(), file);
            apps.push(app);
        }
        *ICONS.lock().unwrap_or_else(PoisonError::into_inner) = icons;
        Ok(apps)
    })
}

/// Окно «Открыть»: программа, которой нет в списке. Ждёт человека.
/// `owner` — HWND окна приложения числом.
pub fn pick(owner: isize, heading: &str, kind: &str) -> Result<Picked> {
    let (heading, kind) = (HSTRING::from(heading), HSTRING::from(kind));
    shell(move || {
        let what = "окно выбора программы";
        let pattern = HSTRING::from("*.exe");
        let filter = [COMDLG_FILTERSPEC {
            pszName: windows::core::PCWSTR(kind.as_ptr()),
            pszSpec: windows::core::PCWSTR(pattern.as_ptr()),
        }];
        // SAFETY: обычные вызовы COM; строки живут до конца замыкания, а окно закрывается раньше.
        let chosen = unsafe {
            let dialog: IFileOpenDialog =
                CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER)
                    .map_err(failed(what))?;
            dialog
                .SetOptions(
                    FOS_FORCEFILESYSTEM
                        | FOS_FILEMUSTEXIST
                        | FOS_PATHMUSTEXIST
                        | FOS_DONTADDTORECENT
                        | FOS_NOCHANGEDIR,
                )
                .and_then(|()| dialog.SetFileTypes(&filter))
                .and_then(|()| dialog.SetTitle(&heading))
                .map_err(failed(what))?;
            match dialog.Show(Some(HWND(owner as *mut core::ffi::c_void))) {
                Err(e) if e.code() == HRESULT::from_win32(ERROR_CANCELLED.0) => {
                    return Ok(Picked::Cancelled);
                }
                result => result.map_err(failed(what))?,
            }
            dialog.GetResult().map_err(failed(what))?
        };
        Ok(name(&chosen, SIGDN_FILESYSPATH)
            .and_then(|path| real(&path))
            .map_or(Picked::Refused, |path| picked(&path)))
    })
}

/// Что добавить по выбранному файлу. Обычно это вся папка: у игр сам файл — только пускач,
/// а в интернет выходит другой, из папки внутри. Путь папки человек видит в строке.
fn picked(path: &str) -> Picked {
    if !valid_program(path)
        || path.ends_with('\\')
        || own_folder().is_some_and(|own| inside(path, &own))
    {
        return Picked::Refused;
    }
    // Файл игры, которая и так есть в списке, — это её строка.
    let game = game_folders().into_iter().find(|game| inside(path, game));
    Picked::Added(added(game.unwrap_or_else(|| program_id(path))))
}

// ---------------------------------------------------------------- значки

/// Значки программ: id → PNG в base64.
pub fn icons(ids: &[String]) -> Result<BTreeMap<String, String>> {
    let sources: Vec<(String, String)> = {
        let known = ICONS.lock().unwrap_or_else(PoisonError::into_inner);
        ids.iter()
            .filter(|id| valid_program(id))
            .filter_map(|id| {
                let source = known.get(id).cloned().or_else(|| main_file(id))?;
                Some((id.clone(), source))
            })
            .collect()
    };
    shell(move || {
        Ok(sources
            .into_iter()
            .filter_map(|(id, source)| Some((id, icon(&source)?)))
            .collect())
    })
}

/// Файл, значок которого подойдёт программе не из меню «Пуск»: сам файл или самый большой
/// в её папке. Там ничего нет — смотрим глубже: у игр он бывает в `game\bin\win64`.
fn main_file(id: &str) -> Option<String> {
    if !id.contains('\\') {
        return None;
    }
    if !id.ends_with('\\') {
        return Some(id.to_string());
    }
    let mut level = vec![PathBuf::from(id)];
    let mut looked = 0;
    for _ in 0..ICON_DEPTH {
        let mut best = None;
        let mut next = Vec::new();
        for folder in level {
            looked += 1;
            if looked > ICON_FOLDERS {
                break;
            }
            for entry in std::fs::read_dir(folder).into_iter().flatten().flatten() {
                let Ok(about) = entry.metadata() else {
                    continue;
                };
                if about.is_dir() {
                    next.push(entry.path());
                } else if let Some(path) = entry.path().to_str()
                    && lower(path).ends_with(".exe")
                    && !service_file(path)
                {
                    best = best.max(Some((about.len(), path.to_string())));
                }
            }
        }
        if let Some((_, path)) = best {
            return Some(path);
        }
        level = next;
    }
    None
}

/// Не сама программа, а то, что лежит рядом с ней: удаление, отчёты о сбоях, установка библиотек.
fn service_file(path: &str) -> bool {
    let file = lower(path.rsplit('\\').next().unwrap_or(path));
    uninstaller(path, "")
        || ["crash", "redist", "setup", "install", "anticheat", "report"]
            .iter()
            .any(|word| file.contains(word))
}

fn icon(source: &str) -> Option<String> {
    let factory: IShellItemImageFactory = item_at(source).ok()?.cast().ok()?;
    let size = SIZE { cx: ICON, cy: ICON };
    // SAFETY: обычный вызов COM; картинка теперь наша, удаляем её ниже один раз.
    let bitmap = unsafe { factory.GetImage(size, SIIGBF_ICONONLY) }.ok()?;
    let pixels = pixels(bitmap);
    // SAFETY: картинка больше не нужна и никуда не выбрана.
    let _ = unsafe { DeleteObject(bitmap.into()) };
    let (mut data, width, height) = pixels?;
    straighten(&mut data);
    let mut png = Vec::new();
    let mut encoder = png::Encoder::new(&mut png, width, height);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    let mut writer = encoder.write_header().ok()?;
    writer.write_image_data(&data).ok()?;
    writer.finish().ok()?;
    Some(BASE64_STANDARD.encode(png))
}

/// Точки картинки сверху вниз: синий, зелёный, красный, прозрачность.
fn pixels(bitmap: HBITMAP) -> Option<(Vec<u8>, u32, u32)> {
    let mut info = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: u32::try_from(size_of::<BITMAPINFOHEADER>()).ok()?,
            biWidth: ICON,
            // Отрицательная высота — строки сверху вниз.
            biHeight: -ICON,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..BITMAPINFOHEADER::default()
        },
        ..BITMAPINFO::default()
    };
    let side = u32::try_from(ICON).ok()?;
    let mut data = vec![0u8; (side * side * 4) as usize];
    // SAFETY: в data места на ICON строк по ICON точек, 4 байта каждая: столько и просим.
    let lines = unsafe {
        let screen = GetDC(None);
        let lines = GetDIBits(
            screen,
            bitmap,
            0,
            side,
            Some(data.as_mut_ptr().cast()),
            &raw mut info,
            DIB_RGB_COLORS,
        );
        ReleaseDC(None, screen);
        lines
    };
    (lines == ICON).then_some((data, side, side))
}

/// Переводит точки Windows в точки PNG: красный первым, цвет не умножен на прозрачность.
fn straighten(data: &mut [u8]) {
    let (points, _) = data.as_chunks_mut::<4>();
    // У старых значков прозрачности нет совсем: все нули.
    let solid = points.iter().all(|point| point[3] == 0);
    for point in points {
        let [blue, green, red, alpha] = *point;
        let alpha = if solid { 255 } else { alpha };
        let full = |color: u8| {
            let color = u32::from(color) * 255 / u32::from(alpha.max(1));
            u8::try_from(color).unwrap_or(255)
        };
        *point = [full(red), full(green), full(blue), alpha];
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_helper_chosen_by_itself_keeps_its_own_road() {
        let (app, helper) = (r"D:\App\", r"C:\Data\");
        let mut places = BTreeMap::from([(app.to_string(), "pl".to_string())]);
        follow(
            &mut places,
            &[app, helper].map(String::from).into(),
            helper,
            app,
        );
        assert_eq!(places.get(helper), None);
        follow(&mut places, &[app.to_string()].into(), helper, app);
        assert_eq!(places.get(helper).map(String::as_str), Some("pl"));
    }

    fn one(id: &str, name: &str, main: bool) -> Found {
        Found {
            id: id.into(),
            name: name.into(),
            main,
            icon: Some(name.into()),
            package: None,
        }
    }

    #[test]
    fn programs_of_one_folder_are_one_row() {
        let list = rows(vec![
            one("steam", "Steam Support Center", true),
            one("steam", "Steam", true),
            one("chrome", "YouTube", false),
            one("chrome", "Google Chrome", true),
            one("git", "Git GUI", true),
            one("git", "Git CMD", true),
            one("tools", "D", true),
            one("tools", "Bb", true),
            one("tools", "Ccc", true),
            one("tools", "Aaaa", true),
        ]);
        let names: Vec<(&str, &str, &str)> = list
            .iter()
            .map(|row| {
                let icon = row.icon.as_deref().unwrap_or_default();
                (row.id.as_str(), row.name.as_str(), icon)
            })
            .collect();
        assert_eq!(
            names,
            [
                ("chrome", "Google Chrome", "Google Chrome"),
                ("git", "Git CMD, Git GUI", "Git CMD"),
                ("steam", "Steam", "Steam"),
                ("tools", "D, Bb, Ccc…", "D"),
            ]
        );
    }

    #[test]
    fn uninstallers_are_not_programs() {
        assert!(uninstaller(r"C:\App\unins000.exe", "App"));
        assert!(uninstaller(r"C:\Windows\System32\msiexec.exe", "Remove"));
        assert!(uninstaller(r"C:\App\setup.exe", "Удалить App"));
        assert!(!uninstaller(r"C:\App\app.exe", "Revo Uninstaller"));
    }

    #[test]
    fn colors_are_unpacked() {
        // Полупрозрачный красный: Windows хранит цвет уже умноженным на прозрачность.
        let mut data = [0, 0, 64, 128, 1, 2, 3, 0];
        straighten(&mut data);
        assert_eq!(data[..4], [127, 0, 0, 128]);
        let mut old = [10, 20, 30, 0];
        straighten(&mut old);
        assert_eq!(old, [30, 20, 10, 255]);
    }

    #[test]
    fn remembered_paths_keep_the_real_case() {
        assert_eq!(
            real_id(r"C:\WINDOWS\system32\CURL.EXE"),
            r"C:\Windows\System32\curl.exe"
        );
        for id in [r"D:\Nowhere\app.exe", r"D:\Nowhere\", "Bank_8wekyb3d8bbwe"] {
            assert_eq!(real_id(id), id);
        }
        // Общую папку вместо программы не запоминаем, даже если путь ведёт туда.
        assert_eq!(real_id(r"C:\WINDOWS\"), r"C:\WINDOWS\");
    }

    #[test]
    fn a_picked_program_is_added_with_its_folder() {
        assert!(matches!(
            picked(r"C:\Windows\System32\curl.exe"),
            Picked::Added(app) if app.id == r"C:\Windows\System32\curl.exe" && !app.name.is_empty()
        ));
        // У программы в своей папке — вся папка.
        let game = std::env::temp_dir().join(format!("abs-programs-{}", std::process::id()));
        let folder = game.join("Моя игра");
        assert!(std::fs::create_dir_all(&folder).is_ok());
        for (name, size) in [("game.exe", 10), ("helper.exe", 5), ("unins000.exe", 99)] {
            assert!(std::fs::write(folder.join(name), vec![0u8; size]).is_ok());
        }
        let path = real(folder.join("game.exe").to_str().unwrap_or_default()).unwrap_or_default();
        let Picked::Added(app) = picked(&path) else {
            panic!("не добавилась")
        };
        assert_eq!(app.name, "Моя игра");
        assert!(app.id.ends_with(r"\Моя игра\"), "{}", app.id);
        assert_eq!(app.path.as_ref(), Some(&app.id));
        assert_eq!(main_file(&app.id), Some(path));
        let _ = std::fs::remove_dir_all(&game);
        for bad in [r"C:\Windows\System32\drivers\etc\hosts", r"C:\"] {
            assert!(matches!(picked(bad), Picked::Refused), "{bad}");
        }
        let own = std::env::current_exe().unwrap_or_default();
        let own = real(own.to_str().unwrap_or_default()).unwrap_or_default();
        assert!(matches!(picked(&own), Picked::Refused));
    }

    /// В «Только выбранных» ничего не осталось — через VPN идут все, а не мимо него.
    #[test]
    fn missing_programs_do_not_turn_the_vpn_off() {
        const CURL: &str = r"C:\Windows\System32\curl.exe";
        let ask = |mode, apps: &[&str]| {
            let apps = apps.iter().map(ToString::to_string).collect();
            let choice = Choice {
                mode,
                apps,
                ..Choice::default()
            };
            request(&choice).apps.len()
        };
        assert_eq!(ask(Mode::Only, &[r"D:\Nowhere\Tool\"]), 0);
        assert_eq!(
            ask(Mode::Only, &[r"D:\Nowhere\Tool\", "Gone_8wekyb3d8bbwe"]),
            0
        );
        // Диск с программой могут подключить позже: пока есть хоть одна, помним все.
        assert_eq!(ask(Mode::Only, &[r"D:\Nowhere\Tool\", CURL]), 2);
        assert_eq!(ask(Mode::Except, &[r"D:\Nowhere\Tool\"]), 1);
        assert!(added(r"D:\Nowhere\Tool\".into()).missing);
        assert!(!added(CURL.into()).missing);
    }

    #[test]
    fn a_game_is_one_row() {
        let game = |id: &str, name: &str| Found {
            icon: None,
            ..one(id, name, true)
        };
        let list = with_games(
            vec![
                one(r"D:\Riot\VALORANT\live\Win64\", "VALORANT", true),
                one(r"D:\Riot\Riot Client\", "VALORANT", true),
                one(r"D:\Riot\Riot Client\", "Riot Client", true),
                one(r"D:\Other\Client\", "VALORANT", true),
                one(r"D:\Epic\Game\", "Игра", true),
                one(r"C:\Steam\", "Steam", true),
            ],
            vec![
                game(r"D:\Riot\VALORANT\live\", "VALORANT"),
                game(r"D:\Epic\Game\", "Игра"),
                game(r"C:\Steam\steamapps\common\Portal\", "Portal"),
            ],
        );
        let list: Vec<(&str, &str, Option<&str>)> = list
            .iter()
            .map(|row| (row.id.as_str(), row.name.as_str(), row.icon.as_deref()))
            .collect();
        assert_eq!(
            list,
            [
                (r"C:\Steam\", "Steam", Some("Steam")),
                (r"C:\Steam\steamapps\common\Portal\", "Portal", None),
                (r"D:\Epic\Game\", "Игра", Some("Игра")),
                (r"D:\Other\Client\", "VALORANT", Some("VALORANT")),
                (r"D:\Riot\Riot Client\", "Riot Client", Some("Riot Client")),
                (r"D:\Riot\VALORANT\live\", "VALORANT", None),
            ]
        );
    }

    /// Временная папка со своими файлами: её имя, полный путь и черта на конце.
    fn sandbox(name: &str, files: &[&str]) -> String {
        let root = std::env::temp_dir().join(format!("abs-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        for file in files {
            let path = root.join(file);
            assert!(
                path.parent()
                    .is_some_and(|p| std::fs::create_dir_all(p).is_ok())
            );
            assert!(std::fs::write(path, "x").is_ok());
        }
        real_folder(&root).unwrap_or_default()
    }

    #[test]
    fn helpers_are_found_by_name() {
        let root = sandbox(
            "helpers",
            &[
                r"AnthropicClaude\claude.exe",
                r"Roaming\Claude\claude-code\1.0\claude.exe",
                r"Local\Claude-Data\claude_pzs8sxrjxfjjc\claude.exe",
                r"Local\Other\other.exe",
            ],
        );
        let at = |path: &str| PathBuf::from(format!("{root}{path}"));
        let data = Data(
            [
                ("claude".into(), vec![at(r"Roaming\Claude")]),
                (
                    "claude_pzs8sxrjxfjjc".into(),
                    vec![at(r"Local\Claude-Data\claude_pzs8sxrjxfjjc")],
                ),
                ("other".into(), vec![at(r"Local\Other")]),
                ("anthropicclaude".into(), vec![at("AnthropicClaude")]),
                ("gone".into(), vec![at("Gone")]),
            ]
            .into(),
        );
        let helpers = |id: &str| data.helpers(id).into_iter().collect::<Vec<_>>();
        assert_eq!(
            helpers(&format!(r"{root}AnthropicClaude\")),
            [format!(r"{root}Roaming\Claude\")]
        );
        assert_eq!(
            helpers("Claude_pzs8sxrjxfjjc"),
            [format!(r"{root}Local\Claude-Data\claude_pzs8sxrjxfjjc\")]
        );
        assert!(helpers("Gone_8wekyb3d8bbwe").is_empty());
        assert!(helpers(&format!(r"{root}AnthropicClaude\claude.exe")).is_empty());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn games_inside_steam_are_not_steam() {
        let root = sandbox(
            "steam",
            &[
                r"Steam\steam.exe",
                r"Steam\steamapps\common\Portal\bin\win64\portal.exe",
                r"Steam\steamapps\common\Portal\UnityCrashHandler64.exe",
            ],
        );
        let (steam, games) = (
            format!(r"{root}Steam\"),
            format!(r"{root}Steam\steamapps\common\"),
        );
        let portal = format!(r"{games}Portal\");
        let none = BTreeSet::new();
        assert_eq!(apart(&steam, &none), [games.clone()].into());
        assert!(apart(&portal, &none).is_empty());
        let request = request(&Choice {
            mode: Mode::Except,
            apps: [steam.clone(), portal.clone()].into(),
            ..Choice::default()
        });
        assert!(request.valid_programs(), "{request:?}");
        assert_eq!(request.apps.len(), 2);
        assert!(request.apart.contains(&games));
        // Короткие имена есть не на каждом диске. Есть — и по ним игра отдельно от магазина.
        if let Some(short) = short(&games) {
            assert!(request.apart.contains(&short), "{request:?}");
        }
        if let Some(short) = short(&portal) {
            assert!(request.helpers.contains(&short), "{request:?}");
        }

        let data = Data(BTreeMap::new());
        let owners = [
            Owner::new(&steam, None, &data, &none),
            Owner::new(&portal, None, &data, &none),
        ];
        let game = main_file(&portal).unwrap_or_default();
        assert!(game.ends_with(r"\win64\portal.exe"), "{game}");
        assert_eq!(owner(&owners, &format!("{steam}steam.exe")), Some(0));
        assert_eq!(owner(&owners, &game), Some(1));
        assert_eq!(owner(&owners[..1], &game), None);
        let _ = std::fs::remove_dir_all(&root);
    }

    /// В новом магазине папки с играми ещё нет, а выбор служба запомнит уже сейчас.
    #[test]
    fn the_first_game_does_not_follow_the_store() {
        let root = sandbox(
            "stores",
            &[
                r"Steam\steam.exe",
                r"Old\SteamApps\libraryfolders.vdf",
                r"Old\steam.exe",
                r"GOG Galaxy\GalaxyClient.exe",
                r"GOG\GalaxyClient.exe",
                r"GOG\My games\Game\game.exe",
                r"Editor\editor.exe",
            ],
        );
        let games = [format!(r"{root}GOG\My games\Game\")].into();
        let look = |name: &str| apart(&format!(r"{root}{name}\"), &games);
        let at = |path: &str| BTreeSet::from([format!(r"{root}{path}\")]);
        assert_eq!(look("Steam"), at(r"Steam\steamapps\common"));
        assert_eq!(look("Old"), at(r"Old\SteamApps\common"));
        assert_eq!(look("GOG Galaxy"), at(r"GOG Galaxy\Games"));
        assert_eq!(look("GOG"), games);
        assert!(look("Editor").is_empty());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_folder_has_short_names_too() {
        // У `Program Files` короткое имя есть почти всегда, а у этой папки внутри — своё.
        let (base, folder) = (
            r"C:\Program Files\Common Files\microsoft shared\",
            r"C:\Program Files\Common Files\",
        );
        assert!(aliases(base, base).contains(base));
        let names = aliases(base, folder);
        assert!(names.contains(base));
        if let Some(short) = short(base) {
            assert!(short.contains('~') && names.contains(&short), "{names:?}");
        }
        assert_eq!(
            aliases(r"Q:\Нет такой\steamapps\", r"Q:\Нет такой\"),
            [r"Q:\Нет такой\steamapps\".to_string()].into()
        );
    }

    /// Настоящее меню «Пуск» этого компьютера.
    #[test]
    fn reads_the_start_menu() {
        let apps = Apps {
            except: [r"C:\Windows\System32\curl.exe".to_string()].into(),
            only: ["Gone_8wekyb3d8bbwe".to_string()].into(),
            ..Apps::default()
        };
        let list = match installed(&apps) {
            Ok(list) => list,
            Err(e) => panic!("{e}"),
        };
        let ids: BTreeSet<&str> = list.iter().map(|app| app.id.as_str()).collect();
        assert_eq!(ids.len(), list.len(), "строки не повторяются");
        assert!(ids.contains(r"C:\Windows\System32\curl.exe"));
        assert!(!ids.contains("Gone_8wekyb3d8bbwe"));
        assert!(list.iter().all(|app| valid_program(&app.id)));
        assert!(list.iter().all(|app| !app.name.trim().is_empty()));
        // Хотя бы калькулятор или магазин есть в любой Windows.
        assert!(ids.iter().any(|id| !id.contains('\\')));
        let some: Vec<String> = list.iter().take(8).map(|app| app.id.clone()).collect();
        let icons = icons(&some).unwrap_or_default();
        assert!(!icons.is_empty());
        for data in icons.values() {
            let png = BASE64_STANDARD.decode(data).unwrap_or_default();
            assert!(png.starts_with(b"\x89PNG"));
        }
    }
}
