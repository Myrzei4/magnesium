use crate::{
    file_name,
    group::Undo,
    lang::{tf, tr},
    look::{self, icon},
    library::{self, Photo},
    App,
};
use eframe::egui::*;
use std::{
    collections::{BTreeMap, HashMap},
    path::PathBuf,
};

type At = (usize, usize);
pub type Change = (PathBuf, Option<String>, Option<String>);

pub fn split(text: &str) -> Vec<String> {
    let mut out: Vec<String> = vec![];
    for tag in text.split([',', ';']) {
        let tag = tag.split_whitespace().collect::<Vec<_>>().join(" ");
        if !tag.is_empty() && out.iter().all(|t| t.to_lowercase() != tag.to_lowercase()) {
            out.push(tag);
        }
    }
    out
}

fn own<'a>(photo: &'a Photo, key: &str) -> &'a Option<String> {
    match key {
        "caption" => &photo.caption,
        "date" => &photo.fixed,
        _ => &photo.tags,
    }
}

impl App {
    pub fn put_text(&mut self, group: &[At], key: &'static str, next: impl Fn(&Photo) -> Option<String>) -> (Vec<Change>, std::io::Result<()>) {
        let mut group = group.to_vec();
        group.sort_unstable();
        let mut done = vec![];
        for part in group.chunk_by(|a, b| a.0 == b.0) {
            let folder = &mut self.folders[part[0].0];
            let new: Vec<_> = part.iter().map(|&(_, p)| (p, next(&folder.photos[p]))).filter(|(p, new)| *own(&folder.photos[*p], key) != *new).collect();
            let values: Vec<_> = new.iter().map(|(p, new)| (file_name(&folder.photos[*p].path), new.clone())).collect();
            if let Err(e) = library::set_values(&folder.path, key, &values) {
                return (done, Err(e));
            }
            for (p, new) in new {
                let photo = &mut folder.photos[p];
                let place = match key {
                    "caption" => &mut photo.caption,
                    "date" => &mut photo.fixed,
                    _ => &mut photo.tags,
                };
                let old = std::mem::replace(place, new.clone());
                photo.index();
                done.push((photo.path.clone(), old, new));
            }
        }
        (done, Ok(()))
    }

    pub fn undo_text(&mut self, key: &'static str, files: Vec<Change>, again: bool) {
        let old: HashMap<_, _> = files.iter().map(|(path, old, new)| (path, (old, new))).collect();
        let mut group = vec![];
        for (f, folder) in self.folders.iter().enumerate() {
            for (p, photo) in folder.photos.iter().enumerate() {
                if old.get(&photo.path).is_some_and(|o| o.1 == own(photo, key)) {
                    group.push((f, p));
                }
            }
        }
        let (done, result) = self.put_text(&group, key, |p| old[&p.path].0.clone());
        let count = done.len();
        self.push_step(Undo::Text(key, done), !again);
        if key == "date" {
            self.dates_changed();
        }
        self.say(match result {
            Err(e) => Err(tf!("Не сохранено: {}", e)),
            Ok(()) if count < files.len() => Err(tf!("Получилось не для всех фото: {} из {}. Остальные с тех пор изменились", count, files.len())),
            Ok(()) if again => Ok(tr("Сделано снова").into()),
            Ok(()) => Ok(match key {
                "caption" => tr("Подпись как прежде"),
                "date" => tr("Даты как прежде"),
                _ => tr("Метки как прежде"),
            }.into()),
        });
    }

    pub fn change_tags(&mut self, group: &[At], add: &[String], remove: &str) {
        if group.iter().any(|&(f, p)| self.folders[f].photos[p].date.is_none()) {
            return self.say(Err(tr("Ещё читаю сведения о выбранных фото, попробуйте чуть позже").into()));
        }
        let (done, result) = self.put_text(group, "keywords", |photo| {
            let mut tags = split(photo.tags());
            tags.retain(|t| t != remove);
            let text = split(&[tags, add.to_vec()].concat().join(",")).join(",");
            (text != photo.inside.tags).then_some(text)
        });
        let count = done.len();
        self.push_undo(Undo::Text("keywords", done));
        match result {
            Err(e) => self.say(Err(tf!("Не сохранено: {}", e))),
            Ok(()) if group.len() > 1 => {
                self.say(Ok(tf!("Метки изменены, фото: {}", count)));
                self.undo_offer = self.info.clone();
            }
            Ok(()) => {}
        }
    }

