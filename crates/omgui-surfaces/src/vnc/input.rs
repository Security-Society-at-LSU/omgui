use crate::vnc::keysym::{self, MODIFIERS};
use omgui_util_api::error::{Errc, Result, fail};
use omgui_base_api::surface::{Input, Modifiers, MouseButton};

const WHEEL_UP: u8 = 1 << 3;
const WHEEL_DOWN: u8 = 1 << 4;
const WHEEL_LEFT: u8 = 1 << 5;
const WHEEL_RIGHT: u8 = 1 << 6;

#[derive(Debug, Default)]
pub(crate) struct InputState {
    buttons: u8,
    held: [bool; MODIFIERS.len()],
    scroll_x: f32,
    scroll_y: f32,
}

fn key_event(buf: &mut Vec<u8>, down: bool, sym: u32) {
    buf.extend([4, u8::from(down), 0, 0].into_iter().chain(sym.to_be_bytes()));
}

impl InputState {
    pub fn encode(&mut self, input: &Input, width: u32, height: u32, scroll_step: f32, buf: &mut Vec<u8>) -> Result<()> {
        let Modifiers { shift, ctrl, alt, meta } = match input {
            Input::MouseButton { modifiers, .. } | Input::Scroll { modifiers, .. } => *modifiers,
            Input::Key { key, modifiers, pressed, .. } => {
                if let Some(i) = MODIFIERS.iter().position(|(name, _, _)| *name == key) {
                    self.held[i] = *pressed;
                    Modifiers::default()
                } else {
                    *modifiers
                }
            }
            _ => Modifiers::default(),
        };
        let extra = [shift, ctrl, alt, meta].into_iter().zip(self.held).zip(MODIFIERS.iter())
            .filter_map(|((wanted, held), &(_, sym, _))| (wanted && !held).then_some(sym));
        for sym in extra.clone() {
            key_event(buf, true, sym);
        }
        let pointer = |mask, x, y| {
            let [xh, xl] = coordinate(x, width).to_be_bytes();
            let [yh, yl] = coordinate(y, height).to_be_bytes();
            [5, mask, xh, xl, yh, yl]
        };
        match input {
            Input::MouseMove { x, y } => buf.extend(pointer(self.buttons, *x, *y)),
            Input::MouseButton { x, y, button, pressed, .. } => {
                let bit = match button {
                    MouseButton::Left => 1,
                    MouseButton::Middle => 1 << 1,
                    MouseButton::Right => 1 << 2,
                    MouseButton::Back => 1 << 7,
                    MouseButton::Forward => return fail(Errc::Unsupported, "RFB pointer events have no forward button"),
                };
                if *pressed { self.buttons |= bit } else { self.buttons &= !bit }
                buf.extend(pointer(self.buttons, *x, *y));
            }
            Input::Scroll { x, y, dx, dy, .. } => {
                let release = pointer(self.buttons, *x, *y);
                buf.extend(release);
                let mut wheel = |clicks: i32, positive: u8, negative: u8| {
                    let bit = if clicks > 0 { positive } else { negative };
                    let press = pointer(self.buttons | bit, *x, *y);
                    for _ in 0..clicks.unsigned_abs() {
                        buf.extend(press);
                        buf.extend(release);
                    }
                };
                wheel(take_clicks(&mut self.scroll_y, *dy, scroll_step), WHEEL_DOWN, WHEEL_UP);
                wheel(take_clicks(&mut self.scroll_x, *dx, scroll_step), WHEEL_RIGHT, WHEEL_LEFT);
            }
            Input::Key { key, code, pressed, .. } => {
                let no_key = || omgui_util_api::error::err(Errc::Unsupported, format!("no X11 keysym for key {key:?}"));
                let sym = keysym::keysym(key, code).ok_or_else(no_key)?;
                key_event(buf, *pressed, sym);
            }
            Input::Text { text } => {
                let mut chars = text.chars().peekable();
                while let Some(c) = chars.next() {
                    if c == '\r' && chars.peek() == Some(&'\n') {
                        continue;
                    }
                    let sym = keysym::char_keysym(c).ok_or_else(|| omgui_util_api::error::err(Errc::Unsupported, format!("no X11 keysym for key {c:?}")))?;
                    key_event(buf, true, sym);
                    key_event(buf, false, sym);
                }
            }
            Input::Resize { .. } => {}
        }
        for sym in extra.rev() {
            key_event(buf, false, sym);
        }
        Ok(())
    }
}

fn coordinate(v: f32, size: u32) -> u16 {
    let max = size.saturating_sub(1).min(u32::from(u16::MAX)) as f32;
    v.clamp(0.0, max) as u16
}

fn take_clicks(acc: &mut f32, delta: f32, step: f32) -> i32 {
    if !delta.is_finite() || step <= 0.0 {
        return 0;
    }
    *acc += delta;
    let clicks = (*acc / step).trunc();
    *acc -= clicks * step;
    clicks as i32
}

#[cfg(test)]
mod tests;

