//! macOS port: `MIX_INPUT_SCRIPT=<file>`, a virtual controller whose state
//! follows a timeline file, so that a benchmark moves the player the same way
//! every run. A child of `gameinput`, so that file keeps its upstream shape;
//! the rules here are plain Rust and the frame count comes from the caller.
//!
//! From its first line to its end the script's pad is the title's pad and
//! nothing else: the four XInput slots read empty, the keyboard's stand-in pad
//! is the script's, and the keys the user holds, the mouse's look,
//! `MIX_KEYS` and the pointer are all their own — the window does not
//! capture or clip the mouse while a route runs, so a hand left on the desk
//! cannot disturb a benchmark and the Mac stays usable. A route whose last line
//! is behind us is spent (`Runner::running`) and the user's input comes back.
//!
//! ## The file
//!
//! One action a line, `#` starts a comment:
//!
//! ```text
//! clock game
//! 12.0 A press 0.2
//! 20.0 LX 0.0
//! 20.0 LY 1.0 8.0
//! 30.0 RX 0.5 2.0
//! ```
//!
//! - The first column is the time in the chosen clock. The second names a
//!   control: `A B X Y MENU VIEW UP DOWN LEFT RIGHT LB RB LS RS` (buttons; the
//!   four arrows are the d-pad), `LX LY RX RY` (sticks, -1 to 1, up and right
//!   positive) and `LT RT` (triggers, 0 to 1).
//! - A button takes `press` (down for the hold: 0.2 s, or 4 frames under the
//!   frame clock), `down`, `up`, or a number of its own for the press's length:
//!   `12.0 A 0.5`. A `down` lasts until the next `up` for that button.
//! - A stick or a trigger takes its value and, optionally, how long to hold
//!   it: `20.0 LY 1.0 8.0` walks forward for 8 s, then shows what was there
//!   before. Without a length the value stays until the next line for that
//!   control, or the end of the run.
//! - Of the holds running on one control the one that started last shows; when
//!   it ends, a hold still running under it shows again (so a short push
//!   inside a long one works). Buttons that are down add up.
//!
//! The times and lengths of a line are in the clock's unit (seconds, or
//! frames under `clock frame`).
//!
//! ## The clock
//!
//! `clock game` (the default), `clock input` or `clock frame`, before the
//! first action.
//!
//! - `game`: seconds of the title's own timestep, `min(real frame time, its
//!   clamp)` summed over the frames presented; the clamp is
//!   `MIX_TIME_STEP_MAX`'s (0.25 s in the mixVI profile) and 1/15 s
//!   without it, the title's own (`mix_loader`'s `time_step`). A frame's
//!   movement is the speed times that step, so this is the clock a route keeps
//!   its distance under whatever the frame rate: at 4 fps a route of 30 game
//!   seconds takes 30 s, at 2.5 fps 60 s, and the player goes as far both
//!   times. It also waits while no frame is presented, so a loaded scene holds
//!   the route rather than letting it run on (a run that never moves again
//!   keeps the route where it was, which is the sign of the stall).
//! - `input`: seconds after the game's input came up, the clock `MIX_KEYS`
//!   counts in, so the two can be written against one another. The same
//!   distance only at the same frame rate: at 4 fps and 8 fps the same route
//!   covers twice as much game time in the second run.
//! - `frame`: one tick per frame presented: the same input in every frame, so
//!   a route of N frames runs in N frames every time. Since the step per frame
//!   is the clamped frame time, the distance is the same only while that step
//!   is, which it is not across frame rates (equal only below the clamp, or
//!   above it for every frame).
//!
//! `game` is what a route should use: it is the only one of the three that
//! both covers the same distance and finishes the same number of game seconds
//! whatever the frame rate.

use super::{
    A, B, DOWN, LEFT, LEFT_SHOULDER, LEFT_STICK, MENU, PadState, RIGHT, RIGHT_SHOULDER,
    RIGHT_STICK, UP, VIEW, X, Y,
};

/// The switch; unset, nothing here runs.
pub(super) const SWITCH: &str = "MIX_INPUT_SCRIPT";

/// A press holds this long when its line does not say (seconds of the clock).
const HOLD: f64 = 0.2;
/// The same under the frame clock: frames.
const HOLD_FRAMES: f64 = 4.0;
/// Where a trigger counts as pressed. Above it a trigger's span is a press the
/// title has to see, and one per frame is enough; below it the span is analog
/// and nothing waits for it (a recorded walk writes a press as `1.00` and its
/// release as `0.00`).
const TRIGGER_PRESSED: f32 = 0.5;

/// What a line's time means.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum Clock {
    /// Seconds of the title's own timestep.
    #[default]
    Game,
    /// Seconds since the game's input came up (what `MIX_KEYS` counts).
    Input,
    /// Frames presented.
    Frame,
}

impl Clock {
    fn parse(name: &str) -> Option<Clock> {
        Some(match name.to_ascii_lowercase().as_str() {
            "game" => Clock::Game,
            "input" => Clock::Input,
            "frame" | "frames" => Clock::Frame,
            _ => return None,
        })
    }

    /// What the log calls it.
    fn name(self) -> &'static str {
        match self {
            Clock::Game => "game",
            Clock::Input => "input",
            Clock::Frame => "frame",
        }
    }
}

/// The sticks and triggers the script moves.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Axis {
    LeftX,
    LeftY,
    RightX,
    RightY,
    LeftTrigger,
    RightTrigger,
}

const AXES: usize = 6;

impl Axis {
    fn index(self) -> usize {
        match self {
            Axis::LeftX => 0,
            Axis::LeftY => 1,
            Axis::RightX => 2,
            Axis::RightY => 3,
            Axis::LeftTrigger => 4,
            Axis::RightTrigger => 5,
        }
    }

