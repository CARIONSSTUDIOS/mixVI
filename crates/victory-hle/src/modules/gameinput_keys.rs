//! macOS port: the `[input]` layout (`docs/plans/keyboard-mouse.md`). Keys and
//! mouse buttons fold into the pad inputs the title already reads, so the
//! title's own action tables do the work and nothing here needs PC support
//! from it. A child of `gameinput`, like `gameinput_menu.rs`: the host feeds
//! it, the rule here is plain Rust.
//!
//! Two layers over one pad: **on foot** (the base) and **driving**, which
//! replaces only the rows that clash. A car's throttle and brake are the
//! triggers on a GTA-style pad, not the left stick, so `W` has to send the
//! left stick on foot and the right trigger in a car, and `F` flips the layer
//! on its release. The layer shows in the window title and in one log line.
//!
//! Pad buttons follow the GTA console layout; keys follow the consensus of six
//! PC titles in the genre (`~/MIXVI-runs/kbm/layout-research.md`). The title's
//! own bindings are packed in an archive we cannot read, so every row can be
//! moved with one line of `[input.keys]` and the manual checks confirm them.

use std::collections::BTreeMap;

use victory_core::config::{Input, Layout as Configured};

use super::{A, B, DOWN, LEFT, LEFT_SHOULDER, LEFT_STICK, MENU, PadState, RIGHT};
use super::{RIGHT_SHOULDER, RIGHT_STICK, UP, VIEW, X, Y};

/// `` ` ``, the key under Esc: flips the layer and sends nothing.
pub(super) const RESYNC: u8 = 0xC0;
/// `F`, which sends Y and flips the layer when it comes up.
const ENTER_OR_LEAVE: u8 = b'F';
/// The five mouse buttons' virtual keys: left, right, middle, 4 and 5.
pub(super) const BUTTONS: [u8; 5] = [0x01, 0x02, 0x04, 0x05, 0x06];
/// The left button: the one a click takes the pointer back with.
pub(super) const LEFT_BUTTON: u8 = BUTTONS[0];

/// Which layer of the layout is in force.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum Layer {
    /// Out of a car: the base table.
    #[default]
    OnFoot,
    /// In a car: the base table with the driving rows over it.
    Driving,
}

impl Layer {
    /// What the window title and the log line call it.
    pub(super) fn name(self) -> &'static str {
        match self {
            Layer::OnFoot => "On foot",
            Layer::Driving => "Driving",
        }
    }
}

/// A pad axis the layout can push, and which way.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Axis {
    LeftX,
    LeftY,
    RightX,
    RightY,
}

/// A pad input the layout sends: one of the pad's buttons, a trigger held
/// down, or a stick pushed to an edge.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum PadInput {
    Button(u32),
    Trigger { left: bool },
    Axis { axis: Axis, direction: i8 },
}

/// A button of the pad.
const fn button(bit: u32) -> PadInput {
    PadInput::Button(bit)
}

/// A trigger held down.
const fn trigger(left: bool) -> PadInput {
    PadInput::Trigger { left }
}

/// A stick pushed to an edge.
const fn stick(axis: Axis, direction: i8) -> PadInput {
    PadInput::Axis { axis, direction }
}

/// Every pad input, by the name `[input.keys]` uses; tests beside the fold
/// check that each one is a table's own too.
const NAMED: [(&str, PadInput); 24] = [
    ("Menu", button(MENU)),
    ("View", button(VIEW)),
    ("A", button(A)),
    ("B", button(B)),
    ("X", button(X)),
    ("Y", button(Y)),
    ("Up", button(UP)),
    ("Down", button(DOWN)),
    ("Left", button(LEFT)),
    ("Right", button(RIGHT)),
    ("LeftShoulder", button(LEFT_SHOULDER)),
    ("RightShoulder", button(RIGHT_SHOULDER)),
    ("LeftStick", button(LEFT_STICK)),
    ("RightStick", button(RIGHT_STICK)),
    ("LeftTrigger", trigger(true)),
    ("RightTrigger", trigger(false)),
    ("LeftStickUp", stick(Axis::LeftY, 1)),
    ("LeftStickDown", stick(Axis::LeftY, -1)),
    ("LeftStickLeft", stick(Axis::LeftX, -1)),
    ("LeftStickRight", stick(Axis::LeftX, 1)),
    ("RightStickUp", stick(Axis::RightY, 1)),
    ("RightStickDown", stick(Axis::RightY, -1)),
    ("RightStickLeft", stick(Axis::RightX, -1)),
    ("RightStickRight", stick(Axis::RightX, 1)),
];

