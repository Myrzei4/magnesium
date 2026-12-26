use crate::lang::{tr, tf};
use std::{
    fs::File,
    io::{Read, Seek, SeekFrom},
    path::Path,
};

pub fn is_ora(path: &Path) -> bool {
    path.extension().is_some_and(|e| e.eq_ignore_ascii_case("ora"))
}

fn crc(bytes: &[u8]) -> u32 {
    let mut crc = flate2::Crc::new();
    crc.update(bytes);
    crc.sum()
}

pub fn pack(files: &[(String, Vec<u8>)]) -> Result<Vec<u8>, String> {
    let total: usize = files.iter().map(|(name, data)| data.len() + 2 * name.len() + 100).sum();
    // ponytail: без ZIP64 предел 4 ГБ, это около сотни слоёв по 40 МБ.
    if u32::try_from(total).is_err() || files.len() > 60_000 {
        return Err(tr("файл со слоями вышел бы больше 4 ГБ").into());
    }
    let (mut out, mut list) = (Vec::with_capacity(total), vec![]);
    for (name, data) in files {
        let at = out.len() as u32;
        let mut head = vec![20, 0, 0, 8, 0, 0, 0, 0, 0x21, 0];
        for v in [crc(data), data.len() as u32, data.len() as u32] {
            head.extend(v.to_le_bytes());
        }
        head.extend((name.len() as u16).to_le_bytes());
        head.extend([0, 0]);
        out.extend(b"PK\x03\x04");
        out.extend(&head);
        out.extend(name.as_bytes());
        out.extend(data);
        list.extend(b"PK\x01\x02\x14\0");
        list.extend(&head);
        list.extend([0; 10]);
        list.extend(at.to_le_bytes());
        list.extend(name.as_bytes());
    }
    let (at, count) = (out.len() as u32, (files.len() as u16).to_le_bytes());
    out.extend(&list);
    out.extend(b"PK\x05\x06\0\0\0\0");
    out.extend([count, count].concat());
    out.extend((list.len() as u32).to_le_bytes());
    out.extend(at.to_le_bytes());
    out.extend([0, 0]);
    Ok(out)
}

struct Entry {
    name: String,
    deflated: bool,
    crc: u32,
    packed: u32,
    size: u32,
    at: u32,
}

pub struct Zip {
    file: File,
    entries: Vec<Entry>,
}

fn u16_at(b: &[u8], at: usize) -> Option<usize> {
    Some(u16::from_le_bytes(b.get(at..at + 2)?.try_into().ok()?) as usize)
}

fn u32_at(b: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(b.get(at..at + 4)?.try_into().ok()?))
}

impl Zip {
    pub fn open(path: &Path) -> Result<Self, String> {
        let mut file = File::open(path).map_err(|e| e.to_string())?;
        let entries = Self::list(&mut file).ok_or(tr("файл .ora повреждён или это не .ora"))?;
        Ok(Self { file, entries })
    }

    fn part(file: &mut File, at: u64, len: u64) -> Option<Vec<u8>> {
        file.seek(SeekFrom::Start(at)).ok()?;
        let mut out = vec![];
        file.take(len).read_to_end(&mut out).ok()?;
        (out.len() as u64 == len).then_some(out)
    }

    fn list(file: &mut File) -> Option<Vec<Entry>> {
        let len = file.metadata().ok()?.len();
        let tail = len.min(66_000);
        let tail = Self::part(file, len - tail, tail)?;
        let end = tail.windows(4).rposition(|w| w == b"PK\x05\x06")?;
        let (size, at) = (u32_at(&tail, end + 12)?, u32_at(&tail, end + 16)?);
        let list = Self::part(file, at as u64, (size as u64).min(len))?;
        let (mut entries, mut i) = (vec![], 0);
        while list.get(i..i + 4) == Some(b"PK\x01\x02") {
            let [name, extra, note] = [u16_at(&list, i + 28)?, u16_at(&list, i + 30)?, u16_at(&list, i + 32)?];
            entries.push(Entry {
                name: String::from_utf8_lossy(list.get(i + 46..i + 46 + name)?).into_owned(),
                deflated: u16_at(&list, i + 10)? == 8,
                crc: u32_at(&list, i + 16)?,
                packed: u32_at(&list, i + 20)?,
                size: u32_at(&list, i + 24)?,
                at: u32_at(&list, i + 42)?,
            });
            i += 46 + name + extra + note;
        }
        Some(entries)
    }

