use crate::{
    file_name, files, group,
    lang::{tf, tr},
    look::{self, icon, icon_button, row},
    App, Offer, Order, Place, ORDERS,
};
use eframe::egui::{self, *};
use std::path::{Path, PathBuf};

type At = (usize, usize);

pub const PILL: f32 = 76.0;
const EYE: f32 = 28.0;
const TOAST: f64 = 5.0;

pub fn work_bar(ctx: &Context, id: &str, enabled: bool, right: impl FnOnce(&mut Ui), left: impl FnOnce(&mut Ui)) {
    let bar = egui::Frame::NONE.fill(crate::SHADE).inner_margin(Margin { left: 12, right: 12, top: 8, bottom: 8 });
    TopBottomPanel::top(Id::new(id)).exact_height(48.0).frame(bar).show_separator_line(false).show(ctx, |ui| {
        ui.add_enabled_ui(enabled, |ui| {
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = 4.0;
                right(ui);
                ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                    ui.spacing_mut().item_spacing.x = 12.0;
                    ui.style_mut().wrap_mode = Some(TextWrapMode::Truncate);
                    left(ui);
                });
            });
        });
    });
}

pub fn above_pill(area: Rect) -> Rect {
    let area = area.shrink(16.0);
    area.with_max_y(area.bottom() - (PILL - 16.0))
}

pub fn bottom_pill(ctx: &Context, id: &str, area: Rect, content: impl FnOnce(&mut Ui)) {
    let place = Area::new(Id::new(id)).order(egui::Order::Middle).pivot(Align2::CENTER_BOTTOM);
    place.fixed_pos(pos2(area.center().x, area.bottom() - 16.0)).show(ctx, |ui| {
        look::floating().show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 2.0;
                content(ui);
            });
        });
    });
}

impl App {
    fn folder_link(&self, ui: &mut Ui, f: usize) -> bool {
        let path = &self.folders[f].path;
        let mut name = file_name(path);
        if name.chars().count() > 28 {
            name = name.chars().take(27).chain(['…']).collect();
        }
        look::button(ui, icon::FOLDER, &name).on_hover_text(format!("{}\n{}", path.display(), tr("Перейти в папку"))).clicked()
    }

    fn can_hide(&self, dir: &Path) -> bool {
        !self.root.starts_with(dir) && dir.parent().is_some()
    }

    fn hide_item(&self, ui: &mut Ui, dir: &Path) -> Option<PathBuf> {
        if !self.can_hide(dir) {
            return None;
        }
        let hint = tr("Вместе с папками внутри. Файлы останутся на месте, вернуть можно в настройках");
        look::row(ui, icon::HIDDEN, tr("Не показывать эту папку"), "", 0.0, false).on_hover_text(hint).clicked().then(|| {
            ui.close();
            dir.to_owned()
        })
    }

