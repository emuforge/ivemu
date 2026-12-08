//! Intellivision hand controller input encoding.
//!
//! Each hand controller exposes an 8-bit active-low switch matrix read through the AY-3-8914 I/O
//! ports:
//! - Port A (`$01FE`): Right hand controller (Player 2)
//! - Port B (`$01FF`): Left hand controller (Player 1)
//!
//! Idle state is `0xFF` (all lines pulled high). Pressing a disc direction, side action button,
//! or keypad key grounds specific lines (active-low).
#![forbid(unsafe_code)]

use forge_state::{StateIo, Stateful};

/// 16-direction control disc positions, clockwise starting from South (Down).
///
/// The physical Intellivision disc encodes 16 positions in a 5-bit Gray code across bits 4..=0
/// so adjacent positions differ by only one bit.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Disc {
    /// Disc not pressed.
    #[default]
    Neutral,
    /// South / Down (`0x01`).
    S,
    /// South-Southeast (`0x11`).
    Sse,
    /// Southeast (`0x13`).
    Se,
    /// East-Southeast (`0x03`).
    Ese,
    /// East / Right (`0x02`).
    E,
    /// East-Northeast (`0x12`).
    Ene,
    /// Northeast (`0x16`).
    Ne,
    /// North-Northeast (`0x06`).
    Nne,
    /// North / Up (`0x04`).
    N,
    /// North-Northwest (`0x14`).
    Nnw,
    /// Northwest (`0x1C`).
    Nw,
    /// West-Northwest (`0x0C`).
    Wnw,
    /// West / Left (`0x08`).
    W,
    /// West-Southwest (`0x18`).
    Wsw,
    /// Southwest (`0x19`).
    Sw,
    /// South-Southwest (`0x09`).
    Ssw,
}

impl Disc {
    /// Returns the active-high (inverted) 5-bit mask for this disc direction.
    #[must_use]
    pub const fn mask(self) -> u8 {
        match self {
            Self::Neutral => 0x00,
            Self::S => 0x01,
            Self::Sse => 0x11,
            Self::Se => 0x13,
            Self::Ese => 0x03,
            Self::E => 0x02,
            Self::Ene => 0x12,
            Self::Ne => 0x16,
            Self::Nne => 0x06,
            Self::N => 0x04,
            Self::Nnw => 0x14,
            Self::Nw => 0x1C,
            Self::Wnw => 0x0C,
            Self::W => 0x08,
            Self::Wsw => 0x18,
            Self::Sw => 0x19,
            Self::Ssw => 0x09,
        }
    }

    /// Returns the EXEC 16-direction compass index (`0..=15`, counter-clockwise starting from
    /// East: `E=0`, `N=4`, `W=8`, `S=12`) passed in `R0` to `$035D` disc callbacks.
    #[must_use]
    pub const fn exec_dir(self) -> Option<u16> {
        match self {
            Self::Neutral => None,
            Self::E => Some(0),
            Self::Ene => Some(1),
            Self::Ne => Some(2),
            Self::Nne => Some(3),
            Self::N => Some(4),
            Self::Nnw => Some(5),
            Self::Nw => Some(6),
            Self::Wnw => Some(7),
            Self::W => Some(8),
            Self::Wsw => Some(9),
            Self::Sw => Some(10),
            Self::Ssw => Some(11),
            Self::S => Some(12),
            Self::Sse => Some(13),
            Self::Se => Some(14),
            Self::Ese => Some(15),
        }
    }

    /// Computes an 8-way disc direction from cardinal D-pad booleans.
    #[must_use]
    pub const fn from_dpad(up: bool, down: bool, left: bool, right: bool) -> Self {
        match (up && !down, down && !up, left && !right, right && !left) {
            (true, false, false, false) => Self::N,
            (true, false, false, true) => Self::Ne,
            (false, false, false, true) => Self::E,
            (false, true, false, true) => Self::Se,
            (false, true, false, false) => Self::S,
            (false, true, true, false) => Self::Sw,
            (false, false, true, false) => Self::W,
            (true, false, true, false) => Self::Nw,
            _ => Self::Neutral,
        }
    }

    /// Computes a 16-direction disc position from normalized analog stick axes (`x`, `y` in
    /// `[-1.0, 1.0]`, with `y > 0` pointing down).
    #[must_use]
    pub fn from_analog(x: f32, y: f32) -> Self {
        if x * x + y * y < 0.20 * 0.20 {
            return Self::Neutral;
        }
        // Angle clockwise from South (+y): atan2(x, y) is 0 at S, +pi/2 at E, +-pi at N, -pi/2 at W.
        let angle = x.atan2(y);
        let sector = ((angle.rem_euclid(std::f32::consts::TAU) + std::f32::consts::FRAC_PI_8 * 0.5)
            / (std::f32::consts::TAU / 16.0)) as u8
            & 15;
        match sector {
            0 => Self::S,
            1 => Self::Sse,
            2 => Self::Se,
            3 => Self::Ese,
            4 => Self::E,
            5 => Self::Ene,
            6 => Self::Ne,
            7 => Self::Nne,
            8 => Self::N,
            9 => Self::Nnw,
            10 => Self::Nw,
            11 => Self::Wnw,
            12 => Self::W,
            13 => Self::Wsw,
            14 => Self::Sw,
            _ => Self::Ssw,
        }
    }
}