    pub fn read(&mut self, name: &str) -> Result<Vec<u8>, String> {
        let bad = || tf!("в файле .ora нет или испорчено: {}", name);
        let entry = self.entries.iter().find(|e| e.name == name).ok_or_else(bad)?;
        let mut get = || {
            let head = Self::part(&mut self.file, entry.at as u64, 30)?;
            let from = entry.at as u64 + 30 + u16_at(&head, 26)? as u64 + u16_at(&head, 28)? as u64;
            let data = Self::part(&mut self.file, from, entry.packed as u64)?;
            if !entry.deflated {
                return Some(data);
            }
            let mut out = vec![];
            flate2::read::DeflateDecoder::new(&data[..]).take(entry.size as u64).read_to_end(&mut out).ok()?;
            Some(out)
        };
        get().filter(|data| crc(data) == entry.crc).ok_or_else(bad)
    }
}

#[derive(Debug, Default, PartialEq)]
pub struct Piece {
    pub name: String,
    pub src: String,
    pub at: (i64, i64),
    pub opacity: u8,
    pub visible: bool,
    pub on_photo: bool,
}

#[derive(Debug, Default, PartialEq)]
pub struct Book {
    pub size: [usize; 2],
    pub source: Option<String>,
    pub layers: Vec<Piece>,
    pub simplified: bool,
}

