use crate::{
    files, group, image,
    lang::{tf, tr},
    look, App,
};
use eframe::egui::*;
use std::{
    path::{Path, PathBuf},
    sync::mpsc,
    thread,
};

pub struct Rename {
    files: Vec<PathBuf>,
    text: String,
    dated: bool,
    dates: Vec<String>,
    rx: Option<mpsc::Receiver<Vec<String>>>,
    fresh: bool,
}

#[cfg(test)]
impl Rename {
    pub fn busy(&self) -> bool {
        self.rx.is_some()
    }
}

fn numbered(files: &[PathBuf], text: &str, dates: Option<&[String]>, taken: impl Fn(&Path) -> bool) -> Vec<PathBuf> {
    let width = files.len().to_string().len().max(3);
    let mut n = 0;
    files.iter().enumerate().map(|(i, file)| loop {
        n += 1;
        let number = format!("{n:0width$}");
        let date = dates.and_then(|d| d.get(i)).map_or("", |d| d);
        let parts: Vec<_> = [date, text, &number].into_iter().filter(|p| !p.is_empty()).collect();
        let target = with_stem(file, &parts.join(" "));
        if files::same(&target, file) || !taken(&target) {
            break target;
        }
    }).collect()
}

fn with_stem(file: &Path, stem: &str) -> PathBuf {
    let end = file.extension().map_or(String::new(), |e| format!(".{}", e.to_string_lossy()));
    file.with_file_name(format!("{stem}{end}"))
}

fn allowed(text: &str) -> bool {
    !text.contains(|c: char| c.is_control() || "\\/:*?\"<>|".contains(c))
}

impl App {
    pub fn start_rename(&mut self, group: &[(usize, usize)], ctx: &Context) {
        if !self.can_transfer() || group.is_empty() {
            return;
        }
        let files: Vec<_> = group.iter().map(|&at| self.path(at)).collect();
        let single = files.len() == 1;
        let text = if single { files[0].file_stem().unwrap_or_default().to_string_lossy().into_owned() } else { String::new() };
        let rx = (!single).then(|| {
            let (tx, rx) = mpsc::channel();
            let ctx = ctx.clone();
            let files: Vec<_> = group.iter().map(|&(f, p)| (self.path((f, p)), self.folders[f].photos[p].fixed.clone())).collect();
            thread::spawn(move || {
                let decoder = image::Decoder::new().ok();
                let day = |d: crate::Date| d.text.get(..10).filter(|_| d.taken).unwrap_or("").replace(':', "-");
                let _ = tx.send(files.into_iter().map(|(f, fixed)| day(fixed.map_or_else(|| image::date(decoder.as_ref(), &f), |text| crate::Date { text, taken: true }))).collect());
                ctx.request_repaint();
            });
            rx
        });
        self.rename = Some(Rename { files, text, dated: true, dates: vec![], rx, fresh: true });
    }

