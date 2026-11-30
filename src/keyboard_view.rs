use eframe::egui::{Align2, FontId, Sense, Ui, Vec2};

use crate::theme;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Key {
    Virtual(u16),
    Text(u8),
}

// One primary mouse button can hold at most one key. A tap is kept separately
// for presses and releases delivered together in a single frame.
#[derive(Default)]
pub struct KeyboardFrame {
    pub held: Option<Key>,
    pub tap: Option<Key>,
    pub toggle_symbols: bool,
}

#[derive(Clone, Copy)]
struct Cap {
    label: &'static str,
    key: Option<Key>,
    units: f32,
}

const fn vk(label: &'static str, code: u16, units: f32) -> Cap {
    Cap {
        label,
        key: Some(Key::Virtual(code)),
        units,
    }
}

const fn text(label: &'static str) -> Cap {
    Cap {
        label,
        key: Some(Key::Text(label.as_bytes()[0])),
        units: 1.0,
    }
}

const fn toggle(label: &'static str) -> Cap {
    Cap {
        label,
        key: None,
        units: 1.5,
    }
}

const LETTERS: &[&[Cap]] = &[
    &[
        vk("Q", 0x51, 1.0),
        vk("W", 0x57, 1.0),
        vk("E", 0x45, 1.0),
        vk("R", 0x52, 1.0),
        vk("T", 0x54, 1.0),
        vk("Y", 0x59, 1.0),
        vk("U", 0x55, 1.0),
        vk("I", 0x49, 1.0),
        vk("O", 0x4f, 1.0),
        vk("P", 0x50, 1.0),
    ],
    &[
        vk("A", 0x41, 1.0),
        vk("S", 0x53, 1.0),
        vk("D", 0x44, 1.0),
        vk("F", 0x46, 1.0),
        vk("G", 0x47, 1.0),
        vk("H", 0x48, 1.0),
        vk("J", 0x4a, 1.0),
        vk("K", 0x4b, 1.0),
        vk("L", 0x4c, 1.0),
    ],
    &[
        vk("Tab", 0x09, 1.4),
        vk("Z", 0x5a, 1.0),
        vk("X", 0x58, 1.0),
        vk("C", 0x43, 1.0),
        vk("V", 0x56, 1.0),
        vk("B", 0x42, 1.0),
        vk("N", 0x4e, 1.0),
        vk("M", 0x4d, 1.0),
        vk("退格", 0x08, 1.6),
    ],
    &[
        toggle("123"),
        text(","),
        vk("空格", 0x20, 3.0),
        text("."),
        vk("回车", 0x0d, 1.5),
    ],
];

const SYMBOLS: &[&[Cap]] = &[
    &[
        text("1"),
        text("2"),
        text("3"),
        text("4"),
        text("5"),
        text("6"),
        text("7"),
        text("8"),
        text("9"),
        text("0"),
    ],
    &[
        text("@"),
        text("#"),
        text("$"),
        text("%"),
        text("&"),
        text("-"),
        text("+"),
        text("("),
        text(")"),
    ],
    &[
        text("*"),
        text("\""),
        text("'"),
        text(":"),
        text(";"),
        text("!"),
        text("?"),
        vk("退格", 0x08, 1.6),
    ],
    &[
        toggle("ABC"),
        text(","),
        vk("空格", 0x20, 3.0),
        text("."),
        vk("回车", 0x0d, 1.5),
    ],
];

pub const SHIFT_VK: u16 = 0x10;

/// Physical digit and letter presses select the corresponding floating layout.
/// Arrows and numpad navigation keys are intentionally not treated as digits.
pub fn physical_layout_change(previous: &[u16], pressed: &[u16]) -> Option<bool> {
    let mut newly_pressed = pressed.iter().filter(|code| !previous.contains(code));
    if newly_pressed
        .clone()
        .any(|code| (0x30..=0x39).contains(code) || (0x60..=0x69).contains(code))
    {
        Some(true)
    } else if newly_pressed.any(|code| (0x41..=0x5a).contains(code)) {
        Some(false)
    } else {
        None
    }
}

