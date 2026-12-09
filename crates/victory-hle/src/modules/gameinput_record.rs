//! macOS port: `VICTORY_INPUT_RECORD=<file>`, which writes the pad the title
//! receives as a timeline `VICTORY_INPUT_SCRIPT` reads back
//! (`gameinput_script.rs`), so a walk a person plays once becomes the fixed
//! route of every later run. A child of `gameinput`, so that file keeps its
//! upstream shape.
//!
//! ## What it writes
//!
//! Each poll takes the pad the title is handed: after the keyboard and mouse
//! mapping (`gameinput_keys.rs`'s layout, the mouse's look) and after every host
//! pad has been merged into it, and after the latch, so a press the title saw
//! between two of its readings is in the file too. That is the state a script
//! pad has to show to give the title the same input. When a control's value
//! changes, the file gets one line, in the format `gameinput_script.rs` parses:
//!
//! ```text
//! clock game
//! 12.40 A down
//! 12.62 A up
//! 14.05 LY 1.00
//! 16.30 LY 0.00
//! ```
//!
//! A stick's or trigger's line holds until the next line for that control and a
//! button's `down` until its `up`, which is what the script reader means by
//! them, so one line per change replays the whole walk.
//!
//! Sticks and triggers are written in steps of `STEP` of their travel, and
//! anything within one step of the centre is at rest: a mouse at rest wobbles by
//! about a hundredth of the travel, and at 8 ms a poll it would otherwise write
//! a line a poll.
//!
//! ## The clock
//!
//! The script's own (`gameinput_script::GameTime`): seconds of the title's
//! timestep summed over the frames presented, so the file replays the same walk
//! whatever the frame rate, and waits while the title presents nothing.
//!
//! Each batch of lines is flushed as it is written, so a closed window or a
//! killed title keeps the file. The file ends where the player stopped: let go
//! of the controls before quitting, or the route holds what was held.
//!
//! Off unless `VICTORY_INPUT_RECORD` names a file; one line at start says which.

use std::fs::File;
use std::io::Write;

use super::gameinput_script::{self, GameTime};
use super::{
    A, B, DOWN, LEFT, LEFT_SHOULDER, LEFT_STICK, MENU, PadState, RIGHT, RIGHT_SHOULDER,
    RIGHT_STICK, UP, VIEW, X, Y,
};

/// The switch; unset, nothing is recorded.
pub(super) const SWITCH: &str = "VICTORY_INPUT_RECORD";

/// Sticks and triggers are written in this step of their travel.
const STEP: f32 = 0.05;

/// The sticks and triggers: the timeline's name and the lowest value it may
/// have.
const AXES: [(&str, f32); 6] = [
    ("LX", -1.0),
    ("LY", -1.0),
    ("RX", -1.0),
    ("RY", -1.0),
    ("LT", 0.0),
    ("RT", 0.0),
];

/// The value of the stick or trigger at `i` in `AXES`.
fn pole(pad: &PadState, i: usize) -> f32 {
    match i {
        0 => pad.left_x,
        1 => pad.left_y,
        2 => pad.right_x,
        3 => pad.right_y,
        4 => pad.left_trigger,
        _ => pad.right_trigger,
    }
}

/// The buttons, by the same names, with their bits.
const BUTTONS: [(&str, u32); 14] = [
    ("A", A),
    ("B", B),
    ("X", X),
    ("Y", Y),
    ("MENU", MENU),
    ("VIEW", VIEW),
    ("UP", UP),
    ("DOWN", DOWN),
    ("LEFT", LEFT),
    ("RIGHT", RIGHT),
    ("LB", LEFT_SHOULDER),
    ("RB", RIGHT_SHOULDER),
    ("LS", LEFT_STICK),
    ("RS", RIGHT_STICK),
];

/// A stick's or a trigger's value as the file writes it: at rest within a step
/// of the centre, else the nearest step of the travel.
fn quantize(value: f32, lowest: f32) -> f32 {
    if !value.is_finite() || value.abs() < STEP {
        return 0.0;
    }
    ((value / STEP).round() * STEP).clamp(lowest, 1.0)
}

/// The time a line is written at: hundredths of a second, rounded down, so what
/// the file shows at a moment is never later than what the title saw then.
fn hundredths(at: f64) -> f64 {
    (at * 100.0).floor() / 100.0
}

/// What the file says at this moment: each axis's value and the buttons down.
#[derive(Debug, Default)]
struct Shown {
    axes: [f32; AXES.len()],
    buttons: u32,
}

