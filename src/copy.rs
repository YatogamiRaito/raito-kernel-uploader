//! Penceredeki her yazıyı kopyalanabilir yapar.
//!
//! egui yalnızca düz metni sürükleyip Ctrl+C ile kopyalatır; düğme, kutu ve ipucu yazılarını kopyalatmaz, seçimi de
//! kaydırınca siler. Burada sağ tık menüsü var: seçili metin, farenin altındaki yazı ve sayfanın tamamı. Yazı,
//! widget'lardan değil çizilen metinden okunur; böylece sonradan eklenen yazılar da kendiliğinden kapsanır.

use crate::lang::tr;
use eframe::egui::{self, Pos2, Rect, Shape, Vec2};

/// Düğmede yazının çevresine tıklamak da yazıya tıklamak sayılır.
const MARGIN: Vec2 = Vec2::new(12.0, 6.0);

#[derive(Default)]
pub struct CopyMenu {
    /// egui'nin bildirdiği son seçim. Sağ tık egui'deki seçimi sildiği için burada tutulur.
    selected: String,
    open: Option<Open>,
}

struct Open {
    at: Pos2,
    selected: String,
    under: Option<String>,
    /// Açan tıklama menüyü aynı karede kapatmasın.
    fresh: bool,
}

impl CopyMenu {
    /// Her karenin çıktısından seçili metni alır.
    pub fn watch_selection(&mut self, output: &egui::FullOutput) {
        for command in &output.platform_output.commands {
            if let egui::OutputCommand::TextSelectionSettled(text) = command {
                self.selected.clone_from(text);
            }
        }
    }

    /// Sayfa çizildikten sonra çağrılır. `page` sayfanın tamamının metnidir.
    pub fn show(&mut self, ctx: &egui::Context, page: impl FnOnce() -> String) {
        let (pos, left, right, escape) = ctx.input(|i| {
            (
                i.pointer.interact_pos(),
                i.pointer.primary_pressed(),
                i.pointer.secondary_clicked(),
                i.key_pressed(egui::Key::Escape),
            )
        });
        if left {
            // Sol tık yeni bir seçim başlatır ya da eskisini kaldırır.
            self.selected.clear();
        }
        if right && let Some(at) = pos {
            self.open = Some(Open {
                at,
                selected: std::mem::take(&mut self.selected),
                under: text_at(ctx, at),
                fresh: true,
            });
        }
        let Some(open) = &mut self.open else {
            return;
        };

        let mut copied = None;
        let area = egui::Area::new(egui::Id::unique("copy menu"))
            .order(egui::Order::Foreground)
            .fixed_pos(open.at)
            .constrain(true)
            .show(ctx, |ui| {
                egui::Frame::menu(ui.style()).show(ui, |ui| {
                    ui.set_max_width(340.0);
                    ui.with_layout(egui::Layout::top_down_justified(egui::Align::Min), |ui| {
                        if !open.selected.is_empty()
                            && ui.button(tr("Copy the selected text")).clicked()
                        {
                            copied = Some(open.selected.clone());
                        }
                        if let Some(text) = &open.under
                            && ui
                                .button(format!("{} \"{}\"", tr("Copy"), shorten(text)))
                                .clicked()
                        {
                            copied = Some(text.clone());
                        }
                        if ui.button(tr("Copy everything on this page")).clicked() {
                            copied = Some(page());
                        }
                    });
                });
            });
        let outside = left && pos.is_some_and(|p| !area.response.rect.contains(p));
        if let Some(text) = copied {
            ctx.copy_text(text);
            self.open = None;
        } else if escape || (outside && !open.fresh) {
            self.open = None;
        } else {
            open.fresh = false;
        }
    }
}

/// Menüde uzun yazının başı gösterilir; kopyalanan tamamıdır.
fn shorten(text: &str) -> String {
    let line = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if line.chars().count() <= 40 {
        line
    } else {
        format!(
            "{}...",
            line.chars().take(37).collect::<String>().trim_end()
        )
    }
}

/// Bu noktada çizilmiş yazının tamamı. Üst üste gelenlerde en son çizilen, yani görünen alınır.
pub fn text_at(ctx: &egui::Context, pos: Pos2) -> Option<String> {
    let layer = ctx
        .layer_id_at(pos)
        .unwrap_or_else(egui::LayerId::background);
    ctx.graphics(|layers| {
        let mut best: Option<(f32, String)> = None;
        for clipped in layers.get(layer)?.all_entries() {
            if clipped.clip_rect.contains(pos) {
                find_text(&clipped.shape, pos, &mut best);
            }
        }
        best.map(|(_, text)| text)
    })
}

