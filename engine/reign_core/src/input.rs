//! Per-tick input snapshots and press buffering.
//!
//! The simulation only ever sees an [`InputFrame`] per tick. Devices are
//! mapped to frames outside the simulation, which is also what a replay file
//! or a rollback peer sends.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u16)]
pub enum Button {
    Left = 1 << 0,
    Right = 1 << 1,
    Up = 1 << 2,
    Down = 1 << 3,
    Jump = 1 << 4,
    Attack = 1 << 5,
    Dash = 1 << 6,
    Parry = 1 << 7,
    Ex = 1 << 8,
    Relics = 1 << 9,
    /// More buttons for games that need more actions.
    Aux1 = 1 << 10,
    Aux2 = 1 << 11,
    Aux3 = 1 << 12,
}

impl Button {
    pub const ALL: [Button; 13] = [
        Button::Left,
        Button::Right,
        Button::Up,
        Button::Down,
        Button::Jump,
        Button::Attack,
        Button::Dash,
        Button::Parry,
        Button::Ex,
        Button::Relics,
        Button::Aux1,
        Button::Aux2,
        Button::Aux3,
    ];
}

/// Where the pointer is on the game's UI this tick, as the host found it.
///
/// Layout depends on the window's size, which isn't game state, so the
/// host (the game window, the editor, `--simulate`) hit-tests the UI and
/// sends what it found: which element the pointer is over, where inside it,
/// and whether the button is down. A replay or a peer with another window
/// size then sees exactly the same clicks.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Pointer {
    /// The UI element under the pointer (or the one held since the press),
    /// as its object index plus one; 0 for none.
    pub target: u16,
    /// Where in the element, from its left and top edges, in
    /// [`Pointer::SPAN`]ths of its width and height (clamped to the edges).
    pub at: [u16; 2],
    /// The pointer's main button is held.
    pub down: bool,
}

impl Pointer {
    /// The far edge of an element in [`Pointer::at`].
    pub const SPAN: u16 = 10_000;

    /// Over the object with index `index`, at `at`.
    pub fn over(index: u32, at: [u16; 2], down: bool) -> Self {
        let target = u16::try_from(index + 1).unwrap_or(0);
        Pointer { target, at: at.map(|v| v.min(Self::SPAN)), down }
    }

    /// The index of the object it's over, if any.
    pub fn index(self) -> Option<u32> {
        (self.target > 0).then(|| u32::from(self.target) - 1)
    }
}

/// Buttons held during one simulation tick, how far the mouse moved, and
/// the UI [`Pointer`].
///
/// `look` is the raw mouse motion since the last frame (device counts, y
/// down), so a look camera replays and rolls back like the buttons do.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct InputFrame {
    buttons: u16,
    look: [i16; 2],
    pointer: Pointer,
}

impl InputFrame {
    pub const fn from_bits(bits: u16) -> Self {
        InputFrame {
            buttons: bits,
            look: [0, 0],
            pointer: Pointer { target: 0, at: [0, 0], down: false },
        }
    }

    /// The UI pointer this tick.
    pub fn pointer(self) -> Pointer {
        self.pointer
    }

    pub fn set_pointer(&mut self, pointer: Pointer) {
        self.pointer = pointer;
    }

    /// The buttons alone.
    pub const fn bits(self) -> u16 {
        self.buttons
    }

    /// Buttons, look and pointer in one number, for netcode and replay
    /// files.
    pub const fn pack(self) -> u128 {
        let p = self.pointer;
        self.buttons as u128
            | ((self.look[0] as u16 as u128) << 16)
            | ((self.look[1] as u16 as u128) << 32)
            | ((p.target as u128) << 48)
            | ((p.at[0] as u128) << 64)
            | ((p.at[1] as u128) << 80)
            | ((p.down as u128) << 96)
    }

    /// The inverse of [`InputFrame::pack`].
    pub const fn unpack(packed: u128) -> Self {
        InputFrame {
            buttons: packed as u16,
            look: [(packed >> 16) as u16 as i16, (packed >> 32) as u16 as i16],
            pointer: Pointer {
                target: (packed >> 48) as u16,
                at: [(packed >> 64) as u16, (packed >> 80) as u16],
                down: (packed >> 96) & 1 == 1,
            },
        }
    }

    pub fn held(self, button: Button) -> bool {
        self.buttons & button as u16 != 0
    }

