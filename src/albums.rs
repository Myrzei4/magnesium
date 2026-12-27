use crate::{
    file_name,
    group::{self, Undo},
    lang::{tf, tr},
    look::{self, icon, row},
    library::{self, Photo},
    App, Place,
};
use eframe::egui::*;
use std::{
    collections::{HashMap, HashSet},
    hash::{BuildHasher, Hash, Hasher, RandomState},
    path::PathBuf,
};

type At = (usize, usize);
pub type Change = (PathBuf, Vec<String>, Vec<String>);

pub struct Dialog {
    rename: Option<String>,
    files: Vec<PathBuf>,
    text: String,
    fresh: bool,
}

pub fn id(token: &str) -> u64 {
    let mut hasher = std::hash::DefaultHasher::new();
    token.hash(&mut hasher);
    hasher.finish()
}

fn new_token() -> String {
    let part = || RandomState::new().build_hasher().finish();
    format!("{:016x}{:016x}", part(), part())
}

impl App {
    pub fn learn_albums(&mut self, albums: Vec<(String, String)>) -> bool {
        let mut changed = false;
        for (token, name) in albums {
            changed |= self.albums.insert(token, name.clone()) != Some(name);
        }
        changed
    }

    pub fn album_name(&self, token: &str) -> String {
        self.albums.get(token).filter(|n| !n.is_empty()).cloned().unwrap_or_else(|| tr("Без названия").into())
    }

    pub fn album_list(&self) -> Vec<(String, String, usize)> {
        let mut counts = HashMap::<&String, usize>::new();
        for token in self.folders.iter().flat_map(|f| &f.photos).flat_map(|p| &p.albums) {
            *counts.entry(token).or_default() += 1;
        }
        let mut list: Vec<_> = counts.into_iter().map(|(token, count)| (token.clone(), self.album_name(token), count)).collect();
        list.sort_by_cached_key(|a| (a.1.to_lowercase(), a.0.clone()));
        list
    }

    pub fn current_album(&self) -> Option<String> {
        let Place::Album(now) = self.place else { return None };
        self.albums.keys().chain(self.folders.iter().flat_map(|f| &f.photos).flat_map(|p| &p.albums)).find(|t| id(t) == now).cloned()
    }

    pub fn find_photos(&self, files: &[PathBuf]) -> Vec<At> {
        let files: HashSet<_> = files.iter().collect();
        let all = self.folders.iter().enumerate().flat_map(|(f, x)| x.photos.iter().enumerate().map(move |(p, x)| ((f, p), x)));
        all.filter(|(_, x)| files.contains(&x.path)).map(|x| x.0).collect()
    }

    pub fn put_albums(&mut self, group: &[At], next: impl Fn(&Photo) -> Vec<String>) -> (Vec<Change>, std::io::Result<()>) {
        let mut group = group.to_vec();
        group.sort_unstable();
        let mut done = vec![];
        for part in group.chunk_by(|a, b| a.0 == b.0) {
            let folder = &mut self.folders[part[0].0];
            let new: Vec<_> = part.iter().map(|&(_, p)| (p, next(&folder.photos[p]))).filter(|(p, new)| folder.photos[*p].albums != *new).collect();
            let values: Vec<_> = new.iter().map(|(p, new)| (file_name(&folder.photos[*p].path), new.clone())).collect();
            if let Err(e) = library::set_albums(&folder.path, &values, &self.albums) {
                return (done, Err(e));
            }
            for (p, new) in new {
                let photo = &mut folder.photos[p];
                done.push((photo.path.clone(), std::mem::replace(&mut photo.albums, new.clone()), new));
            }
        }
        (done, Ok(()))
    }

    fn change_albums(&mut self, group: &[At], next: impl Fn(&Photo) -> Vec<String>, said: impl Fn(usize) -> String) {
        let (done, result) = self.put_albums(group, next);
        let count = done.len();
        self.push_undo(Undo::Albums(done));
        self.say(result.map(|_| said(count)).map_err(|e| tf!("Альбом не сохранён: {}", e)));
        self.undo_offer = self.info.clone();
    }

    fn add_to_album(&mut self, group: &[At], token: &str) {
        let name = self.album_name(token);
        let with = |p: &Photo| {
            let mut albums = p.albums.clone();
            if !albums.iter().any(|t| t == token) {
                albums.push(token.to_owned());
            }
            albums
        };
        self.change_albums(group, with, |n| tf!("В альбоме «{}» новых фото: {}", name, n));
    }

    pub fn remove_from_album(&mut self, group: &[At], token: &str) {
        let name = self.album_name(token);
        self.change_albums(group, |p| without(p, token), |n| tf!("Убрано из альбома «{}»: {}. Сами файлы на месте", name, n));
    }

