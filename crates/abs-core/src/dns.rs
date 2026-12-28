//! Простейший вопрос DNS: имя → адрес IPv4. Нужен там, где спрашивать систему нельзя: она может
//! послать запрос мимо туннеля.

use std::net::Ipv4Addr;

/// Запрос записи A.
pub fn query(id: u16, host: &str) -> Option<Vec<u8>> {
    let mut packet = Vec::with_capacity(32 + host.len());
    packet.extend_from_slice(&id.to_be_bytes());
    // Обычный запрос с рекурсией, один вопрос.
    packet.extend_from_slice(&[0x01, 0x00, 0x00, 0x01, 0, 0, 0, 0, 0, 0]);
    for label in host.trim_end_matches('.').split('.') {
        let len = u8::try_from(label.len())
            .ok()
            .filter(|l| (1..=63).contains(l))?;
        packet.push(len);
        packet.extend_from_slice(label.as_bytes());
    }
    packet.extend_from_slice(&[0, 0, 1, 0, 1]);
    Some(packet)
}

fn skip_name(packet: &[u8], mut at: usize) -> Option<usize> {
    loop {
        let len = *packet.get(at)?;
        if len & 0xc0 == 0xc0 {
            return Some(at + 2);
        }
        if len == 0 {
            return Some(at + 1);
        }
        at += 1 + usize::from(len);
    }
}

fn u16_at(packet: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_be_bytes([*packet.get(at)?, *packet.get(at + 1)?]))
}

/// Вид записи: адрес IPv6.
pub const AAAA: u16 = 28;

/// Где кончается единственный вопрос запроса.
fn question_end(query: &[u8]) -> Option<usize> {
    if u16_at(query, 4)? != 1 {
        return None;
    }
    let end = skip_name(query, 12)? + 4;
    (end <= query.len()).then_some(end)
}

/// Какую запись спрашивают.
pub fn kind(query: &[u8]) -> Option<u16> {
    u16_at(query, question_end(query)? - 4)
}

/// Ответ «такой записи у этого имени нет».
pub fn empty(query: &[u8]) -> Option<Vec<u8>> {
    let mut answer = query.get(..question_end(query)?)?.to_vec();
    // Ответ на запрос с рекурсией, без ошибки; записей нет ни в одном разделе.
    answer[2] = 0x81;
    answer[3] = 0x80;
    answer[6..12].fill(0);
    Some(answer)
}

/// Первый адрес IPv4 из ответа на наш запрос.
pub fn answer(id: u16, packet: &[u8]) -> Option<Ipv4Addr> {
    let flags = u16_at(packet, 2)?;
    if u16_at(packet, 0)? != id || flags & 0x8000 == 0 || flags & 0x000f != 0 {
        return None;
    }
    let (questions, answers) = (u16_at(packet, 4)?, u16_at(packet, 6)?);
    let mut at = 12;
    for _ in 0..questions {
        at = skip_name(packet, at)? + 4;
    }
    for _ in 0..answers {
        at = skip_name(packet, at)?;
        let (kind, len) = (u16_at(packet, at)?, usize::from(u16_at(packet, at + 8)?));
        at += 10;
        let data = packet.get(at..at + len)?;
        if kind == 1 && len == 4 {
            return Some(Ipv4Addr::new(data[0], data[1], data[2], data[3]));
        }
        at += len;
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip() {
        let Some(packet) = query(0x1234, "www.gstatic.com") else {
            panic!("query")
        };
        assert_eq!(&packet[..2], &[0x12, 0x34]);
        assert_eq!(packet[12], 3);
        // Ответ: тот же вопрос, CNAME со сжатым именем и запись A.
        let mut reply = packet.clone();
        reply[2] = 0x81;
        reply[3] = 0x80;
        reply[7] = 2;
        reply.extend_from_slice(&[0xc0, 0x0c, 0, 5, 0, 1, 0, 0, 0, 60, 0, 2, 0xc0, 0x10]);
        reply.extend_from_slice(&[0xc0, 0x10, 0, 1, 0, 1, 0, 0, 0, 60, 0, 4, 192, 0, 2, 7]);
        assert_eq!(answer(0x1234, &reply), Some(Ipv4Addr::new(192, 0, 2, 7)));
        // Чужой id, ошибка сервера, обрезанный пакет — не ответ.
        assert_eq!(answer(0x4321, &reply), None);
        let mut failed = reply.clone();
        failed[3] = 0x83;
        assert_eq!(answer(0x1234, &failed), None);
        assert_eq!(answer(0x1234, &reply[..reply.len() - 2]), None);
        assert_eq!(answer(0x1234, &packet), None);
        assert!(query(1, "bad..name").is_none());
    }
}