impl PadInput {
    /// The input `name` stands for, as `[input.keys]` spells it.
    fn from_name(name: &str) -> Option<PadInput> {
        let name = name.trim();
        NAMED
            .iter()
            .find(|(named, _)| named.eq_ignore_ascii_case(name))
            .map(|&(_, input)| input)
    }

    /// Sends this input on `pad`; two keys on one input do not add up past
    /// full deflection.
    fn apply(self, pad: &mut PadState) {
        match self {
            PadInput::Button(bit) => pad.buttons |= bit,
            PadInput::Trigger { left: true } => pad.left_trigger = 1.0,
            PadInput::Trigger { left: false } => pad.right_trigger = 1.0,
            PadInput::Axis { axis, direction } => {
                let sent = f32::from(direction);
                let axis = match axis {
                    Axis::LeftX => &mut pad.left_x,
                    Axis::LeftY => &mut pad.left_y,
                    Axis::RightX => &mut pad.right_x,
                    Axis::RightY => &mut pad.right_y,
                };
                *axis = (*axis + sent).clamp(-1.0, 1.0);
            }
        }
    }
}

/// The virtual keys a row's name stands for: both Shift keys, for one, since
/// that is how devices report a modifier.
pub(super) fn virtual_keys(name: &str) -> Option<Vec<u8>> {
    let name = name.trim();
    let keys = match name {
        "Space" => vec![0x20],
        "Shift" => vec![0xA0, 0xA1],
        "Ctrl" | "Control" => vec![0xA2, 0xA3],
        "Alt" => vec![0xA4, 0xA5],
        "Tab" => vec![0x09],
        "Esc" | "Escape" => vec![0x1B],
        "Enter" | "Return" => vec![0x0D],
        "Backspace" | "Back" => vec![0x08],
        "Up" => vec![0x26],
        "Down" => vec![0x28],
        "Left" => vec![0x25],
        "Right" => vec![0x27],
        "Backquote" | "Quote" | "`" => vec![RESYNC],
        "MouseLeft" | "Mouse1" => vec![0x01],
        "MouseRight" | "Mouse2" => vec![0x02],
        "MouseMiddle" | "Mouse3" => vec![0x04],
        "Mouse4" => vec![0x05],
        "Mouse5" => vec![0x06],
        k if k.len() == 1 && k.as_bytes()[0].is_ascii_alphanumeric() => {
            vec![k.as_bytes()[0].to_ascii_uppercase()]
        }
        _ => return None,
    };
    Some(keys)
}

/// One line of the layout: the keys that send `input`.
#[derive(Clone, Debug, PartialEq)]
struct Row {
    /// The name `[input.keys]` moves the row by.
    name: String,
    keys: Vec<u8>,
    input: PadInput,
}

/// On foot: the base table (`docs/plans/keyboard-mouse.md`, "The layout").
const ON_FOOT: [(&str, PadInput); 24] = [
    ("W", stick(Axis::LeftY, 1)),
    ("S", stick(Axis::LeftY, -1)),
    ("A", stick(Axis::LeftX, -1)),
    ("D", stick(Axis::LeftX, 1)),
    ("MouseRight", trigger(true)),
    ("MouseLeft", trigger(false)),
    ("Shift", button(A)),
    ("Space", button(X)),
    ("R", button(B)),
    ("F", button(Y)),
    ("E", button(RIGHT)),
    ("Q", button(RIGHT_SHOULDER)),
    ("Tab", button(LEFT_SHOULDER)),
    ("Ctrl", button(LEFT_STICK)),
    ("C", button(RIGHT_STICK)),
    ("V", button(VIEW)),
    ("Up", button(UP)),
    ("Down", button(DOWN)),
    ("Left", button(LEFT)),
    ("Right", button(RIGHT)),
    ("Esc", button(MENU)),
    ("P", button(MENU)),
    ("Enter", button(A)),
    ("Backspace", button(B)),
];