    pub fn tags_field(&mut self, ui: &mut Ui, group: &[At]) {
        let mut found = BTreeMap::new();
        for &(f, p) in group {
            for tag in split(self.folders[f].photos[p].tags()) {
                found.entry(tag.to_lowercase()).or_insert(tag);
            }
        }
        ui.add_space(12.0);
        let title = if group.len() > 1 { tf!("Метки, выбрано фото: {}", group.len()) } else { tr("Метки").into() };
        ui.label(RichText::new(title).small().color(look::muted()));
        let (mut remove, mut search) = (None, None);
        if !found.is_empty() {
            let room = ui.available_width();
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = vec2(4.0, 4.0);
                for tag in found.values() {
                    let text = WidgetText::from(RichText::new(tag).color(look::ink())).into_galley(ui, Some(TextWrapMode::Truncate), room - 40.0, TextStyle::Body);
                    let (rect, _) = ui.allocate_exact_size(vec2(text.size().x + 36.0, 28.0), Sense::hover());
                    let (left, right) = rect.split_left_right_at_x(rect.right() - 26.0);
                    let hint = tf!("Убрать метку {}", tag);
                    let name = ui.interact(left, ui.id().with(("tag", tag)), Sense::click());
                    let cross = ui.interact(right, ui.id().with(("no tag", tag)), Sense::click());
                    name.widget_info(|| WidgetInfo::labeled(WidgetType::Button, true, tag));
                    cross.widget_info(|| WidgetInfo::labeled(WidgetType::Button, true, &hint));
                    let line = |r: &Response| if r.has_focus() || r.hovered() { look::ink() } else { look::secondary() };
                    ui.painter().rect_filled(rect, 8.0, look::raised());
                    ui.painter().galley(pos2(rect.left() + 8.0, rect.center().y - text.size().y / 2.0), text, line(&name));
                    ui.painter().text(right.center(), Align2::CENTER_CENTER, icon::CLOSE, look::icons(9.0), line(&cross));
                    if name.on_hover_text(tr("Найти все фото с этой меткой")).clicked() {
                        search = Some(tag.clone());
                    }
                    if cross.on_hover_text(&hint).clicked() {
                        remove = Some(tag.clone());
                    }
                }
            });
        }
        let field = TextEdit::singleline(&mut self.tag).id(Id::new("tag text")).hint_text(tr("Добавить метку")).margin(vec2(10.0, 7.0)).desired_width(f32::INFINITY);
        let field = ui.add(field);
        field.widget_info(|| WidgetInfo::labeled(WidgetType::TextEdit, true, tr("Добавить метку")));
        let ours = field.has_focus() || field.lost_focus();
        let (done, cancel) = ui.input_mut(|i| {
            let mut key = |k| ours && i.consume_key(Modifiers::NONE, k);
            (key(Key::Enter), key(Key::Escape))
        });
        let mut add = if done { split(&self.tag) } else { vec![] };
        if done {
            field.request_focus();
        }
        if cancel {
            field.surrender_focus();
            self.tag.clear();
        }
        let typed = self.tag.trim().to_lowercase();
        if !typed.is_empty() {
            let mut known = BTreeMap::<String, String>::new();
            for photo in self.folders.iter().flat_map(|f| &f.photos).filter(|p| p.key.contains(&typed)) {
                for tag in split(photo.tags()) {
                    known.entry(tag.to_lowercase()).or_insert(tag);
                }
            }
            for (_, tag) in known.into_iter().filter(|(low, _)| low.starts_with(&typed) && !found.contains_key(low)).take(5) {
                if look::row(ui, icon::ADD, &tag, "", 0.0, false).clicked() {
                    add = vec![tag];
                }
            }
        }
        if !add.is_empty() {
            self.tag.clear();
            self.change_tags(group, &add, "");
        }
        if let Some(tag) = remove {
            self.change_tags(group, &[], &tag);
        }
        if let Some(tag) = search {
            self.drop_group();
            self.query = tag;
            self.selected = 0;
            self.view(false);
        }
    }
}
