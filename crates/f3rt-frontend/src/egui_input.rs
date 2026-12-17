use std::ffi::{CStr, CString, c_char, c_int};
use std::ptr::NonNull;
use std::time::Instant;

use egui::{
    CursorIcon, Event as EguiEvent, ImeEvent, Key, Modifiers, MouseWheelUnit, OutputCommand,
    PlatformOutput, PointerButton, Pos2, RawInput, Rect, Vec2, ViewportId,
};
use sdl3_sys::everything::*;

use crate::sdl::{self, Event, Window};

const LETTER_KEYS: [Key; 26] = [
    Key::A,
    Key::B,
    Key::C,
    Key::D,
    Key::E,
    Key::F,
    Key::G,
    Key::H,
    Key::I,
    Key::J,
    Key::K,
    Key::L,
    Key::M,
    Key::N,
    Key::O,
    Key::P,
    Key::Q,
    Key::R,
    Key::S,
    Key::T,
    Key::U,
    Key::V,
    Key::W,
    Key::X,
    Key::Y,
    Key::Z,
];

const DIGIT_KEYS: [Key; 10] = [
    Key::Num0,
    Key::Num1,
    Key::Num2,
    Key::Num3,
    Key::Num4,
    Key::Num5,
    Key::Num6,
    Key::Num7,
    Key::Num8,
    Key::Num9,
];

const F_KEYS_LOW: [Key; 12] = [
    Key::F1,
    Key::F2,
    Key::F3,
    Key::F4,
    Key::F5,
    Key::F6,
    Key::F7,
    Key::F8,
    Key::F9,
    Key::F10,
    Key::F11,
    Key::F12,
];

const F_KEYS_HIGH: [Key; 12] = [
    Key::F13,
    Key::F14,
    Key::F15,
    Key::F16,
    Key::F17,
    Key::F18,
    Key::F19,
    Key::F20,
    Key::F21,
    Key::F22,
    Key::F23,
    Key::F24,
];

const KEYCODE_KEYS: &[(SDL_Keycode, Key)] = &[
    (SDLK_RETURN, Key::Enter),
    (SDLK_KP_ENTER, Key::Enter),
    (SDLK_RETURN2, Key::Enter),
    (SDLK_ESCAPE, Key::Escape),
    (SDLK_BACKSPACE, Key::Backspace),
    (SDLK_KP_BACKSPACE, Key::Backspace),
    (SDLK_TAB, Key::Tab),
    (SDLK_KP_TAB, Key::Tab),
    (SDLK_SPACE, Key::Space),
    (SDLK_KP_SPACE, Key::Space),
    (SDLK_DELETE, Key::Delete),
    (SDLK_INSERT, Key::Insert),
    (SDLK_HOME, Key::Home),
    (SDLK_END, Key::End),
    (SDLK_PAGEUP, Key::PageUp),
    (SDLK_PRIOR, Key::PageUp),
    (SDLK_PAGEDOWN, Key::PageDown),
    (SDLK_LEFT, Key::ArrowLeft),
    (SDLK_RIGHT, Key::ArrowRight),
    (SDLK_UP, Key::ArrowUp),
    (SDLK_DOWN, Key::ArrowDown),
    (SDLK_COMMA, Key::Comma),
    (SDLK_KP_COMMA, Key::Comma),
    (SDLK_PERIOD, Key::Period),
    (SDLK_KP_PERIOD, Key::Period),
    (SDLK_SLASH, Key::Slash),
    (SDLK_KP_DIVIDE, Key::Slash),
    (SDLK_MINUS, Key::Minus),
    (SDLK_KP_MINUS, Key::Minus),
    (SDLK_EQUALS, Key::Equals),
    (SDLK_KP_EQUALS, Key::Equals),
    (SDLK_PLUS, Key::Plus),
    (SDLK_KP_PLUS, Key::Plus),
    (SDLK_SEMICOLON, Key::Semicolon),
    (SDLK_APOSTROPHE, Key::Quote),
    (SDLK_DBLAPOSTROPHE, Key::Quote),
    (SDLK_LEFTBRACKET, Key::OpenBracket),
    (SDLK_RIGHTBRACKET, Key::CloseBracket),
    (SDLK_LEFTBRACE, Key::OpenCurlyBracket),
    (SDLK_RIGHTBRACE, Key::CloseCurlyBracket),
    (SDLK_BACKSLASH, Key::Backslash),
    (SDLK_PIPE, Key::Pipe),
    (SDLK_GRAVE, Key::Backtick),
    (SDLK_EXCLAIM, Key::Exclamationmark),
    (SDLK_QUESTION, Key::Questionmark),
    (SDLK_COLON, Key::Colon),
    (SDLK_KP_0, Key::Num0),
    (SDLK_KP_1, Key::Num1),
    (SDLK_KP_2, Key::Num2),
    (SDLK_KP_3, Key::Num3),
    (SDLK_KP_4, Key::Num4),
    (SDLK_KP_5, Key::Num5),
    (SDLK_KP_6, Key::Num6),
    (SDLK_KP_7, Key::Num7),
    (SDLK_KP_8, Key::Num8),
    (SDLK_KP_9, Key::Num9),
    (SDLK_AC_BACK, Key::BrowserBack),
];