    fn trigger(self) -> bool {
        matches!(self, Axis::LeftTrigger | Axis::RightTrigger)
    }
}

/// A button (by its bit) or an axis.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Field {
    Button(u32),
    Axis(Axis),
}

/// The control names of the file.
fn control(name: &str) -> Option<Field> {
    Some(match name.to_ascii_lowercase().as_str() {
        "a" => Field::Button(A),
        "b" => Field::Button(B),
        "x" => Field::Button(X),
        "y" => Field::Button(Y),
        "menu" | "start" => Field::Button(MENU),
        "view" | "back" => Field::Button(VIEW),
        "up" | "dpadup" => Field::Button(UP),
        "down" | "dpaddown" => Field::Button(DOWN),
        "left" | "dpadleft" => Field::Button(LEFT),
        "right" | "dpadright" => Field::Button(RIGHT),
        "lb" | "leftshoulder" => Field::Button(LEFT_SHOULDER),
        "rb" | "rightshoulder" => Field::Button(RIGHT_SHOULDER),
        "ls" | "leftstick" => Field::Button(LEFT_STICK),
        "rs" | "rightstick" => Field::Button(RIGHT_STICK),
        "lx" => Field::Axis(Axis::LeftX),
        "ly" => Field::Axis(Axis::LeftY),
        "rx" => Field::Axis(Axis::RightX),
        "ry" => Field::Axis(Axis::RightY),
        "lt" => Field::Axis(Axis::LeftTrigger),
        "rt" => Field::Axis(Axis::RightTrigger),
        _ => return None,
    })
}

/// What one line does.
#[derive(Clone, Debug, PartialEq)]
enum How {
    /// Down for a hold: the line's own, or the clock's default.
    Press(Option<f64>),
    /// Down until its `up`.
    Down,
    /// Ends the press or the `down` before it.
    Up,
    /// A stick or trigger's value, held for the line's length if it says one.
    Hold(f32, Option<f64>),
}

/// One line of the file before `down`/`up` are joined.
type Entry = (f64, Field, How, String);

/// One action in the timeline: what a control shows from `start` to `end`.
#[derive(Clone, Debug, PartialEq)]
struct Span {
    start: f64,
    /// `INFINITY` while nothing ends it.
    end: f64,
    field: Field,
    value: f32,
    /// The line as written, for the log.
    text: String,
    /// Which span this is: of two that start together, the later one shows.
    order: usize,
}

/// A parsed timeline.
#[derive(Clone, Debug)]
pub(super) struct Script {
    clock: Clock,
    spans: Vec<Span>,
    /// The spans by start, for the log.
    queue: Vec<usize>,
    /// Every moment a button starts or ends and every moment a trigger crosses
    /// its press threshold, earliest first and without repeats: the changes the
    /// title must not miss. Analog sticks are deliberately not here - they
    /// change faster than any frame rate (99% of a recorded walk) and queueing
    /// them stalls the route behind the clock.
    digital: Vec<f64>,
    /// The last moment a span starts or ends.
    longest: f64,
}

/// A length of time or of a hold, in the clock's unit.
fn duration(text: &str) -> Result<f64, String> {
    match text.parse::<f64>() {
        Ok(value) if value.is_finite() && value > 0.0 => Ok(value),
        _ => Err(format!("{text} is not a length of time")),
    }
}

/// A line's words after the control (the value and what follows it).
fn how(words: &[&str], field: Field) -> Result<How, String> {
    let (value, rest) = words.split_first().ok_or("no value")?;
    let unused = |rest: &[&str]| match rest.first() {
        Some(extra) => Err(format!("{extra} after the value")),
        None => Ok(()),
    };
    match field {
        Field::Button(_) => match value.to_ascii_lowercase().as_str() {
            "press" => match rest.split_first() {
                Some((hold, more)) => {
                    unused(more)?;
                    Ok(How::Press(Some(duration(hold)?)))
                }
                None => Ok(How::Press(None)),
            },
            "down" => {
                unused(rest)?;
                Ok(How::Down)
            }
            "up" => {
                unused(rest)?;
                Ok(How::Up)
            }
            _ => match duration(value) {
                Ok(hold) => {
                    unused(rest)?;
                    Ok(How::Press(Some(hold)))
                }
                Err(_) => Err(format!(
                    "{value} is not press, down, up or a length of time"
                )),
            },
        },
        Field::Axis(axis) => {
            let value = match value.parse::<f32>() {
                Ok(value) if value.is_finite() => value,
                _ => return Err(format!("{value} is not a number")),
            };
            let limit = if axis.trigger() {
                (0.0, 1.0)
            } else {
                (-1.0, 1.0)
            };
            if value < limit.0 || value > limit.1 {
                return Err(format!(
                    "{value} is outside {} to {} for this control",
                    limit.0, limit.1
                ));
            }
            match rest.split_first() {
                Some((hold, more)) => {
                    unused(more)?;
                    Ok(How::Hold(value, Some(duration(hold)?)))
                }
                None => Ok(How::Hold(value, None)),
            }
        }
    }
}

/// One line: the clock's name, or an action.
enum Line {
    Clock(Clock),
    Action { at: f64, field: Field, how: How },
}

fn parse_line(text: &str) -> Result<Line, String> {
    let words: Vec<&str> = text.split_whitespace().collect();
    let (first, rest) = words.split_first().ok_or("an empty line")?;
    if first.eq_ignore_ascii_case("clock") {
        let (name, rest) = rest.split_first().ok_or("a clock with no name")?;
        let clock = Clock::parse(name)
            .ok_or_else(|| format!("{name} is not a clock (game, input, frame)"))?;
        match rest.first() {
            Some(extra) => Err(format!("{extra} after the clock")),
            None => Ok(Line::Clock(clock)),
        }
    } else {
        let at = match first.parse::<f64>() {
            Ok(at) if at.is_finite() && at >= 0.0 => at,
            _ => return Err(format!("{first} is not a time")),
        };
        let (name, rest) = rest
            .split_first()
            .ok_or("a time with no control after it")?;
        let field = control(name).ok_or_else(|| format!("{name} is not a control"))?;
        Ok(Line::Action {
            at,
            field,
            how: how(rest, field)?,
        })
    }
}

