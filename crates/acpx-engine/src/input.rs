//! Input handling for ACPX engine

use anyhow::Result;
use std::collections::VecDeque;
use winit::event::{ElementState, KeyEvent, MouseButton as WinitMouseButton, MouseScrollDelta, TouchPhase, WindowEvent};
use winit::keyboard::{KeyCode as WinitKeyCode, PhysicalKey};

/// Input event types
#[derive(Debug, Clone)]
pub enum InputEvent {
    KeyDown(KeyCode),
    KeyUp(KeyCode),
    MouseMove(f32, f32),
    MouseDown(MouseButton, f32, f32),
    MouseUp(MouseButton, f32, f32),
    TouchStart(u64, f32, f32),
    TouchMove(u64, f32, f32),
    TouchEnd(u64, f32, f32),
    Quit,
    Resize(u32, u32),
    FocusGained,
    FocusLost,
}

/// Mouse button type for internal use
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum MouseButton {
    Left,
    Right,
    Middle,
    Back,
    Forward,
    Other(u16),
}

impl From<WinitMouseButton> for MouseButton {
    fn from(button: WinitMouseButton) -> Self {
        match button {
            WinitMouseButton::Left => MouseButton::Left,
            WinitMouseButton::Right => MouseButton::Right,
            WinitMouseButton::Middle => MouseButton::Middle,
            WinitMouseButton::Back => MouseButton::Back,
            WinitMouseButton::Forward => MouseButton::Forward,
            WinitMouseButton::Other(n) => MouseButton::Other(n),
        }
    }
}

/// Key code wrapper
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct KeyCode(pub WinitKeyCode);

impl KeyCode {
    /// Check if this is the Escape key
    pub fn is_escape(&self) -> bool {
        matches!(self.0, WinitKeyCode::Escape)
    }
}

impl From<WinitKeyCode> for KeyCode {
    fn from(code: WinitKeyCode) -> Self {
        Self(code)
    }
}

/// Input manager
pub struct InputManager {
    events: VecDeque<InputEvent>,
    key_states: std::collections::HashMap<KeyCode, bool>,
    mouse_position: (f32, f32),
    mouse_buttons: std::collections::HashMap<MouseButton, bool>,
    touch_positions: std::collections::HashMap<u64, (f32, f32)>,
    /// Wheel motion accumulated since the previous frame. The native input
    /// pump fills `gms.z` the same way and `config_task` applies one step per
    /// frame while it is non-zero. X11 reports one wheel notch as a button
    /// press and a button release, both of which winit 0.30 turns into a
    /// `MouseWheel`, so per-event handling would double every notch.
    scroll_delta: (f32, f32),
}

impl InputManager {
    /// Create a new input manager
    pub fn new() -> Self {
        Self {
            events: VecDeque::new(),
            key_states: std::collections::HashMap::new(),
            mouse_position: (0.0, 0.0),
            mouse_buttons: std::collections::HashMap::new(),
            touch_positions: std::collections::HashMap::new(),
            scroll_delta: (0.0, 0.0),
        }
    }