const SCANCODE_KEYS: &[(SDL_Scancode, Key)] = &[
    (SDL_SCANCODE_RETURN, Key::Enter),
    (SDL_SCANCODE_KP_ENTER, Key::Enter),
    (SDL_SCANCODE_RETURN2, Key::Enter),
    (SDL_SCANCODE_ESCAPE, Key::Escape),
    (SDL_SCANCODE_BACKSPACE, Key::Backspace),
    (SDL_SCANCODE_KP_BACKSPACE, Key::Backspace),
    (SDL_SCANCODE_TAB, Key::Tab),
    (SDL_SCANCODE_KP_TAB, Key::Tab),
    (SDL_SCANCODE_SPACE, Key::Space),
    (SDL_SCANCODE_KP_SPACE, Key::Space),
    (SDL_SCANCODE_DELETE, Key::Delete),
    (SDL_SCANCODE_INSERT, Key::Insert),
    (SDL_SCANCODE_HOME, Key::Home),
    (SDL_SCANCODE_END, Key::End),
    (SDL_SCANCODE_PAGEUP, Key::PageUp),
    (SDL_SCANCODE_PRIOR, Key::PageUp),
    (SDL_SCANCODE_PAGEDOWN, Key::PageDown),
    (SDL_SCANCODE_LEFT, Key::ArrowLeft),
    (SDL_SCANCODE_RIGHT, Key::ArrowRight),
    (SDL_SCANCODE_UP, Key::ArrowUp),
    (SDL_SCANCODE_DOWN, Key::ArrowDown),
    (SDL_SCANCODE_COMMA, Key::Comma),
    (SDL_SCANCODE_KP_COMMA, Key::Comma),
    (SDL_SCANCODE_PERIOD, Key::Period),
    (SDL_SCANCODE_KP_PERIOD, Key::Period),
    (SDL_SCANCODE_SLASH, Key::Slash),
    (SDL_SCANCODE_KP_DIVIDE, Key::Slash),
    (SDL_SCANCODE_MINUS, Key::Minus),
    (SDL_SCANCODE_KP_MINUS, Key::Minus),
    (SDL_SCANCODE_EQUALS, Key::Equals),
    (SDL_SCANCODE_KP_EQUALS, Key::Equals),
    (SDL_SCANCODE_KP_PLUS, Key::Plus),
    (SDL_SCANCODE_SEMICOLON, Key::Semicolon),
    (SDL_SCANCODE_APOSTROPHE, Key::Quote),
    (SDL_SCANCODE_LEFTBRACKET, Key::OpenBracket),
    (SDL_SCANCODE_RIGHTBRACKET, Key::CloseBracket),
    (SDL_SCANCODE_NONUSHASH, Key::Backslash),
    (SDL_SCANCODE_BACKSLASH, Key::Backslash),
    (SDL_SCANCODE_GRAVE, Key::Backtick),
    (SDL_SCANCODE_KP_0, Key::Num0),
    (SDL_SCANCODE_KP_1, Key::Num1),
    (SDL_SCANCODE_KP_2, Key::Num2),
    (SDL_SCANCODE_KP_3, Key::Num3),
    (SDL_SCANCODE_KP_4, Key::Num4),
    (SDL_SCANCODE_KP_5, Key::Num5),
    (SDL_SCANCODE_KP_6, Key::Num6),
    (SDL_SCANCODE_KP_7, Key::Num7),
    (SDL_SCANCODE_KP_8, Key::Num8),
    (SDL_SCANCODE_KP_9, Key::Num9),
    (SDL_SCANCODE_AC_BACK, Key::BrowserBack),
];