/// Driving: the rows that clash, by name; every other row stays as on foot.
const DRIVING: [(&str, PadInput); 12] = [
    ("W", trigger(false)),
    ("S", trigger(true)),
    ("A", stick(Axis::LeftX, -1)),
    ("D", stick(Axis::LeftX, 1)),
    ("Space", button(RIGHT_SHOULDER)),
    ("Shift", stick(Axis::LeftY, 1)),
    ("Ctrl", stick(Axis::LeftY, -1)),
    ("MouseLeft", button(LEFT_SHOULDER)),
    ("MouseRight", button(LEFT_SHOULDER)),
    ("E", button(LEFT_STICK)),
    ("Q", button(LEFT)),
    ("H", button(RIGHT)),
];

/// `console`: the keys keyboard play had before keyboard and mouse support,
/// row for row.
const CONSOLE: [(&str, PadInput); 24] = [
    ("Esc", button(MENU)),
    ("Tab", button(VIEW)),
    ("Enter", button(A)),
    ("Backspace", button(B)),
    ("X", button(X)),
    ("Y", button(Y)),
    ("Up", button(UP)),
    ("Down", button(DOWN)),
    ("Left", button(LEFT)),
    ("Right", button(RIGHT)),
    ("Q", button(LEFT_SHOULDER)),
    ("E", button(RIGHT_SHOULDER)),
    ("F", button(LEFT_STICK)),
    ("H", button(RIGHT_STICK)),
    ("W", stick(Axis::LeftY, 1)),
    ("S", stick(Axis::LeftY, -1)),
    ("A", stick(Axis::LeftX, -1)),
    ("D", stick(Axis::LeftX, 1)),
    ("I", stick(Axis::RightY, 1)),
    ("K", stick(Axis::RightY, -1)),
    ("J", stick(Axis::RightX, -1)),
    ("L", stick(Axis::RightX, 1)),
    ("Z", trigger(true)),
    ("C", trigger(false)),
];

/// The rows of a table, with each name turned into its virtual keys.
fn rows(table: &[(&str, PadInput)]) -> Vec<Row> {
    table
        .iter()
        .map(|&(name, input)| Row {
            name: name.to_owned(),
            keys: virtual_keys(name).unwrap_or_default(),
            input,
        })
        .collect()
}

/// Puts `row` among `rows`: the row of that name is replaced, or it is added.
fn set(rows: &mut Vec<Row>, row: Row) {
    match rows
        .iter_mut()
        .find(|r| r.name.eq_ignore_ascii_case(&row.name))
    {
        Some(existing) => *existing = row,
        None => rows.push(row),
    }
}

/// The `[input]` layout: the two layers' tables, and whether the layer flips.
#[derive(Debug)]
pub(super) struct Layout {
    on_foot: Vec<Row>,
    driving: Vec<Row>,
    /// `pc`: two layers, and the mouse turning the right stick.
    pc: bool,
}

impl Layout {
    /// The layout `input` names, with its `[input.keys]` rows over it.
    pub(super) fn new(input: &Input) -> Layout {
        let mut layout = match input.layout {
            Configured::Pc => {
                let on_foot = rows(&ON_FOOT);
                Layout {
                    driving: driving_table(&on_foot),
                    on_foot,
                    pc: true,
                }
            }
            Configured::Console => Layout {
                on_foot: rows(&CONSOLE),
                driving: Vec::new(),
                pc: false,
            },
        };
        layout.overridden(&input.keys);
        layout
    }

    /// `pc`: two layers, and the mouse on the right stick.
    pub(super) fn pc(&self) -> bool {
        self.pc
    }

    /// The pad `held` (virtual keys) sends in `layer`.
    pub(super) fn fold(&self, layer: Layer, held: &[u8]) -> PadState {
        // The console layout has one layer: a flip must not empty the pad.
        let layer = if self.pc { layer } else { Layer::OnFoot };
        let mut pad = PadState::default();
        for row in self.table(layer) {
            if row.keys.iter().any(|key| held.contains(key)) {
                row.input.apply(&mut pad);
            }
        }
        pad
    }