/// Appends the lines for what `pad` shows that `shown` does not, at `at` game
/// seconds, and keeps `shown` in step.
fn changes(shown: &mut Shown, pad: &PadState, at: f64, out: &mut String) {
    let at = hundredths(at);
    for (i, &(name, lowest)) in AXES.iter().enumerate() {
        let value = quantize(pole(pad, i), lowest);
        if value == shown.axes[i] {
            continue;
        }
        shown.axes[i] = value;
        out.push_str(&format!("{at:.2} {name} {value:.2}\n"));
    }
    for &(name, bit) in BUTTONS.iter() {
        let down = pad.buttons & bit != 0;
        if down == (shown.buttons & bit != 0) {
            continue;
        }
        if down {
            shown.buttons |= bit;
            out.push_str(&format!("{at:.2} {name} down\n"));
        } else {
            shown.buttons &= !bit;
            out.push_str(&format!("{at:.2} {name} up\n"));
        }
    }
}

/// A recording in progress.
#[derive(Debug)]
pub(super) struct Recorder {
    /// The file's name, for the log.
    name: String,
    /// `None` once a write failed: the recording stops rather than repeat the
    /// error every poll.
    file: Option<File>,
    /// The clock the timeline is in: the script's own.
    clock: GameTime,
    /// What the file says, and the time of the last line.
    shown: Shown,
    at: f64,
}

impl Recorder {
    /// The recorder `VICTORY_INPUT_RECORD` names, or None (with a line saying
    /// why) when it is unset or the file cannot be made.
    pub(super) fn from_env() -> Option<Recorder> {
        let path = std::env::var(SWITCH).ok()?;
        let path = path.trim();
        if matches!(path, "" | "0" | "off") {
            return None;
        }
        Recorder::of(path)
    }

    /// A recorder writing `path` (a Windows path under Wine: `Z:/...`), or None
    /// (with a line saying why) when the file cannot be made.
    pub(super) fn of(path: &str) -> Option<Recorder> {
        let file = match File::create(path) {
            Ok(file) => file,
            Err(e) => {
                tracing::warn!(
                    path,
                    error = %e,
                    "input record: the file could not be made; nothing is recorded this run (VICTORY_INPUT_RECORD)"
                );
                return None;
            }
        };
        let name = std::path::Path::new(path).file_name().map_or_else(
            || path.to_owned(),
            |name| name.to_string_lossy().into_owned(),
        );
        tracing::info!(
            "input record: {name} ({path}); the pad the title receives, one line per change, in game seconds (the title's timestep); plays back with VICTORY_INPUT_SCRIPT (VICTORY_INPUT_RECORD)"
        );
        let mut record = Recorder {
            name,
            file: Some(file),
            clock: GameTime::of(gameinput_script::clamp()),
            shown: Shown::default(),
            at: 0.0,
        };
        record.write(
            "# Recorded by VICTORY_INPUT_RECORD: the pad the title received, one line\n\
             # per change, in game seconds (the title's timestep, so the same walk\n\
             # whatever the frame rate). Replay it with VICTORY_INPUT_SCRIPT=<this file>.\n\
             clock game\n",
        );
        Some(record)
    }

    /// Takes the pad the title received at `input` seconds after the game's
    /// input came up and `frames` frames presented.
    pub(super) fn step(&mut self, pad: PadState, input: f64, frames: u64) {
        self.clock.advance(input, frames);
        self.at = self.clock.seconds();
        self.put(&pad);
    }

    /// Writes what `pad` shows that the file does not.
    fn put(&mut self, pad: &PadState) {
        let mut lines = String::new();
        changes(&mut self.shown, pad, self.at, &mut lines);
        self.write(&lines);
    }