fn escape(text: &str) -> String {
    let text: String = text.chars().filter(|c| !c.is_control()).collect();
    text.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

fn unescape(text: &str) -> String {
    let mut parts = text.split('&');
    let mut out = parts.next().unwrap_or_default().to_owned();
    for part in parts {
        let (code, rest) = part.split_once(';').unwrap_or(("", part));
        let number = || match code.strip_prefix("#x") {
            Some(hex) => u32::from_str_radix(hex, 16).ok(),
            None => code.strip_prefix('#')?.parse().ok(),
        };
        match code {
            "amp" => out.push('&'),
            "lt" => out.push('<'),
            "gt" => out.push('>'),
            "quot" => out.push('"'),
            "apos" => out.push('\''),
            _ => out.extend(number().and_then(char::from_u32)),
        }
        out += rest;
    }
    out
}

fn tags(xml: &str) -> Vec<(&str, Vec<(&str, String)>, bool)> {
    let (mut out, mut rest) = (vec![], xml);
    while let Some(i) = rest.find('<') {
        rest = &rest[i + 1..];
        if let Some(comment) = rest.strip_prefix("!--") {
            rest = comment.split_once("-->").map_or("", |r| r.1);
            continue;
        }
        let end = rest.find(|c: char| c.is_whitespace() || c == '>').unwrap_or(rest.len());
        let name = rest[..end].trim_end_matches('/');
        let mut closed = rest[..end].len() > name.len();
        rest = &rest[end..];
        let mut attributes = vec![];
        loop {
            rest = rest.trim_start();
            if let Some(r) = rest.strip_prefix('/') {
                (closed, rest) = (true, r);
                continue;
            }
            let Some((key, value)) = rest.split_once('=').filter(|(k, _)| !k.contains('>')) else { break };
            let value = value.trim_start();
            let Some(quote) = value.chars().next().filter(|c| matches!(c, '"' | '\'')) else { break };
            let Some((value, r)) = value[1..].split_once(quote) else { break };
            attributes.push((key.trim(), unescape(value)));
            rest = r;
        }
        out.push((name, attributes, closed));
    }
    out
}

impl Book {
    pub fn read(xml: &str) -> Result<Self, String> {
        #[derive(Clone, Copy)]
        struct Group {
            opacity: f32,
            visible: bool,
            at: (i64, i64),
        }
        let mut book = Self::default();
        let mut groups: Vec<Group> = vec![];
        for (name, attributes, closed) in tags(xml) {
            let get = |key: &str| attributes.iter().find(|a| a.0 == key).map(|a| a.1.as_str());
            let number = |key: &str| get(key).and_then(|v| v.trim().parse::<f32>().ok()).filter(|v| v.is_finite());
            match name {
                "image" => {
                    book.size = ["w", "h"].map(|k| number(k).unwrap_or(0.0).max(0.0) as usize);
                    book.source = get("viewer:source").map(str::to_owned);
                }
                "stack" | "layer" => {
                    let up = groups.last().copied().unwrap_or(Group { opacity: 1.0, visible: true, at: (0, 0) });
                    let plain = get("composite-op").is_none_or(|o| o == "svg:src-over");
                    let own = Group {
                        opacity: up.opacity * number("opacity").unwrap_or(1.0).clamp(0.0, 1.0),
                        visible: up.visible && get("visibility") != Some("hidden"),
                        at: (up.at.0 + number("x").unwrap_or(0.0) as i64, up.at.1 + number("y").unwrap_or(0.0) as i64),
                    };
                    book.simplified |= !plain || (name == "stack" && !groups.is_empty());
                    if name == "layer" {
                        book.layers.push(Piece {
                            name: get("name").unwrap_or_default().to_owned(),
                            src: get("src").unwrap_or_default().to_owned(),
                            at: own.at,
                            opacity: (own.opacity * 100.0).round() as u8,
                            visible: own.visible,
                            on_photo: get("viewer:part") == Some("photo"),
                        });
                    } else if !closed {
                        groups.push(own);
                    }
                }
                "/stack" => drop(groups.pop()),
                _ => {}
            }
        }
        let [w, h] = book.size;
        if w == 0 || h == 0 || w.saturating_mul(h) > 1_000_000_000 || book.layers.is_empty() {
            return Err(tr("в файле .ora нет слоёв").into());
        }
        book.layers.reverse();
        Ok(book)
    }

    pub fn write(&self) -> String {
        let source = self.source.as_ref().map(|s| format!(" viewer:source=\"{}\"", escape(s))).unwrap_or_default();
        let [w, h] = self.size;
        let mut out = format!("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<image version=\"0.0.3\" w=\"{w}\" h=\"{h}\" xmlns:viewer=\"urn:viewer\"{source}>\n <stack>\n");
        for l in self.layers.iter().rev() {
            let part = if l.on_photo { " viewer:part=\"photo\"" } else { "" };
            out += &format!(
                "  <layer name=\"{}\" src=\"{}\" x=\"{}\" y=\"{}\" opacity=\"{:.2}\" visibility=\"{}\" composite-op=\"svg:src-over\"{part}/>\n",
                escape(&l.name), escape(&l.src), l.at.0, l.at.1, l.opacity as f32 / 100.0, if l.visible { "visible" } else { "hidden" },
            );
        }
        out + " </stack>\n</image>\n"
    }
}

pub fn open(path: &Path) -> Result<(Zip, Book), String> {
    let mut zip = Zip::open(path)?;
    let book = Book::read(&String::from_utf8_lossy(&zip.read("stack.xml")?))?;
    Ok((zip, book))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn xml_both_ways() {
        let piece = |name: &str, on_photo: bool| Piece { name: name.into(), src: "data/1.png".into(), at: (-3, 7), opacity: 45, visible: !on_photo, on_photo };
        let book = Book { size: [60, 40], source: Some("a & \"b\".jpg".into()), layers: vec![piece("Фото", false), piece("<Слой> 'раз' & два", true)], simplified: false };
        assert_eq!(Book::read(&book.write()).unwrap(), book);
        let krita = r#"<?xml version='1.0' encoding='UTF-8'?><!-- <layer/> -->
            <image xres="300" w="60" h="40" version="0.0.1"><stack opacity="1" name="root">
            <stack opacity="0.5" x="10" y="0" visibility="visible"><layer name="a&#x416;&gt;" src='data/layer1.png' x="2" y="-1" opacity="0.5" selected="true"/></stack>
            <layer src="data/layer0.png" composite-op="svg:multiply" name="Background" visibility="hidden" /></stack></image>"#;
        let book = Book::read(krita).unwrap();
        assert!(book.simplified && book.source.is_none());
        let [below, top] = &book.layers[..] else { panic!() };
        assert_eq!((below.name.as_str(), below.visible, below.opacity, below.at), ("Background", false, 100, (0, 0)));
        assert_eq!((top.name.as_str(), top.src.as_str(), top.opacity, top.at), ("aЖ>", "data/layer1.png", 25, (12, -1)));
        for bad in ["", "<", "<image w='5' h='5'><stack", "<image w='5' h='5'/>", "<layer a=\"", "<image w='-1' h='nan'><layer/>"] {
            assert!(Book::read(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn zip_both_ways() {
        let path = std::env::temp_dir().join(format!("viewer-zip-{}.ora", std::process::id()));
        let files = vec![("mimetype".to_owned(), b"image/openraster".to_vec()), ("data/Ж.png".to_owned(), vec![7; 5000])];
        let good = pack(&files).unwrap();
        assert_eq!(&good[30..54], b"mimetypeimage/openraster");
        std::fs::write(&path, &good).unwrap();
        let mut zip = Zip::open(&path).unwrap();
        for (name, data) in &files {
            assert!(zip.read(name).unwrap() == *data);
        }
        assert!(zip.read("нет").is_err());
        drop(zip);
        for cut in [0, 3, 60, good.len() / 2, good.len() - 1] {
            std::fs::write(&path, &good[..cut]).unwrap();
            let _ = Zip::open(&path).map(|mut z| assert!(z.read("data/Ж.png").is_ok_and(|d| d == files[1].1) || z.read("data/Ж.png").is_err()));
        }
        let mut bad = good.clone();
        bad[2000] ^= 1;
        std::fs::write(&path, &bad).unwrap();
        assert!(Zip::open(&path).unwrap().read("data/Ж.png").is_err());
        std::fs::remove_file(&path).unwrap();
    }
}