pub(crate) struct Platform {
    window: Window,
    events: Vec<EguiEvent>,
    modifiers: Modifiers,
    focused: bool,
    pointer: Option<Pos2>,
    buttons_down: u8,
    ime_area: Option<(SDL_Rect, c_int)>,
    ime_composing: bool,
    cursor: Option<(CursorIcon, OwnedCursor)>,
    cursor_hidden: bool,
    start: Instant,
}

struct OwnedCursor(NonNull<SDL_Cursor>);

impl Drop for OwnedCursor {
    fn drop(&mut self) {
        // SAFETY: this is the only owner of the system cursor created by SDL_CreateSystemCursor.
        unsafe { SDL_DestroyCursor(self.0.as_ptr()) };
    }
}

impl Platform {
    pub(crate) fn new(window: Window) -> Self {
        let ptr = window.as_ptr();
        // SAFETY: the window is live on the main thread and SDL_GetModState has no arguments.
        let (focused, modifiers) = unsafe {
            let flags = SDL_GetWindowFlags(ptr);
            (
                flags.0 & SDL_WINDOW_INPUT_FOCUS.0 != 0,
                modifiers_from_sdl(SDL_GetModState()),
            )
        };
        Self {
            window,
            events: Vec::new(),
            modifiers,
            focused,
            pointer: None,
            buttons_down: 0,
            ime_area: None,
            ime_composing: false,
            cursor: None,
            cursor_hidden: false,
            start: Instant::now(),
        }
    }

    pub(crate) fn pixel_size(&self) -> Result<[u32; 2], String> {
        let size = self.window.pixel_size()?;
        Ok([size.width, size.height])
    }