fn find_text(shape: &Shape, pos: Pos2, best: &mut Option<(f32, String)>) {
    match shape {
        Shape::Vec(shapes) => shapes.iter().for_each(|s| find_text(s, pos, best)),
        Shape::Text(t) => {
            let rect: Rect = t.galley.rect.translate(t.pos.to_vec2());
            let text = t.galley.text().trim();
            if text.is_empty() || !rect.expand2(MARGIN).contains(pos) {
                return;
            }
            // Tam üstünde olunan yazı, yalnızca payı değenden önce gelir.
            let distance = rect.distance_to_pos(pos);
            if best.as_ref().is_none_or(|(d, _)| distance <= *d) {
                *best = Some((distance, text.to_string()));
            }
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::{Event, Modifiers, PointerButton, RawInput, pos2, vec2};

    fn frame(
        ctx: &egui::Context,
        menu: &mut CopyMenu,
        events: Vec<Event>,
        rects: &mut Vec<Rect>,
    ) -> egui::FullOutput {
        let input = RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(600.0, 400.0))),
            events,
            ..RawInput::default()
        };
        let mut out = ctx.run_ui(input, |ui| {
            rects.clear();
            let mut on = true;
            rects.push(ui.label("Firmware G780GXXSHEYJ1").rect);
            rects.push(ui.button("Save a log").rect);
            rects.push(ui.checkbox(&mut on, "Include the root modules").rect);
            ui.add_enabled_ui(false, |ui| rects.push(ui.button("Disabled").rect));
            menu.show(ui.ctx(), || "whole page".to_string());
        });
        // Ekran olmadığı için yazı dokusu hiç yüklenmez.
        out.textures_delta.clear();
        menu.watch_selection(&out);
        out
    }

    fn button(pos: Pos2, button: PointerButton, pressed: bool) -> Event {
        Event::PointerButton {
            pos,
            button,
            pressed,
            modifiers: Modifiers::NONE,
        }
    }

    fn click(ctx: &egui::Context, menu: &mut CopyMenu, pos: Pos2, b: PointerButton) -> Vec<String> {
        let mut rects = Vec::new();
        let mut copied = Vec::new();
        for events in [
            vec![Event::PointerMoved(pos)],
            vec![button(pos, b, true)],
            vec![button(pos, b, false)],
            vec![],
        ] {
            for c in frame(ctx, menu, events, &mut rects)
                .platform_output
                .commands
            {
                if let egui::OutputCommand::CopyText(t) = c {
                    copied.push(t);
                }
            }
        }
        copied
    }

    /// Menüdeki düğmenin yeri: menü çizildikten sonra yazısı aranır.
    fn menu_item(ctx: &egui::Context, menu: &mut CopyMenu, starts: &str) -> Pos2 {
        let mut rects = Vec::new();
        let out = frame(ctx, menu, vec![], &mut rects);
        out.shapes
            .iter()
            .rev()
            .find_map(|s| match &s.shape {
                Shape::Text(t) if t.galley.text().starts_with(starts) => {
                    Some(t.galley.rect.translate(t.pos.to_vec2()).center())
                }
                _ => None,
            })
            .unwrap_or_else(|| panic!("no menu item {starts}"))
    }

    #[test]
    fn every_kind_of_text_can_be_copied_with_a_right_click() {
        let ctx = egui::Context::default();
        let mut menu = CopyMenu::default();
        let mut rects = Vec::new();
        frame(&ctx, &mut menu, vec![], &mut rects);
        frame(&ctx, &mut menu, vec![], &mut rects);
        let places = rects.clone();
        for (rect, text) in places.iter().zip([
            "Firmware G780GXXSHEYJ1",
            "Save a log",
            "Include the root modules",
            "Disabled",
        ]) {
            let at = pos2(rect.right() - 8.0, rect.center().y);
            assert!(click(&ctx, &mut menu, at, PointerButton::Secondary).is_empty());
            let item = menu_item(&ctx, &mut menu, &format!("Copy \"{text}"));
            assert_eq!(click(&ctx, &mut menu, item, PointerButton::Primary), [text]);
            assert!(menu.open.is_none());
        }
    }

    #[test]
    fn the_whole_page_can_be_copied_and_a_click_outside_closes() {
        let ctx = egui::Context::default();
        let mut menu = CopyMenu::default();
        let empty = pos2(500.0, 350.0);
        click(&ctx, &mut menu, empty, PointerButton::Secondary);
        assert!(menu.open.as_ref().unwrap().under.is_none());
        let item = menu_item(&ctx, &mut menu, "Copy everything");
        assert_eq!(
            click(&ctx, &mut menu, item, PointerButton::Primary),
            ["whole page"]
        );

        click(&ctx, &mut menu, empty, PointerButton::Secondary);
        assert!(menu.open.is_some());
        click(&ctx, &mut menu, pos2(20.0, 380.0), PointerButton::Primary);
        assert!(menu.open.is_none());
    }

    #[test]
    fn a_dragged_selection_survives_the_right_click() {
        let ctx = egui::Context::default();
        let mut menu = CopyMenu::default();
        let mut rects = Vec::new();
        frame(&ctx, &mut menu, vec![], &mut rects);
        frame(&ctx, &mut menu, vec![], &mut rects);
        let label = rects[0];
        let (from, to) = (
            pos2(label.left() + 1.0, label.center().y),
            pos2(label.right() - 1.0, label.center().y),
        );
        for events in [
            vec![Event::PointerMoved(from)],
            vec![button(from, PointerButton::Primary, true)],
            vec![Event::PointerMoved(to)],
            vec![button(to, PointerButton::Primary, false)],
            vec![],
            vec![],
        ] {
            frame(&ctx, &mut menu, events, &mut rects);
        }
        assert!(menu.selected.starts_with("Firmware"), "{:?}", menu.selected);
        let selected = menu.selected.clone();
        click(&ctx, &mut menu, label.center(), PointerButton::Secondary);
        let item = menu_item(&ctx, &mut menu, "Copy the selected text");
        assert_eq!(
            click(&ctx, &mut menu, item, PointerButton::Primary),
            [selected]
        );
    }

    #[test]
    fn long_text_is_shortened_only_in_the_menu() {
        assert_eq!(shorten("short\ntext"), "short text");
        let long = "x".repeat(60);
        assert_eq!(shorten(&long).chars().count(), 40);
    }
}