    pub fn sidebar(&mut self, ui: &mut Ui) {
        ui.spacing_mut().item_spacing.y = 4.0;
        let photos = || self.folders.iter().flat_map(|f| &f.photos);
        let (total, stars) = (photos().count().to_string(), photos().filter(|p| p.starred).count());
        let stars = if stars > 0 { stars.to_string() } else { String::new() };
        let mut chosen = None;
        for (place, glyph, name, hint, count) in [
            (Place::Timeline, icon::TIMELINE, tr("Все фото"), tr("Все фото из всех папок по месяцам"), total.as_str()),
            (Place::Starred, icon::STAR, tr("Со звёздочкой"), "", stars.as_str()),
            (Place::Twins, icon::TWINS, tr("Дубликаты"), tr("Одинаковые файлы и похожие снимки из всех папок"), ""),
        ] {
            let mut line = row(ui, glyph, name, count, 0.0, self.place == place && !self.searching());
            if !hint.is_empty() {
                line = line.on_hover_text(hint);
            }
            if line.clicked() {
                chosen = Some(place);
            }
        }
        let mut import = None;
        for source in self.devices.found.iter().flatten() {
            let line = row(ui, if source.phone { icon::PHONE } else { icon::CARD }, &source.name, "", 0.0, false);
            if line.on_hover_text(tr("Импорт фото и видео с этого устройства")).clicked() {
                import = Some(source.clone());
            }
        }
        if let Some(source) = import {
            self.ask_import(source, ui.ctx());
        }
        let damaged = self.damaged_count();
        if damaged > 0 && row(ui, icon::REPAIR, tr("Повреждённые"), &damaged.to_string(), 0.0, self.place == Place::Damaged && !self.searching()).clicked() {
            chosen = Some(Place::Damaged);
        }
        let albums = self.album_list();
        if !albums.is_empty() {
            ui.add_space(16.0);
            ui.horizontal(|ui| {
                ui.set_height(24.0);
                ui.add_space(8.0);
                ui.label(RichText::new(tr("Альбомы")).small().color(look::muted()));
            });
            let height = (ui.available_height() * 0.4).max(look::ROW);
            let (mut rename, mut delete) = (None, None);
            ScrollArea::vertical().id_salt("albums").auto_shrink([false, true]).max_height(height).min_scrolled_height(height).show_rows(ui, look::ROW, albums.len(), |ui, rows| {
                for (token, name, count) in &albums[rows] {
                    let place = Place::Album(crate::albums::id(token));
                    let line = row(ui, icon::ALBUM, name, &count.to_string(), 0.0, self.place == place && !self.searching());
                    line.context_menu(|ui| {
                        ui.set_width(240.0);
                        if look::row(ui, icon::RENAME, tr("Переименовать альбом"), "", 0.0, false).clicked() {
                            rename = Some(token.clone());
                            ui.close();
                        }
                        if look::row(ui, icon::DELETE, tr("Удалить альбом"), "", 0.0, false).on_hover_text(tr("Сами фото останутся в своих папках")).clicked() {
                            delete = Some(token.clone());
                            ui.close();
                        }
                    });
                    if line.clicked() {
                        chosen = Some(place);
                    }
                }
            });
            if let Some(token) = rename {
                self.ask_album_name(&token);
            }
            if let Some(token) = delete {
                self.delete_album(&token);
            }
        }
        ui.add_space(16.0);
        ui.horizontal(|ui| {
            ui.add_space(8.0);
            ui.label(RichText::new(tr("Папки")).small().color(look::muted()));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.add_enabled_ui(self.picker.is_none(), |ui| {
                    let hint = if self.reach.whole { tr("сейчас весь компьютер").to_owned() } else { tf!("сейчас {}", self.root.display()) };
                    if icon_button(ui, icon::OPEN, tr("Выбрать другую папку"), &hint).clicked() {
                        self.pick_folder(tr("Папка с фото"), ui.ctx());
                    }
                });
            });
        });
        let (mut check, mut hide) = (None, None);
        let busy = self.progress();
        let foot = look::ROW + 12.0 + if busy.is_some() { look::ROW } else { 0.0 };
        let height = (ui.available_height() - foot).max(look::ROW);
        let mut whole = None;
        let mut area = ScrollArea::vertical().auto_shrink(false).max_height(height);
        if let (true, Place::Folder(n)) = (std::mem::take(&mut self.track), self.place) {
            area = area.vertical_scroll_offset((n as f32 * (look::ROW + 4.0) - height / 2.0).max(0.0));
        }
        area.show_rows(ui, look::ROW, self.folders.len(), |ui, rows| {
            for i in rows {
                let f = &self.folders[i];
                let dir = &f.path;
                let depth = if self.reach.whole { 0 } else { dir.strip_prefix(&self.root).map_or(0, |p| p.components().count()) };
                let selected = self.place == Place::Folder(i) && !self.searching();
                let row = ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 0.0;
                    let width = ui.available_width() - EYE;
                    let row = ui.allocate_ui(vec2(width, look::ROW), |ui| row(ui, icon::FOLDER, &file_name(dir), &f.photos.len().to_string(), depth.saturating_sub(1) as f32 * 16.0, selected)).inner;
                    if self.can_hide(dir) {
                        let (rect, eye) = ui.allocate_exact_size(vec2(EYE, look::ROW), Sense::click());
                        eye.widget_info(|| WidgetInfo::labeled(WidgetType::Button, true, tf!("Скрыть папку «{}»", file_name(dir))));
                        let over = eye.hovered() || eye.has_focus();
                        let (glyph, color) = if over { (icon::HIDDEN, look::ink()) } else { (icon::SHOWN, look::muted()) };
                        ui.painter().text(rect.center(), Align2::CENTER_CENTER, glyph, look::icons(14.0), color);
                        if eye.on_hover_text(tr("Не показывать эту папку")).clicked() {
                            hide = Some(dir.clone());
                        }
                    }
                    row
                }).inner;
                row.context_menu(|ui| {
                    ui.set_width(280.0);
                    if look::row(ui, icon::CHECK, tr("Выбрать всю папку"), "", 0.0, false).clicked() {
                        whole = Some(i);
                        ui.close();
                    }
                    let free = self.repair.is_none() && f.photos.iter().any(|p| crate::is_jpeg(&p.path));
                    ui.add_enabled_ui(free, |ui| {
                        if look::row(ui, icon::REPAIR, tr("Найти и починить повреждённые"), "", 0.0, false).clicked() {
                            check = Some(i);
                            ui.close();
                        }
                    });
                    hide = hide.take().or_else(|| self.hide_item(ui, dir));
                });
                if row.on_hover_text(dir.to_string_lossy()).clicked() {
                    chosen = Some(Place::Folder(i));
                }
            }
        });
        if let Some(i) = whole {
            self.show_place(Place::Folder(i));
            self.toggle_many(&self.list());
        }
        ui.with_layout(Layout::bottom_up(Align::Min), |ui| {
            if row(ui, icon::SETTINGS, tr("Настройки"), "", 0.0, false).clicked() {
                self.settings = true;
            }
            if let Some(text) = busy {
                self.progress_line(ui, &text);
            }
        });
        if let Some(dir) = hide {
            self.hide_folder(dir, ui.ctx());
        }
        if let Some(f) = check {
            self.show_place(Place::Folder(f));
            self.start_repair(f, None, ui.ctx());
        }
        if let Some(place) = chosen {
            self.show_place(place);
        }
    }

    fn progress(&self) -> Option<String> {
        if let Some(job) = &self.transfer {
            return Some(if job.moving { tr("Перемещаю…") } else { tr("Копирую…") }.into());
        }
        if let Some(job) = &self.packing {
            return Some(tf!("Готовлю копии: {} из {}", job.done, job.total));
        }
        if let Some(job) = &self.job {
            return Some(job.progress());
        }
        if let Some(job) = &self.repair {
            let text = tf!("Проверяю папку: {} из {}, исправлено: {}", job.done, job.total, job.saved.len());
            return Some(if job.whole { text } else { tr("Чиню…").into() });
        }
        if self.scan.is_some() {
            return Some(tf!("Ищу фото, папок: {}", self.folders.len()));
        }
        if let Some((done, total)) = self.twins_progress().filter(|_| self.on_twins()) {
            return Some(tf!("Сравниваю фото: {} из {}", done, total));
        }
        if self.dates.is_some() && (self.on_timeline() || self.searching()) {
            let left = self.folders.iter().flat_map(|f| &f.photos).filter(|p| p.date.is_none()).count();
            return Some(tf!("Читаю сведения о фото, осталось: {}", left));
        }
        if self.words.copying() {
            return Some(tr("Читаю текст…").into());
        }
        if self.words.left > 0 {
            return Some(tf!("Читаю текст на снимках, осталось: {}", self.words.left));
        }
        None
    }

    fn progress_line(&self, ui: &mut Ui, text: &str) {
        ui.horizontal(|ui| {
            ui.set_height(look::ROW);
            ui.add_space(8.0);
            if !text.starts_with(tr("Читаю текст на снимках, осталось: {}").trim_end_matches("{}")) {
                ui.add(Spinner::new().size(14.0).color(look::secondary()));
            }
            let repair = self.repair.as_ref().filter(|j| j.whole).map(|j| &j.stop);
            let stop = self.job.as_ref().map(|j| &j.stop).or(repair);
            if let Some(stop) = stop.filter(|_| self.transfer.is_none() && self.packing.is_none()) {
                if icon_button(ui, icon::CLOSE, tr("Стоп"), "").clicked() {
                    stop.store(true, std::sync::atomic::Ordering::Relaxed);
                }
            }
            ui.add(Label::new(RichText::new(text).small().color(look::secondary())).truncate());
        });
    }

    pub fn top_bar(&mut self, ui: &mut Ui) {
        let list = self.list();
        let title = match self.place {
            _ if self.searching() => tr("Найдено").to_owned(),
            Place::Timeline => tr("Все фото").into(),
            Place::Starred => tr("Со звёздочкой").into(),
            Place::Twins => tr("Дубликаты").into(),
            Place::Damaged => tr("Повреждённые").into(),
            Place::Day => tr("В этот день").into(),
            Place::Album(_) => self.current_album().map_or(String::new(), |t| self.album_name(&t)),
            Place::Folder(f) => self.folders.get(f).map_or(String::new(), |f| file_name(&f.path)),
        };
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            ui.add_enabled_ui(!list.is_empty(), |ui| {
                if icon_button(ui, icon::PLAY, tr("Слайд-шоу"), tr("С выбранного фото, Ctrl+4")).clicked() {
                    self.start_show(ui.ctx());
                }
            });
            self.view_menu(ui);
            ui.add_space(4.0);
            let width = (ui.available_width() * 0.45).clamp(140.0, 320.0);
            self.search_field(ui, width);
            if self.on_twins() && !self.extras(&list).is_empty() {
                ui.add_space(8.0);
                let hint = tr("Выберет одинаковые файлы, кроме одного из каждого набора. Похожие снимки не трогает");
                if ui.add(Button::new(tr("Выбрать лишние копии"))).on_hover_text(hint).clicked() {
                    self.pick_extras(&list);
                }
            }
            ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = 12.0;
                let count = tf!("{} фото", list.len());
                let room = ui.available_width() - 80.0;
                ui.scope(|ui| {
                    ui.set_max_width(room.max(40.0));
                    ui.add(Label::new(RichText::new(title).font(look::strong(20.0))).truncate());
                });
                if !list.is_empty() {
                    ui.label(RichText::new(count).color(look::muted()));
                }
            });
        });
    }

    fn view_menu(&mut self, ui: &mut Ui) {
        let button = icon_button(ui, icon::VIEW, tr("Вид"), tr("порядок, размер миниатюр"));
        let was = self.order;
        let mut order = was;
        Popup::menu(&button).close_behavior(PopupCloseBehavior::CloseOnClickOutside).show(|ui| {
            ui.set_width(248.0);
            ui.spacing_mut().item_spacing.y = 2.0;
            let head = |ui: &mut Ui, text: &str| {
                ui.horizontal(|ui| {
                    ui.set_height(24.0);
                    ui.add_space(8.0);
                    ui.label(RichText::new(text).small().color(look::muted()));
                });
            };
            if !self.on_twins() {
                head(ui, tr("Порядок"));
                let shown = if self.on_timeline() { self.timeline_order() } else { was };
                for (value, name) in ORDERS.into_iter().filter(|o| o.0 != Order::Name || !self.on_timeline()) {
                    if row(ui, if value == shown { icon::CHECK } else { "" }, tr(name), "", 0.0, false).clicked() {
                        order = value;
                    }
                }
                ui.add_space(4.0);
            }
            head(ui, tr("Размер миниатюр"));
            ui.horizontal(|ui| {
                ui.add_space(8.0);
                ui.spacing_mut().interact_size.y = 20.0;
                ui.spacing_mut().slider_width = 232.0;
                let size = ui.add(Slider::new(&mut self.tile, 96.0..=256.0).show_value(false));
                size.widget_info(|| WidgetInfo::slider(true, self.tile as f64, tr("Размер миниатюр")));
            });
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                ui.add_space(8.0);
                ui.label(RichText::new(tr("Слайд-шоу, на одно фото")).color(look::secondary()));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.spacing_mut().interact_size.y = 24.0;
                    let seconds = DragValue::new(&mut self.interval).range(1.0..=60.0).speed(0.1).fixed_decimals(0).suffix(tr(" с"));
                    ui.add(seconds).on_hover_text(tr("Сколько секунд показывать фото. Потяните или щёлкните, чтобы ввести"));
                });
            });
        });
        if order != was {
            self.set_order(order);
        }
    }

    fn search_field(&mut self, ui: &mut Ui, width: f32) {
        let search = Id::new("search"); // постоянный номер: иначе с появлением крестика поле потеряет курсор
        let focused = ui.memory(|m| m.has_focus(search));
        let (rect, _) = ui.allocate_exact_size(vec2(width, look::ROW), Sense::hover());
        let line = if focused { look::secondary() } else { Color32::TRANSPARENT };
        ui.painter().rect(rect, 8.0, look::card(), Stroke::new(1.0_f32, line), StrokeKind::Inside);
        ui.painter().text(rect.left_center() + vec2(10.0, 0.0), Align2::LEFT_CENTER, icon::SEARCH, look::icons(14.0), look::muted());
        let layout = Layout::right_to_left(Align::Center);
        let inner = Rect::from_min_max(rect.min + vec2(32.0, 0.0), rect.max);
        let mut ui = ui.new_child(UiBuilder::new().max_rect(inner).layout(layout));
        let ui = &mut ui;
        let clear = !self.query.is_empty() && icon_button(ui, icon::CLOSE, tr("Отменить поиск"), "Esc").clicked();
        let field = TextEdit::singleline(&mut self.query).id(search).frame(false).hint_text(tr("Поиск"));
        let field = ui.add(field.desired_width(f32::INFINITY)).on_hover_text(tr("Ctrl+F. По именам, меткам, подписям, камере, размеру и дате съёмки:\n2019, июль 2019, 3 июля, 03.07.2019\n2018–2020, июнь–август 2019, с 3 по 15 июля\nCanon, больше 5 МБ, 12 Мп, 4000x3000"));
        if std::mem::take(&mut self.find) {
            field.request_focus();
        }
        let mut changed = field.changed();
        let ours = field.has_focus() || field.lost_focus(); // не внутри input_mut: взаимная блокировка
        let (done, cancel) = ui.input_mut(|i| {
            let mut key = |k| ours && i.consume_key(Modifiers::NONE, k);
            (key(Key::Enter) | key(Key::ArrowDown), key(Key::Escape))
        });
        if done || cancel {
            field.surrender_focus();
        }
        if cancel || clear {
            self.query.clear();
            changed = true;
        }
        if changed {
            self.drop_group();
            self.active = false;
            self.selected = 0;
            self.view(false);
        }
    }

    pub fn pill(&mut self, ctx: &Context, area: Rect, group: &[At]) {
        if group.is_empty() || !(self.active || group.len() > 1) {
            return;
        }
        bottom_pill(ctx, "actions", area, |ui| {
            ui.add_space(8.0);
            let name = if group.len() > 1 { tf!("Выбрано фото: {}", group.len()) } else { group::named(&[self.path(group[0])]) };
            look::cut(ui, &name, 220.0, look::ink());
            ui.add_space(8.0);
            if let [(f, _)] = *group {
                if !self.at_home(f) && self.folder_link(ui, f) {
                    return self.go_home(group[0]);
                }
            }
            self.actions(ui, group);
            if icon_button(ui, icon::CLOSE, tr("Снять выбор"), "Esc").clicked() {
                self.drop_group();
                self.active = false;
            }
        });
    }

    pub fn actions(&mut self, ui: &mut Ui, group: &[At]) {
        let ctx = ui.ctx().clone();
        let Some(&first) = group.first() else { return };
        let single = group.len() == 1;
        if single && self.is_damaged(first) && crate::is_jpeg(&self.path(first)) && self.repair.is_none() {
            let hint = tr("Файл повреждён. Сохранить рядом исправленную копию, оригинал не меняется");
            if look::button(ui, icon::REPAIR, tr("Починить")).on_hover_text(hint).clicked() {
                self.start_repair(first.0, Some(first.1), &ctx);
            }
        }
        let starred = group.iter().all(|&(f, p)| self.folders[f].photos[p].starred);
        let (glyph, name) = if starred { (icon::STARRED, tr("Убрать звёздочку")) } else { (icon::STAR, tr("Отметить звёздочкой")) };
        ui.scope(|ui| {
            if starred {
                ui.visuals_mut().override_text_color = Some(look::accent());
            }
            if icon_button(ui, glyph, name, tr("пробел")).clicked() {
                self.toggle_star(group);
            }
        });
        if !self.has_video(group) && icon_button(ui, icon::RIGHT, tr("Повернуть вправо"), "Ctrl+R").clicked() {
            self.rotate(group, 1);
        }
        if single && !self.has_video(group) {
            if icon_button(ui, icon::CROP, tr("Править"), tr("E. Обрезка, горизонт, свет и цвет")).clicked() {
                self.start_edit(first, &ctx);
            }
            if icon_button(ui, icon::DRAW, tr("Рисовать"), tr("D. Кисть, фигуры, текст")).clicked() {
                self.start_sketch(first);
            }
        } else {
            if icon_button(ui, icon::COPY, tr("Копировать"), tr("Ctrl+C. Файл можно вставить в папку, письмо или чат")).clicked() {
                self.copy(group);
            }
            ui.add_enabled_ui(self.can_transfer(), |ui| {
                if icon_button(ui, icon::MOVE_TO, tr("Переместить в папку"), "").clicked() {
                    self.ask_where(group, true, &ctx);
                }
            });
        }
        if self.viewing && look::toggle(ui, icon::INFO, tr("Сведения о снимке"), "I", self.details_open).clicked() {
            self.details_open = !self.details_open;
        }
        ui.scope(|ui| {
            ui.visuals_mut().widgets.hovered.fg_stroke.color = look::danger();
            if icon_button(ui, icon::DELETE, tr("Удалить в корзину"), "Delete").clicked() {
                self.asking = Some(group.iter().map(|&at| self.path(at)).collect());
            }
        });
        let more = icon_button(ui, icon::MORE, tr("Ещё"), "");
        Popup::menu(&more).show(|ui| self.menu(ui, group, false));
    }

    pub fn menu(&mut self, ui: &mut Ui, group: &[At], full: bool) {
        let height = ui.ctx().content_rect().height() - 32.0;
        ScrollArea::vertical().max_height(height).min_scrolled_height(height).show(ui, |ui| self.menu_items(ui, group, full));
    }

    fn menu_items(&mut self, ui: &mut Ui, group: &[At], full: bool) {
        let ctx = ui.ctx().clone();
        let Some(&first) = group.first() else { return };
        let single = group.len() == 1;
        let video = self.has_video(group);
        ui.set_width(268.0);
        ui.spacing_mut().item_spacing.y = 0.0;
        let item = |ui: &mut Ui, glyph, name, hint: &str| row(ui, glyph, name, hint, 0.0, false).clicked().then(|| ui.close()).is_some();
        let line = |ui: &mut Ui| {
            ui.add_space(4.0);
            ui.painter().hline(ui.max_rect().x_range(), ui.cursor().top(), Stroke::new(1.0_f32, look::hairline()));
            ui.add_space(5.0);
        };
        if full {
            if single {
                if item(ui, icon::OPEN_PHOTO, tr("Открыть"), "Enter") {
                    self.view(true);
                }
                if !video && item(ui, icon::CROP, tr("Править"), "E") {
                    self.start_edit(first, &ctx);
                }
                if !video && item(ui, icon::DRAW, tr("Рисовать"), "D") {
                    self.start_sketch(first);
                }
                line(ui);
            }
            if item(ui, icon::STAR, tr("Звёздочка"), tr("пробел")) {
                self.toggle_star(group);
            }
            if !video && item(ui, icon::RIGHT, tr("Повернуть вправо"), "Ctrl+R") {
                self.rotate(group, 1);
            }
        }
        if !video && item(ui, icon::LEFT, tr("Повернуть влево"), "Ctrl+Shift+R") {
            self.rotate(group, 3);
        }
        if full || !video {
            line(ui);
        }
        if (full || single) && item(ui, icon::COPY, tr("Копировать"), "Ctrl+C") {
            self.copy(group);
        }
        ui.add_enabled_ui(self.can_transfer(), |ui| {
            if item(ui, icon::COPY_TO, tr("Скопировать в папку"), "") {
                self.ask_where(group, false, &ctx);
            }
            if (full || single) && item(ui, icon::MOVE_TO, tr("Переместить в папку"), "") {
                self.ask_where(group, true, &ctx);
            }
            if item(ui, icon::RENAME, tr("Переименовать"), "F2") {
                self.start_rename(group, &ctx);
            }
        });
        if item(ui, icon::TIMELINE, tr("Исправить дату съёмки"), "") {
            self.ask_date(group);
        }
        if item(ui, icon::ALBUM, tr("Добавить в альбом"), "") {
            self.ask_album(group);
        }
        if let Some(token) = self.current_album().filter(|_| !self.searching()) {
            if item(ui, icon::CLOSE, tr("Убрать из альбома"), "") {
                self.remove_from_album(group, &token);
            }
        }
        line(ui);
        if group.len() == 2 && !video && item(ui, icon::COMPARE, tr("Сравнить"), "C") {
            self.start_compare(group);
        }
        if single && !video && !self.words.copying() && item(ui, icon::TEXT, tr("Скопировать текст со снимка"), "") {
            self.copy_words(first, &ctx);
        }
        if single && !video && item(ui, icon::CUT, tr("Убрать фон"), "") {
            self.start_cutout(first, &ctx);
        }
        if single && !video && item(ui, icon::SCANS, tr("Разрезать скан"), "") {
            self.start_scans(first, &ctx);
        }
        if !video && item(ui, icon::SMALLER, tr("Уменьшенная копия"), "") {
            self.ask_small(group);
        }
        if !video && item(ui, icon::PRINT, tr("Печать"), "Ctrl+P") {
            self.print(group, &ctx);
        }
        if single && video && item(ui, icon::OPEN, tr("Открыть в проигрывателе"), "") {
            self.player = None;
            self.play(&self.path(first));
        }
        if single && !self.at_home(first.0) && item(ui, icon::FOLDER, tr("Перейти в папку"), "") {
            self.go_home(first);
        }
        if single {
            if item(ui, icon::REVEAL, tr("Показать в проводнике"), "Ctrl+E") {
                self.reveal(first);
            }
            if !self.viewing && item(ui, icon::INFO, tr("Сведения о снимке"), "I") {
                self.details_open = !self.details_open;
            }
        }
        if self.viewing && item(ui, icon::PLAY, tr("Слайд-шоу"), "Ctrl+4") {
            self.start_show(&ctx);
        }
        if full {
            line(ui);
            if single && self.folders[first.0].photos[first.1].date.is_some() && item(ui, icon::TIMELINE, tr("Выбрать весь день"), "") {
                self.pick_like(first, true);
            }
            if single && item(ui, icon::FOLDER, tr("Выбрать всю папку"), "") {
                self.pick_like(first, false);
            }
            if single {
                line(ui);
            }
            if item(ui, icon::DELETE, tr("Удалить в корзину"), "Delete") {
                self.asking = Some(group.iter().map(|&at| self.path(at)).collect());
            }
        }
    }

    pub fn is_damaged(&self, (f, p): At) -> bool {
        self.damage.get(&self.folders[f].photos[p].path) == Some(&true)
    }

    pub fn photo_bar(&mut self, ui: &mut Ui, list: &[At]) {
        let Some(&(f, p)) = list.get(self.selected) else { return };
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            let id = Id::new("photo actions width");
            let width = ui.data(|d| d.get_temp::<f32>(id)).unwrap_or(240.0);
            ui.allocate_ui_with_layout(vec2(width, look::ROW), Layout::left_to_right(Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = 2.0;
                self.actions(ui, &[(f, p)]);
                let used = ui.min_rect().width();
                if used != width {
                    ui.data_mut(|d| d.insert_temp(id, used));
                    ui.ctx().request_repaint();
                }
            });
            ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = 12.0;
                if icon_button(ui, icon::BACK, tr("К папке"), "Esc").clicked() {
                    self.view(false);
                }
                let Some(photo) = self.folders.get(f).and_then(|x| x.photos.get(p)) else { return };
                ui.style_mut().wrap_mode = Some(TextWrapMode::Truncate);
                ui.label(RichText::new(file_name(&photo.path)).font(look::strong(14.0)));
                if self.folder_link(ui, f) {
                    return self.go_home((f, p));
                }
                ui.label(RichText::new(tf!("{} из {}", self.selected + 1, list.len())).color(look::secondary()));
                if let Some(date) = &photo.date {
                    ui.label(RichText::new(date.to_string()).color(look::secondary()));
                }
            });
        });
    }

    pub fn toast(&mut self, ctx: &Context, area: Rect, raised: bool) {
        let now = ctx.input(|i| i.time);
        let busy = self.progress().filter(|_| self.viewing && (self.transfer.is_some() || self.repair.is_some() || self.packing.is_some() || self.job.is_some() || self.words.copying()));
        let text = self.error.clone().or_else(|| self.info.clone());
        if text != self.said.0 {
            self.said = (text.clone(), now);
        }
        if self.error.is_none() && self.info.is_some() {
            let left = self.said.1 + TOAST - now;
            if left <= 0.0 && self.report.is_empty() {
                self.info = None;
            } else {
                ctx.request_repaint_after_secs(left.max(0.1) as f32);
            }
        }
        if busy.is_none() && self.error.is_none() && self.info.is_none() {
            return;
        }
        let bottom = area.bottom() - if raised { PILL } else { 16.0 };
        let place = Area::new(Id::new("toast")).order(egui::Order::Middle).pivot(Align2::CENTER_BOTTOM);
        place.fixed_pos(pos2(area.center().x, bottom)).show(ctx, |ui| {
            look::floating().show(ui, |ui| {
                ui.set_max_width((area.width() - 64.0).min(560.0));
                if let Some(text) = &busy {
                    return self.progress_line(ui, text);
                }
                ui.horizontal(|ui| {
                    ui.add_space(8.0);
                    let color = if self.error.is_some() { look::danger() } else { look::ink() };
                    let undo = text.is_some() && text == self.undo_offer && !self.undo.is_empty();
                    let offer = self.offer.as_ref().filter(|o| text.as_ref() == Some(&o.0)).map(|o| match o.1 {
                        Offer::Import(_) => tr("Импорт"),
                        Offer::Damaged => tr("Показать"),
                        Offer::Player(_) => tr("Открыть"),
                        Offer::Cloud(_) => tr("Запустить OneDrive"),
                        Offer::Hidden(_) => tr("Вернуть"),
                    });
                    let width = ui.available_width() - if undo || offer.is_some() { 160.0 } else { 48.0 };
                    let label = ui.scope(|ui| {
                        ui.set_max_width(width);
                        ui.add(Label::new(RichText::new(text.unwrap_or_default()).color(color)).wrap())
                    }).inner;
                    if !self.report.is_empty() {
                        label.on_hover_text(&self.report);
                    }
                    if undo && ui.add(Button::new(tr("Отменить")).min_size(vec2(0.0, look::ROW))).on_hover_text("Ctrl+Z").clicked() {
                        self.undo(false, ui.ctx());
                    }
                    if offer.is_some_and(|name| ui.add(Button::new(name).min_size(vec2(0.0, look::ROW))).clicked()) {
                        (self.error, self.info, self.report) = (None, None, String::new());
                        match self.offer.take() {
                            Some((_, Offer::Import(source))) => self.ask_import(source, ui.ctx()),
                            Some((_, Offer::Damaged)) => self.show_place(Place::Damaged),
                            Some((_, Offer::Player(path))) => self.play(&path),
                            Some((_, Offer::Cloud(app))) => self.start_cloud(&app),
                            Some((_, Offer::Hidden(dir))) => self.unhide_folder(&dir, ui.ctx()),
                            None => {}
                        }
                    }
                    if icon_button(ui, icon::CLOSE, tr("Скрыть"), "").clicked() {
                        (self.error, self.info, self.report) = (None, None, String::new());
                    }
                });
            });
        });
    }

    pub fn reveal(&mut self, (f, p): At) {
        if let Err(e) = files::reveal(&self.folders[f].photos[p].path) {
            self.say(Err(tf!("Проводник не открылся: {}", e)));
        }
    }
}
