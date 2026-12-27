use eframe::egui::{epaint::text::LayoutJob, *};

thread_local!(static LIGHT: std::cell::Cell<bool> = const { std::cell::Cell::new(false) });

fn pick(dark: Color32, light: Color32) -> Color32 {
    if LIGHT.get() { light } else { dark }
}

const fn rgb(r: u8, g: u8, b: u8) -> Color32 {
    Color32::from_rgb(r, g, b)
}

pub const ACCENT: Color32 = rgb(96, 160, 255);

pub fn sidebar() -> Color32 {
    pick(rgb(15, 15, 16), rgb(240, 240, 242))
}
pub fn page() -> Color32 {
    pick(rgb(20, 20, 21), rgb(249, 249, 250))
}
pub fn card() -> Color32 {
    pick(rgb(25, 25, 27), rgb(255, 255, 255))
}
pub fn raised() -> Color32 {
    pick(rgb(35, 35, 37), rgb(228, 228, 231))
}
fn hover() -> Color32 {
    pick(rgb(44, 44, 47), rgb(216, 216, 220))
}
pub fn hairline() -> Color32 {
    pick(Color32::from_rgba_premultiplied(19, 19, 19, 20), Color32::from_black_alpha(28))
}
pub fn ink() -> Color32 {
    pick(rgb(237, 237, 237), rgb(28, 28, 30))
}
pub fn secondary() -> Color32 {
    pick(rgb(161, 161, 166), rgb(84, 84, 90))
}
pub fn muted() -> Color32 {
    pick(rgb(133, 133, 139), rgb(104, 104, 111))
}
pub fn accent() -> Color32 {
    pick(ACCENT, rgb(20, 98, 214))
}
pub fn danger() -> Color32 {
    pick(rgb(236, 93, 97), rgb(190, 38, 44))
}

pub fn set_light(ctx: &Context, on: bool) {
    LIGHT.set(on);
    ctx.set_theme(if on { Theme::Light } else { Theme::Dark });
    ctx.send_viewport_cmd(ViewportCommand::SetTheme(if on { SystemTheme::Light } else { SystemTheme::Dark }));
}

pub const ROW: f32 = 32.0;

pub mod icon {
    pub const LEFT: &str = "\u{E777}";
    pub const RIGHT: &str = "\u{E72C}";
    pub const SEARCH: &str = "\u{E721}";
    pub const FOLDER: &str = "\u{E8B7}";
    pub const STAR: &str = "\u{E734}";
    pub const STARRED: &str = "\u{E735}";
    pub const CLOSE: &str = "\u{E711}";
    pub const CHECK: &str = "\u{E73E}";
    pub const COPY: &str = "\u{E8C8}";
    pub const DELETE: &str = "\u{E74D}";
    pub const BACK: &str = "\u{E72B}";
    pub const REVEAL: &str = "\u{EC50}";
    pub const REPAIR: &str = "\u{E90F}";
    pub const DRAW: &str = "\u{E70F}";
    pub const BRUSH: &str = "\u{E76D}";
    pub const ERASER: &str = "\u{E75C}";
    pub const TEXT: &str = "\u{E8D2}";
    pub const PIPETTE: &str = "\u{EF3C}";
    pub const LAYERS: &str = "\u{E81E}";
    pub const SHOWN: &str = "\u{E7B3}";
    pub const HIDDEN: &str = "\u{ED1A}";
    pub const ADD: &str = "\u{E710}";
    pub const UP: &str = "\u{E74A}";
    pub const DOWN: &str = "\u{E74B}";
    pub const MERGE: &str = "\u{E896}";
    pub const UNDO: &str = "\u{E7A7}";
    pub const REDO: &str = "\u{E7A6}";
    pub const INFO: &str = "\u{E946}";
    pub const TIMELINE: &str = "\u{E787}";
    pub const SETTINGS: &str = "\u{E713}";
    pub const CROP: &str = "\u{E7A8}";
    pub const COPY_TO: &str = "\u{F413}";
    pub const MOVE_TO: &str = "\u{E8DE}";
    pub const MORE: &str = "\u{E712}";
    pub const VIEW: &str = "\u{E9E9}";
    pub const UPDATE: &str = "\u{E895}";
    pub const OPEN: &str = "\u{E838}";
    pub const OPEN_PHOTO: &str = "\u{E91B}";
    pub const PLAY: &str = "\u{E768}";
    pub const PAUSE: &str = "\u{E769}";
    pub const FRAME_BACK: &str = "\u{E76B}";
    pub const FRAME_NEXT: &str = "\u{E76C}";
    pub const SOUND: &str = "\u{E767}";
    pub const MUTE: &str = "\u{E74F}";
    pub const RENAME: &str = "\u{E8AC}";
    pub const PRINT: &str = "\u{E749}";
    pub const SMALLER: &str = "\u{E73F}";
    pub const COMPARE: &str = "\u{E89A}";
    pub const CUT: &str = "\u{E8C6}";
    pub const ALBUM: &str = "\u{E8F1}";
    pub const SCANS: &str = "\u{E8FE}";
    pub const CARD: &str = "\u{E7F1}";
    pub const PHONE: &str = "\u{E8EA}";
    pub const TWINS: &str = "\u{F5ED}";
}

