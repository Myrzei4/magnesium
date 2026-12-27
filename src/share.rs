use crate::{
    file_name, files, group, image,
    lang::{tf, tr},
    look::{self, icon},
    App,
};
use eframe::egui::*;
use std::{
    path::{Path, PathBuf},
    sync::mpsc,
    thread,
};

const SIDES: [(u32, &str); 3] = [(1024, "Маленькая"), (1600, "Средняя"), (2560, "Большая")];

type Turned = (PathBuf, u8);

pub struct Packing {
    rx: mpsc::Receiver<Result<PathBuf, String>>,
    ready: Vec<PathBuf>,
    trouble: Option<String>,
    pub done: usize,
    pub total: usize,
    to: Option<PathBuf>,
}

fn shrink(decoder: &image::Decoder, (path, turns): &Turned, side: u32, to: &Path) -> Result<PathBuf, String> {
    let photo = image::turn(decoder.load(path, side).map_err(|e| e.message())?, *turns);
    let bytes = image::encode_small(&photo, path).map_err(|e| e.message())?;
    let stem = path.file_stem().unwrap_or_default().to_string_lossy().into_owned();
    crate::write_new(|n| to.join(if n == 1 { format!("{stem}.jpg") } else { format!("{stem} ({n}).jpg") }), &bytes)
}

impl App {
    pub fn small_window(&mut self, ctx: &Context) {
        let Some(group) = self.small.clone() else { return };
        let (mut copy, mut folder, mut cancel) = (false, false, false);
        let modal = Modal::new(Id::new("small")).frame(look::dialog()).show(ctx, |ui| {
            ui.set_width(400.0);
            ui.label(RichText::new(tr("Уменьшенная копия")).font(look::strong(18.0)));
            let paths: Vec<_> = group.iter().map(|g| g.0.clone()).collect();
            ui.label(RichText::new(group::named(&paths)).color(look::secondary()));
            ui.add_space(8.0);
            ui.scope(|ui| {
                ui.spacing_mut().item_spacing.y = 2.0;
                for (side, name) in SIDES {
                    let on = self.side == side;
                    if look::row(ui, if on { icon::CHECK } else { "" }, tr(name), &tf!("{} точек", side), 0.0, on).clicked() {
                        self.side = side;
                    }
                }
            });
            ui.add_space(8.0);
            let about = tr("JPEG для письма или чата. Дата и камера остаются, место съёмки убирается. Оригинал не меняется");
            ui.add(Label::new(RichText::new(about).small().color(look::secondary())).wrap());
            ui.add_space(12.0);
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let enter = ui.memory(|m| m.focused().is_none()) && ui.input(|i| i.key_pressed(Key::Enter));
                copy = look::primary(ui, true, tr("Копировать")).on_hover_text(tr("Потом вставьте через Ctrl+V")).clicked() || enter;
                folder = ui.add_enabled(self.picker.is_none(), Button::new(tr("В папку…"))).clicked();
                cancel = ui.button(tr("Отмена")).on_hover_text("Esc").clicked();
            });
        });
        if copy {
            self.start_packing(group, None, ctx);
        } else if folder {
            self.pack = Some(group);
            self.pick_folder(tr("Куда сохранить копии"), ctx);
        }
        if copy || folder || cancel || modal.should_close() {
            self.small = None;
        }
    }

    pub fn ask_small(&mut self, group: &[(usize, usize)]) {
        if self.packing.is_none() && !self.no_video(group) {
            self.small = Some(group.iter().map(|&(f, p)| (self.path((f, p)), self.folders[f].photos[p].turns)).collect());
        }
    }

    pub fn start_packing(&mut self, group: Vec<Turned>, to: Option<PathBuf>, ctx: &Context) {
        (self.error, self.info) = (None, None);
        let (tx, rx) = mpsc::channel();
        self.packing = Some(Packing { rx, ready: vec![], trouble: None, done: 0, total: group.len(), to: to.clone() });
        let (side, ctx) = (self.side, ctx.clone());
        thread::spawn(move || {
            let dir = to.unwrap_or_else(|| {
                let dir = std::env::temp_dir().join("viewer-send");
                let _ = std::fs::remove_dir_all(&dir);
                let _ = std::fs::create_dir_all(&dir);
                dir
            });
            let Ok(decoder) = image::Decoder::new() else { return };
            for photo in &group {
                let result = shrink(&decoder, photo, side, &dir).map_err(|e| format!("{}: {e}", file_name(&photo.0)));
                if tx.send(result).is_err() {
                    return;
                }
                ctx.request_repaint();
            }
            drop(tx);
            ctx.request_repaint();
        });
    }

    pub fn receive_packing(&mut self) {
        let Some(mut job) = self.packing.take() else { return };
        loop {
            match job.rx.try_recv() {
                Ok(result) => {
                    job.done += 1;
                    match result {
                        Ok(path) => job.ready.push(path),
                        Err(e) => job.trouble = Some(e),
                    }
                }
                Err(mpsc::TryRecvError::Empty) => return self.packing = Some(job),
                Err(mpsc::TryRecvError::Disconnected) => break,
            }
        }
        let count = job.ready.len();
        let mut result = Ok(());
        if let (None, true) = (&job.to, count > 0) {
            result = files::copy(&job.ready, self.window).map_err(|e| tf!("Не скопировано: {}", e));
        }
        let bytes = job.ready.iter().filter_map(|p| std::fs::metadata(p).ok()).map(|m| m.len()).sum();
        self.say(result.and_then(|_| match &job.to {
            _ if count < job.total => Err(tf!("Готово копий: {} из {}. {}", count, job.total, job.trouble.unwrap_or_default())),
            Some(dir) => Ok(tf!("Сохранено копий: {}, {}, папка «{}»", count, image::file_size(bytes), file_name(dir))),
            None => Ok(tf!("Готово копий: {}, {}. Вставьте их через Ctrl+V", count, image::file_size(bytes))),
        }));
    }

    pub fn print(&mut self, group: &[(usize, usize)], ctx: &Context) {
        if self.no_video(group) {
            return;
        }
        let paths: Vec<_> = group.iter().map(|&at| self.path(at)).collect();
        let (tx, ctx) = (self.printed.0.clone(), ctx.clone());
        thread::spawn(move || {
            if let Err(e) = files::print(&paths) {
                let _ = tx.send(e.message());
                ctx.request_repaint();
            }
        });
    }
}
