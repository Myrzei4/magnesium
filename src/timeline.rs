use crate::library::{Date, Inside, Stamp};
use std::{
    collections::HashMap,
    io::Write,
    ops::Range,
    path::{Path, PathBuf},
};

pub struct Shelf {
    pub columns: usize,
    pub tile: f32,
    pub head: f32,
    sections: Vec<(usize, f32)>,
    pub count: usize,
    pub height: f32,
}

impl Shelf {
    pub fn new(starts: impl Iterator<Item = usize>, count: usize, columns: usize, tile: f32, head: f32) -> Self {
        let mut layout = Self { columns, tile, head, sections: vec![], count, height: 0.0 };
        let starts: Vec<usize> = starts.filter(|s| *s < count).collect();
        for (n, &start) in starts.iter().enumerate() {
            let end = starts.get(n + 1).copied().unwrap_or(count);
            layout.sections.push((start, layout.height));
            layout.height += head + (end - start).div_ceil(columns) as f32 * tile;
        }
        layout
    }

    pub fn len(&self) -> usize {
        self.sections.len()
    }

    pub fn photos(&self, section: usize) -> Range<usize> {
        self.sections[section].0..self.sections.get(section + 1).map_or(self.count, |s| s.0)
    }

    pub fn top(&self, section: usize) -> f32 {
        self.sections.get(section).map_or(self.height, |s| s.1)
    }

    pub fn section_at(&self, y: f32) -> usize {
        self.sections.partition_point(|s| s.1 <= y).saturating_sub(1)
    }

    fn section_of(&self, photo: usize) -> usize {
        self.sections.partition_point(|s| s.0 <= photo).saturating_sub(1)
    }

    pub fn row_top(&self, photo: usize) -> f32 {
        let s = self.section_of(photo);
        self.top(s) + self.head + ((photo - self.sections[s].0) / self.columns) as f32 * self.tile
    }

    pub fn step(&self, photo: usize, down: bool) -> usize {
        let s = self.section_of(photo);
        let here = self.photos(s);
        let (row, column) = ((photo - here.start) / self.columns, (photo - here.start) % self.columns);
        let last_row = (here.len() - 1) / self.columns;
        let (section, row) = match (down, row) {
            (true, r) if r < last_row => (s, r + 1),
            (true, _) if s + 1 < self.len() => (s + 1, 0),
            (false, r) if r > 0 => (s, r - 1),
            (false, _) if s > 0 => (s - 1, (self.photos(s - 1).len() - 1) / self.columns),
            _ => return photo,
        };
        let there = self.photos(section);
        (there.start + row * self.columns + column).min(there.end - 1)
    }
}

pub type Known = HashMap<PathBuf, (Stamp, Inside)>;

pub fn load(file: &Path) -> Known {
    let text = std::fs::read_to_string(file).unwrap_or_default();
    let line = |line: &str| {
        let mut parts = line.splitn(10, '\t');
        let mut next = || parts.next();
        let stamp = (next()?.parse().ok()?, next()?.parse().ok()?);
        let taken = next()? == "1";
        let date = Some(Date { text: next()?.to_owned(), taken });
        let size = [next()?.parse().ok()?, next()?.parse().ok()?];
        let mut text = || Some(next()?.to_owned());
        let (tags, caption, gear) = (text()?, text()?, text()?);
        Some((PathBuf::from(next()?), (stamp, Inside { date, tags, caption, gear, size })))
    };
    text.lines().filter_map(line).collect()
}

pub fn save(file: &Path, known: &Known) -> std::io::Result<()> {
    std::fs::create_dir_all(file.parent().unwrap_or(file))?;
    let draft = file.with_extension("tmp");
    let mut out = std::io::BufWriter::new(std::fs::File::create(&draft)?);
    for (path, ((changed, bytes), inside)) in known {
        let (Some(path), Some(date)) = (path.to_str(), &inside.date) else { continue };
        let Inside { tags, caption, gear, size: [w, h], .. } = inside;
        writeln!(out, "{changed}\t{bytes}\t{}\t{}\t{w}\t{h}\t{tags}\t{caption}\t{gear}\t{path}", date.taken as u8, date.text)?;
    }
    out.into_inner()?.sync_all()?;
    std::fs::rename(draft, file)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn layout_with_months() {
        let l = Shelf::new([0, 5, 6].into_iter(), 10, 3, 100.0, 40.0);
        assert_eq!((l.top(0), l.top(1), l.top(2), l.height), (0.0, 240.0, 380.0, 620.0));
        assert_eq!((l.photos(1), l.photos(2)), (5..6, 6..10));
        assert_eq!((l.row_top(4), l.row_top(5), l.row_top(9)), (140.0, 280.0, 520.0));
        assert_eq!((l.section_at(0.0), l.section_at(239.0), l.section_at(240.0), l.section_at(9e9)), (0, 0, 1, 2));
        let walk = |from, down| std::iter::successors(Some(from), |&i| Some(l.step(i, down)).filter(|n| *n != i)).collect::<Vec<_>>();
        assert_eq!(walk(2, true), [2, 4, 5, 6, 9]);
        assert_eq!(walk(9, false), [9, 6, 5, 3, 0]);
        let empty = Shelf::new([0].into_iter(), 0, 3, 100.0, 0.0);
        assert_eq!((empty.len(), empty.height), (0, 0.0));
    }

    #[test]
    fn dates_survive_restart() {
        let file = std::env::temp_dir().join(format!("viewer-known-{}/dates.tsv", std::process::id()));
        assert!(load(&file).is_empty());
        let date = |text: &str, taken| Some(Date { text: text.into(), taken });
        let known = Known::from([
            (PathBuf::from("C:\\Фото\\1 2.jpg"), ((u64::MAX, 5), Inside { date: date("2019:07:03 10:00:00", true), tags: "море,Дом у реки".into(), caption: "Лето".into(), gear: "Canon".into(), size: [4, 3] })),
            (PathBuf::from("C:\\2.png"), ((1, 0), Inside { date: date("", false), ..Default::default() })),
        ]);
        save(&file, &known).unwrap();
        save(&file, &known).unwrap();
        assert_eq!(load(&file), known);
        std::fs::write(&file, "мусор\n1\t2\t1\t2019\tC:\\1.jpg\n").unwrap();
        assert!(load(&file).is_empty());
        std::fs::remove_dir_all(file.parent().unwrap()).unwrap();
    }
}