/// Parses a timeline; the error names the line.
pub(super) fn parse(text: &str) -> Result<Script, String> {
    let mut clock = Clock::Game;
    let mut told = false;
    let mut entries: Vec<Entry> = Vec::new();
    for (number, raw) in text.lines().enumerate() {
        let text = raw.split('#').next().unwrap_or_default().trim();
        if text.is_empty() {
            continue;
        }
        match parse_line(text).map_err(|why| format!("line {}: {why}", number + 1))? {
            Line::Clock(which) => {
                if told {
                    return Err(format!("line {}: a second clock", number + 1));
                }
                if !entries.is_empty() {
                    return Err(format!(
                        "line {}: the clock comes before the actions",
                        number + 1
                    ));
                }
                (clock, told) = (which, true);
            }
            Line::Action { at, field, how } => entries.push((at, field, how, text.to_owned())),
        }
    }
    let default_hold = match clock {
        Clock::Frame => HOLD_FRAMES,
        _ => HOLD,
    };
    // Where each `down` ends: at the next `up` for the same control.
    let mut ends: Vec<Option<f64>> = vec![None; entries.len()];
    let mut open: Vec<usize> = Vec::new();
    for (i, (_, field, how, text)) in entries.iter().enumerate() {
        match how {
            How::Down => open.push(i),
            How::Up => {
                let found = open.iter().rposition(|&j| entries[j].1 == *field);
                let position =
                    found.ok_or_else(|| format!("{text}: an up with no down before it"))?;
                ends[open.remove(position)] = Some(entries[i].0);
            }
            How::Press(_) | How::Hold(..) => {}
        }
    }
    let mut spans: Vec<Span> = Vec::with_capacity(entries.len());
    for (i, (at, field, how, text)) in entries.iter().enumerate() {
        let (value, end) = match how {
            // An `up` ends its `down` and is no span of its own.
            How::Up => continue,
            How::Press(hold) => (1.0, Some(at + hold.unwrap_or(default_hold))),
            How::Down => (1.0, ends[i]),
            How::Hold(value, hold) => (*value, hold.map(|hold| at + hold)),
        };
        spans.push(Span {
            start: *at,
            end: end.unwrap_or(f64::INFINITY),
            field: *field,
            value,
            text: text.clone(),
            order: spans.len(),
        });
    }
    let mut queue: Vec<usize> = (0..spans.len()).collect();
    queue.sort_by(|&a, &b| {
        spans[a]
            .start
            .total_cmp(&spans[b].start)
            .then(spans[a].order.cmp(&spans[b].order))
    });
    let mut digital: Vec<f64> = spans
        .iter()
        .filter(|span| match span.field {
            Field::Button(_) => true,
            // A trigger below the threshold is analog: only the crossing is a
            // press the title has to see.
            Field::Axis(axis) => axis.trigger() && span.value >= TRIGGER_PRESSED,
        })
        .flat_map(|span| [span.start, span.end])
        .filter(|edge| edge.is_finite())
        .collect();
    digital.sort_by(f64::total_cmp);
    digital.dedup();
    let longest = spans.iter().fold(0.0_f64, |longest, span| {
        longest.max(if span.end.is_finite() {
            span.end
        } else {
            span.start
        })
    });
    Ok(Script {
        clock,
        spans,
        queue,
        digital,
        longest,
    })
}

/// What the pad shows at `at` in the clock's unit.
pub(super) fn state(script: &Script, at: f64) -> PadState {
    let mut pad = PadState::default();
    // Per axis: the start and order of the hold showing, and its value.
    let mut showing = [(f64::NEG_INFINITY, usize::MAX, 0.0f32); AXES];
    for span in &script.spans {
        if at < span.start || at >= span.end {
            continue;
        }
        match span.field {
            Field::Button(bit) => {
                if span.value > 0.5 {
                    pad.buttons |= bit;
                }
            }
            Field::Axis(axis) => {
                let slot = &mut showing[axis.index()];
                // The one that started last shows; of two together, the later.
                if (span.start, span.order) > (slot.0, slot.1) {
                    *slot = (span.start, span.order, span.value);
                }
            }
        }
    }
    let [
        left_x,
        left_y,
        right_x,
        right_y,
        left_trigger,
        right_trigger,
    ] = showing.map(|(_, _, value)| value);
    (pad.left_x, pad.left_y, pad.right_x, pad.right_y) = (left_x, left_y, right_x, right_y);
    (pad.left_trigger, pad.right_trigger) = (left_trigger, right_trigger);
    pad
}

/// The longest step the title's clamped timers take (s): the constant
/// `MIX_TIME_STEP_MAX` points them at, or the title's own 1/15 s.
pub(super) fn clamp() -> f64 {
    mix_loader::time_step::wanted(
        std::env::var(mix_loader::time_step::SWITCH)
            .ok()
            .as_deref(),
    )
    .map_or(1.0 / 15.0, |seconds| {
        f64::from(mix_loader::time_step::step_for(seconds))
    })
}

/// The `clock game` clock: seconds of the title's own timestep, summed over the
/// frames presented. `gameinput_record.rs` counts the walk it writes in the same
/// seconds, so a recorded file and the route it is replayed as agree on when
/// each control moved.
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct GameTime {
    /// The longest step one frame takes.
    clamp: f64,
    /// Frames presented when the clock last moved, and the input seconds then.
    frames: u64,
    since_frame: f64,
    /// The steps summed.
    seconds: f64,
}