    pub fn set(&mut self, button: Button, down: bool) {
        if down {
            self.buttons |= button as u16;
        } else {
            self.buttons &= !(button as u16);
        }
    }

    /// Mouse motion this tick: x right, y down.
    pub fn look(self) -> (i32, i32) {
        (self.look[0] as i32, self.look[1] as i32)
    }

    /// Sets the mouse motion, clamped to what a frame can carry.
    pub fn set_look(&mut self, dx: i32, dy: i32) {
        let clamp = |v: i32| v.clamp(i16::MIN as i32, i16::MAX as i32) as i16;
        self.look = [clamp(dx), clamp(dy)];
    }

    /// -1, 0 or 1 from Left/Right; pressing both cancels out.
    pub fn axis_x(self) -> i32 {
        self.held(Button::Right) as i32 - self.held(Button::Left) as i32
    }
}

/// Remembers recent presses so an input slightly before it is legal still
/// lands (jump buffering, combo buffering into cancel windows).
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct InputBuffer {
    current: InputFrame,
    previous: InputFrame,
    /// Ticks since each button was last pressed, indexed like `Button::ALL`.
    since_press: [u16; Button::ALL.len()],
}

impl Default for InputBuffer {
    fn default() -> Self {
        // Nothing has been pressed yet, so nothing is buffered.
        InputBuffer {
            current: InputFrame::default(),
            previous: InputFrame::default(),
            since_press: [u16::MAX; Button::ALL.len()],
        }
    }
}

impl InputBuffer {
    pub fn push(&mut self, frame: InputFrame) {
        self.previous = self.current;
        self.current = frame;
        for (i, button) in Button::ALL.iter().enumerate() {
            if self.just_pressed(*button) {
                self.since_press[i] = 0;
            } else {
                self.since_press[i] = self.since_press[i].saturating_add(1);
            }
        }
    }

    pub fn frame(&self) -> InputFrame {
        self.current
    }

    pub fn just_pressed(&self, button: Button) -> bool {
        self.current.held(button) && !self.previous.held(button)
    }

    /// True if `button` was pressed within the last `window` ticks and not yet
    /// consumed. A window of 0 means this tick only.
    pub fn buffered(&self, button: Button, window: u16) -> bool {
        self.since_press[Self::index(button)] <= window
    }

    /// Marks a buffered press as used so one press triggers one action.
    pub fn consume(&mut self, button: Button) {
        self.since_press[Self::index(button)] = u16::MAX;
    }

    fn index(button: Button) -> usize {
        (button as u16).trailing_zeros() as usize
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(buttons: &[Button]) -> InputFrame {
        let mut f = InputFrame::default();
        for b in buttons {
            f.set(*b, true);
        }
        f
    }

    #[test]
    fn pack_round_trips_buttons_and_look() {
        let mut f = frame(&[Button::Jump, Button::Relics]);
        f.set_look(-300, 70_000);
        f.set_pointer(Pointer::over(41, [9_999, 20_000], true));
        assert_eq!(f.look(), (-300, i16::MAX as i32));
        assert_eq!(f.pointer().index(), Some(41));
        assert_eq!(f.pointer().at, [9_999, Pointer::SPAN]);
        assert_eq!(InputFrame::unpack(f.pack()), f);
        assert_eq!(InputFrame::unpack(f.pack()).bits(), f.bits());
    }

    #[test]
    fn early_press_is_buffered_then_consumed() {
        let mut buf = InputBuffer::default();
        buf.push(InputFrame::default());
        buf.push(frame(&[Button::Jump]));
        buf.push(frame(&[Button::Jump]));
        buf.push(InputFrame::default());
        assert!(buf.buffered(Button::Jump, 2));
        assert!(!buf.buffered(Button::Jump, 1));
        buf.consume(Button::Jump);
        assert!(!buf.buffered(Button::Jump, 10));
    }

    #[test]
    fn fresh_buffer_holds_no_presses() {
        let mut buf = InputBuffer::default();
        buf.push(InputFrame::default());
        assert!(!buf.buffered(Button::Jump, 10));
    }

    #[test]
    fn opposite_directions_cancel() {
        assert_eq!(frame(&[Button::Left, Button::Right]).axis_x(), 0);
        assert_eq!(frame(&[Button::Left]).axis_x(), -1);
    }
}