    /// Process a window event
    pub fn process_event(&mut self, event: &WindowEvent) {
        match event {
            WindowEvent::KeyboardInput { event: KeyEvent { physical_key: PhysicalKey::Code(code), state, .. }, .. } => {
                let key_code = KeyCode(*code);
                let is_down = *state == ElementState::Pressed;
                let was_down = self.key_states.get(&key_code).copied().unwrap_or(false);

                if is_down && !was_down {
                    self.events.push_back(InputEvent::KeyDown(KeyCode(*code)));
                } else if !is_down && was_down {
                    self.events.push_back(InputEvent::KeyUp(KeyCode(*code)));
                }

                self.key_states.insert(key_code, is_down);
            }
            WindowEvent::CursorMoved { position, .. } => {
                let x = position.x as f32;
                let y = position.y as f32;
                self.mouse_position = (x, y);
                self.events.push_back(InputEvent::MouseMove(x, y));
            }
            WindowEvent::MouseInput { state, button, .. } => {
                let btn = (*button).into();
                let is_down = *state == ElementState::Pressed;
                let was_down = self.mouse_buttons.get(&btn).copied().unwrap_or(false);

                if is_down && !was_down {
                    self.events.push_back(InputEvent::MouseDown(btn, self.mouse_position.0, self.mouse_position.1));
                } else if !is_down && was_down {
                    self.events.push_back(InputEvent::MouseUp(btn, self.mouse_position.0, self.mouse_position.1));
                }

                self.mouse_buttons.insert(btn, is_down);
            }
            WindowEvent::MouseWheel { delta, .. } => {
                let (x, y) = match delta {
                    MouseScrollDelta::LineDelta(x, y) => (*x, *y),
                    MouseScrollDelta::PixelDelta(pos) => (pos.x as f32, pos.y as f32),
                };
                self.scroll_delta.0 += x;
                self.scroll_delta.1 += y;
            }
            WindowEvent::Touch(touch) => {
                let id = touch.id;
                let x = touch.location.x as f32;
                let y = touch.location.y as f32;

                match touch.phase {
                    TouchPhase::Started => {
                        self.touch_positions.insert(id, (x, y));
                        self.events.push_back(InputEvent::TouchStart(id, x, y));
                    }
                    TouchPhase::Moved => {
                        self.touch_positions.insert(id, (x, y));
                        self.events.push_back(InputEvent::TouchMove(id, x, y));
                    }
                    TouchPhase::Ended => {
                        self.touch_positions.remove(&id);
                        self.events.push_back(InputEvent::TouchEnd(id, x, y));
                    }
                    TouchPhase::Cancelled => {
                        self.touch_positions.remove(&id);
                        self.events.push_back(InputEvent::TouchEnd(id, x, y));
                    }
                }
            }
            WindowEvent::CloseRequested => {
                self.events.push_back(InputEvent::Quit);
            }
            WindowEvent::Resized(size) => {
                self.events.push_back(InputEvent::Resize(size.width, size.height));
            }
            WindowEvent::Focused(focused) => {
                if *focused {
                    self.events.push_back(InputEvent::FocusGained);
                } else {
                    self.events.push_back(InputEvent::FocusLost);
                }
            }
            _ => {}
        }
    }

    /// Poll for new events (call this each frame)
    pub fn poll_events(&mut self) {
        // Events are pushed via process_event
        // This method can be used for periodic updates if needed
    }

    /// Get the next event
    pub fn next_event(&mut self) -> Option<InputEvent> {
        self.events.pop_front()
    }

    /// Take the wheel delta accumulated since the previous frame. The engine
    /// consumes it once per update, which is how `gms.z` reaches
    /// `config_task`: one native 5-point step per frame while it is non-zero.
    pub fn take_scroll_delta(&mut self) -> (f32, f32) {
        std::mem::take(&mut self.scroll_delta)
    }

    /// Check if a key is currently pressed
    pub fn is_key_down(&self, code: KeyCode) -> bool {
        self.key_states.get(&code).copied().unwrap_or(false)
    }

    /// Check if a mouse button is currently pressed
    pub fn is_mouse_down(&self, button: MouseButton) -> bool {
        self.mouse_buttons.get(&button).copied().unwrap_or(false)
    }

    /// Get current mouse position
    pub fn mouse_position(&self) -> (f32, f32) {
        self.mouse_position
    }

    /// Get touch position
    pub fn touch_position(&self, id: u64) -> Option<(f32, f32)> {
        self.touch_positions.get(&id).copied()
    }

    /// Clear all events
    pub fn clear_events(&mut self) {
        self.events.clear();
    }
}

impl Default for InputManager {
    fn default() -> Self {
        Self::new()
    }
}