//! Категории из `geoip.dat` и `geosite.dat` (protobuf) без зависимостей.
//! Эталон — `scripts/lib-geo.mjs`. Файлы читает вызывающий: здесь только разбор байтов.

use std::collections::{BTreeMap, HashSet};

use serde_json::{Value, json};

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum GeoError {
    #[error("файл геобазы обрезан")]
    Truncated,
    #[error("это не geoip.dat и не geosite.dat")]
    NotGeo,
    #[error("в геобазе нет категорий")]
    Empty,
}

/// Какие категории есть в геобазах. Имена — в нижнем регистре.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct GeoBases {
    pub geoip: HashSet<String>,
    pub geosite: HashSet<String>,
}

impl GeoBases {
    /// Из содержимого `geoip.dat` и `geosite.dat`.
    pub fn parse(geoip: &[u8], geosite: &[u8]) -> Result<Self, GeoError> {
        Ok(Self {
            geoip: categories(geoip)?,
            geosite: categories(geosite)?,
        })
    }

    pub fn has(&self, kind: &str, name: &str) -> bool {
        match kind {
            "geoip" => self.geoip.contains(name),
            "geosite" => self.geosite.contains(name),
            _ => false,
        }
    }

    /// Чего нет в `new`, а здесь есть.
    pub fn lost(&self, new: &Self) -> Vec<String> {
        let gone = |kind: &str, old: &HashSet<String>, new: &HashSet<String>| -> Vec<String> {
            let mut names: Vec<String> = old
                .difference(new)
                .map(|name| format!("{kind}:{name}"))
                .collect();
            names.sort();
            names
        };
        let mut lost = gone("geoip", &self.geoip, &new.geoip);
        lost.extend(gone("geosite", &self.geosite, &new.geosite));
        lost
    }

    /// Конфиг, в котором названы все категории: приняло его ядро — значит, прочитало обе базы
    /// целиком. Обычная проверка этого не даёт: ядро читает файл только до нужной категории
    /// (проверено на 26.12.22), и обрезанный дальше файл принимает.
    pub fn everything(&self) -> Value {
        let names = |kind: &str, set: &HashSet<String>| -> Vec<Value> {
            let mut names: Vec<&String> = set.iter().collect();
            names.sort();
            names
                .into_iter()
                .map(|name| json!(format!("{kind}:{name}")))
                .collect()
        };
        json!({
            "log": { "loglevel": "none", "access": "none" },
            "outbounds": [{ "tag": "none", "protocol": "blackhole" }],
            "routing": { "rules": [
                { "type": "field", "ip": names("geoip", &self.geoip), "outboundTag": "none" },
                { "type": "field", "domain": names("geosite", &self.geosite), "outboundTag": "none" },
            ] },
        })
    }
}

/// Проверяет файл целиком, до последнего байта, и считает записи в каждой категории.
pub fn inspect(data: &[u8]) -> Result<BTreeMap<String, usize>, GeoError> {
    let mut result = BTreeMap::new();
    let mut at = 0;
    while let Some((field, value)) = next_field(data, &mut at)? {
        let (1, Field::Bytes(entry)) = (field, value) else {
            return Err(GeoError::NotGeo);
        };
        let (mut name, mut count, mut inner) = (None, 0usize, 0);
        while let Some((f, v)) = next_field(entry, &mut inner)? {
            match (f, v) {
                (1, Field::Bytes(text)) => name = std::str::from_utf8(text).ok(),
                (2, Field::Bytes(record)) => {
                    let mut deep = 0;
                    while next_field(record, &mut deep)?.is_some() {}
                    count += 1;
                }
                _ => {}
            }
        }
        let name = name.filter(|n| !n.is_empty()).ok_or(GeoError::NotGeo)?;
        // Категория без записей — всё равно что пустое условие.
        if count == 0 || result.insert(name.to_lowercase(), count).is_some() {
            return Err(GeoError::NotGeo);
        }
    }
    if result.is_empty() {
        return Err(GeoError::Empty);
    }
    Ok(result)
}

fn varint(buf: &[u8], at: &mut usize) -> Result<u64, GeoError> {
    let mut value: u64 = 0;
    let mut shift = 0u32;
    loop {
        let byte = *buf.get(*at).ok_or(GeoError::Truncated)?;
        *at += 1;
        if shift >= 64 {
            return Err(GeoError::NotGeo);
        }
        value |= u64::from(byte & 0x7f) << shift;
        shift += 7;
        if byte & 0x80 == 0 {
            return Ok(value);
        }
    }
}

enum Field<'a> {
    Number,
    Bytes(&'a [u8]),
}