/// Active-high keypad bitmasks (indexed 0..12: `1..=9`, `Clear`, `0`, `Enter`).
pub const KEYPAD_MASKS: [u8; 12] = [
    0x81, // 0: Key 1
    0x41, // 1: Key 2
    0x21, // 2: Key 3
    0x82, // 3: Key 4
    0x42, // 4: Key 5
    0x22, // 5: Key 6
    0x84, // 6: Key 7
    0x44, // 7: Key 8
    0x24, // 8: Key 9
    0x88, // 9: Clear
    0x48, // 10: Key 0
    0x28, // 11: Enter
];

/// Active-high side action button bitmasks.
pub const ACTION_TOP: u8 = 0xA0;
/// Active-high bottom-left side action button bitmask.
pub const ACTION_BOTTOM_LEFT: u8 = 0x60;
/// Active-high bottom-right side action button bitmask.
pub const ACTION_BOTTOM_RIGHT: u8 = 0xC0;

/// State of a single Intellivision hand controller.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Controller {
    /// 16-direction disc position.
    pub disc: Disc,
    /// Top side action button (both upper-left and upper-right are electrically wired together).
    pub action_top: bool,
    /// Bottom-left side action button.
    pub action_left: bool,
    /// Bottom-right side action button.
    pub action_right: bool,
    /// 12-key keypad bitmask (bit 0 = Key 1 .. bit 8 = Key 9, bit 9 = Clear, bit 10 = 0, bit 11 = Enter).
    pub keypad: u16,
}

impl Controller {
    /// Encodes the controller state into the raw active-low byte read from `$01FE`/`$01FF`.
    #[must_use]
    pub fn to_port_byte(self) -> u8 {
        let mut active: u8 = self.disc.mask();
        if self.action_top {
            active |= ACTION_TOP;
        }
        if self.action_left {
            active |= ACTION_BOTTOM_LEFT;
        }
        if self.action_right {
            active |= ACTION_BOTTOM_RIGHT;
        }
        for (i, &mask) in KEYPAD_MASKS.iter().enumerate() {
            if (self.keypad & (1 << i)) != 0 {
                active |= mask;
            }
        }
        !active
    }
}

/// Combined input for both Intellivision hand controllers.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Input {
    /// Left hand controller (Player 1, AY-3-8914 Port B `$01FF`).
    pub left: Controller,
    /// Right hand controller (Player 2, AY-3-8914 Port A `$01FE`).
    pub right: Controller,
}

impl Stateful for Controller {
    fn state(&mut self, io: &mut StateIo) {
        let mut d = self.disc.mask();
        d.state(io);
        if io.loading() {
            self.disc = match d {
                0x01 => Disc::S,
                0x11 => Disc::Sse,
                0x13 => Disc::Se,
                0x03 => Disc::Ese,
                0x02 => Disc::E,
                0x12 => Disc::Ene,
                0x16 => Disc::Ne,
                0x06 => Disc::Nne,
                0x04 => Disc::N,
                0x14 => Disc::Nnw,
                0x1C => Disc::Nw,
                0x0C => Disc::Wnw,
                0x08 => Disc::W,
                0x18 => Disc::Wsw,
                0x19 => Disc::Sw,
                0x09 => Disc::Ssw,
                _ => Disc::Neutral,
            };
        }
        self.action_top.state(io);
        self.action_left.state(io);
        self.action_right.state(io);
        self.keypad.state(io);
    }
}

impl Stateful for Input {
    fn state(&mut self, io: &mut StateIo) {
        self.left.state(io);
        self.right.state(io);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn adjacent_disc_directions_differ_by_exactly_one_bit() {
        let ring = [
            Disc::S,
            Disc::Sse,
            Disc::Se,
            Disc::Ese,
            Disc::E,
            Disc::Ene,
            Disc::Ne,
            Disc::Nne,
            Disc::N,
            Disc::Nnw,
            Disc::Nw,
            Disc::Wnw,
            Disc::W,
            Disc::Wsw,
            Disc::Sw,
            Disc::Ssw,
        ];
        for i in 0..ring.len() {
            let a = ring[i].mask();
            let b = ring[(i + 1) % ring.len()].mask();
            assert_eq!(
                (a ^ b).count_ones(),
                1,
                "between {:?} and {:?}",
                ring[i],
                ring[(i + 1) % 16]
            );
        }
    }

    #[test]
    fn idle_controller_reads_ff_and_key_1_reads_7e() {
        assert_eq!(Controller::default().to_port_byte(), 0xFF);
        let c = Controller { keypad: 1 << 0, ..Default::default() };
        assert_eq!(c.to_port_byte(), !0x81);
    }
}