    /// Appends `text` and flushes it, so what the title saw is on disk before
    /// the next frame.
    fn write(&mut self, text: &str) {
        if text.is_empty() {
            return;
        }
        let Some(file) = self.file.as_mut() else {
            return;
        };
        if let Err(e) = file.write_all(text.as_bytes()).and_then(|()| file.flush()) {
            self.file = None;
            tracing::warn!(
                name = %self.name,
                error = %e,
                "input record: the file could not be written; recording stops here (VICTORY_INPUT_RECORD)"
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::gameinput_script::{parse, state};
    use super::*;

    /// The file the recorder writes for `polls` of (input seconds, frames
    /// presented, the pad the title received), sampled as `Recorder::step` does.
    fn recorded(polls: &[(f64, u64, PadState)], clamp: f64) -> String {
        let mut clock = GameTime::of(clamp);
        let mut shown = Shown::default();
        let mut text = String::from("clock game\n");
        for &(input, frames, pad) in polls {
            clock.advance(input, frames);
            changes(&mut shown, &pad, clock.seconds(), &mut text);
        }
        text
    }

    /// The pad a poll's state should replay as: the axes in their steps, the
    /// buttons as they were.
    fn written(pad: &PadState) -> PadState {
        PadState {
            buttons: pad.buttons,
            left_x: quantize(pad.left_x, -1.0),
            left_y: quantize(pad.left_y, -1.0),
            right_x: quantize(pad.right_x, -1.0),
            right_y: quantize(pad.right_y, -1.0),
            left_trigger: quantize(pad.left_trigger, 0.0),
            right_trigger: quantize(pad.right_trigger, 0.0),
        }
    }

    /// The poles agree: the buttons exactly, the axes within the step.
    fn agree(got: &PadState, want: &PadState) -> bool {
        let near = |a: f32, b: f32| (a - b).abs() <= STEP / 2.0 + 1e-6;
        got.buttons == want.buttons
            && near(got.left_x, want.left_x)
            && near(got.left_y, want.left_y)
            && near(got.right_x, want.right_x)
            && near(got.right_y, want.right_y)
            && near(got.left_trigger, want.left_trigger)
            && near(got.right_trigger, want.right_trigger)
    }

    /// The pad a synthetic walk shows `t` game seconds in: forward from 10 s, a
    /// step left from 15 s, a camera turn that ramps over 10 to 16 s, a trigger
    /// held from 14 to 17 s, A tapped in the 12th second and B in the 20th.
    fn walk_pad(t: f32) -> PadState {
        PadState {
            buttons: if (12.0..13.0).contains(&t) {
                A
            } else if (20.0..20.3).contains(&t) {
                B
            } else {
                0
            },
            left_y: if t >= 10.0 { 1.0 } else { 0.0 },
            left_x: if t >= 15.0 { -0.5 } else { 0.0 },
            right_x: if (10.0..16.0).contains(&t) {
                (t - 10.0) / 6.0
            } else {
                0.0
            },
            right_trigger: if (14.0..17.0).contains(&t) { 0.6 } else { 0.0 },
            ..PadState::default()
        }
    }

    /// The walk of `walk_pad`, polled every 8 ms with a frame every `frame`
    /// seconds, as the input thread asks and the title presents.
    fn walk(frame: f64, game_seconds: f32) -> Vec<(f64, u64, PadState)> {
        let mut polls = Vec::new();
        let mut input = 0.0_f64;
        while (input / frame) * frame < f64::from(game_seconds) {
            input += 0.008;
            let frames = (input / frame).floor() as u64;
            polls.push((input, frames, walk_pad(frames as f32 * frame as f32)));
        }
        polls
    }

    /// The time of the one line that ends with `tail`.
    fn when(text: &str, tail: &str) -> f64 {
        let times: Vec<f64> = text
            .lines()
            .filter(|line| line.ends_with(tail))
            .filter_map(|line| line.split_whitespace().next()?.parse().ok())
            .collect();
        assert_eq!(times.len(), 1, "{tail} in {text}");
        times[0]
    }

    #[test]
    fn a_recorded_walk_replays_the_same_pads_at_the_same_times() {
        // 4 fps: 0.25 s a frame, the clamp of the profile.
        let polls = walk(0.25, 22.0);
        let text = recorded(&polls, 0.25);
        let script = parse(&text).expect("the recorder's file parses");
        let mut clock = GameTime::of(0.25);
        for &(input, frames, pad) in &polls {
            clock.advance(input, frames);
            let at = clock.seconds();
            let got = state(&script, at);
            assert!(
                agree(&got, &written(&pad)),
                "at {at:.2} game s the file gives {got:?}, the pad was {pad:?}"
            );
        }
        // Every control the walk moved is in the file, once, at the moment it
        // moved: the clock runs a poll behind the nominal frame, so a fraction
        // of a frame is allowed.
        let near = |at: f64, want: f64| (at - want).abs() <= 0.3;
        assert!(near(when(&text, " A down"), 12.0), "{text}");
        // A is held for the four frames of the 12th second, B for two.
        assert!(near(when(&text, " A up"), 12.75), "{text}");
        assert!(near(when(&text, " B down"), 20.0), "{text}");
        assert!(near(when(&text, " B up"), 20.25), "{text}");
        assert!(near(when(&text, " LY 1.00"), 10.0), "{text}");
        assert!(near(when(&text, " LX -0.50"), 15.0), "{text}");
        assert!(near(when(&text, " RT 0.60"), 14.0), "{text}");
        assert!(near(when(&text, " RT 0.00"), 17.0), "{text}");
    }

    /// A walk held still is one line, not one a poll: the file stays readable
    /// and a replay of it walks as far as the player did.
    #[test]
    fn a_hold_is_written_once() {
        let polls = walk(0.25, 22.0);
        let text = recorded(&polls, 0.25);
        let left_y = text
            .lines()
            .filter(|line| line.ends_with(" LY 1.00"))
            .count();
        assert_eq!(left_y, 1, "{text}");
        assert!(
            text.lines().skip(1).count() < 40,
            "{} lines for 22 game s",
            text.lines().skip(1).count()
        );
    }

    #[test]
    fn a_stall_holds_the_route_where_it_was() {
        // A loaded scene presents no frame: no game time passes, so a pad that
        // changes during the stall is written at the stalled time, not later.
        let mut clock = GameTime::of(1.0 / 15.0);
        clock.advance(0.5, 30);
        let stood = clock.seconds();
        let mut shown = Shown::default();
        let mut text = String::new();
        let forward = PadState {
            left_y: 1.0,
            ..PadState::default()
        };
        changes(&mut shown, &forward, stood, &mut text);
        for poll in 0..10 {
            clock.advance(30.5 + f64::from(poll) * 0.008, 30);
        }
        assert_eq!(clock.seconds(), stood, "no frame, no game time");
        changes(&mut shown, &PadState::default(), clock.seconds(), &mut text);
        assert_eq!(
            text,
            format!(
                "{:.2} LY 1.00\n{:.2} LY 0.00\n",
                hundredths(stood),
                hundredths(stood)
            )
        );
    }

    /// The reason for the step: a mouse and a stick at rest wobble below it and
    /// must not put a line in the file.
    #[test]
    fn noise_below_the_step_writes_nothing() {
        let mut polls = Vec::new();
        for poll in 0..500_u64 {
            let wobble = ((poll % 7) as f32 - 3.0) * 0.011;
            let look = ((poll % 5) as f32 - 2.0) * 0.014;
            let pad = PadState {
                left_x: wobble,
                left_y: -wobble,
                right_x: look,
                right_y: -look,
                left_trigger: (poll % 4) as f32 * 0.01,
                ..PadState::default()
            };
            polls.push((poll as f64 * 0.008, poll / 31, pad));
        }
        let text = recorded(&polls, 1.0 / 15.0);
        assert_eq!(text, "clock game\n", "noise wrote {text:?}");
        // The test is worth something only if a real movement does write.
        let mut real = polls;
        real.push((
            4.0,
            130,
            PadState {
                left_x: 0.2,
                ..PadState::default()
            },
        ));
        let text = recorded(&real, 1.0 / 15.0);
        assert_eq!(text.lines().count(), 2, "{text:?}");
        assert!(text.lines().nth(1).unwrap().ends_with(" LX 0.20"));
    }

    #[test]
    fn a_button_tap_is_a_down_and_an_up() {
        let mut polls = Vec::new();
        for frame in 0..20_u64 {
            let pad = PadState {
                buttons: if (4..6).contains(&frame) { A } else { 0 },
                ..PadState::default()
            };
            polls.push((frame as f64 * 0.25, frame, pad));
        }
        let text = recorded(&polls, 0.25);
        let taps: Vec<&str> = text.lines().skip(1).collect();
        assert_eq!(taps, ["1.00 A down", "1.50 A up"], "{text}");
        let script = parse(&text).expect("parses");
        assert_eq!(state(&script, 1.2).buttons, A);
        assert_eq!(state(&script, 1.6).buttons, 0);
    }

    /// A pad back at rest is written as rest, so a route ends standing still.
    #[test]
    fn letting_go_writes_rest() {
        let mut shown = Shown::default();
        let mut text = String::new();
        let held = PadState {
            buttons: X,
            left_y: 1.0,
            ..PadState::default()
        };
        changes(&mut shown, &held, 1.0, &mut text);
        changes(&mut shown, &PadState::default(), 2.0, &mut text);
        let script = parse(&text).expect("parses");
        assert_eq!(state(&script, 2.0), PadState::default(), "{text}");
    }
}
