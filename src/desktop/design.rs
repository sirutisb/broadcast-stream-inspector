use eframe::egui::{
    self, Align, Button, Color32, FontId, Frame, Layout, Rect, Response, RichText, Sense, Stroke,
    TextStyle, Ui, UiBuilder, WidgetText, pos2, vec2,
};

pub const INK: Color32 = Color32::from_rgb(28, 40, 43);
pub const MUTED: Color32 = Color32::from_rgb(82, 101, 103);
pub const PAPER: Color32 = Color32::from_rgb(250, 251, 248);
pub const SURFACE: Color32 = Color32::from_rgb(240, 244, 240);
pub const LINE: Color32 = Color32::from_rgb(204, 215, 209);
pub const TEAL: Color32 = Color32::from_rgb(0, 105, 93);
pub const MINT: Color32 = Color32::from_rgb(148, 229, 192);
pub const ALERT: Color32 = Color32::from_rgb(162, 55, 37);
pub const ROW: f32 = 30.0;

pub fn install(context: &egui::Context) {
    let mut fonts = egui::FontDefinitions::default();
    let regular = "Inter Regular".to_owned();
    let semibold = "Inter SemiBold".to_owned();
    for (name, data) in [
        (
            &regular,
            include_bytes!("../../assets/fonts/Inter-Regular.ttf").as_slice(),
        ),
        (
            &semibold,
            include_bytes!("../../assets/fonts/Inter-SemiBold.ttf").as_slice(),
        ),
    ] {
        fonts
            .font_data
            .insert(name.clone(), egui::FontData::from_static(data).into());
    }
    let proportional = fonts
        .families
        .entry(egui::FontFamily::Proportional)
        .or_default();
    proportional.insert(0, regular);
    let mut headings = proportional.clone();
    headings.insert(0, semibold);
    fonts.families.insert(semibold_family(), headings);
    context.set_fonts(fonts);
    let mut v = egui::Visuals::light();
    v.panel_fill = PAPER;
    v.window_fill = PAPER;
    v.hyperlink_color = TEAL;
    v.weak_text_color = Some(MUTED);
    v.faint_bg_color = SURFACE;
    v.extreme_bg_color = SURFACE;
    v.selection.bg_fill = Color32::from_rgb(211, 236, 223);
    v.selection.stroke = Stroke::new(1.0, TEAL);
    v.error_fg_color = ALERT;
    for (widget, fill, edge) in [
        (&mut v.widgets.noninteractive, PAPER, LINE),
        (&mut v.widgets.inactive, SURFACE, LINE),
        (
            &mut v.widgets.hovered,
            Color32::from_rgb(226, 236, 229),
            MUTED,
        ),
        (
            &mut v.widgets.active,
            Color32::from_rgb(212, 232, 221),
            TEAL,
        ),
        (&mut v.widgets.open, SURFACE, TEAL),
    ] {
        widget.bg_fill = fill;
        widget.weak_bg_fill = fill;
        widget.fg_stroke = Stroke::new(1.4, INK);
        widget.bg_stroke = Stroke::new(1.0, edge);
        widget.corner_radius = 4.into();
        widget.expansion = 0.0;
    }
    context.set_visuals(v);
    context.global_style_mut(|s| {
        s.spacing.item_spacing = vec2(8.0, 6.0);
        s.spacing.button_padding = vec2(9.0, 4.0);
        s.spacing.interact_size.y = 25.0;
        s.text_styles
            .insert(TextStyle::Body, FontId::proportional(14.0));
        s.text_styles
            .insert(TextStyle::Button, FontId::proportional(14.0));
        s.text_styles
            .insert(TextStyle::Heading, FontId::new(25.0, semibold_family()));
        s.text_styles
            .insert(TextStyle::Monospace, FontId::monospace(13.0));
    });
}

pub fn mono(text: impl Into<String>) -> RichText {
    RichText::new(text).monospace().size(13.0)
}

fn semibold_family() -> egui::FontFamily {
    egui::FontFamily::Name("Semibold".into())
}

pub fn semibold(title: &str) -> RichText {
    RichText::new(title).family(semibold_family())
}

pub fn caption(ui: &mut Ui, title: &str) {
    ui.label(semibold(title).size(12.0).color(MUTED));
}

pub fn heading(ui: &mut Ui, title: &str) {
    ui.label(semibold(title).size(20.0).color(INK));
}

pub fn field(ui: &mut Ui, name: &str, value: impl ToString) {
    caption(ui, name);
    ui.label(mono(value.to_string()));
}

pub fn list_row(
    ui: &mut Ui,
    selected: bool,
    label: impl Into<WidgetText>,
    detail: &str,
) -> Response {
    let label: WidgetText = label.into();
    let button = Button::selectable(selected, label)
        .truncate()
        .right_text(mono(detail).color(MUTED))
        .min_size(vec2(ui.available_width(), ROW));
    let r = ui.add(button);
    if selected {
        ui.painter().vline(
            r.rect.left() + 1.0,
            r.rect.y_range().shrink(4.0),
            Stroke::new(2.0, TEAL),
        );
    }
    r
}