pub fn icons(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name("icons".into()))
}

pub fn strong(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name("strong".into()))
}

pub fn floating() -> Frame {
    let shadow = Shadow { offset: [0, 8], blur: 24, spread: 0, color: Color32::from_black_alpha(if LIGHT.get() { 50 } else { 140 }) };
    Frame::NONE.fill(card()).stroke(Stroke::new(1.0_f32, hairline())).corner_radius(14).inner_margin(6).shadow(shadow)
}

pub fn cut(ui: &mut Ui, text: &str, width: f32, color: Color32) -> Response {
    let galley = WidgetText::from(RichText::new(text).color(color)).into_galley(ui, Some(TextWrapMode::Truncate), width, TextStyle::Body);
    let (rect, response) = ui.allocate_exact_size(vec2(galley.size().x, ROW), Sense::hover());
    response.widget_info(|| WidgetInfo::labeled(WidgetType::Label, true, text));
    let short = galley.elided;
    ui.painter().galley(pos2(rect.left(), rect.center().y - galley.size().y / 2.0), galley, color);
    if short { response.on_hover_text(text) } else { response }
}

pub fn apply(ctx: &Context) {
    let mut fonts = FontDefinitions::default();
    let dir = std::path::PathBuf::from(std::env::var_os("WINDIR").unwrap_or("C:\\Windows".into())).join("Fonts");
    let mut load = |files: &[&str]| {
        let (name, bytes) = files.iter().find_map(|f| Some((f.to_string(), std::fs::read(dir.join(f)).ok()?)))?;
        fonts.font_data.insert(name.clone(), FontData::from_owned(bytes).into());
        Some(name)
    };
    let (text, strong) = (load(&["segoeui.ttf"]), load(&["seguisb.ttf"]));
    let icons = load(&["SegoeIcons.ttf", "segmdl2.ttf"]);
    let standard = fonts.families.get_mut(&FontFamily::Proportional).unwrap();
    standard.splice(0..0, text);
    let icons = icons.into_iter().chain(standard.clone()).collect();
    let strong = strong.into_iter().chain(standard.clone()).collect();
    fonts.families.insert(FontFamily::Name("icons".into()), icons);
    fonts.families.insert(FontFamily::Name("strong".into()), strong);
    ctx.set_fonts(fonts);

    for (theme, light) in [(Theme::Light, true), (Theme::Dark, false)] {
        LIGHT.set(light);
        ctx.style_mut_of(theme, style);
    }
    ctx.set_theme(Theme::Dark);
}