fn physical_key_down(key: Key, pressed: &[u16]) -> bool {
    let Key::Text(byte) = key else {
        return matches!(key, Key::Virtual(code) if pressed.contains(&code));
    };
    let (code, shift_required, numpad) = match byte {
        b'0'..=b'9' => (u16::from(byte), false, Some(0x60 + u16::from(byte - b'0'))),
        b'!' => (0x31, true, None),
        b'@' => (0x32, true, None),
        b'#' => (0x33, true, None),
        b'$' => (0x34, true, None),
        b'%' => (0x35, true, None),
        b'&' => (0x37, true, None),
        b'*' => (0x38, true, Some(0x6a)),
        b'(' => (0x39, true, None),
        b')' => (0x30, true, None),
        b',' => (0xbc, false, None),
        b'.' => (0xbe, false, Some(0x6e)),
        b'?' => (0xbf, true, None),
        b';' => (0xba, false, None),
        b':' => (0xba, true, None),
        b'+' => (0xbb, true, Some(0x6b)),
        b'-' => (0xbd, false, Some(0x6d)),
        b'\'' => (0xde, false, None),
        b'"' => (0xde, true, None),
        _ => return false,
    };
    (pressed.contains(&code) && pressed.contains(&SHIFT_VK) == shift_required)
        || numpad.is_some_and(|code| pressed.contains(&code))
}

const NAVIGATION: &[Cap] = &[
    vk("Esc", 0x1b, 1.4),
    vk("←", 0x25, 1.0),
    vk("↑", 0x26, 1.0),
    vk("↓", 0x28, 1.0),
    vk("→", 0x27, 1.0),
    vk("Del", 0x2e, 1.4),
];

const GAP: f32 = 3.0;
const HEIGHT: f32 = 26.0;
const WIDEST_UNITS: f32 = 10.0;
pub const BODY_HEIGHT: f32 = 5.0 * HEIGHT + 4.0 * GAP;

pub fn show(ui: &mut Ui, symbols: bool, pressed_virtual_keys: &[u16]) -> KeyboardFrame {
    let mut frame = KeyboardFrame::default();
    let colors = theme::palette(ui.ctx());
    let available = ui.available_width();
    let unit = ((available - 9.0 * GAP) / WIDEST_UNITS).max(1.0);
    ui.spacing_mut().item_spacing = Vec2::splat(GAP);
    for row in (if symbols { SYMBOLS } else { LETTERS })
        .iter()
        .copied()
        .chain([NAVIGATION])
    {
        let width =
            row.iter().map(|cap| cap.units * unit).sum::<f32>() + GAP * (row.len() - 1) as f32;
        ui.horizontal(|ui| {
            ui.add_space(((available - width) / 2.0 - GAP).max(0.0));
            for cap in row {
                let (rect, response) = ui.allocate_exact_size(
                    Vec2::new(unit * cap.units, HEIGHT),
                    Sense::click_and_drag(),
                );
                let mouse_down =
                    response.is_pointer_button_down_on() && ui.input(|i| i.pointer.primary_down());
                let keyboard_down = cap
                    .key
                    .is_some_and(|key| physical_key_down(key, pressed_virtual_keys));
                let down = mouse_down || keyboard_down;
                let fill = if down {
                    colors.accent_dark
                } else if response.hovered() {
                    colors.card_hover
                } else {
                    colors.card
                };
                ui.painter().rect_filled(rect, 5, fill);
                ui.painter().text(
                    rect.center(),
                    Align2::CENTER_CENTER,
                    cap.label,
                    FontId::proportional(11.5),
                    colors.text,
                );
                if let Some(key) = cap.key {
                    // Real keyboard events already reach scrcpy; highlight them only.
                    if mouse_down {
                        frame.held = Some(key);
                    }
                    if response.clicked() {
                        frame.tap = Some(key);
                    }
                } else if response.clicked() {
                    frame.toggle_symbols = true;
                }
            }
        });
    }
    frame
}

#[cfg(test)]
mod tests {
    use super::*;
    use eframe::egui::{self, Pos2, Rect};