    pub fn rename_window(&mut self, ctx: &Context) {
        let Some(mut job) = self.rename.take() else { return };
        if let Some(dates) = job.rx.as_ref().and_then(|rx| rx.try_recv().ok()) {
            (job.dates, job.rx) = (dates, None);
        }
        let single = job.files.len() == 1;
        let (mut done, mut cancel) = (false, false);
        let mut names = vec![];
        let modal = Modal::new(Id::new("rename")).frame(look::dialog()).show(ctx, |ui| {
            ui.set_width(400.0);
            ui.label(RichText::new(tr("Переименовать")).font(look::strong(18.0)));
            ui.label(RichText::new(group::named(&job.files)).color(look::secondary()));
            ui.add_space(8.0);
            let hint = if single { "" } else { tr("Название, например Крым") };
            let mut field = TextEdit::singleline(&mut job.text).id(Id::new("new name")).hint_text(hint).margin(vec2(10.0, 7.0)).desired_width(f32::INFINITY).show(ui);
            field.response.widget_info(|| WidgetInfo::labeled(WidgetType::TextEdit, true, tr("Новое имя")));
            if std::mem::take(&mut job.fresh) {
                field.response.request_focus();
                let all = text::CCursorRange::two(text::CCursor::new(0), text::CCursor::new(job.text.chars().count()));
                field.state.cursor.set_char_range(Some(all));
                field.state.store(ui.ctx(), field.response.id);
            }
            if !single {
                ui.horizontal(|ui| {
                    ui.label(tr("Дата съёмки в начале"));
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| look::switch(ui, &mut job.dated, tr("Дата съёмки в начале")));
                });
            }
            let text = job.text.trim();
            let waiting = !single && job.dated && job.rx.is_some();
            names = if single {
                vec![with_stem(&job.files[0], text)]
            } else {
                numbered(&job.files, text, job.dated.then_some(&job.dates), Path::exists)
            };
            let undated = if job.dated { job.dates.iter().filter(|d| d.is_empty()).count() } else { 0 };
            let busy = single && names[0].exists() && !files::same(&names[0], &job.files[0]);
            let (note, wrong) = if !allowed(text) {
                (tf!("В имени не может быть {}", "\\ / : * ? \" < > |"), true)
            } else if single && text.is_empty() {
                (tr("Введите имя").to_owned(), true)
            } else if busy {
                (tr("Такое имя в этой папке уже есть").to_owned(), true)
            } else if waiting {
                (tr("Читаю даты съёмки…").to_owned(), true)
            } else {
                let mut note = if names.len() > 1 { tf!("{} … {}", crate::file_name(&names[0]), crate::file_name(&names[names.len() - 1])) } else { crate::file_name(&names[0]) };
                if undated > 0 {
                    note += &format!("\n{}", tf!("Без даты съёмки фото: {}, в их именах даты не будет", undated));
                }
                (note, false)
            };
            let color = if wrong && !waiting && !text.is_empty() { look::danger() } else { look::secondary() };
            ui.add(Label::new(RichText::new(note).color(color)).wrap());
            ui.add_space(12.0);
            let enter = ui.input(|i| i.key_pressed(Key::Enter)) && (field.response.lost_focus() || ui.memory(|m| m.focused().is_none()));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                done = look::primary(ui, !wrong, tr("Сохранить имя")).clicked() || enter && !wrong;
                cancel = ui.button(tr("Отмена")).on_hover_text("Esc").clicked();
            });
            if enter && wrong {
                field.response.request_focus();
            }
        });
        if done {
            let pairs: Vec<_> = std::iter::zip(job.files.clone(), names).filter(|(old, new)| old != new).collect();
            if !pairs.is_empty() && self.can_transfer() {
                self.run_transfer(pairs, true, None, ctx);
            }
        } else if !cancel && !modal.should_close() {
            self.rename = Some(job);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_skip_taken_names() {
        let files = ["C:\\a\\x.jpg", "C:\\a\\y.PNG", "C:\\a\\Крым 004.jpg"].map(PathBuf::from);
        let names = |dates: Option<&[String]>| numbered(&files, "Крым", dates, |p| p.ends_with("Крым 002.PNG") || p.ends_with("Крым 004.jpg"));
        assert_eq!(names(None), ["C:\\a\\Крым 001.jpg", "C:\\a\\Крым 003.PNG", "C:\\a\\Крым 004.jpg"].map(PathBuf::from));
        let dates = ["2019-07-03", "", "2019-07-04"].map(String::from);
        assert_eq!(names(Some(&dates)), ["C:\\a\\2019-07-03 Крым 001.jpg", "C:\\a\\Крым 003.PNG", "C:\\a\\2019-07-04 Крым 004.jpg"].map(PathBuf::from));
        assert!(allowed("Крым, 2019 (1)") && !allowed("a/b") && !allowed("a\tb"));
        assert_eq!(with_stem(Path::new("C:\\a\\x.y.jpg"), "v1.2"), Path::new("C:\\a\\v1.2.jpg"));
    }
}
