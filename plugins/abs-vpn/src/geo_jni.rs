//! Обновление геобаз на Android: методы `GeoNative` из `Geo.kt`. Работают в процессе `:geo`,
//! где нет ни Tauri, ни окна. Сеть процесса привязана к VPN ещё в Kotlin.
//! `upgrade` нужен и процессу `:vpn`: один раз после обновления приложения.

use std::net::{Ipv4Addr, SocketAddr, TcpStream, UdpSocket};
use std::path::{Path, PathBuf};
use std::time::Duration;

use abs_core::dns;
use abs_core::geo::GeoBases;
use abs_core::prepare::{ANDROID_TUN_DNS, adapt};
use abs_geo::http::{Dial, Http};
use abs_geo::{Bases, GEOIP, GEOSITE, Step, Store};
use jni::JNIEnv;
use jni::objects::{JClass, JString};
use jni::sys::{jboolean, jlong, jstring};
use serde_json::{Value, json};

const DNS_TIME: Duration = Duration::from_secs(5);

/// Сокеты процесса привязаны к сети VPN: её не стало — соединение не получится. А поиск имён
/// через систему в этом случае молча ушёл бы в обычную сеть, поэтому спрашиваем сами, у DNS
/// туннеля.
struct Tunnel;

fn ask_tunnel(host: &str) -> Result<Ipv4Addr, String> {
    let fail = |e: std::io::Error| format!("DNS ({})", e.kind());
    let id = u16::from_ne_bytes({
        let mut id = [0u8; 2];
        getrandom::fill(&mut id).map_err(|_| "DNS: случайные числа")?;
        id
    });
    let query = dns::query(id, host).ok_or("DNS: странное имя")?;
    let socket = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).map_err(fail)?;
    socket.set_read_timeout(Some(DNS_TIME)).map_err(fail)?;
    socket.connect((ANDROID_TUN_DNS, 53)).map_err(fail)?;
    socket.send(&query).map_err(fail)?;
    let mut buffer = [0u8; 1500];
    let len = socket.recv(&mut buffer).map_err(fail)?;
    dns::answer(id, &buffer[..len]).ok_or_else(|| "DNS: в ответе нет адреса".into())
}

impl Dial for Tunnel {
    fn resolve(&self, host: &str) -> Result<Ipv4Addr, String> {
        ask_tunnel(host).or_else(|_| ask_tunnel(host))
    }

    fn connect(&self, to: SocketAddr, timeout: Duration) -> Result<TcpStream, String> {
        TcpStream::connect_timeout(&to, timeout).map_err(|e| format!("TCP ({})", e.kind()))
    }
}

/// Конфиг, с которым VPN работает сейчас, — для новых баз: правила с исчезнувшими категориями
/// при следующем подключении уберёт подготовка, убираем и здесь.
fn fit(dir: &Path, config: &str) -> Option<String> {
    let read = |name: &str| std::fs::read(dir.join(name)).ok();
    let bases = GeoBases::parse(&read(GEOIP)?, &read(GEOSITE)?).ok()?;
    let app = abs_core::AppConfig::bundled().ok()?;
    let mut config: Value = serde_json::from_str(config).ok()?;
    adapt(&mut config, &bases, &app.geo_aliases);
    Some(config.to_string())
}

fn text(env: &mut JNIEnv, value: &JString) -> String {
    env.get_string(value).map(Into::into).unwrap_or_default()
}

fn answer(env: &JNIEnv, text: &str) -> jstring {
    env.new_string(text)
        .map_or(std::ptr::null_mut(), |s| s.into_raw())
}

fn check(store: &Store, bundled: &Path, now_ms: u64) -> Value {
    // Папки прошлого обновления: ядро в `:vpn` прочитало их давно и с диска больше не берёт.
    store.clean(&[]);
    let say = match store.check(bundled, &Http::through(Tunnel), now_ms) {
        Step::NotDue => String::new(),
        Step::Same => "новых нет".into(),
        Step::Doubt(why) => format!("новые выглядят подозрительно, ждём: {why}"),
        Step::Failed(why) => format!("не обновились: {why}"),
        Step::Ready(new) => {
            return json!({
                "dir": new.bases.dir,
                "geoip": new.bases.geoip,
                "geosite": new.bases.geosite,
                "everything": new.everything,
            });
        }
    };
    json!({ "say": say })
}

fn finish(store: &Store, bases: &Bases, now_ms: u64, good: bool) -> String {
    if !good {
        store.refuse(now_ms);
        store.clean(&[]);
        return "ядро не приняло новые, остались прежние".into();
    }
    match store.accept(bases, now_ms) {
        Ok(()) => "обновились, заработают со следующего подключения".into(),
        Err(why) => format!("не обновились: {why}"),
    }
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_top_absvpn_vpn_GeoNative_check<'a>(
    mut env: JNIEnv<'a>,
    _class: JClass<'a>,
    root: JString<'a>,
    origin: JString<'a>,
    bundled: JString<'a>,
    now_ms: jlong,
) -> jstring {
    let store = Store::new(text(&mut env, &root).into(), text(&mut env, &origin));
    let bundled = PathBuf::from(text(&mut env, &bundled));
    let result = check(&store, &bundled, u64::try_from(now_ms).unwrap_or(0));
    answer(&env, &result.to_string())
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_top_absvpn_vpn_GeoNative_fit<'a>(
    mut env: JNIEnv<'a>,
    _class: JClass<'a>,
    dir: JString<'a>,
    config: JString<'a>,
) -> jstring {
    let dir = PathBuf::from(text(&mut env, &dir));
    let config = text(&mut env, &config);
    answer(&env, &fit(&dir, &config).unwrap_or(config))
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_top_absvpn_vpn_GeoNative_upgrade<'a>(
    mut env: JNIEnv<'a>,
    _class: JClass<'a>,
    config: JString<'a>,
) -> jstring {
    let config = text(&mut env, &config);
    answer(&env, &abs_core::launch::upgrade(&config).unwrap_or(config))
}

#[unsafe(no_mangle)]
#[allow(clippy::too_many_arguments)]
pub extern "system" fn Java_top_absvpn_vpn_GeoNative_finish<'a>(
    mut env: JNIEnv<'a>,
    _class: JClass<'a>,
    root: JString<'a>,
    origin: JString<'a>,
    dir: JString<'a>,
    geoip: JString<'a>,
    geosite: JString<'a>,
    now_ms: jlong,
    good: jboolean,
) -> jstring {
    let store = Store::new(text(&mut env, &root).into(), text(&mut env, &origin));
    let bases = Bases {
        dir: text(&mut env, &dir).into(),
        geoip: text(&mut env, &geoip),
        geosite: text(&mut env, &geosite),
    };
    let now_ms = u64::try_from(now_ms).unwrap_or(0);
    answer(&env, &finish(&store, &bases, now_ms, good != 0))
}