impl GameTime {
    pub(super) fn of(clamp: f64) -> GameTime {
        GameTime {
            clamp,
            ..GameTime::default()
        }
    }

    /// Takes the frames presented since the last ask at `input` seconds after
    /// the game's input came up, each taking the least of its own real time and
    /// the clamp, as the title's timers do.
    pub(super) fn advance(&mut self, input: f64, frames: u64) {
        if frames > self.frames {
            let count = (frames - self.frames) as f64;
            let each = ((input - self.since_frame) / count).min(self.clamp);
            self.seconds += each * count;
            (self.frames, self.since_frame) = (frames, input);
        }
    }

    /// The clock's reading: game seconds so far.
    pub(super) fn seconds(&self) -> f64 {
        self.seconds
    }
}

/// A script being played: the clock, and what has been logged.
#[derive(Debug)]
pub(super) struct Runner {
    /// The file's name, for the log.
    name: String,
    script: Script,
    /// The game clock, when the timeline is in game seconds.
    clock: GameTime,
    /// How much of `script.queue` has been logged.
    shown: usize,
    /// How much of `script.digital` has been handed to the title.
    handed: usize,
    /// The frame the title last read the pad on, and the moment it read then.
    /// The title reads once a frame, so the moment holds until the next frame.
    read_frame: Option<u64>,
    read_at: f64,
    /// The last of the timeline is behind us.
    spent: bool,
}

impl Runner {
    pub(super) fn of(name: String, script: Script, clamp: f64) -> Runner {
        Runner {
            name,
            script,
            clock: GameTime::of(clamp),
            shown: 0,
            handed: 0,
            read_frame: None,
            read_at: f64::NEG_INFINITY,
            spent: false,
        }
    }

    /// The script `MIX_INPUT_SCRIPT` names, or None (with a line saying
    /// why) when it is unset, unreadable or does not parse.
    pub(super) fn from_env() -> Option<Runner> {
        let path = std::env::var(SWITCH).ok()?;
        let path = path.trim();
        if matches!(path, "" | "0" | "off") {
            return None;
        }
        let text = match std::fs::read_to_string(path) {
            Ok(text) => text,
            Err(e) => {
                tracing::warn!(
                    path,
                    error = %e,
                    "input script: the timeline file could not be read; no script this run (MIX_INPUT_SCRIPT)"
                );
                return None;
            }
        };
        let script = match parse(&text) {
            Ok(script) => script,
            Err(why) => {
                tracing::warn!(
                    path,
                    why,
                    "input script: the timeline does not parse; no script this run (MIX_INPUT_SCRIPT)"
                );
                return None;
            }
        };
        let name = std::path::Path::new(path).file_name().map_or_else(
            || path.to_owned(),
            |name| name.to_string_lossy().into_owned(),
        );
        let clamp = clamp();
        tracing::info!(
            "input script: {name}, {} actions, clock {} ({}); {:.1} {} s of timeline; the host pads are empty while it runs (MIX_INPUT_SCRIPT)",
            script.spans.len(),
            script.clock.name(),
            match script.clock {
                Clock::Game => format!("the title's timestep, capped at {clamp:.3} s"),
                Clock::Input => "seconds after input came up".to_owned(),
                Clock::Frame => "frames presented".to_owned(),
            },
            script.longest,
            script.clock.name(),
        );
        Some(Runner::of(name, script, clamp))
    }

    /// The pad at the moment `input` seconds after the game's input came up
    /// and `frames` frames presented, and what to log. Asked twice at the same
    /// moment it answers the same.
    pub(super) fn step(&mut self, input: f64, frames: u64) -> (PadState, Vec<String>) {
        self.clock.advance(input, frames);
        let now = self.at(input, frames);
        let at = self.hand_over(now, frames);
        // The sticks are the clock's, never a queue: a look stick written from
        // the latched moment would lag the title by however many analog
        // changes were waiting.
        let mut pad = state(&self.script, at);
        let clocked = state(&self.script, now);
        (pad.left_x, pad.left_y, pad.right_x, pad.right_y) = (
            clocked.left_x,
            clocked.left_y,
            clocked.right_x,
            clocked.right_y,
        );
        let clock = self.script.clock.name();
        let mut lines = Vec::new();
        while self.shown < self.script.queue.len() {
            let span = &self.script.spans[self.script.queue[self.shown]];
            if span.start > at {
                break;
            }
            let text = span.text.clone();
            lines.push(format!(
                "input script: {}: {text} at {at:.2} {clock} s (frame {frames}, {input:.1} s after input came up)",
                self.name
            ));
            self.shown += 1;
        }
        if !self.spent && at >= self.script.longest {
            self.spent = true;
            lines.push(format!(
                "input script: {}: the timeline is spent at {at:.2} {clock} s (frame {frames}, {input:.1} s after input came up)",
                self.name
            ));
        }
        (pad, lines)
    }

    /// Whether the timeline still has something to give: true until its last
    /// line is behind us ([`Runner::spent`]). While it runs the title's pad is
    /// the route's and the user's own input is ignored; once it is spent the
    /// user's input comes back and the route's pad is no longer offered.
    pub(super) fn running(&self) -> bool {
        !self.spent
    }