    fn table(&self, layer: Layer) -> &[Row] {
        match layer {
            Layer::OnFoot => &self.on_foot,
            Layer::Driving => &self.driving,
        }
    }

    /// `[input.keys]`: one line per key, `drive.` for the driving layer.
    fn overridden(&mut self, keys: &BTreeMap<String, String>) {
        for (name, input) in keys {
            let (name, driving) = match name.trim().strip_prefix("drive.") {
                Some(key) => (key.trim(), true),
                None => (name.trim(), false),
            };
            let Some(input) = PadInput::from_name(input) else {
                tracing::warn!(
                    key = name,
                    value = input,
                    "input.keys: no pad input by that name; the row stays as it is"
                );
                continue;
            };
            let Some(keys) = virtual_keys(name) else {
                tracing::warn!(
                    key = name,
                    "input.keys: no key by that name; the row stays as it is"
                );
                continue;
            };
            let row = Row {
                name: name.to_owned(),
                keys,
                input,
            };
            if driving {
                if !self.pc {
                    tracing::warn!(
                        key = name,
                        "input.keys: the console layout has one layer; 'drive.' is left out"
                    );
                    continue;
                }
                set(&mut self.driving, row);
                continue;
            }
            // A driving row of the same name keeps its own input.
            let own = DRIVING
                .iter()
                .any(|(name, _)| name.eq_ignore_ascii_case(&row.name));
            if self.pc && !own {
                set(&mut self.driving, row.clone());
            }
            set(&mut self.on_foot, row);
        }
    }
}

/// The driving table: the on-foot rows with the driving rows over them.
fn driving_table(on_foot: &[Row]) -> Vec<Row> {
    let mut rows = on_foot.to_vec();
    for row in driving_rows() {
        set(&mut rows, row);
    }
    rows
}

fn driving_rows() -> Vec<Row> {
    DRIVING
        .iter()
        .map(|&(name, input)| Row {
            name: name.to_owned(),
            keys: virtual_keys(name).unwrap_or_default(),
            input,
        })
        .collect()
}

/// The scripted keys (`VICTORY_KEYS`) as a pad. Their names are the console
/// table's, whatever `[input]` says, so a route plays the same in either
/// layout.
#[cfg(any(test, feature = "diagnostics"))]
pub(super) fn console_fold(keys: &[super::KeyState]) -> PadState {
    static CONSOLE_LAYOUT: std::sync::LazyLock<Layout> = std::sync::LazyLock::new(|| Layout {
        on_foot: rows(&CONSOLE),
        driving: Vec::new(),
        pc: false,
    });
    let held: Vec<u8> = keys.iter().map(|k| k.virtual_key).collect();
    CONSOLE_LAYOUT.fold(Layer::OnFoot, &held)
}

/// The two layers and the keys that change them: `F` on its release (it sends
/// Y too), `` ` `` on its press (it sends nothing at all), to resync when the
/// title changes vehicle without us (a locked door, a cutscene, being pulled
/// out of a car).
#[derive(Debug, Default)]
pub(super) struct Flipper {
    layer: Layer,
    enter: bool,
    resync: bool,
}

impl Flipper {
    /// The layer in force.
    pub(super) fn layer(&self) -> Layer {
        self.layer
    }

