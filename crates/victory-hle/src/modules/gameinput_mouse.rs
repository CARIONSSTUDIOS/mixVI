//! macOS port: the mouse (`docs/plans/keyboard-mouse.md`, "Mouse look").
//! A child of `gameinput`, like `gameinput_keys.rs`: the motion to stick
//! maths and the accumulator are plain Rust with tests beside them, and the
//! host side (raw input, capture, the cursor) is `cfg(windows)`.
//!
//! The turn follows mouse **distance**, not speed: the motion accumulates
//! until the title takes a reading of the stand-in pad, and the stick is that
//! motion. At 2 to 4 fps a frame loses nothing, and a still mouse hands 0, so
//! nothing drifts.

/// Pixels of motion that are full stick deflection at sensitivity 1.0.
pub(super) const FULL: f32 = 60.0;

/// The motion the title has not read yet, and the numbers it becomes a stick
/// with.
#[derive(Clone, Copy, Debug)]
pub(super) struct Look {
    /// Pixels since the title last took a reading: screen axes, `y` down.
    x: f32,
    y: f32,
    sensitivity: f32,
    deadzone: f32,
}

impl Look {
    /// The mouse with `[input]`'s numbers; a dead zone of 1 or more would
    /// turn full deflection into more than full, so it is capped below that.
    pub(super) fn new(sensitivity: f32, deadzone: f32) -> Look {
        Look {
            x: 0.0,
            y: 0.0,
            sensitivity,
            deadzone: deadzone.clamp(0.0, 0.9),
        }
    }

    /// Adds motion in pixels: screen axes, `dy` down.
    pub(super) fn add(&mut self, dx: f32, dy: f32) {
        self.x += dx;
        self.y += dy;
    }

    /// The title took a reading of the stand-in pad: nothing is pending, and
    /// the next stick is the motion after this.
    pub(super) fn clear(&mut self) {
        self.x = 0.0;
        self.y = 0.0;
    }

    /// The right stick: the motion so far, as deflection.
    pub(super) fn stick(&self) -> (f32, f32) {
        stick(self.x, self.y, self.sensitivity, self.deadzone)
    }
}

/// Motion in pixels to a right-stick pair. `sensitivity`/`FULL` per pixel, the
/// pair scaled back together to length 1 at most so a diagonal is no faster
/// than a straight line, `dy` negated (screen down is stick down), and any
/// non-zero pair lifted past `deadzone` so the title's own stick dead zone
/// cannot swallow a slow move.
pub(super) fn stick(dx: f32, dy: f32, sensitivity: f32, deadzone: f32) -> (f32, f32) {
    let sensitivity = sensitivity.max(0.0);
    let x = (dx * sensitivity / FULL).clamp(-1.0, 1.0);
    let y = (-dy * sensitivity / FULL).clamp(-1.0, 1.0);
    lift(radial(x, y), deadzone)
}

/// `x, y` scaled to length 1 when they are longer.
fn radial(x: f32, y: f32) -> (f32, f32) {
    let length = x.hypot(y);
    if length > 1.0 {
        (x / length, y / length)
    } else {
        (x, y)
    }
}

/// A non-zero pair shorter than `deadzone` grown to it, its direction kept.
fn lift((x, y): (f32, f32), deadzone: f32) -> (f32, f32) {
    let length = x.hypot(y);
    if length == 0.0 || length >= deadzone || deadzone <= 0.0 {
        return (x, y);
    }
    let scale = deadzone / length;
    (x * scale, y * scale)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn length((x, y): (f32, f32)) -> f32 {
        x.hypot(y)
    }

    /// 60 px between two polls is full deflection at 1.0, so 30 px is half.
    #[test]
    fn thirty_pixels_is_half_a_stick() {
        assert_eq!(stick(30.0, 0.0, 1.0, 0.0), (0.5, 0.0));
        assert_eq!(stick(-15.0, 0.0, 1.0, 0.0), (-0.25, 0.0));
        // Sensitivity scales it, and 120 px cannot pass full.
        assert_eq!(stick(30.0, 0.0, 0.5, 0.0), (0.25, 0.0));
        assert_eq!(stick(120.0, 0.0, 1.0, 0.0), (1.0, 0.0));
    }

    /// A diagonal is no faster than a straight line: the pair is scaled back
    /// together.
    #[test]
    fn a_diagonal_is_length_one_at_most() {
        let (x, y) = stick(60.0, 60.0, 1.0, 0.0);
        assert!((x + y).abs() < 1e-6, "{x} {y}: equal and opposite");
        assert!((length((x, y)) - 1.0).abs() < 1e-6);
        // Not a square-per-axis cut: both axes keep their share.
        let (x, y) = stick(120.0, 60.0, 1.0, 0.0);
        assert!((length((x, y)) - 1.0).abs() < 1e-6);
        assert!(x > y);
    }

    #[test]
    fn no_motion_is_a_centred_stick() {
        assert_eq!(stick(0.0, 0.0, 1.0, 0.15), (0.0, 0.0));
        // Even with the dead-zone lift, zero stays zero.
        assert_eq!(stick(0.0, 0.0, 4.0, 0.9), (0.0, 0.0));
    }

    /// Screen down is stick down.
    #[test]
    fn the_mouse_going_down_pushes_the_stick_down() {
        assert_eq!(stick(0.0, 30.0, 1.0, 0.0), (0.0, -0.5));
        assert_eq!(stick(0.0, -30.0, 1.0, 0.0), (0.0, 0.5));
    }

    /// The title ignores small stick deflections; a slow mouse move is lifted
    /// past them, and 0 px is still 0.
    #[test]
    fn the_dead_zone_lift_keeps_a_slow_move_turning() {
        let (x, y) = stick(1.0, 0.0, 1.0, 0.15);
        assert!(x >= 0.15, "{x}");
        assert_eq!(y, 0.0);
        // Its direction is kept, at the dead zone's length.
        let (x, y) = stick(1.0, 1.0, 1.0, 0.15);
        assert!((length((x, y)) - 0.15).abs() < 1e-6);
        assert!(x > 0.0 && y < 0.0);
        assert_eq!(stick(0.0, 0.0, 1.0, 0.15), (0.0, 0.0));
        // A move already past the dead zone is left alone.
        assert_eq!(stick(30.0, 0.0, 1.0, 0.15), (0.5, 0.0));
        // Off: nothing is lifted, and less than 1 px stays small.
        assert_eq!(stick(1.0, 0.0, 1.0, 0.0), (1.0 / FULL, 0.0));
    }

    /// The accumulator: motion adds up until the title reads it.
    #[test]
    fn the_accumulator_adds_up_and_a_reading_spends_it() {
        let mut look = Look::new(1.0, 0.15);
        assert_eq!(look.stick(), (0.0, 0.0));
        look.add(30.0, 0.0);
        assert_eq!(look.stick(), (0.5, 0.0));
        // More polls before the reading add to the same motion.
        look.add(15.0, 0.0);
        assert_eq!(look.stick(), (0.75, 0.0));
        assert_eq!(look.stick(), (0.75, 0.0), "asking twice spends nothing");
        look.clear();
        assert_eq!(look.stick(), (0.0, 0.0));
        look.add(0.0, -30.0);
        assert_eq!(look.stick(), (0.0, 0.5), "clear leaves nothing behind");
    }
}
