use crate::{
    file_name,
    group::{self, Undo},
    lang::{tf, tr},
    look::{self},
    library::Date,
    App,
};
use eframe::egui::*;
use std::path::PathBuf;

type At = (usize, usize);

pub struct Dialog {
    files: Vec<PathBuf>,
    text: String,
    shift: bool,
    fresh: bool,
}

pub fn seconds(text: &str) -> Option<i64> {
    let n = |r: std::ops::Range<usize>| text.get(r)?.parse::<i64>().ok();
    let (y, m, d) = (n(0..4)?, n(5..7)?, n(8..10)?);
    let (h, min, s) = (n(11..13)?, n(14..16)?, n(17..19)?);
    if !(1..=12).contains(&m) || !(0..24).contains(&h) || !(0..60).contains(&min) || !(0..60).contains(&s) {
        return None;
    }
    let shifted = if m > 2 { y } else { y - 1 };
    let era = shifted.div_euclid(400);
    let year = shifted - era * 400;
    let day = (153 * ((m + 9) % 12) + 2) / 5 + d - 1;
    let total = (era * 146097 + year * 365 + year / 4 - year / 100 + day) * 86400 + h * 3600 + min * 60 + s;
    (moment(total) == text).then_some(total)
}

fn moment(total: i64) -> String {
    let (days, rest) = (total.div_euclid(86400), total.rem_euclid(86400));
    let era = days.div_euclid(146097);
    let day = days.rem_euclid(146097);
    let year = (day - day / 1460 + day / 36524 - day / 146096) / 365;
    let left = day - (365 * year + year / 4 - year / 100);
    let part = (5 * left + 2) / 153;
    let month = (part + 2) % 12 + 1;
    let y = era * 400 + year + (month < 3) as i64;
    format!("{y:04}:{month:02}:{:02} {:02}:{:02}:{:02}", left - (153 * part + 2) / 5 + 1, rest / 3600, rest / 60 % 60, rest % 60)
}

fn typed(text: &str, old: &Date) -> Option<String> {
    let mut words = text.split_whitespace();
    let (day, time) = (words.next()?, words.next());
    let parts: Vec<&str> = day.trim_end_matches('.').split(['.', '-', '/', ':']).collect();
    if words.next().is_some() || !parts.iter().all(|p| !p.is_empty() && p.bytes().all(|c| c.is_ascii_digit())) {
        return None;
    }
    let year = |p: &str| p.len() == 4;
    let (y, m, d) = match parts[..] {
        [y] if year(y) => (y, "1", "1"),
        [m, y] if year(y) => (y, m, "1"),
        [y, m] if year(y) => (y, m, "1"),
        [d, m, y] if year(y) => (y, m, d),
        [y, m, d] if year(y) => (y, m, d),
        _ => return None,
    };
    let time = match time {
        Some(time) => {
            let mut hms = time.split(':').map(|p| p.parse::<u32>().ok());
            let (h, m, s) = (hms.next()??, hms.next()??, hms.next().unwrap_or(Some(0))?);
            format!("{h:02}:{m:02}:{s:02}")
        }
        None if parts.len() == 3 && old.taken => old.text.get(11..19)?.to_owned(),
        None => "00:00:00".into(),
    };
    let text = format!("{y}:{m:0>2}:{d:0>2} {time}");
    seconds(&text).filter(|_| (1800..2100).contains(&y.parse().unwrap_or(0))).map(|_| text)
}

fn span(seconds: i64) -> String {
    let (sign, n) = (if seconds < 0 { "−" } else { "+" }, seconds.abs());
    let parts = [(n / 86400, tr("д")), (n / 3600 % 24, tr("ч")), (n / 60 % 60, tr("мин")), (n % 60, tr("сек"))];
    let text: Vec<_> = parts.iter().filter(|p| p.0 > 0).map(|p| format!("{} {}", p.0, p.1)).collect();
    if text.is_empty() { "0".into() } else { format!("{sign}{}", text.join(" ")) }
}

impl App {
    pub fn ask_date(&mut self, group: &[At]) {
        let Some(&(f, p)) = group.first() else { return };
        if group.iter().any(|&(f, p)| self.folders[f].photos[p].date.is_none()) {
            return self.say(Err(tr("Ещё читаю сведения о выбранных фото, попробуйте чуть позже").into()));
        }
        let text = self.folders[f].photos[p].date.as_ref().and_then(Date::when).unwrap_or_default();
        self.date_dialog = Some(Dialog { files: group.iter().map(|&at| self.path(at)).collect(), text, shift: true, fresh: true });
    }

    fn set_dates(&mut self, group: &[At], next: impl Fn(&Date) -> Option<String>) {
        let (done, result) = self.put_text(group, "date", |photo| {
            let text = next(photo.date.as_ref()?)?;
            let same = photo.inside.date.as_ref().is_some_and(|d| d.taken && d.text == text);
            (!same).then_some(text)
        });
        let count = done.len();
        self.push_undo(Undo::Text("date", done));
        self.dates_changed();
        self.say(result.map(|_| tf!("Дата исправлена, фото: {}", count)).map_err(|e| tf!("Не сохранено: {}", e)));
        self.undo_offer = self.info.clone();
    }

    pub fn dates_changed(&mut self) {
        let keep = self.selected_path();
        self.arrange();
        self.select(keep);
    }

