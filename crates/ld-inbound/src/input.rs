//! crossterm events into domain key presses.

use crossterm::event::{
    KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseButton, MouseEvent, MouseEventKind,
};
use ld_domain::model::{Key, KeyPress, Modifiers};
use ld_domain::pointer::{Pointer, Wheel};

use crate::hit::FrameMap;

/// `None` for events the domain has no words for, including releases: Windows
/// and the kitty protocol report them, and treating one as a press
/// double-fires.
#[must_use]
pub fn to_key_press(event: KeyEvent) -> Option<KeyPress> {
    if event.kind == KeyEventKind::Release {
        return None;
    }

    let key = match event.code {
        KeyCode::Char(c) => Key::Char(c),
        KeyCode::Enter => Key::Enter,
        KeyCode::Esc => Key::Escape,
        KeyCode::Backspace => Key::Backspace,
        KeyCode::Tab => Key::Tab,
        KeyCode::BackTab => Key::BackTab,
        KeyCode::Delete => Key::Delete,
        KeyCode::Insert => Key::Insert,
        KeyCode::Home => Key::Home,
        KeyCode::End => Key::End,
        KeyCode::PageUp => Key::PageUp,
        KeyCode::PageDown => Key::PageDown,
        KeyCode::Up => Key::Up,
        KeyCode::Down => Key::Down,
        KeyCode::Left => Key::Left,
        KeyCode::Right => Key::Right,
        KeyCode::F(n) => Key::F(n),
        _ => return None,
    };

    Some(KeyPress {
        key,
        modifiers: Modifiers {
            ctrl: event.modifiers.contains(KeyModifiers::CONTROL),
            alt: event.modifiers.contains(KeyModifiers::ALT),
            shift: event.modifiers.contains(KeyModifiers::SHIFT),
        },
    })
}

/// Filtered on the reader thread: any-event tracking reports every cell the
/// pointer crosses.
#[must_use]
pub fn is_bound(event: MouseEvent) -> bool {
    sideways(event).is_some()
        || event.modifiers.is_empty()
            && matches!(
                event.kind,
                MouseEventKind::Down(MouseButton::Left)
                    | MouseEventKind::Up(MouseButton::Left)
                    | MouseEventKind::Drag(MouseButton::Left)
                    | MouseEventKind::ScrollUp
                    | MouseEventKind::ScrollDown
            )
}

/// A tilted wheel or a sideways swipe, or shift with a plain wheel: the
/// convention for mice that only roll.
fn sideways(event: MouseEvent) -> Option<Wheel> {
    let shift = event.modifiers == KeyModifiers::SHIFT;
    match event.kind {
        MouseEventKind::ScrollLeft if event.modifiers.is_empty() || shift => Some(Wheel::Left),
        MouseEventKind::ScrollRight if event.modifiers.is_empty() || shift => Some(Wheel::Right),
        MouseEventKind::ScrollUp if shift => Some(Wheel::Left),
        MouseEventKind::ScrollDown if shift => Some(Wheel::Right),
        _ => None,
    }
}

/// `None` for unbound gestures and presses outside every panel.
#[must_use]
pub fn to_pointer(event: MouseEvent, map: &FrameMap) -> Option<Pointer> {
    // ctrl and alt are refused as `handle_key` refuses them. Shift is refused
    // because shift-drag is the terminal's text-selection escape.
    if !is_bound(event) {
        return None;
    }
    if let Some(direction) = sideways(event) {
        return notch(map, event, direction);
    }

    match event.kind {
        MouseEventKind::Down(MouseButton::Left) => map.press(event.column, event.row),
        MouseEventKind::Up(MouseButton::Left) => {
            map.over(event.column, event.row, Pointer::Release)
        }
        MouseEventKind::Drag(MouseButton::Left) => map.over(event.column, event.row, Pointer::Drag),
        MouseEventKind::ScrollDown => notch(map, event, Wheel::Down),
        MouseEventKind::ScrollUp => notch(map, event, Wheel::Up),
        _ => None,
    }
}