    pub(crate) fn process_event(&mut self, event: &Event) {
        let raw = event.raw();
        // SAFETY: the event tag determines which payload field is active.
        let kind = SDL_EventType(unsafe { raw.r#type });
        match kind {
            SDL_EVENT_KEY_DOWN | SDL_EVENT_KEY_UP => {
                // SAFETY: key payload matches the key event tag.
                let key = unsafe { raw.key };
                self.modifiers = modifiers_from_sdl(key.r#mod);
                let logical = key_from_keycode(key.key).or_else(|| key_from_scancode(key.scancode));
                if let Some(logical) = logical {
                    let pressed = kind == SDL_EVENT_KEY_DOWN;
                    self.events.push(EguiEvent::Key {
                        key: logical,
                        physical_key: key_from_scancode(key.scancode),
                        pressed,
                        repeat: key.repeat,
                        modifiers: self.modifiers,
                    });
                    if pressed && !key.repeat && self.modifiers.command && !self.modifiers.alt {
                        match logical {
                            Key::C => self.events.push(EguiEvent::Copy),
                            Key::X => self.events.push(EguiEvent::Cut),
                            Key::V => {
                                if let Some(text) = read_clipboard() {
                                    self.events.push(EguiEvent::Paste(text));
                                }
                            }
                            _ => {}
                        }
                    }
                }
            }
            SDL_EVENT_TEXT_INPUT => {
                // SAFETY: text input payload matches the text input tag.
                let input = unsafe { raw.text };
                if let Some(text) = sdl_text(input.text) {
                    self.end_ime_composition();
                    if !text.is_empty() {
                        self.events.push(EguiEvent::Text(text));
                    }
                }
            }
            SDL_EVENT_TEXT_EDITING => {
                // SAFETY: text editing payload matches the text editing tag.
                let edit = unsafe { raw.edit };
                let text = sdl_text(edit.text).unwrap_or_default();
                if text.is_empty() {
                    self.end_ime_composition();
                } else {
                    if !self.ime_composing {
                        self.ime_composing = true;
                        self.events.push(EguiEvent::Ime(ImeEvent::Enabled));
                    }
                    self.events.push(EguiEvent::Ime(ImeEvent::Preedit(text)));
                }
            }
            SDL_EVENT_MOUSE_MOTION => {
                // SAFETY: motion payload matches the motion event tag.
                let motion = unsafe { raw.motion };
                let pos = Pos2::new(motion.x, motion.y);
                self.pointer = Some(pos);
                self.events.push(EguiEvent::PointerMoved(pos));
            }
            SDL_EVENT_MOUSE_BUTTON_DOWN | SDL_EVENT_MOUSE_BUTTON_UP => {
                // SAFETY: button payload matches the button event tag.
                let button_event = unsafe { raw.button };
                let Some(button) = pointer_button(button_event.button) else {
                    return;
                };
                let pos = Pos2::new(button_event.x, button_event.y);
                self.pointer = Some(pos);
                let mask = 1u8 << (button as u8);
                if button_event.down {
                    self.buttons_down |= mask;
                } else {
                    self.buttons_down &= !mask;
                }
                self.events.push(EguiEvent::PointerButton {
                    pos,
                    button,
                    pressed: button_event.down,
                    modifiers: self.modifiers,
                });
            }
            SDL_EVENT_MOUSE_WHEEL => {
                // SAFETY: wheel payload matches the wheel event tag.
                let wheel = unsafe { raw.wheel };
                let pos = Pos2::new(wheel.mouse_x, wheel.mouse_y);
                if pos.x.is_finite() && pos.y.is_finite() && self.pointer != Some(pos) {
                    self.pointer = Some(pos);
                    self.events.push(EguiEvent::PointerMoved(pos));
                }
                if wheel.x != 0.0 || wheel.y != 0.0 {
                    self.events.push(EguiEvent::MouseWheel {
                        unit: MouseWheelUnit::Line,
                        delta: Vec2::new(-wheel.x, wheel.y),
                        modifiers: self.modifiers,
                    });
                }
            }
            SDL_EVENT_WINDOW_MOUSE_LEAVE => {
                if self.buttons_down == 0 {
                    self.pointer = None;
                    self.events.push(EguiEvent::PointerGone);
                }
            }
            SDL_EVENT_WINDOW_FOCUS_GAINED => {
                self.focused = true;
                // SAFETY: SDL_GetModState has no arguments and runs on the main thread.
                self.modifiers = unsafe { modifiers_from_sdl(SDL_GetModState()) };
                self.events.push(EguiEvent::WindowFocused(true));
            }
            SDL_EVENT_WINDOW_FOCUS_LOST => {
                self.focused = false;
                self.modifiers = Modifiers::NONE;
                self.buttons_down = 0;
                self.pointer = None;
                self.end_ime_composition();
                self.stop_text_input();
                self.events.push(EguiEvent::WindowFocused(false));
            }
            _ => {}
        }
    }

    pub(crate) fn take_input(&mut self, size: [u32; 2]) -> RawInput {
        let ptr = self.window.as_ptr();
        // SAFETY: the window is live on the SDL video thread.
        let flags = unsafe { SDL_GetWindowFlags(ptr) };
        self.focused = flags.0 & SDL_WINDOW_INPUT_FOCUS.0 != 0;
        if self.pointer.is_none() && self.focused && flags.0 & SDL_WINDOW_MOUSE_FOCUS.0 != 0 {
            let (mut x, mut y) = (0.0f32, 0.0f32);
            // SAFETY: the window is focused and both output pointers are writable.
            unsafe { SDL_GetMouseState(&mut x, &mut y) };
            if x.is_finite() && y.is_finite() {
                let pos = Pos2::new(x, y);
                self.pointer = Some(pos);
                self.events.push(EguiEvent::PointerMoved(pos));
            }
        }

        let mut width: c_int = 0;
        let mut height: c_int = 0;
        // SAFETY: the window is live and both output pointers are writable.
        let have_window_size = unsafe { SDL_GetWindowSize(ptr, &mut width, &mut height) };
        // SAFETY: the window is live on the SDL video thread.
        let display_scale = unsafe { SDL_GetWindowDisplayScale(ptr) };
        let display_scale = if display_scale.is_finite() && display_scale > 0.0 {
            display_scale
        } else {
            1.0
        };
        let point_size = if have_window_size && width > 0 && height > 0 {
            Vec2::new(width as f32, height as f32)
        } else {
            Vec2::new(
                size[0] as f32 / display_scale,
                size[1] as f32 / display_scale,
            )
        };
        let ratio = size[0] as f32 / point_size.x;
        let pixels_per_point = if ratio.is_finite() && ratio > 0.0 {
            ratio
        } else {
            display_scale
        };
        let screen_rect = Rect::from_min_size(Pos2::new(0.0, 0.0), point_size);

        let mut input = RawInput {
            screen_rect: Some(screen_rect),
            time: Some(self.start.elapsed().as_secs_f64()),
            modifiers: self.modifiers,
            events: std::mem::take(&mut self.events),
            focused: self.focused,
            ..Default::default()
        };
        if let Some(viewport) = input.viewports.get_mut(&ViewportId::ROOT) {
            viewport.native_pixels_per_point = Some(pixels_per_point);
            viewport.inner_rect = Some(screen_rect);
            viewport.focused = Some(self.focused);
        }
        input
    }

    pub(crate) fn apply(&mut self, output: PlatformOutput) {
        for command in output.commands {
            if let OutputCommand::CopyText(text) = command {
                self.set_clipboard(&text);
            }
        }
        self.apply_cursor(output.cursor_icon);
        if self.focused {
            if let Some(ime) = output.ime {
                let rect = SDL_Rect {
                    x: round_i32(ime.rect.min.x),
                    y: round_i32(ime.rect.min.y),
                    w: round_i32(ime.rect.width()).max(1),
                    h: round_i32(ime.rect.height()).max(1),
                };
                let cursor = round_i32(ime.cursor_rect.min.x - ime.rect.min.x);
                if self.ime_area != Some((rect, cursor)) {
                    // SAFETY: the window is live and SDL borrows the rect for this call.
                    if unsafe { SDL_SetTextInputArea(self.window.as_ptr(), &rect, cursor) } {
                        self.ime_area = Some((rect, cursor));
                    } else {
                        eprintln!("f3rt: cannot set SDL text input area: {}", sdl::sdl_error());
                    }
                }
                self.start_text_input();
            } else {
                self.stop_text_input();
            }
        } else {
            self.stop_text_input();
        }
    }

    pub(crate) fn close(&mut self) {
        self.events.clear();
        self.modifiers = Modifiers::NONE;
        self.pointer = None;
        self.buttons_down = 0;
        self.ime_composing = false;
        self.stop_text_input();
        self.restore_cursor();
    }

    fn end_ime_composition(&mut self) {
        if self.ime_composing {
            self.ime_composing = false;
            self.events
                .push(EguiEvent::Ime(ImeEvent::Preedit(String::new())));
            self.events.push(EguiEvent::Ime(ImeEvent::Disabled));
        }
    }

    fn start_text_input(&mut self) {
        let ptr = self.window.as_ptr();
        // SAFETY: the window is live on the SDL video thread.
        if !unsafe { SDL_TextInputActive(ptr) } && !unsafe { SDL_StartTextInput(ptr) } {
            eprintln!("f3rt: cannot start SDL text input: {}", sdl::sdl_error());
        }
    }

    fn stop_text_input(&mut self) {
        self.ime_area = None;
        self.ime_composing = false;
        let ptr = self.window.as_ptr();
        // SAFETY: text input state can only be queried or changed on the video thread.
        unsafe {
            if SDL_TextInputActive(ptr) {
                let _ = SDL_ClearComposition(ptr);
                if !SDL_StopTextInput(ptr) {
                    eprintln!("f3rt: cannot stop SDL text input: {}", sdl::sdl_error());
                }
            }
        }
    }

    fn set_clipboard(&self, text: &str) {
        let Ok(text) = CString::new(text) else {
            return;
        };
        // SAFETY: text is NUL-terminated and SDL copies it during the call.
        if !unsafe { SDL_SetClipboardText(text.as_ptr()) } {
            eprintln!("f3rt: cannot set clipboard text: {}", sdl::sdl_error());
        }
    }

    fn apply_cursor(&mut self, icon: CursorIcon) {
        if icon == CursorIcon::None {
            self.hide_cursor();
            return;
        }
        let same = self
            .cursor
            .as_ref()
            .is_some_and(|(current, _)| *current == icon);
        if same {
            self.show_cursor();
            return;
        }
        let created = unsafe { SDL_CreateSystemCursor(system_cursor(icon)) };
        let Some(handle) = NonNull::new(created) else {
            eprintln!("f3rt: cannot create SDL cursor: {}", sdl::sdl_error());
            self.show_cursor();
            return;
        };
        let cursor = OwnedCursor(handle);
        // SAFETY: the cursor is live on the main thread and remains owned below.
        if !unsafe { SDL_SetCursor(cursor.0.as_ptr()) } {
            eprintln!("f3rt: cannot set SDL cursor: {}", sdl::sdl_error());
            return;
        }
        self.cursor = Some((icon, cursor));
        self.show_cursor();
    }

    fn show_cursor(&mut self) {
        if self.cursor_hidden {
            // SAFETY: cursor visibility is controlled on the SDL video thread.
            if unsafe { SDL_ShowCursor() } {
                self.cursor_hidden = false;
            } else {
                eprintln!("f3rt: cannot show SDL cursor: {}", sdl::sdl_error());
            }
        }
    }

    fn hide_cursor(&mut self) {
        if !self.cursor_hidden {
            // SAFETY: cursor visibility is controlled on the SDL video thread.
            if unsafe { SDL_HideCursor() } {
                self.cursor_hidden = true;
            } else {
                eprintln!("f3rt: cannot hide SDL cursor: {}", sdl::sdl_error());
            }
        }
    }

    fn restore_cursor(&mut self) {
        if let Some((_, cursor)) = self.cursor.take() {
            // SAFETY: the window is live; restore the default before freeing our cursor.
            unsafe { SDL_SetCursor(SDL_GetDefaultCursor()) };
            drop(cursor);
        }
        self.show_cursor();
    }
}

impl Drop for Platform {
    fn drop(&mut self) {
        self.close();
    }
}

fn modifiers_from_sdl(modifiers: SDL_Keymod) -> Modifiers {
    let alt = modifiers.0 & SDL_KMOD_ALT.0 != 0;
    let ctrl = modifiers.0 & SDL_KMOD_CTRL.0 != 0;
    let shift = modifiers.0 & SDL_KMOD_SHIFT.0 != 0;
    let gui = modifiers.0 & SDL_KMOD_GUI.0 != 0;
    if cfg!(target_os = "macos") {
        Modifiers {
            alt,
            ctrl,
            shift,
            mac_cmd: gui,
            command: gui,
        }
    } else {
        Modifiers {
            alt,
            ctrl,
            shift,
            mac_cmd: false,
            command: ctrl,
        }
    }
}

fn pointer_button(button: u8) -> Option<PointerButton> {
    match i32::from(button) {
        SDL_BUTTON_LEFT => Some(PointerButton::Primary),
        SDL_BUTTON_RIGHT => Some(PointerButton::Secondary),
        SDL_BUTTON_MIDDLE => Some(PointerButton::Middle),
        SDL_BUTTON_X1 => Some(PointerButton::Extra1),
        SDL_BUTTON_X2 => Some(PointerButton::Extra2),
        _ => None,
    }
}

fn system_cursor(icon: CursorIcon) -> SDL_SystemCursor {
    match icon {
        CursorIcon::None
        | CursorIcon::Default
        | CursorIcon::ContextMenu
        | CursorIcon::Help
        | CursorIcon::Alias
        | CursorIcon::Copy
        | CursorIcon::Grab
        | CursorIcon::Grabbing
        | CursorIcon::AllScroll
        | CursorIcon::ZoomIn
        | CursorIcon::ZoomOut => SDL_SYSTEM_CURSOR_DEFAULT,
        CursorIcon::PointingHand => SDL_SYSTEM_CURSOR_POINTER,
        CursorIcon::Progress => SDL_SYSTEM_CURSOR_PROGRESS,
        CursorIcon::Wait => SDL_SYSTEM_CURSOR_WAIT,
        CursorIcon::Cell | CursorIcon::Crosshair => SDL_SYSTEM_CURSOR_CROSSHAIR,
        CursorIcon::Text | CursorIcon::VerticalText => SDL_SYSTEM_CURSOR_TEXT,
        CursorIcon::Move => SDL_SYSTEM_CURSOR_MOVE,
        CursorIcon::NoDrop | CursorIcon::NotAllowed => SDL_SYSTEM_CURSOR_NOT_ALLOWED,
        CursorIcon::ResizeHorizontal | CursorIcon::ResizeColumn => SDL_SYSTEM_CURSOR_EW_RESIZE,
        CursorIcon::ResizeVertical | CursorIcon::ResizeRow => SDL_SYSTEM_CURSOR_NS_RESIZE,
        CursorIcon::ResizeNeSw => SDL_SYSTEM_CURSOR_NESW_RESIZE,
        CursorIcon::ResizeNwSe => SDL_SYSTEM_CURSOR_NWSE_RESIZE,
        CursorIcon::ResizeEast => SDL_SYSTEM_CURSOR_E_RESIZE,
        CursorIcon::ResizeSouthEast => SDL_SYSTEM_CURSOR_SE_RESIZE,
        CursorIcon::ResizeSouth => SDL_SYSTEM_CURSOR_S_RESIZE,
        CursorIcon::ResizeSouthWest => SDL_SYSTEM_CURSOR_SW_RESIZE,
        CursorIcon::ResizeWest => SDL_SYSTEM_CURSOR_W_RESIZE,
        CursorIcon::ResizeNorthWest => SDL_SYSTEM_CURSOR_NW_RESIZE,
        CursorIcon::ResizeNorth => SDL_SYSTEM_CURSOR_N_RESIZE,
        CursorIcon::ResizeNorthEast => SDL_SYSTEM_CURSOR_NE_RESIZE,
    }
}

fn key_from_keycode(key: SDL_Keycode) -> Option<Key> {
    let code = key.0;
    let letter = u32::from(b'a');
    if (letter..=u32::from(b'z')).contains(&code) {
        return LETTER_KEYS.get((code - letter) as usize).copied();
    }
    let digit = u32::from(b'0');
    if (digit..=u32::from(b'9')).contains(&code) {
        return DIGIT_KEYS.get((code - digit) as usize).copied();
    }
    if (SDLK_F1.0..=SDLK_F12.0).contains(&code) {
        return F_KEYS_LOW.get((code - SDLK_F1.0) as usize).copied();
    }
    if (SDLK_F13.0..=SDLK_F24.0).contains(&code) {
        return F_KEYS_HIGH.get((code - SDLK_F13.0) as usize).copied();
    }
    KEYCODE_KEYS
        .iter()
        .find_map(|(candidate, mapped)| (*candidate == key).then_some(*mapped))
}

fn key_from_scancode(scancode: SDL_Scancode) -> Option<Key> {
    let code = scancode.0;
    let letter = code - SDL_SCANCODE_A.0;
    if (0..LETTER_KEYS.len() as i32).contains(&letter) {
        return LETTER_KEYS.get(letter as usize).copied();
    }
    let digit = code - SDL_SCANCODE_1.0;
    if (0..9).contains(&digit) {
        return DIGIT_KEYS.get((digit + 1) as usize).copied();
    }
    if scancode == SDL_SCANCODE_0 {
        return Some(Key::Num0);
    }
    if (SDL_SCANCODE_F1.0..=SDL_SCANCODE_F12.0).contains(&code) {
        return F_KEYS_LOW.get((code - SDL_SCANCODE_F1.0) as usize).copied();
    }
    if (SDL_SCANCODE_F13.0..=SDL_SCANCODE_F24.0).contains(&code) {
        return F_KEYS_HIGH
            .get((code - SDL_SCANCODE_F13.0) as usize)
            .copied();
    }
    SCANCODE_KEYS
        .iter()
        .find_map(|(candidate, mapped)| (*candidate == scancode).then_some(*mapped))
}

fn sdl_text(text: *const c_char) -> Option<String> {
    if text.is_null() {
        return None;
    }
    // SAFETY: SDL owns a NUL-terminated string for the lifetime of the event.
    let text = unsafe { CStr::from_ptr(text) };
    Some(text.to_string_lossy().into_owned())
}

fn read_clipboard() -> Option<String> {
    // SAFETY: clipboard access runs on the main thread. The returned string is owned
    // by SDL and released with SDL_free.
    unsafe {
        if !SDL_HasClipboardText() {
            return None;
        }
        let text = SDL_GetClipboardText();
        if text.is_null() {
            return None;
        }
        let value = CStr::from_ptr(text).to_string_lossy().into_owned();
        SDL_free(text.cast());
        (!value.is_empty()).then_some(value)
    }
}

fn round_i32(value: f32) -> i32 {
    if value.is_finite() {
        value.round() as i32
    } else {
        0
    }
}