    fn draw(
        ctx: &egui::Context,
        time: f64,
        width: f32,
        symbols: bool,
        pressed_virtual_keys: &[u16],
        events: Vec<egui::Event>,
    ) -> (KeyboardFrame, egui::FullOutput) {
        let mut frame = KeyboardFrame::default();
        let output = ctx.run(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(width, 190.0))),
                events,
                time: Some(time),
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default()
                    .frame(egui::Frame::NONE)
                    .show(ctx, |ui| frame = show(ui, symbols, pressed_virtual_keys));
            },
        );
        (frame, output)
    }
    fn pointer(pos: Pos2, pressed: bool) -> egui::Event {
        egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        }
    }

    #[test]
    fn key_survives_hold_and_a_same_frame_click_is_reported() {
        let ctx = egui::Context::default();
        let pos = Pos2::new(16.0, 13.0);
        draw(&ctx, 0.0, 360.0, false, &[], vec![]);
        let down = draw(
            &ctx,
            0.1,
            360.0,
            false,
            &[],
            vec![egui::Event::PointerMoved(pos), pointer(pos, true)],
        )
        .0;
        assert_eq!(down.held, Some(Key::Virtual(0x51)));
        assert_eq!(draw(&ctx, 3.0, 360.0, false, &[], vec![]).0.held, down.held);
        assert_eq!(
            draw(&ctx, 3.1, 360.0, false, &[], vec![pointer(pos, false)])
                .0
                .held,
            None
        );
        let tap = draw(
            &ctx,
            3.2,
            360.0,
            true,
            &[],
            vec![pointer(pos, true), pointer(pos, false)],
        )
        .0;
        assert_eq!(tap.held, None);
        assert_eq!(tap.tap, Some(Key::Text(b'1')));
    }

    #[test]
    fn physical_keyboard_highlights_matching_caps_without_sending_virtual_presses() {
        let ctx = egui::Context::default();
        let accent = theme::palette(&ctx).accent_dark;
        let highlighted_count = |output: egui::FullOutput| {
            output
                .shapes
                .iter()
                .filter(|clipped| {
                    matches!(
                        &clipped.shape, egui::epaint::Shape::Rect(rect) if rect.fill == accent
                    )
                })
                .count()
        };
        let (frame, output) = draw(&ctx, 0.0, 360.0, false, &[0x51, 0x20], vec![]);
        assert!(frame.held.is_none());
        assert!(frame.tap.is_none());
        assert_eq!(highlighted_count(output), 2);
        assert_eq!(
            highlighted_count(draw(&ctx, 0.1, 360.0, false, &[], vec![]).1),
            0
        );
    }

    #[test]
    fn physical_numbers_and_letters_switch_layout_but_arrows_do_not() {
        assert_eq!(physical_layout_change(&[], &[0x31]), Some(true));
        assert_eq!(physical_layout_change(&[], &[0x60]), Some(true));
        assert_eq!(physical_layout_change(&[], &[0x25, 0x26, 0x27, 0x28]), None);
        assert_eq!(physical_layout_change(&[], &[0x41]), Some(false));
        assert_eq!(physical_layout_change(&[], &[0x20, 0x0d]), None);
        assert_eq!(physical_layout_change(&[0x31], &[0x31]), None);
        assert_eq!(physical_layout_change(&[0x31], &[0x31, 0x42]), Some(false));
        assert_eq!(physical_layout_change(&[0x42], &[0x42, 0x32]), Some(true));
    }

    #[test]
    fn shifted_symbols_and_base_keys_do_not_share_highlights() {
        assert!(physical_key_down(Key::Text(b'1'), &[0x31]));
        assert!(!physical_key_down(Key::Text(b'!'), &[0x31]));
        assert!(!physical_key_down(Key::Text(b'1'), &[0x31, SHIFT_VK]));
        assert!(physical_key_down(Key::Text(b'!'), &[0x31, SHIFT_VK]));
        assert!(physical_key_down(Key::Text(b'1'), &[0x61]));
        assert!(physical_key_down(Key::Text(b'+'), &[0x6b]));
    }

    #[test]
    fn both_layouts_fit_their_panel() {
        for width in [224.0, 368.0] {
            for symbols in [false, true] {
                let output = draw(&egui::Context::default(), 0.0, width, symbols, &[], vec![]).1;
                for shape in output.shapes {
                    let rect = shape.shape.visual_bounding_rect();
                    if rect.is_positive() {
                        assert!(
                            rect.left() >= -1.0 && rect.right() <= width + 1.0,
                            "{rect:?}"
                        );
                        assert!(rect.bottom() <= BODY_HEIGHT + 1.0, "{rect:?}");
                    }
                }
            }
        }
    }
}