    /// The keys of one poll: `Some(layer)` when the layer changed.
    pub(super) fn step(&mut self, held: &[u8]) -> Option<Layer> {
        let enter = held.contains(&ENTER_OR_LEAVE);
        let resync = held.contains(&RESYNC);
        let changed = (self.enter && !enter) || (resync && !self.resync);
        self.enter = enter;
        self.resync = resync;
        if !changed {
            return None;
        }
        self.layer = match self.layer {
            Layer::OnFoot => Layer::Driving,
            Layer::Driving => Layer::OnFoot,
        };
        Some(self.layer)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use victory_core::config::Mouse;

    fn layout(layout: Configured) -> Layout {
        Layout::new(&Input {
            layout,
            ..Default::default()
        })
    }

    fn pc() -> Layout {
        layout(Configured::Pc)
    }

    /// Sends `keys` through the layout and gives the pad it reaches.
    fn fold(layout: &Layout, layer: Layer, keys: &[u8]) -> PadState {
        layout.fold(layer, keys)
    }

    /// The console layout has no driving layer, so its keys work whatever
    /// the layer says.
    #[test]
    fn the_console_layout_ignores_the_layer() {
        let console = layout(Configured::Console);
        for key in [b'I', b'J', b'K', b'L'] {
            assert_eq!(
                fold(&console, Layer::Driving, &[key]),
                fold(&console, Layer::OnFoot, &[key]),
            );
        }
        assert_ne!(fold(&console, Layer::Driving, &[b'I']), PadState::default());
    }

    fn axes(pad: PadState) -> (f32, f32, f32, f32) {
        (pad.left_x, pad.left_y, pad.right_x, pad.right_y)
    }

    /// Every row is a key name and a pad input with a name of its own, and no
    /// name is used twice, so `[input.keys]` can move any row of either layer.
    #[test]
    fn every_row_is_a_key_and_a_pad_input_we_can_name() {
        for table in [&ON_FOOT[..], &DRIVING[..], &CONSOLE[..]] {
            let mut seen: Vec<&str> = Vec::new();
            for (name, input) in table {
                assert!(virtual_keys(name).is_some(), "{name} is not a key");
                let named = NAMED
                    .iter()
                    .find(|(_, each)| each == input)
                    .map(|(named, _)| *named);
                assert!(named.is_some(), "{name} sends an input with no name");
                // And that name is the one the config can move it by.
                assert_eq!(PadInput::from_name(named.unwrap()), Some(*input));
                // One row per key name: nothing is shadowed.
                assert!(!seen.contains(&name), "{name} is in the table twice");
                seen.push(name);
            }
        }
        // The names themselves are unique ...
        let mut named: Vec<&str> = NAMED.iter().map(|(name, _)| *name).collect();
        let all = named.len();
        named.sort_unstable();
        named.dedup();
        assert_eq!(named.len(), all);
        // ... and the pc tables together send every one of them but the right
        // stick's own edges, which are the mouse's.
        let name_of = |input: &PadInput| -> &'static str {
            NAMED
                .iter()
                .find(|(_, each)| each == input)
                .map(|(name, _)| *name)
                .unwrap()
        };
        let mut sent: Vec<&str> = ON_FOOT
            .iter()
            .chain(DRIVING.iter())
            .map(|(_, input)| name_of(input))
            .collect();
        sent.sort_unstable();
        sent.dedup();
        for (name, _) in NAMED.iter().filter(|(name, _)| !name.starts_with("RightStick")) {
            assert!(sent.contains(name), "{name} is sent by no row");
        }
    }