    pub fn delete_album(&mut self, token: &str) {
        let name = self.album_name(token);
        let all = self.folders.iter().enumerate().flat_map(|(f, x)| (0..x.photos.len()).map(move |p| (f, p)));
        let group: Vec<At> = all.filter(|&(f, p)| self.folders[f].photos[p].albums.iter().any(|t| t == token)).collect();
        self.change_albums(&group, |p| without(p, token), |_| tf!("Альбом «{}» удалён, сами фото на месте", name));
        if self.place == Place::Album(id(token)) {
            self.show_place(Place::Timeline);
        }
    }

    fn rename_album(&mut self, token: &str, name: &str) {
        let holds = |f: &&library::Folder| f.photos.iter().any(|p| p.albums.iter().any(|t| t == token));
        let dirs: Vec<_> = self.folders.iter().filter(holds).map(|f| f.path.clone()).collect();
        let result = dirs.iter().try_for_each(|dir| library::set_values(dir, "name", &[(format!(".album:{token}"), Some(name.into()))]));
        match result {
            Ok(()) => drop(self.albums.insert(token.into(), name.into())),
            Err(e) => self.say(Err(tf!("Альбом не сохранён: {}", e))),
        }
    }

    pub fn ask_album(&mut self, group: &[At]) {
        self.album_dialog = Some(Dialog { rename: None, files: group.iter().map(|&at| self.path(at)).collect(), text: String::new(), fresh: true });
    }

    pub fn ask_album_name(&mut self, token: &str) {
        self.album_dialog = Some(Dialog { rename: Some(token.into()), files: vec![], text: self.album_name(token), fresh: true });
    }

    pub fn album_window(&mut self, ctx: &Context) {
        let Some(mut job) = self.album_dialog.take() else { return };
        let list = self.album_list();
        let group = self.find_photos(&job.files);
        let (mut done, mut cancel, mut chosen) = (false, false, None);
        let modal = Modal::new(Id::new("album")).frame(look::dialog()).show(ctx, |ui| {
            ui.set_width(400.0);
            let renaming = job.rename.is_some();
            ui.label(RichText::new(if renaming { tr("Переименовать альбом") } else { tr("Добавить в альбом") }).font(look::strong(18.0)));
            if !renaming {
                ui.label(RichText::new(group::named(&job.files)).color(look::secondary()));
            }
            ui.add_space(8.0);
            if !renaming && !list.is_empty() {
                let height = (ctx.content_rect().height() - 320.0).clamp(look::ROW, 280.0);
                ScrollArea::vertical().max_height(height).min_scrolled_height(height).show(ui, |ui| {
                    ui.spacing_mut().item_spacing.y = 2.0;
                    for (token, name, count) in &list {
                        let inside = group.iter().all(|&(f, p)| self.folders[f].photos[p].albums.contains(token));
                        let line = row(ui, if inside { icon::CHECK } else { icon::ALBUM }, name, &count.to_string(), 0.0, false);
                        if line.on_hover_text(if inside { tr("Уже в альбоме. Щелчок уберёт из него") } else { "" }).clicked() {
                            chosen = Some((token.clone(), inside));
                        }
                    }
                });
                ui.add_space(8.0);
            }
            let hint = tr("Название нового альбома");
            let field = TextEdit::singleline(&mut job.text).id(Id::new("album name")).hint_text(hint).margin(vec2(10.0, 7.0)).desired_width(f32::INFINITY).show(ui);
            let mut field = field;
            field.response.widget_info(|| WidgetInfo::labeled(WidgetType::TextEdit, true, hint));
            if std::mem::take(&mut job.fresh) {
                field.response.request_focus();
                let all = text::CCursorRange::two(text::CCursor::new(0), text::CCursor::new(job.text.chars().count()));
                field.state.cursor.set_char_range(Some(all));
                field.state.store(ui.ctx(), field.response.id);
            }
            ui.add_space(12.0);
            let good = !job.text.trim().is_empty();
            let enter = ui.input(|i| i.key_pressed(Key::Enter)) && field.response.lost_focus();
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                done = look::primary(ui, good, if renaming { tr("Сохранить") } else { tr("Создать") }).clicked() || enter && good;
                cancel = ui.button(tr("Отмена")).on_hover_text("Esc").clicked();
            });
            if enter && !good {
                field.response.request_focus();
            }
        });
        let name = job.text.trim().to_owned();
        match (chosen, &job.rename) {
            (Some((token, true)), _) => self.remove_from_album(&group, &token),
            (Some((token, false)), _) => self.add_to_album(&group, &token),
            (None, Some(token)) if done => self.rename_album(&token.clone(), &name),
            (None, None) if done => {
                let same = list.iter().find(|a| a.1.to_lowercase() == name.to_lowercase());
                let token = same.map_or_else(new_token, |a| a.0.clone());
                if same.is_none() {
                    self.albums.insert(token.clone(), name);
                }
                self.add_to_album(&group, &token);
            }
            _ if !cancel && !modal.should_close() => self.album_dialog = Some(job),
            _ => {}
        }
    }
}

fn without(photo: &Photo, token: &str) -> Vec<String> {
    photo.albums.iter().filter(|t| *t != token).cloned().collect()
}