fn style(s: &mut Style) {
    for (style, size) in [(TextStyle::Body, 14.0), (TextStyle::Button, 14.0), (TextStyle::Small, 12.0)] {
        s.text_styles.insert(style, FontId::proportional(size));
    }
    s.spacing.item_spacing = vec2(8.0, 8.0);
    s.spacing.button_padding = vec2(12.0, 4.0);
    s.spacing.interact_size.y = ROW;
    s.spacing.menu_margin = Margin::same(4);
    s.spacing.window_margin = Margin::same(8);
    s.spacing.slider_width = 112.0;
    s.animation_time = 0.15;

    let v = &mut s.visuals;
    v.panel_fill = page();
    (v.window_fill, v.window_stroke) = (card(), Stroke::new(1.0_f32, hairline()));
    (v.window_corner_radius, v.menu_corner_radius) = (16.into(), 12.into());
    v.extreme_bg_color = raised();
    v.faint_bg_color = card();
    v.weak_text_color = Some(muted());
    v.error_fg_color = danger();
    v.selection.bg_fill = accent().gamma_multiply(0.3);
    v.selection.stroke = Stroke::new(1.0_f32, ink());
    let w = &mut v.widgets;
    w.noninteractive.bg_stroke = Stroke::new(1.0_f32, hairline());
    w.noninteractive.fg_stroke.color = ink();
    for (state, fill, line) in [
        (&mut w.inactive, raised(), Color32::TRANSPARENT),
        (&mut w.hovered, hover(), Color32::TRANSPARENT),
        (&mut w.active, raised(), secondary()),
        (&mut w.open, hover(), Color32::TRANSPARENT),
    ] {
        (state.bg_fill, state.weak_bg_fill) = (fill, fill);
        state.bg_stroke = Stroke::new(1.0_f32, line);
        state.fg_stroke = Stroke::new(1.0_f32, ink());
        state.corner_radius = 8.into();
        state.expansion = 0.0;
    }
    w.inactive.bg_fill = hover();
}

pub fn strip(ctx: &Context, id: &'static str, icon: &str, title: &str, about: &str, action: &str, hide: &str) -> (bool, bool) {
    let (mut open, mut close) = (false, false);
    let frame = Frame::NONE.fill(page()).inner_margin(Margin { left: 16, right: 12, top: 0, bottom: 8 });
    TopBottomPanel::top(id).frame(frame).show_separator_line(false).show(ctx, |ui| {
        Frame::NONE.fill(card()).corner_radius(10.0).inner_margin(Margin { left: 12, right: 6, top: 4, bottom: 4 }).show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.set_width(ui.available_width());
                ui.set_min_height(ROW);
                ui.label(RichText::new(icon).font(icons(16.0)).color(secondary()));
                ui.label(title);
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    close = !hide.is_empty() && icon_button(ui, self::icon::CLOSE, hide, "").clicked();
                    open = !action.is_empty() && ui.button(action).clicked();
                    ui.with_layout(Layout::left_to_right(Align::Center), |ui| ui.add(Label::new(RichText::new(about).color(secondary())).truncate()));
                });
            });
        });
    });
    (open, close)
}

pub fn icon_button(ui: &mut Ui, icon: &str, name: &str, hint: &str) -> Response {
    toggle(ui, icon, name, hint, false)
}

pub fn toggle(ui: &mut Ui, icon: &str, name: &str, hint: &str, on: bool) -> Response {
    let text = RichText::new(icon).font(icons(16.0));
    let button = Button::new(text).frame_when_inactive(on).min_size(Vec2::splat(ROW));
    let response = ui.scope(|ui| {
        ui.spacing_mut().button_padding = vec2(8.0, 4.0);
        ui.visuals_mut().widgets.inactive.fg_stroke.color = if on { ink() } else { secondary() };
        ui.add(button)
    });
    let response = response.inner;
    response.widget_info(|| WidgetInfo::labeled(WidgetType::Button, ui.is_enabled(), name));
    response.on_hover_text(if hint.is_empty() { name.to_owned() } else { format!("{name}, {hint}") })
}

pub fn button(ui: &mut Ui, icon: &str, name: &str) -> Response {
    let mut job = LayoutJob::default();
    let part = |font, color| TextFormat { font_id: font, color, valign: Align::Center, ..Default::default() };
    job.append(icon, 0.0, part(icons(16.0), secondary()));
    job.append(name, 8.0, part(FontId::proportional(14.0), ink()));
    let response = ui.add(Button::new(job).frame_when_inactive(false).min_size(vec2(0.0, ROW)));
    response.widget_info(|| WidgetInfo::labeled(WidgetType::Button, true, name));
    response
}