    #[test]
    fn the_pc_layout_sends_the_plan_tables() {
        let pc = pc();
        // WASD walks and strafes.
        assert_eq!(
            axes(fold(&pc, Layer::OnFoot, &[b'W'])),
            (0.0, 1.0, 0.0, 0.0)
        );
        assert_eq!(
            axes(fold(&pc, Layer::OnFoot, &[b'A'])),
            (-1.0, 0.0, 0.0, 0.0)
        );
        // W and D at once are a full diagonal.
        assert_eq!(
            axes(fold(&pc, Layer::OnFoot, &[b'W', b'D'])),
            (1.0, 1.0, 0.0, 0.0)
        );
        // The mouse buttons are the triggers on foot: right aims, left fires.
        let aim = fold(&pc, Layer::OnFoot, &[0x02]);
        assert_eq!((aim.left_trigger, aim.right_trigger), (1.0, 0.0));
        let fire = fold(&pc, Layer::OnFoot, &[0x01]);
        assert_eq!((fire.left_trigger, fire.right_trigger), (0.0, 1.0));
        // Shift is A, Space X, R B, F Y, E the d-pad's right, Q the right
        // shoulder, Tab the left one, Ctrl the left stick's click, C the right
        // one's, V the View button.
        assert_eq!(fold(&pc, Layer::OnFoot, &[0xA0]).buttons, A);
        assert_eq!(fold(&pc, Layer::OnFoot, &[0xA1]).buttons, A);
        assert_eq!(fold(&pc, Layer::OnFoot, &[0x20]).buttons, X);
        assert_eq!(fold(&pc, Layer::OnFoot, &[b'R']).buttons, B);
        assert_eq!(fold(&pc, Layer::OnFoot, &[b'F']).buttons, Y);
        assert_eq!(fold(&pc, Layer::OnFoot, &[b'E']).buttons, RIGHT);
        assert_eq!(fold(&pc, Layer::OnFoot, &[b'Q']).buttons, RIGHT_SHOULDER);
        assert_eq!(fold(&pc, Layer::OnFoot, &[0x09]).buttons, LEFT_SHOULDER);
        assert_eq!(fold(&pc, Layer::OnFoot, &[0xA2]).buttons, LEFT_STICK);
        assert_eq!(fold(&pc, Layer::OnFoot, &[b'C']).buttons, RIGHT_STICK);
        assert_eq!(fold(&pc, Layer::OnFoot, &[b'V']).buttons, VIEW);
        // The arrows are the d-pad; Enter and Backspace are A and B.
        for (key, button) in [
            (0x26, UP),
            (0x28, DOWN),
            (0x25, LEFT),
            (0x27, RIGHT),
            (0x0D, A),
            (0x08, B),
        ] {
            assert_eq!(fold(&pc, Layer::OnFoot, &[key]).buttons, button);
        }
        // Two keys reach one pad input.
        assert_eq!(fold(&pc, Layer::OnFoot, &[0x1B, b'P']).buttons, MENU);
        assert_eq!(fold(&pc, Layer::OnFoot, &[0x0D, 0xA0]).buttons, A);
    }

    #[test]
    fn the_driving_layer_sends_the_triggers_and_keeps_the_rest() {
        let pc = pc();
        // In a car W is the throttle and the left stick stays centred, so
        // walking forward cannot fire.
        let throttle = fold(&pc, Layer::Driving, &[b'W']);
        assert_eq!(throttle.right_trigger, 1.0);
        assert_eq!(throttle.left_y, 0.0);
        assert_eq!(throttle.left_trigger, 0.0);
        // On foot, the other way round.
        let walk = fold(&pc, Layer::OnFoot, &[b'W']);
        assert_eq!((walk.right_trigger, walk.left_y), (0.0, 1.0));
        let brake = fold(&pc, Layer::Driving, &[b'S']);
        assert_eq!((brake.left_trigger, brake.left_y), (1.0, 0.0));
        // A and D steer; Space is the handbrake; Shift and Ctrl lean.
        assert_eq!(
            axes(fold(&pc, Layer::Driving, &[b'A'])),
            (-1.0, 0.0, 0.0, 0.0)
        );
        assert_eq!(fold(&pc, Layer::Driving, &[0x20]).buttons, RIGHT_SHOULDER);
        assert_eq!(
            axes(fold(&pc, Layer::Driving, &[0xA0])),
            (0.0, 1.0, 0.0, 0.0)
        );
        assert_eq!(
            axes(fold(&pc, Layer::Driving, &[0xA3])),
            (0.0, -1.0, 0.0, 0.0)
        );
        // Both mouse buttons are the shoulder; E the horn is the left
        // stick's click; Q the radio and H the headlights.
        assert_eq!(fold(&pc, Layer::Driving, &[0x01]).buttons, LEFT_SHOULDER);
        assert_eq!(fold(&pc, Layer::Driving, &[0x02]).buttons, LEFT_SHOULDER);
        assert_eq!(fold(&pc, Layer::Driving, &[b'E']).buttons, LEFT_STICK);
        assert_eq!(fold(&pc, Layer::Driving, &[b'Q']).buttons, LEFT);
        assert_eq!(fold(&pc, Layer::Driving, &[b'H']).buttons, RIGHT);
        // Rows the driving layer does not name fall through to on foot.
        assert_eq!(fold(&pc, Layer::Driving, &[b'R']).buttons, B);
        assert_eq!(fold(&pc, Layer::Driving, &[b'C']).buttons, RIGHT_STICK);
        assert_eq!(fold(&pc, Layer::Driving, &[0x1B]).buttons, MENU);
    }

