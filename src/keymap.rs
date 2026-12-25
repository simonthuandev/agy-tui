use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};

use crate::ui::text_input::TextInput;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Focus {
    Sidebar,
    Agent,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InputEdit {
    Char(char),
    Backspace,
    Delete,
    Left,
    Right,
    Home,
    End,
    DeleteWordBack,
    ClearToStart,
}

/// Áp dụng thao tác chỉnh sửa lên `TextInput` dùng chung cho thanh tìm kiếm và các popup modal.
pub fn apply_input_edit(input: &mut TextInput, edit: InputEdit) {
    match edit {
        InputEdit::Char(c) => input.insert_char(c),
        InputEdit::Backspace => input.backspace(),
        InputEdit::Delete => input.delete(),
        InputEdit::Left => input.move_left(),
        InputEdit::Right => input.move_right(),
        InputEdit::Home => input.move_home(),
        InputEdit::End => input.move_end(),
        InputEdit::DeleteWordBack => input.delete_word_back(),
        InputEdit::ClearToStart => input.clear_to_start(),
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Action {
    FocusSidebar,
    FocusAgent,
    CloseSession,
    ToggleComposer,
    ToggleCopyMode,
    PickFiles,
    PreviewClipboard,
    ToggleScope,
    RefreshAll,
    ShrinkSidebar,
    GrowSidebar,

    SelectNext,
    SelectPrev,
    SelectFirst,
    SelectLast,
    PageDown,
    PageUp,
    ActivateSelected,
    CollapseGroup,
    ExpandGroup,

    StartSearch,
    SearchConfirm,
    SearchCancel,
    SearchInput(InputEdit),
    ClearFilterOrStatus,

    NewChat,
    RenameChat,
    DeleteChat,
    ExportMarkdown,
    Quit,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum KeyOutcome {
    Action(Action),
    ForwardToPty(KeyEvent),
    Ignore,
}

pub fn map_text_input_key(event: KeyEvent) -> Option<InputEdit> {
    let ctrl = event.modifiers.contains(KeyModifiers::CONTROL);
    let alt = event.modifiers.contains(KeyModifiers::ALT);
    match event.code {
        KeyCode::Backspace if !alt => Some(InputEdit::Backspace),
        KeyCode::Delete if !alt => Some(InputEdit::Delete),
        KeyCode::Left if !ctrl && !alt => Some(InputEdit::Left),
        KeyCode::Right if !ctrl && !alt => Some(InputEdit::Right),
        KeyCode::Home if !ctrl && !alt => Some(InputEdit::Home),
        KeyCode::End if !ctrl && !alt => Some(InputEdit::End),
        KeyCode::Char('w' | 'W') if ctrl && !alt => Some(InputEdit::DeleteWordBack),
        KeyCode::Char('u' | 'U') if ctrl && !alt => Some(InputEdit::ClearToStart),
        KeyCode::Char(c) if !ctrl && !alt => Some(InputEdit::Char(c)),
        _ => None,
    }
}

/// Ánh xạ sự kiện bàn phím chuẩn, đảm bảo:
/// - Chặn `KeyEventKind::Release` để không lặp chữ với `fcitx5-lotus` trên Kitty.
/// - Dùng toàn bộ tổ hợp `Alt` cho điều hướng và tiện ích toàn cục (`Alt+h/l`, `Alt+←/→`,
///   `Alt+x`, `Alt+i`, `Alt+v/[`, `Alt+e`, `Alt+p`, `Alt+s`, `Alt+r`, `Alt+-/=`) để không đụng `Ctrl` trong `agy`.
pub fn map_key_event(
    event: KeyEvent,
    focus: Focus,
    search_mode: bool,
    has_active_pty: bool,
) -> KeyOutcome {
    if event.kind == KeyEventKind::Release {
        return KeyOutcome::Ignore;
    }

    let ctrl = event.modifiers.contains(KeyModifiers::CONTROL);
    let alt = event.modifiers.contains(KeyModifiers::ALT);

    // 1. Phím toàn cục `Alt+...` (ưu tiên cao nhất kể cả khi đang focus khung agy hoặc đang search)
    if alt && !ctrl {
        match event.code {
            KeyCode::Char('h' | 'H') | KeyCode::Left => {
                return KeyOutcome::Action(Action::FocusSidebar)
            }
            KeyCode::Char('l' | 'L') | KeyCode::Right => {
                return KeyOutcome::Action(Action::FocusAgent)
            }
            KeyCode::Char('x' | 'X') => return KeyOutcome::Action(Action::CloseSession),
            KeyCode::Char('i' | 'I') => return KeyOutcome::Action(Action::ToggleComposer),
            KeyCode::Char('v' | 'V' | '[') => return KeyOutcome::Action(Action::ToggleCopyMode),
            KeyCode::Char('e' | 'E') => return KeyOutcome::Action(Action::PickFiles),
            KeyCode::Char('p' | 'P') => return KeyOutcome::Action(Action::PreviewClipboard),
            KeyCode::Char('s' | 'S') => return KeyOutcome::Action(Action::ToggleScope),
            KeyCode::Char('r' | 'R') => return KeyOutcome::Action(Action::RefreshAll),
            KeyCode::Char('-') => return KeyOutcome::Action(Action::ShrinkSidebar),
            KeyCode::Char('=' | '+') => return KeyOutcome::Action(Action::GrowSidebar),
            _ => {}
        }
    }

    // 2. Chế độ tìm kiếm trong Sidebar
    if search_mode {
        if ctrl && matches!(event.code, KeyCode::Char('c' | 'C')) {
            return KeyOutcome::Action(Action::Quit);
        }
        return match event.code {
            KeyCode::Esc => KeyOutcome::Action(Action::SearchCancel),
            KeyCode::Enter => KeyOutcome::Action(Action::SearchConfirm),
            _ => match map_text_input_key(event) {
                Some(edit) => KeyOutcome::Action(Action::SearchInput(edit)),
                None => KeyOutcome::Ignore,
            },
        };
    }

    // 3. Khi đang ở Sidebar trái
    if focus == Focus::Sidebar {
        if ctrl && !alt {
            return match event.code {
                KeyCode::Char('d' | 'D') => KeyOutcome::Action(Action::PageDown),
                KeyCode::Char('u' | 'U') => KeyOutcome::Action(Action::PageUp),
                KeyCode::Char('c' | 'C') => KeyOutcome::Action(Action::Quit),
                _ => KeyOutcome::Ignore,
            };
        }
        if alt {
            return KeyOutcome::Ignore;
        }
        return match event.code {
            KeyCode::Char('j') | KeyCode::Down => KeyOutcome::Action(Action::SelectNext),
            KeyCode::Char('k') | KeyCode::Up => KeyOutcome::Action(Action::SelectPrev),
            KeyCode::Char('g') | KeyCode::Home => KeyOutcome::Action(Action::SelectFirst),
            KeyCode::Char('G') | KeyCode::End => KeyOutcome::Action(Action::SelectLast),
            KeyCode::PageDown => KeyOutcome::Action(Action::PageDown),
            KeyCode::PageUp => KeyOutcome::Action(Action::PageUp),
            KeyCode::Enter | KeyCode::Char(' ') => KeyOutcome::Action(Action::ActivateSelected),
            KeyCode::Char('h') | KeyCode::Left => KeyOutcome::Action(Action::CollapseGroup),
            KeyCode::Char('l') | KeyCode::Right => KeyOutcome::Action(Action::ExpandGroup),
            KeyCode::Char('/') => KeyOutcome::Action(Action::StartSearch),
            KeyCode::Esc => KeyOutcome::Action(Action::ClearFilterOrStatus),
            KeyCode::Char('a') => KeyOutcome::Action(Action::NewChat),
            KeyCode::Char('r') => KeyOutcome::Action(Action::RenameChat),
            KeyCode::Char('d') => KeyOutcome::Action(Action::DeleteChat),
            KeyCode::Char('e') => KeyOutcome::Action(Action::ExportMarkdown),
            KeyCode::Char('q') => KeyOutcome::Action(Action::Quit),
            _ => KeyOutcome::Ignore,
        };
    }

    // 4. Khi đang ở khung Agent phải
    if !has_active_pty {
        if matches!(event.code, KeyCode::Char('q')) && !ctrl && !alt {
            return KeyOutcome::Action(Action::Quit);
        }
        if matches!(event.code, KeyCode::Char('c' | 'C')) && ctrl && !alt {
            return KeyOutcome::Action(Action::Quit);
        }
    }

    KeyOutcome::ForwardToPty(event)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(code: KeyCode, modifiers: KeyModifiers) -> KeyEvent {
        KeyEvent::new(code, modifiers)
    }

    #[test]
    fn alt_h_l_and_arrows_switch_focus_globally() {
        let alt_l = key(KeyCode::Char('l'), KeyModifiers::ALT);
        assert_eq!(
            map_key_event(alt_l, Focus::Sidebar, false, true),
            KeyOutcome::Action(Action::FocusAgent)
        );
        assert_eq!(
            map_key_event(alt_l, Focus::Agent, false, true),
            KeyOutcome::Action(Action::FocusAgent)
        );
        assert_eq!(
            map_key_event(alt_l, Focus::Sidebar, true, true),
            KeyOutcome::Action(Action::FocusAgent)
        );

        let alt_right = key(KeyCode::Right, KeyModifiers::ALT);
        assert_eq!(
            map_key_event(alt_right, Focus::Sidebar, false, true),
            KeyOutcome::Action(Action::FocusAgent)
        );

        let alt_h = key(KeyCode::Char('h'), KeyModifiers::ALT);
        assert_eq!(
            map_key_event(alt_h, Focus::Agent, false, true),
            KeyOutcome::Action(Action::FocusSidebar)
        );
        let alt_left = key(KeyCode::Left, KeyModifiers::ALT);
        assert_eq!(
            map_key_event(alt_left, Focus::Agent, false, true),
            KeyOutcome::Action(Action::FocusSidebar)
        );

        // Ctrl+l và Ctrl+Left/Right khi ở khung Agent phải đi thẳng vào PTY
        for ctrl_ev in [
            key(KeyCode::Char('l'), KeyModifiers::CONTROL),
            key(KeyCode::Left, KeyModifiers::CONTROL),
            key(KeyCode::Right, KeyModifiers::CONTROL),
        ] {
            assert!(matches!(
                map_key_event(ctrl_ev, Focus::Agent, false, true),
                KeyOutcome::ForwardToPty(_)
            ));
        }
    }

    #[test]
    fn copy_mode_uses_alt_v_and_alt_bracket_without_clashing_with_esc() {
        assert_eq!(
            map_key_event(
                key(KeyCode::Char('v'), KeyModifiers::ALT),
                Focus::Agent,
                false,
                true
            ),
            KeyOutcome::Action(Action::ToggleCopyMode)
        );
        assert_eq!(
            map_key_event(
                key(KeyCode::Char('['), KeyModifiers::ALT),
                Focus::Agent,
                false,
                true
            ),
            KeyOutcome::Action(Action::ToggleCopyMode)
        );
        // Phím Esc vẫn phải gửi nguyên vào PTY khi đang ở Agent
        assert!(matches!(
            map_key_event(
                key(KeyCode::Esc, KeyModifiers::NONE),
                Focus::Agent,
                false,
                true
            ),
            KeyOutcome::ForwardToPty(_)
        ));
    }

    #[test]
    fn ignores_release_events_and_routes_vietnamese_chars() {
        let mut release = key(KeyCode::Char('a'), KeyModifiers::NONE);
        release.kind = KeyEventKind::Release;
        assert_eq!(
            map_key_event(release, Focus::Agent, false, true),
            KeyOutcome::Ignore
        );

        let vn = key(KeyCode::Char('ế'), KeyModifiers::NONE);
        assert_eq!(
            map_key_event(vn, Focus::Sidebar, true, false),
            KeyOutcome::Action(Action::SearchInput(InputEdit::Char('ế')))
        );
        assert!(matches!(
            map_key_event(vn, Focus::Agent, false, true),
            KeyOutcome::ForwardToPty(_)
        ));
    }

    #[test]
    fn global_alt_shortcuts_work_from_both_panes() {
        for (ch, expected) in [
            ('x', Action::CloseSession),
            ('i', Action::ToggleComposer),
            ('e', Action::PickFiles),
            ('p', Action::PreviewClipboard),
            ('s', Action::ToggleScope),
            ('r', Action::RefreshAll),
        ] {
            assert_eq!(
                map_key_event(
                    key(KeyCode::Char(ch), KeyModifiers::ALT),
                    Focus::Agent,
                    false,
                    true
                ),
                KeyOutcome::Action(expected.clone())
            );
            assert_eq!(
                map_key_event(
                    key(KeyCode::Char(ch), KeyModifiers::ALT),
                    Focus::Sidebar,
                    true,
                    false
                ),
                KeyOutcome::Action(expected)
            );
        }
    }
}