// Give each scroll area its own bounded viewport. A long byte dump or service name
// should never move the divider or push the other pane out of the window.
pub fn split(ui: &mut Ui, left_fraction: f32, contents: impl FnOnce(&mut Ui, &mut Ui)) {
    let (rect, _) = ui.allocate_exact_size(ui.available_size(), Sense::hover());
    let divider = (rect.left() + rect.width() * left_fraction).round();
    let list = Rect::from_min_max(rect.min, pos2(divider, rect.bottom()));
    let detail = Rect::from_min_max(pos2(divider, rect.top()), rect.max);
    ui.painter().rect_filled(list, 0, SURFACE);
    ui.painter()
        .vline(divider, rect.y_range(), Stroke::new(1.0, LINE));
    ui.painter()
        .hline(rect.x_range(), rect.top(), Stroke::new(1.0, LINE));
    let mut pane = |name, rect: Rect, inset| {
        let inner = rect.shrink2(vec2(inset, 14.0));
        let mut child = ui.new_child(
            UiBuilder::new()
                .id_salt(name)
                .max_rect(inner)
                .layout(Layout::top_down(Align::Min)),
        );
        child.set_clip_rect(ui.clip_rect().intersect(rect));
        child
    };
    let mut left = pane("index", list, 14.0);
    let mut right = pane("detail", detail, 20.0);
    contents(&mut left, &mut right);
}

pub fn byte_dump(ui: &mut Ui, bytes: &[u8]) {
    use std::fmt::Write;
    caption(ui, "Hex dump");
    Frame::new().fill(SURFACE).inner_margin(10).show(ui, |ui| {
        let font = FontId::monospace(13.0);
        let advance = ui.fonts_mut(|fonts| fonts.glyph_width(&font, '0'));
        // Six address characters, sixteen byte pairs and a gap between octets.
        let columns = if ui.available_width() >= 54.0 * advance {
            16
        } else {
            8
        };
        let mut job = egui::text::LayoutJob::default();
        let address = egui::TextFormat::simple(font.clone(), TEAL);
        let data = egui::TextFormat::simple(font, INK);
        let mut line = String::with_capacity(50);
        for (row, chunk) in bytes.chunks(columns).enumerate() {
            let newline = if row == 0 { "" } else { "\n" };
            job.append(
                &format!("{newline}{:04X}  ", row * columns),
                0.0,
                address.clone(),
            );
            line.clear();
            for (i, byte) in chunk.iter().enumerate() {
                if i != 0 {
                    line.push(' ');
                }
                if i == 8 {
                    line.push(' ');
                }
                let _ = write!(line, "{byte:02X}");
            }
            job.append(&line, 0.0, data.clone());
        }
        ui.add(egui::Label::new(job).extend());
    });
}

pub fn diagnostic(ui: &mut Ui, count: u64, name: &str) {
    ui.colored_label(
        if count == 0 { MUTED } else { ALERT },
        format!("{count} {name}"),
    );
}

pub fn signal_mark(ui: &mut Ui) {
    let (r, _) = ui.allocate_exact_size(vec2(29.0, 26.0), Sense::hover());
    for (i, h) in [8., 17., 26., 13., 20., 8.].into_iter().enumerate() {
        let x = r.left() + 2.0 + i as f32 * 5.0;
        ui.painter().vline(
            x,
            r.center().y - h / 2.0..=r.center().y + h / 2.0,
            Stroke::new(2.6, MINT),
        );
    }
}

// One MPEG-TS packet at byte scale. The sync byte and the three remaining
// fixed-header bytes lead into the adaptation field and/or payload.
pub fn packet_diagram(ui: &mut Ui) {
    let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), 50.0), Sense::hover());
    let step = r.width() / 188.0;
    let y = r.top() + 23.0;
    let p = ui.painter();
    p.text(
        r.left_top(),
        egui::Align2::LEFT_TOP,
        "MPEG-TS  /  SYNC 0x47",
        FontId::monospace(12.0),
        TEAL,
    );
    p.text(
        r.right_top(),
        egui::Align2::RIGHT_TOP,
        "188 BYTES",
        FontId::monospace(12.0),
        MUTED,
    );
    for byte in 0..188 {
        let x = r.left() + byte as f32 * step;
        let height = if byte < 4 || byte % 16 == 0 {
            25.0
        } else {
            16.0
        };
        let color = match byte {
            0 => TEAL,
            1..4 => INK,
            _ => LINE,
        };
        p.vline(
            x + step / 2.0,
            y..=y + height,
            Stroke::new(step * 0.60, color),
        );
    }
}