/// Следующее поле protobuf: (номер, значение). `None` — конец буфера.
fn next_field<'a>(buf: &'a [u8], at: &mut usize) -> Result<Option<(u64, Field<'a>)>, GeoError> {
    if *at >= buf.len() {
        return Ok(None);
    }
    let key = varint(buf, at)?;
    let (wire, field) = (key % 8, key / 8);
    match wire {
        0 => {
            varint(buf, at)?;
            Ok(Some((field, Field::Number)))
        }
        2 => {
            let len = usize::try_from(varint(buf, at)?).map_err(|_| GeoError::Truncated)?;
            let end = at.checked_add(len).ok_or(GeoError::Truncated)?;
            let bytes = buf.get(*at..end).ok_or(GeoError::Truncated)?;
            *at = end;
            Ok(Some((field, Field::Bytes(bytes))))
        }
        _ => Err(GeoError::NotGeo),
    }
}

/// Имена категорий в нижнем регистре.
pub fn categories(data: &[u8]) -> Result<HashSet<String>, GeoError> {
    let mut result = HashSet::new();
    let mut at = 0;
    while let Some((field, value)) = next_field(data, &mut at)? {
        let (1, Field::Bytes(entry)) = (field, value) else {
            continue;
        };
        // Имя категории — первое поле записи: остальное (тысячи адресов) не читаем.
        let mut inner = 0;
        while let Some((f, v)) = next_field(entry, &mut inner)? {
            if let (1, Field::Bytes(name)) = (f, v) {
                result.insert(String::from_utf8_lossy(name).to_lowercase());
                break;
            }
        }
    }
    if result.is_empty() {
        return Err(GeoError::Empty);
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Запись: поле 1 — имя, поле 2 — вложенные данные.
    fn entry(name: &str) -> Vec<u8> {
        let mut inner = vec![0x0a, u8::try_from(name.len()).unwrap_or(0)];
        inner.extend_from_slice(name.as_bytes());
        inner.extend_from_slice(&[0x12, 0x02, 0x08, 0x01]);
        let mut out = vec![0x0a, u8::try_from(inner.len()).unwrap_or(0)];
        out.extend(inner);
        out
    }

    #[test]
    fn reads_names_in_lower_case() {
        let mut data = entry("RU");
        data.extend(entry("private"));
        let Ok(found) = categories(&data) else {
            panic!("parses")
        };
        assert!(found.contains("ru") && found.contains("private"));
        assert_eq!(found.len(), 2);
    }

    #[test]
    fn inspects_the_whole_file() {
        let mut data = entry("RU");
        data.extend(entry("private"));
        let expected = [("private".to_string(), 1), ("ru".to_string(), 1)];
        assert_eq!(inspect(&data), Ok(expected.into()));
        // Обрыв в любом месте, кроме границы записи, заметен.
        for cut in 1..data.len() {
            let whole = cut == entry("RU").len();
            assert_eq!(inspect(&data[..cut]).is_ok(), whole, "обрыв на {cut}");
        }
        // Одна и та же категория дважды, пустая категория, чужой файл.
        let mut twice = entry("RU");
        twice.extend(entry("ru"));
        assert_eq!(inspect(&twice), Err(GeoError::NotGeo));
        assert_eq!(
            inspect(&[0x0a, 0x04, 0x0a, 0x02, b'r', b'u']),
            Err(GeoError::NotGeo)
        );
        assert_eq!(inspect(b"<html>"), Err(GeoError::NotGeo));
        assert_eq!(inspect(&[]), Err(GeoError::Empty));
    }

    #[test]
    fn lost_categories() {
        let bases = |ip: &[&str], site: &[&str]| GeoBases {
            geoip: ip.iter().map(ToString::to_string).collect(),
            geosite: site.iter().map(ToString::to_string).collect(),
        };
        let old = bases(&["direct", "private"], &["steam"]);
        let more = bases(&["direct", "private", "new"], &["steam"]);
        assert!(old.lost(&more).is_empty());
        assert_eq!(
            old.lost(&bases(&["private"], &["direct"])),
            ["geoip:direct", "geosite:steam"]
        );
        let all = old.everything();
        assert_eq!(all["routing"]["rules"][0]["ip"][1], "geoip:private");
        assert_eq!(all["routing"]["rules"][1]["domain"][0], "geosite:steam");
    }

    #[test]
    fn broken_files_are_errors() {
        assert_eq!(categories(&[]), Err(GeoError::Empty));
        assert_eq!(categories(&[0x0a, 0x20, 0x01]), Err(GeoError::Truncated));
        assert_eq!(categories(b"<html>"), Err(GeoError::NotGeo));
    }
}
