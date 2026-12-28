// Чтение категорий из geoip.dat / geosite.dat (protobuf) без зависимостей.
import fs from 'node:fs';

function varint(buf, i) {
  let value = 0, mul = 1, byte;
  do {
    if (i >= buf.length) throw new Error('файл обрезан');
    byte = buf[i++];
    value += (byte & 127) * mul;
    mul *= 128;
  } while (byte & 128);
  return [value, i];
}

function* fields(buf) {
  let i = 0;
  while (i < buf.length) {
    let key;
    [key, i] = varint(buf, i);
    const wire = key % 8, field = Math.floor(key / 8);
    if (wire === 0) {
      let value;
      [value, i] = varint(buf, i);
      yield [field, value];
    } else if (wire === 2) {
      let len;
      [len, i] = varint(buf, i);
      if (i + len > buf.length) throw new Error('файл обрезан');
      yield [field, buf.subarray(i, i + len)];
      i += len;
    } else {
      throw new Error('это не geoip.dat/geosite.dat');
    }
  }
}

/** Map: имя категории в нижнем регистре -> число записей */
export function categories(file) {
  const result = new Map();
  for (const [field, entry] of fields(fs.readFileSync(file))) {
    if (field !== 1) continue;
    let name = '', count = 0;
    for (const [f, value] of fields(entry)) {
      if (f === 1) name = value.toString('utf8');
      else if (f === 2) count++;
    }
    result.set(name.toLowerCase(), count);
  }
  if (result.size === 0) throw new Error('в файле нет категорий');
  return result;
}