    /// The moment to show the digital half of the pad: the latest button or
    /// trigger-threshold transition the clock has reached, but only one per
    /// frame the title presents, and held between frames. Analog sticks never
    /// come through here (`Runner::step` reads them at the clock).
    ///
    /// The title reads the pad once a frame (it polls every 8 ms but its pad is
    /// whatever the last poll before the read left). Sampling the clock's own
    /// reading therefore skips any press and release the clock stepped over —
    /// a tap a frame or less long, or one covered by a step as long as the
    /// clamp (1/15 s, or 0.25 s with `MIX_TIME_STEP_MAX`) when a scene change
    /// hitches. Handing the transitions over one frame apart shows every press
    /// and every release, in order, however fast the clock moves: the route
    /// runs a frame late per crossed transition rather than losing it.
    fn hand_over(&mut self, now: f64, frames: u64) -> f64 {
        let new_frame = self.read_frame != Some(frames);
        let waiting = self
            .script
            .digital
            .get(self.handed)
            .copied()
            .filter(|&edge| edge <= now);
        match waiting {
            // A transition the clock has reached, one per frame presented.
            Some(edge) if new_frame => {
                self.handed += 1;
                self.read_at = edge;
            }
            // The title has not read the last one yet: show it for this frame.
            Some(_) => {}
            // Caught up: follow the clock, read once a frame.
            None => {
                if new_frame {
                    self.read_at = now;
                }
            }
        }
        self.read_frame = Some(frames);
        self.read_at
    }