    pub fn date_window(&mut self, ctx: &Context) {
        let Some(mut job) = self.date_dialog.take() else { return };
        let group = self.find_photos(&job.files);
        let first = self.find_photos(&job.files[..1]).first().and_then(|&(f, p)| self.folders[f].photos[p].date.clone());
        let Some(first) = first.filter(|_| group.len() == job.files.len()) else { return };
        let fixed = group.iter().any(|&(f, p)| self.folders[f].photos[p].fixed.is_some());
        let (mut done, mut cancel, mut back) = (false, false, false);
        let mut new = None;
        let modal = Modal::new(Id::new("fix date")).frame(look::dialog()).show(ctx, |ui| {
            ui.set_width(420.0);
            ui.label(RichText::new(tr("Исправить дату съёмки")).font(look::strong(18.0)));
            ui.label(RichText::new(group::named(&job.files)).color(look::secondary()));
            ui.add_space(8.0);
            let title = if group.len() > 1 { tf!("Верная дата для {}", file_name(&job.files[0])) } else { tr("Верная дата").into() };
            ui.label(RichText::new(&title).small().color(look::muted()));
            let hint = tr("03.07.2019 10:00 или только год");
            let mut field = TextEdit::singleline(&mut job.text).id(Id::new("right date")).hint_text(hint).margin(vec2(10.0, 7.0)).desired_width(f32::INFINITY).show(ui);
            field.response.widget_info(|| WidgetInfo::labeled(WidgetType::TextEdit, true, tr("Верная дата")));
            if std::mem::take(&mut job.fresh) {
                field.response.request_focus();
                let all = text::CCursorRange::two(text::CCursor::new(0), text::CCursor::new(job.text.chars().count()));
                field.state.cursor.set_char_range(Some(all));
                field.state.store(ui.ctx(), field.response.id);
            }
            if group.len() > 1 {
                for (value, name, about) in [
                    (true, tr("Сдвинуть остальные на столько же"), tr("Если часы камеры шли неверно")),
                    (false, tr("Поставить всем одну дату"), tr("Если это сканы одной съёмки")),
                ] {
                    if look::row(ui, if job.shift == value { look::icon::CHECK } else { "" }, name, "", 0.0, job.shift == value).on_hover_text(about).clicked() {
                        job.shift = value;
                    }
                }
            }
            new = typed(&job.text, &first);
            let moved = new.as_deref().and_then(seconds).zip(seconds(&first.text)).map(|(a, b)| a - b);
            let note = match &new {
                None => tr("Введите дату, например 03.07.2019 10:00, 07.2019 или 2019").to_owned(),
                Some(text) => {
                    let show = |text: &str| Date { text: text.into(), taken: true }.when().unwrap_or_default();
                    let mut note = tf!("Было {}, станет {}", show(&first.text), show(text));
                    if group.len() > 1 && job.shift {
                        note += &format!("\n{}", tf!("Сдвиг: {}", span(moved.unwrap_or(0))));
                    }
                    note
                }
            };
            let color = if new.is_none() && !job.text.trim().is_empty() { look::danger() } else { look::secondary() };
            ui.add(Label::new(RichText::new(note).color(color)).wrap());
            ui.add(Label::new(RichText::new(tr("Сами файлы не меняются, исправление видно в Magnesium")).small().color(look::muted())).wrap());
            ui.add_space(12.0);
            let enter = ui.input(|i| i.key_pressed(Key::Enter)) && field.response.lost_focus();
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                done = look::primary(ui, new.is_some(), tr("Исправить")).clicked() || enter && new.is_some();
                cancel = ui.button(tr("Отмена")).on_hover_text("Esc").clicked();
                back = fixed && ui.button(tr("Вернуть дату из файла")).clicked();
            });
            if enter && new.is_none() {
                field.response.request_focus();
            }
        });
        if back {
            self.set_dates(&group, |_| None);
        } else if let Some(text) = new.filter(|_| done) {
            let by = seconds(&text).zip(seconds(&first.text)).map(|(a, b)| a - b);
            match by.filter(|_| job.shift) {
                Some(by) => self.set_dates(&group, |old| Some(moment(seconds(&old.text)? + by))),
                None => self.set_dates(&group, |_| Some(text.clone())),
            }
        } else if !cancel && !modal.should_close() {
            self.date_dialog = Some(job);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn calendar_and_typing() {
        for text in ["1970:01:01 00:00:00", "2000:02:29 23:59:59", "1899:12:31 12:00:00", "2024:03:01 00:00:00"] {
            assert_eq!(seconds(text).map(moment).as_deref(), Some(text));
        }
        assert_eq!(seconds("2024:03:01 00:00:00").unwrap() - seconds("1970:01:01 00:00:00").unwrap(), 1709251200);
        for bad in ["2019:02:29 00:00:00", "2019:13:01 00:00:00", "2019:04:31 00:00:00", "", "2019:01:01 24:00:00"] {
            assert_eq!(seconds(bad), None, "{bad}");
        }
        let old = Date { text: "2018:01:02 10:20:30".into(), taken: true };
        let file = Date { taken: false, ..old.clone() };
        for (text, want) in [
            ("3.7.2019", Some("2019:07:03 10:20:30")), ("03.07.2019 9:05", Some("2019:07:03 09:05:00")), ("2019-07-03 09:05:07", Some("2019:07:03 09:05:07")),
            ("1985", Some("1985:01:01 00:00:00")), ("07.1985", Some("1985:07:01 00:00:00")),
            ("31.02.2019", None), ("03.07.19", None), ("вчера", None), ("", None), ("1.1.2019 25:00", None), ("0085", None),
        ] {
            assert_eq!(typed(text, &old).as_deref(), want, "{text}");
        }
        assert_eq!(typed("3.7.2019", &file).as_deref(), Some("2019:07:03 00:00:00"));
        assert_eq!((span(3600), span(-90061), span(0)), ("+1 ч".into(), "−1 д 1 ч 1 мин 1 сек".into(), "0".into()));
    }
}