pub fn primary(ui: &mut Ui, enabled: bool, name: &str) -> Response {
    ui.add_enabled(enabled, Button::new(RichText::new(name).color(page())).fill(ink()))
}

pub fn switch(ui: &mut Ui, on: &mut bool, name: &str) {
    let (rect, response) = ui.allocate_exact_size(vec2(40.0, ROW), Sense::click());
    *on ^= response.clicked();
    response.widget_info(|| WidgetInfo::selected(WidgetType::Checkbox, ui.is_enabled(), *on, name));
    let track = Rect::from_center_size(rect.center(), vec2(40.0, 22.0));
    let slide = ui.ctx().animate_bool(response.id, *on);
    let line = if response.has_focus() || response.hovered() { secondary() } else if *on { accent() } else { muted() };
    ui.painter().rect(track, 11.0, if *on { accent() } else { raised() }, Stroke::new(1.0_f32, line), StrokeKind::Inside);
    let x = lerp(track.left() + 11.0..=track.right() - 11.0, slide);
    ui.painter().circle_filled(pos2(x, track.center().y), 7.0, if *on { page() } else { secondary() });
}

pub fn dialog() -> Frame {
    Frame::NONE.fill(card()).stroke(Stroke::new(1.0_f32, hairline())).corner_radius(16).inner_margin(24)
}

pub fn choice<'a>(ui: &mut Ui, name: &str, now: usize, all: impl Iterator<Item = &'a str> + Clone) -> Option<usize> {
    let shown = all.clone().nth(now).unwrap_or_default();
    let button = ui.add(Button::new(format!("{shown}  ⏷")).min_size(vec2(136.0, ROW)));
    button.widget_info(|| WidgetInfo::labeled(WidgetType::ComboBox, true, format!("{name}: {shown}")));
    let mut chosen = None;
    Popup::menu(&button).align(RectAlign::BOTTOM_END).show(|ui| {
        ui.set_width(176.0);
        for (i, item) in all.enumerate() {
            if row(ui, if i == now { icon::CHECK } else { "" }, item, "", 0.0, false).clicked() && i != now {
                chosen = Some(i);
            }
        }
    });
    chosen
}

pub fn divider(ui: &mut Ui) {
    let (rect, _) = ui.allocate_exact_size(vec2(13.0, ROW), Sense::hover());
    ui.painter().vline(rect.center().x, rect.shrink2(vec2(0.0, 6.0)).y_range(), Stroke::new(1.0_f32, hairline()));
}

pub fn row(ui: &mut Ui, icon: &str, name: &str, meta: &str, indent: f32, selected: bool) -> Response {
    let (rect, response) = ui.allocate_exact_size(vec2(ui.available_width(), ROW), Sense::click());
    response.widget_info(|| WidgetInfo::selected(WidgetType::Button, ui.is_enabled(), selected, name));
    let painter = ui.painter();
    let line = if response.has_focus() { secondary() } else if selected { hairline() } else { Color32::TRANSPARENT };
    let fill = if selected { raised() } else if response.hovered() { card() } else { Color32::TRANSPARENT };
    painter.rect(rect, 8.0, fill, Stroke::new(1.0_f32, line), StrokeKind::Inside);
    let middle = rect.center().y;
    let x = rect.left() + 8.0 + indent;
    painter.text(pos2(x, middle), Align2::LEFT_CENTER, icon, icons(16.0), if selected { ink() } else { muted() });
    let meta = painter.layout_no_wrap(meta.to_owned(), FontId::proportional(12.0), muted());
    let end = rect.right() - 8.0 - meta.size().x;
    painter.galley(pos2(end, middle - meta.size().y / 2.0), meta, muted());
    let color = if selected { ink() } else { secondary() };
    let text = WidgetText::from(RichText::new(name).color(color));
    let width = (end - 8.0 - (x + 24.0)).max(0.0);
    let text = text.into_galley(ui, Some(TextWrapMode::Truncate), width, TextStyle::Body);
    ui.painter().galley(pos2(x + 24.0, middle - text.size().y / 2.0), text, color);
    response
}

pub fn window_icon() -> IconData {
    eframe::icon_data::from_png_bytes(include_bytes!("../icon.png")).unwrap()
}