    /// The clock's reading.
    fn at(&self, input: f64, frames: u64) -> f64 {
        match self.script.clock {
            Clock::Input => input,
            Clock::Game => self.clock.seconds(),
            Clock::Frame => frames as f64,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn script(text: &str) -> Script {
        parse(text).expect("the timeline parses")
    }

    /// The pad `text` gives at `at`.
    fn at(text: &str, at: f64) -> PadState {
        state(&script(text), at)
    }

    /// Replays `text` as the poll thread asks — every 8 ms, with a frame every
    /// `real` seconds, the title's own timestep capped at 1/15 s — and gives the
    /// button states the title reads, one per frame. The title reads the pad
    /// once a frame, so what its read shows is the last poll of that frame.
    fn replayed(text: &str, real: f64, until: f64) -> Vec<u32> {
        let mut runner = Runner::of("test.txt".into(), script(text), 1.0 / 15.0);
        let (mut input, mut seen) = (0.0, Vec::new());
        let mut last = u64::MAX;
        while input < until {
            input += 0.008;
            let frames = (input / real).floor() as u64;
            let buttons = runner.step(input, frames).0.buttons;
            if frames != last {
                seen.push(buttons);
                last = frames;
            } else if let Some(frame) = seen.last_mut() {
                *frame = buttons;
            }
        }
        seen
    }

    /// The states a run showed, repeats dropped: the sequence the title saw.
    fn changes(seen: &[u32]) -> Vec<u32> {
        let mut out: Vec<u32> = Vec::new();
        for &buttons in seen {
            if out.last() != Some(&buttons) {
                out.push(buttons);
            }
        }
        out
    }

    /// A route shaped like a recorded walk: `~/MIXVI-runs/inputrec/walk.txt`
    /// is 17,694 changes, of which 17,522 are the look stick (99.0%), 82 are
    /// buttons and 90 are triggers. Hundreds of stick changes a second are
    /// normal; a few buttons are not. `seconds` of it, at the same density.
    fn walk_like(seconds: f64) -> String {
        let mut text = String::from("clock game\n");
        let changes = (seconds * 100.0) as usize;
        let (mut button, mut trigger) = (0usize, 0usize);
        for i in 0..changes {
            let at = i as f64 * 0.01;
            // The look stick, as the mouse leaves it: a new value nearly every
            // hundredth of a second, which is what queued the route.
            let look = [0.0, 0.15, 0.35, 0.7, 1.0, -0.15, -0.35, -0.7][i % 8];
            text.push_str(&format!("{at:.2} RX {look:.2}\n"));
            text.push_str(&format!("{at:.2} LY {:.2}\n", (i % 5) as f64 * 0.2));
            // A button every 20 s of route, held 0.07 s like the walk's taps.
            if i % 2000 == 500 {
                text.push_str(&format!("{at:.2} A down\n{:.2} A up\n", at + 0.07));
                button += 1;
            }
            // A trigger every 30 s, held 2 s like its gas.
            if i % 3000 == 900 {
                text.push_str(&format!("{at:.2} RT 1.00\n{:.2} RT 0.00\n", at + 2.0));
                trigger += 1;
            }
        }
        assert!(button > 0 && trigger > 0, "the route has both");
        text
    }

    /// One read of the pad, as the title makes it: the moment the clock is at
    /// and what the pad showed, with the layer's once-a-frame rule.
    struct Read {
        /// The clock's own reading when the title read the pad.
        now: f64,
        pad: PadState,
    }

    /// Replays `text` the way the title does — the poll thread every 8 ms, a
    /// read once a frame every `real` seconds — and gives every read.
    fn reads(text: &str, real: f64, until: f64) -> Vec<Read> {
        let mut runner = Runner::of("test.txt".into(), script(text), 1.0 / 15.0);
        let (mut input, mut out) = (0.0, Vec::new());
        let mut last = u64::MAX;
        while input < until {
            input += 0.008;
            let frames = (input / real).floor() as u64;
            let (pad, _) = runner.step(input, frames);
            if frames != last {
                out.push(Read {
                    now: runner.clock.seconds(),
                    pad,
                });
                last = frames;
            } else if let Some(read) = out.last_mut() {
                read.pad = pad;
            }
        }
        out
    }

    /// Every press and every release of the route is seen, in order, at every
    /// frame rate: the analog changes of a look stick must not form a queue
    /// that the digital ones wait behind.
    #[test]
    fn every_press_is_seen_in_order_at_every_frame_rate() {
        let text = walk_like(25.0);
        let s = script(&text);
        // What the route asks for, as the title would see it if it read every
        // change: the button states, repeats dropped.
        let mut want = vec![0u32];
        let mut moment = 0.0;
        while moment < 25.0 {
            moment += 0.005;
            let buttons = state(&s, moment).buttons;
            if want.last() != Some(&buttons) {
                want.push(buttons);
            }
        }
        for real in [0.05_f64, 1.0 / 30.0] {
            let seen: Vec<u32> = reads(&text, real, 25.0).iter().map(|r| r.pad.buttons).collect();
            let mut changes: Vec<u32> = Vec::new();
            for buttons in seen {
                if changes.last() != Some(&buttons) {
                    changes.push(buttons);
                }
            }
            assert_eq!(
                changes, want,
                "{:.0} fps did not see the route's presses in order",
                1.0 / real
            );
        }
    }

    /// The route never falls more than one frame behind the clock: a queued
    /// analog change costs a frame, and 99% of a walk is analog.
    #[test]
    fn the_route_never_falls_more_than_a_frame_behind_the_clock() {
        let text = walk_like(25.0);
        for real in [0.05_f64, 1.0 / 30.0] {
            let mut runner = Runner::of("test.txt".into(), script(&text), 1.0 / 15.0);
            let (mut input, mut worst) = (0.0, 0.0_f64);
            let mut last = u64::MAX;
            while input < 25.0 {
                input += 0.008;
                let frames = (input / real).floor() as u64;
                runner.step(input, frames);
                if frames != last {
                    worst = worst.max(runner.clock.seconds() - runner.read_at);
                    last = frames;
                }
            }
            assert!(
                worst <= real,
                "{:.0} fps fell {worst:.2} s behind the clock, more than one frame",
                1.0 / real
            );
        }
    }

    /// The sticks read the clock, never a queue: at every read the stick value
    /// is the recording's value at that moment.
    #[test]
    fn the_sticks_read_the_clock() {
        let text = walk_like(25.0);
        let s = script(&text);
        for real in [0.05_f64, 1.0 / 30.0] {
            for read in reads(&text, real, 25.0) {
                let want = state(&s, read.now);
                assert_eq!(
                    (read.pad.right_x, read.pad.left_y),
                    (want.right_x, want.left_y),
                    "{:.0} fps at {:.2} s showed a stick that was not the clock's",
                    1.0 / real,
                    read.now
                );
            }
        }
    }

    /// A press shorter than the gap between two of the title's reads is still
    /// seen: the title reads the pad once a frame, so the runner has to hand
    /// over a transition the clock stepped over instead of sampling past it.
    /// Before this, a one-frame tap at 30 fps fell between two 20 fps reads
    /// (the clock's readings 0.10 and 0.15 are either side of it) and the title
    /// never saw the press at all — which is the door three recorded walks of
    /// one route disagreed on.
    #[test]
    fn a_tap_is_seen_once_at_every_frame_rate() {
        let text = "clock game\n0.11 A down\n0.143 A up\n";
        let at_20 = replayed(text, 0.05, 0.40);
        let at_30 = replayed(text, 1.0 / 30.0, 0.40);
        // The tap is one frame at 30 fps and two thirds of one at 20.
        assert_eq!(at_30.iter().filter(|&&b| b == A).count(), 1, "seen at 30 fps: {at_30:?}");
        assert_eq!(at_20.iter().filter(|&&b| b == A).count(), 1, "seen at 20 fps: {at_20:?}");
        assert_eq!(changes(&at_20), changes(&at_30), "the same states at both rates");
        assert_eq!(changes(&at_30), [0, A, 0], "down once, then up");
    }

    /// The clock can step further than one frame: a hitch at a scene change
    /// costs the clamp (1/15 s, or 0.25 s with `MIX_TIME_STEP_MAX`), which is
    /// wider than any tap a recorded walk holds. The press and its release are
    /// handed over a frame apart, in that order, rather than both being lost.
    #[test]
    fn a_clock_step_wider_than_a_tap_hands_over_the_press_and_its_release() {
        // A frame every 0.30 s of input, each taking the 0.25 s clamp, so game
        // time steps 0.25 s at a time and the tap falls inside one step.
        let text = "clock game\n0.30 A down\n0.37 A up\n";
        let mut runner = Runner::of("test.txt".into(), script(text), 0.25);
        let mut seen = Vec::new();
        for frame in 0..5u64 {
            seen.push(runner.step(0.30 * frame as f64, frame).0.buttons);
        }
        assert_eq!(changes(&seen), [0, A, 0], "the press, then its release: {seen:?}");
    }

    /// Plays `script` with a frame every `real` seconds, asked every 8 ms as
    /// the input thread asks, until `until` of the clock has passed; gives the
    /// seconds after input came up it took, the frames shown, and the pad at
    /// the last ask.
    fn play(text: &str, clamp: f64, real: f64, until: f64) -> (f64, u64, PadState) {
        let mut runner = Runner::of("test.txt".into(), script(text), clamp);
        let (mut input, mut frames, mut pad) = (0.0, 0, PadState::default());
        while runner.at(input, frames) < until && input < 3600.0 {
            input += 0.008;
            frames = frames.max((input / real).floor() as u64);
            pad = runner.step(input, frames).0;
        }
        (input, frames, pad)
    }

    #[test]
    fn the_documented_lines_parse() {
        let s = script(
            "# a route\n\
             clock game\n\
             12.0 A press 0.2\n\
             20.0 LX 0.0\n\
             20.0 LY 1.0 8.0\n\
             30.0 RX 0.5 2.0   # a comment after a line\n",
        );
        assert_eq!(s.clock, Clock::Game);
        assert_eq!(s.spans.len(), 4);
        // The last hold ends at 32 s; nothing runs past it.
        assert_eq!(s.longest, 32.0);
        assert_eq!(
            s.spans[0],
            Span {
                start: 12.0,
                end: 12.2,
                field: Field::Button(A),
                value: 1.0,
                text: "12.0 A press 0.2".into(),
                order: 0,
            }
        );
        // The clock is `game` unless the file says; the default hold 0.2 s.
        assert_eq!(script("12.0 A press\n").spans[0].end, 12.2);
        assert_eq!(script("12.0 A 0.5\n").spans[0].end, 12.5);
        // Under the frame clock the default hold is frames, not seconds.
        assert_eq!(script("clock frame\n12.0 A press\n").spans[0].end, 16.0);
    }

    #[test]
    fn every_control_has_a_name() {
        for (name, field) in [
            ("A", Field::Button(A)),
            ("b", Field::Button(B)),
            ("X", Field::Button(X)),
            ("y", Field::Button(Y)),
            ("Menu", Field::Button(MENU)),
            ("start", Field::Button(MENU)),
            ("view", Field::Button(VIEW)),
            ("back", Field::Button(VIEW)),
            ("up", Field::Button(UP)),
            ("dpaddown", Field::Button(DOWN)),
            ("left", Field::Button(LEFT)),
            ("dpadright", Field::Button(RIGHT)),
            ("LB", Field::Button(LEFT_SHOULDER)),
            ("rightshoulder", Field::Button(RIGHT_SHOULDER)),
            ("ls", Field::Button(LEFT_STICK)),
            ("rightstick", Field::Button(RIGHT_STICK)),
            ("LX", Field::Axis(Axis::LeftX)),
            ("ly", Field::Axis(Axis::LeftY)),
            ("rx", Field::Axis(Axis::RightX)),
            ("RY", Field::Axis(Axis::RightY)),
            ("lt", Field::Axis(Axis::LeftTrigger)),
            ("rt", Field::Axis(Axis::RightTrigger)),
        ] {
            assert_eq!(control(name), Some(field), "{name}");
        }
        assert_eq!(control("jump"), None);
    }

    #[test]
    fn bad_lines_are_named() {
        for (text, why) in [
            ("12.0 A", "no value"),
            ("1.0 Q press", "Q is not a control"),
            ("x A press", "x is not a time"),
            ("-1.0 A press", "-1.0 is not a time"),
            ("12.0 A press 0", "0 is not a length of time"),
            ("12.0 A down 2", "2 after the value"),
            ("12.0 A up 2", "2 after the value"),
            (
                "12.0 A later",
                "later is not press, down, up or a length of time",
            ),
            ("12.0 LT 1.5", "1.5 is outside 0 to 1 for this control"),
            ("12.0 LY -1.5", "-1.5 is outside -1 to 1 for this control"),
            ("12.0 LY x", "x is not a number"),
            ("clock", "a clock with no name"),
            ("clock fast", "fast is not a clock"),
            ("clock game 1", "1 after the clock"),
        ] {
            let error = parse(text).expect_err(text);
            assert!(error.contains(why), "{text}: {error}");
        }
        // The clock, once, before the actions.
        assert!(
            parse("clock input\nclock frame\n0.0 A press\n")
                .unwrap_err()
                .contains("a second clock")
        );
        assert!(
            parse("0.0 A press\nclock input\n")
                .unwrap_err()
                .contains("the clock comes before the actions")
        );
        // An `up` needs its `down`; a `down` may run to the end of the file.
        assert!(
            parse("3.0 B up\n")
                .unwrap_err()
                .contains("an up with no down before it")
        );
        assert_eq!(script("3.0 B down\n").spans[0].end, f64::INFINITY);
    }

    #[test]
    fn a_press_holds_for_its_hold_only() {
        let s = "12.0 A press 0.2\n";
        assert_eq!(at(s, 11.9).buttons, 0);
        assert_eq!(at(s, 12.0).buttons, A);
        assert_eq!(at(s, 12.19).buttons, A);
        assert_eq!(at(s, 12.2).buttons, 0, "the hold ends at its end");
    }

    #[test]
    fn down_and_up_bracket_a_button() {
        let s = "30.0 B down\n34.0 B up\n";
        assert_eq!(at(s, 29.0).buttons, 0);
        assert_eq!(at(s, 30.0).buttons, B);
        assert_eq!(at(s, 33.9).buttons, B);
        assert_eq!(at(s, 34.0).buttons, 0);
    }

    #[test]
    fn a_hold_returns_to_what_was_running_under_it() {
        // A short push inside a long one: the long one shows again after it,
        // and both ends leave the axis at rest.
        let s = "20.0 LX 0.0\n25.0 LX 1.0 2.0\n";
        assert_eq!(at(s, 19.0).left_x, 0.0, "nothing yet");
        assert_eq!(at(s, 24.9).left_x, 0.0);
        assert_eq!(at(s, 25.0).left_x, 1.0);
        assert_eq!(at(s, 26.9).left_x, 1.0);
        assert_eq!(at(s, 27.0).left_x, 0.0, "the one under it shows again");
        assert_eq!(at(s, 1000.0).left_x, 0.0);
        // Holds that start together: the line later in the file shows.
        let together = "1.0 LY 1.0 5.0\n1.0 LY -1.0 5.0\n";
        assert_eq!(at(together, 2.0).left_y, -1.0);
        // Two controls at once add up, each on its own.
        let both = "1.0 LY 1.0 5.0\n1.0 LX 0.5 5.0\n1.0 A down\n";
        let pad = at(both, 2.0);
        assert_eq!((pad.left_y, pad.left_x, pad.buttons), (1.0, 0.5, A));
        // Triggers are axes too.
        let trigger = "1.0 RT 1.0 2.0\n";
        assert_eq!(at(trigger, 2.5).right_trigger, 1.0);
        assert_eq!(at(trigger, 3.5).right_trigger, 0.0);
    }

    #[test]
    fn the_clock_takes_its_own_times() {
        // Input seconds: the frames do not set the clock, only when the pad is
        // read, so the press is shown at the first frame after 5.0 s.
        let input = "clock input\n5.0 A press 1.0\n";
        let mut runner = Runner::of("test.txt".into(), script(input), 1.0 / 15.0);
        assert_eq!(runner.step(4.9, 0).0.buttons, 0);
        assert_eq!(runner.step(5.0, 0).0.buttons, 0, "no frame yet: not read");
        assert_eq!(runner.step(5.0, 1).0.buttons, A);
        assert_eq!(runner.step(6.0, 1000).0.buttons, 0);
        // Frames: the seconds do not.
        let frames = "clock frame\n10.0 LX 1.0 5.0\n";
        let mut runner = Runner::of("test.txt".into(), script(frames), 1.0 / 15.0);
        assert_eq!(runner.step(0.0, 9).0.left_x, 0.0);
        assert_eq!(runner.step(0.0, 10).0.left_x, 1.0);
        assert_eq!(runner.step(100.0, 14).0.left_x, 1.0);
        assert_eq!(runner.step(100.0, 15).0.left_x, 0.0);
    }

    /// The point of the game clock: the same route covers the same game time,
    /// and so the same distance, at any frame rate (below the clamp), while
    /// the seconds it takes differ by as much as the frame rates do.
    #[test]
    fn the_game_clock_keeps_the_distance_whatever_the_frame_rate() {
        let s = "clock game\n10.0 LY 1.0 2.0\n";
        // 1/15 s a frame is the title's own step (no MIX_TIME_STEP_MAX).
        let (fast_input, fast_frames, fast_pad) = play(s, 1.0 / 15.0, 0.1, 11.5);
        let (slow_input, slow_frames, slow_pad) = play(s, 1.0 / 15.0, 0.4, 11.5);
        assert_eq!(fast_pad.left_y, 1.0, "still walking at 11.5 game s");
        assert_eq!(slow_pad.left_y, 1.0);
        assert!(
            fast_frames.abs_diff(slow_frames) <= 1,
            "{fast_frames} and {slow_frames} frames"
        );
        // Four times the frame time, four times the seconds, same game time.
        assert!(
            (slow_input / fast_input - 4.0).abs() < 0.1,
            "{fast_input:.2} s against {slow_input:.2} s"
        );
        // And past the hold both stand still again, again at the same frame.
        let (_, fast_after, fast_pad) = play(s, 1.0 / 15.0, 0.1, 12.5);
        let (_, slow_after, slow_pad) = play(s, 1.0 / 15.0, 0.4, 12.5);
        assert_eq!((fast_pad.left_y, slow_pad.left_y), (0.0, 0.0));
        assert!(fast_after.abs_diff(slow_after) <= 1);
        // With the mixVI profile's 0.25 s clamp a frame of 0.1 s counts in
        // full, so the route takes fewer frames for the same game time.
        let (_, clamped, _) = play(s, 0.25, 0.1, 11.5);
        assert!(
            clamped < fast_frames * 3 / 4,
            "the 0.25 s clamp took {clamped} frames against {fast_frames}"
        );
    }

    #[test]
    fn lines_say_what_happened() {
        let mut runner = Runner::of(
            "prison-yard.txt".into(),
            script("clock input\n12.0 A press 0.2\n"),
            1.0 / 15.0,
        );
        let (_, lines) = runner.step(12.0, 312);
        assert_eq!(
            lines,
            ["input script: prison-yard.txt: 12.0 A press 0.2 at 12.00 input s (frame 312, 12.0 s after input came up)".to_owned()]
        );
        // Once, then the end of the timeline once.
        assert_eq!(runner.step(12.1, 313).1, Vec::<String>::new());
        assert_eq!(
            runner.step(12.2, 314).1,
            ["input script: prison-yard.txt: the timeline is spent at 12.20 input s (frame 314, 12.2 s after input came up)".to_owned()]
        );
        assert_eq!(runner.step(20.0, 400).1, Vec::<String>::new());
    }

    #[test]
    fn asked_twice_at_one_moment_it_answers_the_same() {
        // The diagnostics build asks twice a poll.
        let mut runner = Runner::of(
            "test.txt".into(),
            script("clock input\n1.0 LY 1.0 2.0\n"),
            1.0 / 15.0,
        );
        let (pad, lines) = runner.step(0.5, 3);
        assert_eq!(runner.step(0.5, 3), (pad, Vec::<String>::new()));
        assert!(lines.is_empty());
        let (pad, lines) = runner.step(1.0, 15);
        assert_eq!(pad.left_y, 1.0);
        assert_eq!(lines.len(), 1, "one line for the hold");
        assert_eq!(runner.step(1.0, 15), (pad, Vec::<String>::new()));
    }

    #[test]
    fn the_game_clock_waits_while_no_frame_comes() {
        // A loaded scene presents nothing: the route holds where it is.
        let mut runner = Runner::of("test.txt".into(), script("1.0 A press 1.0\n"), 1.0 / 15.0);
        // Four frames in the first 0.1 s, each taking its own 25 ms (under the
        // clamp): 0.1 s of game time.
        runner.step(0.1, 4);
        let stood = runner.clock.seconds();
        assert!((stood - 0.1).abs() < 1e-9, "{stood}");
        let (pad, _) = runner.step(120.0, 4);
        assert_eq!(pad.buttons, 0, "no frame, no game time");
        assert_eq!(runner.clock.seconds(), stood);
        // The next frame takes the clamp, not the 120 s that passed.
        let (pad, _) = runner.step(120.0, 5);
        assert!(
            (runner.clock.seconds() - stood - 1.0 / 15.0).abs() < 1e-9,
            "{}",
            runner.clock.seconds()
        );
        assert_eq!(pad.buttons, 0, "0.17 game s is short of the press");
    }
}