    #[test]
    fn f_flips_the_layer_on_its_release_and_backquote_flips_at_once() {
        let mut flip = Flipper::default();
        assert_eq!(flip.layer(), Layer::OnFoot);
        // Held: not yet.
        assert_eq!(flip.step(&[b'F']), None);
        assert_eq!(flip.layer(), Layer::OnFoot);
        // Released: driving.
        assert_eq!(flip.step(&[]), Some(Layer::Driving));
        assert_eq!(flip.layer(), Layer::Driving);
        // Held and released again: on foot.
        assert_eq!(flip.step(&[b'F']), None);
        assert_eq!(flip.step(&[]), Some(Layer::OnFoot));
        // `` ` `` flips on its press, and only once while it is held.
        assert_eq!(flip.step(&[RESYNC]), Some(Layer::Driving));
        assert_eq!(flip.step(&[RESYNC]), None);
        assert_eq!(flip.step(&[]), None);
        assert_eq!(flip.step(&[RESYNC]), Some(Layer::OnFoot));
    }

    /// The resync key sends nothing at all: it is in no table.
    #[test]
    fn backquote_reaches_no_pad_input() {
        let pc = pc();
        for layer in [Layer::OnFoot, Layer::Driving] {
            assert_eq!(fold(&pc, layer, &[RESYNC]), PadState::default());
        }
    }

    #[test]
    fn the_console_layout_is_todays_keys_row_for_row() {
        let console = layout(Configured::Console);
        // What `FALLBACK_BUTTONS` and `fallback` sent before the layout.
        let keys = [
            (0x1B, MENU, 0.0, 0.0, 0.0),
            (0x09, VIEW, 0.0, 0.0, 0.0),
            (0x0D, A, 0.0, 0.0, 0.0),
            (0x08, B, 0.0, 0.0, 0.0),
            (b'X', X, 0.0, 0.0, 0.0),
            (b'Y', Y, 0.0, 0.0, 0.0),
            (0x26, UP, 0.0, 0.0, 0.0),
            (0x28, DOWN, 0.0, 0.0, 0.0),
            (0x25, LEFT, 0.0, 0.0, 0.0),
            (0x27, RIGHT, 0.0, 0.0, 0.0),
            (b'Q', LEFT_SHOULDER, 0.0, 0.0, 0.0),
            (b'E', RIGHT_SHOULDER, 0.0, 0.0, 0.0),
            (b'F', LEFT_STICK, 0.0, 0.0, 0.0),
            (b'H', RIGHT_STICK, 0.0, 0.0, 0.0),
            (b'W', 0, 0.0, 1.0, 0.0),
            (b'S', 0, 0.0, -1.0, 0.0),
            (b'A', 0, -1.0, 0.0, 0.0),
            (b'D', 0, 1.0, 0.0, 0.0),
            (b'Z', 0, 0.0, 0.0, 1.0),
            (b'C', 0, 0.0, 0.0, -1.0),
        ];
        for (key, buttons, left_x, left_y, trigger) in keys {
            let pad = fold(&console, Layer::OnFoot, &[key]);
            assert_eq!(pad.buttons, buttons, "{key:#x}");
            assert_eq!((pad.left_x, pad.left_y), (left_x, left_y), "{key:#x}");
            let trigger = if trigger > 0.0 {
                (1.0, 0.0)
            } else if trigger < 0.0 {
                (0.0, 1.0)
            } else {
                (0.0, 0.0)
            };
            assert_eq!((pad.left_trigger, pad.right_trigger), trigger, "{key:#x}");
        }
        // I J K L are the right stick, and the mouse is not a device here.
        assert_eq!(
            axes(fold(&console, Layer::OnFoot, &[b'I'])),
            (0.0, 0.0, 0.0, 1.0)
        );
        assert_eq!(
            axes(fold(&console, Layer::OnFoot, &[b'J'])),
            (0.0, 0.0, -1.0, 0.0)
        );
        assert_eq!(
            axes(fold(&console, Layer::OnFoot, &[b'K'])),
            (0.0, 0.0, 0.0, -1.0)
        );
        assert_eq!(
            axes(fold(&console, Layer::OnFoot, &[b'L'])),
            (0.0, 0.0, 1.0, 0.0)
        );
        assert_eq!(fold(&console, Layer::OnFoot, &[0x01]), PadState::default());
    }