fn notch(map: &FrameMap, event: MouseEvent, direction: Wheel) -> Option<Pointer> {
    let panel = map.hit(event.column, event.row)?.panel();

    Some(Pointer::Wheel { panel, direction })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hit::{PanelHit, RowStrip};
    use ld_domain::panel::Panel;
    use ld_domain::pointer::Click;
    use ratatui::layout::Rect;

    /// Tables top-left of 40×12, three rows from the first inside its border.
    fn map() -> FrameMap {
        FrameMap::new([
            PanelHit {
                panel: Panel::Objects,
                area: Rect::new(0, 0, 16, 7),
                inner: Rect::new(1, 1, 14, 5),
                tabs: Vec::new(),
                columns: Vec::new(),
                marks: Vec::new(),
                rows: Some(RowStrip::Rows {
                    top: 1,
                    first: 0,
                    len: 3,
                }),
            },
            PanelHit::default(),
            PanelHit::default(),
            PanelHit::default(),
        ])
    }

    fn at(kind: MouseEventKind, column: u16, row: u16) -> MouseEvent {
        MouseEvent {
            kind,
            column,
            row,
            modifiers: KeyModifiers::NONE,
        }
    }

    fn left(column: u16, row: u16) -> MouseEvent {
        at(MouseEventKind::Down(MouseButton::Left), column, row)
    }

    #[test]
    fn a_left_press_on_a_row_becomes_a_click_on_it() {
        assert_eq!(
            to_pointer(left(3, 2), &map()),
            Some(Pointer::Click(Click::Row {
                panel: Panel::Objects,
                row: 1,
                column: None
            }))
        );
    }

    #[test]
    fn a_left_press_on_chrome_becomes_a_click_on_the_panel() {
        assert_eq!(
            to_pointer(left(0, 0), &map()),
            Some(Pointer::Click(Click::Panel(Panel::Objects)))
        );
    }

    #[test]
    fn a_press_outside_every_panel_is_dropped() {
        assert_eq!(to_pointer(left(30, 11), &map()), None);
    }

    #[test]
    fn only_the_left_button_is_bound() {
        for button in [MouseButton::Right, MouseButton::Middle] {
            assert_eq!(
                to_pointer(at(MouseEventKind::Down(button), 3, 2), &map()),
                None,
                "{button:?} has no binding to be a second way to reach"
            );
        }
    }

    #[test]
    fn a_release_a_drag_and_a_move_are_dropped() {
        let kinds = [
            MouseEventKind::Up(MouseButton::Left),
            MouseEventKind::Drag(MouseButton::Left),
            MouseEventKind::Moved,
        ];

        for kind in kinds {
            assert_eq!(
                to_pointer(at(kind, 3, 2), &map()),
                None,
                "{kind:?} must not fire the press again"
            );
        }
    }

    #[test]
    fn a_wheel_notch_names_the_panel_under_the_pointer() {
        assert_eq!(
            to_pointer(at(MouseEventKind::ScrollDown, 3, 2), &map()),
            Some(Pointer::Wheel {
                panel: Panel::Objects,
                direction: Wheel::Down
            })
        );
        assert_eq!(
            to_pointer(at(MouseEventKind::ScrollUp, 0, 0), &map()),
            Some(Pointer::Wheel {
                panel: Panel::Objects,
                direction: Wheel::Up
            }),
            "a notch over the border scrolls the panel it borders"
        );
    }

    #[test]
    fn a_sideways_notch_or_shift_with_the_wheel_scrolls_sideways() {
        let shifted = |kind| MouseEvent {
            modifiers: KeyModifiers::SHIFT,
            ..at(kind, 3, 2)
        };
        let cases = [
            (at(MouseEventKind::ScrollLeft, 3, 2), Wheel::Left),
            (at(MouseEventKind::ScrollRight, 3, 2), Wheel::Right),
            (shifted(MouseEventKind::ScrollLeft), Wheel::Left),
            (shifted(MouseEventKind::ScrollUp), Wheel::Left),
            (shifted(MouseEventKind::ScrollDown), Wheel::Right),
        ];

        for (event, direction) in cases {
            assert_eq!(
                to_pointer(event, &map()),
                Some(Pointer::Wheel {
                    panel: Panel::Objects,
                    direction
                }),
                "{event:?}"
            );
        }
    }

    #[test]
    fn ctrl_or_alt_with_the_wheel_is_not_a_gesture() {
        for modifiers in [KeyModifiers::CONTROL, KeyModifiers::ALT] {
            for kind in [MouseEventKind::ScrollDown, MouseEventKind::ScrollRight] {
                let event = MouseEvent {
                    modifiers,
                    ..at(kind, 3, 2)
                };
                assert_eq!(to_pointer(event, &map()), None, "{event:?}");
            }
        }
    }

    /// The filter may be stricter than `to_pointer`, never looser.
    #[test]
    fn is_bound_accepts_everything_to_pointer_would() {
        let kinds = [
            MouseEventKind::Down(MouseButton::Left),
            MouseEventKind::Down(MouseButton::Right),
            MouseEventKind::Down(MouseButton::Middle),
            MouseEventKind::Up(MouseButton::Left),
            MouseEventKind::Drag(MouseButton::Left),
            MouseEventKind::Moved,
            MouseEventKind::ScrollUp,
            MouseEventKind::ScrollDown,
            MouseEventKind::ScrollLeft,
            MouseEventKind::ScrollRight,
        ];
        let modifiers = [
            KeyModifiers::NONE,
            KeyModifiers::CONTROL,
            KeyModifiers::ALT,
            KeyModifiers::SHIFT,
        ];

        for kind in kinds {
            for modifiers in modifiers {
                let event = MouseEvent {
                    kind,
                    column: 3,
                    row: 2,
                    modifiers,
                };

                if to_pointer(event, &map()).is_some() {
                    assert!(
                        is_bound(event),
                        "to_pointer resolved {event:?} but is_bound would have \
                         dropped it before it reached to_pointer"
                    );
                }
            }
        }
    }

    #[test]
    fn a_modified_press_is_not_a_gesture() {
        for modifier in [
            KeyModifiers::CONTROL,
            KeyModifiers::ALT,
            KeyModifiers::SHIFT,
        ] {
            let event = MouseEvent {
                modifiers: modifier,
                ..left(3, 2)
            };

            assert_eq!(
                to_pointer(event, &map()),
                None,
                "{modifier:?} makes a gesture of its own, and shift is the \
                 terminal's own selection escape hatch"
            );
        }
    }
}