    /// The scripted keys keep the console table's names, whatever `[input]`
    /// says, so a `VICTORY_KEYS` route plays the same in either layout.
    #[test]
    fn the_scripted_keys_use_the_console_table() {
        let key = |virtual_key: u8| super::super::KeyState {
            virtual_key,
            ..Default::default()
        };
        let pad = console_fold(&[key(b'L'), key(0x0D)]);
        assert_eq!((pad.buttons, pad.right_x), (A, 1.0));
    }

    #[test]
    fn a_line_of_input_keys_moves_one_row() {
        let mut keys = BTreeMap::new();
        keys.insert("W".to_owned(), "RightStickUp".to_owned());
        keys.insert("drive.W".to_owned(), "RightStickDown".to_owned());
        keys.insert("I".to_owned(), "LeftTrigger".to_owned());
        let pc = Layout::new(&Input {
            keys,
            ..Default::default()
        });
        assert_eq!(
            axes(fold(&pc, Layer::OnFoot, &[b'W'])),
            (0.0, 0.0, 0.0, 1.0)
        );
        assert_eq!(
            axes(fold(&pc, Layer::Driving, &[b'W'])),
            (0.0, 0.0, 0.0, -1.0)
        );
        // A key the table does not name works too.
        assert_eq!(fold(&pc, Layer::OnFoot, &[b'I']).left_trigger, 1.0);
        // And the driving row of a key stays what it was unless moved.
        let mut keys = BTreeMap::new();
        keys.insert("A".to_owned(), "B".to_owned());
        let pc = Layout::new(&Input {
            keys,
            ..Default::default()
        });
        assert_eq!(fold(&pc, Layer::OnFoot, &[b'A']).buttons, B);
        assert_eq!(
            axes(fold(&pc, Layer::Driving, &[b'A'])),
            (-1.0, 0.0, 0.0, 0.0)
        );
    }

    #[test]
    fn a_line_that_names_nothing_known_changes_nothing() {
        let mut keys = BTreeMap::new();
        keys.insert("W".to_owned(), "Throttle".to_owned());
        keys.insert("Nonexistent".to_owned(), "A".to_owned());
        let pc = Layout::new(&Input {
            keys,
            ..Default::default()
        });
        assert_eq!(
            axes(fold(&pc, Layer::OnFoot, &[b'W'])),
            (0.0, 1.0, 0.0, 0.0)
        );
        // The console layout has one layer, so 'drive.' names nothing.
        let mut keys = BTreeMap::new();
        keys.insert("drive.W".to_owned(), "RightTrigger".to_owned());
        let console = Layout::new(&Input {
            layout: Configured::Console,
            keys,
            ..Default::default()
        });
        assert_eq!(
            axes(fold(&console, Layer::OnFoot, &[b'W'])),
            (0.0, 1.0, 0.0, 0.0)
        );
    }

    /// No `[input]` at all: WASD, the mouse, two layers.
    #[test]
    fn the_defaults_are_the_pc_layout() {
        let pc = Layout::new(&Input::default());
        // Two layers: W drives in a car and walks out of one.
        assert_eq!(fold(&pc, Layer::Driving, &[b'W']).right_trigger, 1.0);
        assert_eq!(fold(&pc, Layer::OnFoot, &[b'W']).left_y, 1.0);
        assert_eq!(Input::default().layout, Configured::Pc);
        assert_eq!(Input::default().mouse, Mouse::Raw);
        assert_eq!(
            axes(fold(&pc, Layer::OnFoot, &[b'W'])),
            (0.0, 1.0, 0.0, 0.0)
        );
    }
}
