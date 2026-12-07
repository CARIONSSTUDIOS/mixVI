# Keyboard and mouse

Every control playable on a keyboard and mouse, PC style: WASD to move, the
mouse to look, mouse buttons to aim and fire. This is a plan. No implementation
is in it, and nothing here was run against the game.

## Scope

In: the mouse as a look device and two mouse buttons as pad inputs; a PC key
layout over the stand-in pad; mouse capture and release; an `[input]` section of
`victory.toml` for the layout and sensitivity.

Out: anything that needs the title's own PC input support, or a pointer drawn by
the title. See "Out of scope".

## What the code shows today

- The title reads input only through our `gameinput.dll`
  (`crates/victory-hle/src/modules/gameinput.rs`, one export). Pads come from
  XInput slots 0-3. While no pad is connected the keyboard drives one stand-in
  pad (`FALLBACK_BUTTONS`, `fallback`), and the keyboard is also handed out as
  a device of its own.
- There is no mouse anywhere: no mouse device is enumerated, a reading's mouse
  accessor (vtable 0x80, `GetMouseState`) is `nothing`, and no cursor function
  is called in the tree.
- Keys are polled, not messaged: `GetAsyncKeyState` over virtual keys 0x08 to
  0xFE (mouse buttons deliberately left out) on an 8 ms thread, and only while
  the foreground window belongs to our process (`focused()`).
- The focused window is ours. A title's window is made message-only and a
  stand-in of ours is shown in its place, on a thread that reads its messages
  and nothing else (`lifecycle.rs`, `stand_in_proc`, `pump`). So we own a window
  procedure and a message loop to hang mouse messages, capture and raw input on.
- Would the title use a keyboard or mouse device of its own if we offered one?
  The code cannot say: our keyboard device is created and given key readings,
  but nothing shows the title acting on them, while what gets the title past its
  screens is the pad reading (`VICTORY_KEYS` presses drive the pad). The mouse
  reading would return nothing today even if the title asked. One log line
  settles it (`VICTORY_INPUT_KINDS`, below).
- Open question while reading: `KEYBOARD_KIND` is 0x10. In GameInput's published
  enum the keyboard is 0x04 and 0x10 is touch; the pad kind 0x40000 matches it.
  If 0x10 is wrong, no title can see our keyboard device, which would explain
  why the pad has always been the thing that works. The same log line answers
  this too. Neither answer changes the route below.

Route: keep the pad reading as the seam. The layout maps keys and the mouse onto
pad inputs, and the title's own action tables do the rest. Building native
keyboard and mouse support would need the title to have PC action bindings,
which a console build does not have to have.

## Files

- `crates/victory-hle/src/modules/gameinput_keys.rs` (new): the layout table, its
  parse, and the keys plus mouse buttons to pad-input fold. Pure, tests beside
  it. A child of `gameinput`, like `gameinput_menu.rs` and `gameinput_script.rs`,
  so the upstream shape of `gameinput.rs` survives.
- `crates/victory-hle/src/modules/gameinput_mouse.rs` (new): the motion to stick
  maths, pure; and, under `cfg(windows)`, capture, raw input and cursor calls.
- `crates/victory-hle/src/modules/gameinput.rs`: `Source` gains `mouse`,
  `fallback` becomes the layout's fold, the accumulator resets on hand-out, and
  the `VICTORY_INPUT_KINDS` line.
- `crates/victory-hle/Cargo.toml`: feature `Win32_UI_Input` for
  `RegisterRawInputDevices` and `GetRawInputData` (the rest is already in use
  under `Win32_UI_WindowsAndMessaging`).
- `crates/victory-hle/src/modules/lifecycle.rs`: the stand-in's procedure answers
  `WM_INPUT` and `WM_SETCURSOR` and passes them to `gameinput`.
- `crates/victory-core/src/config.rs`, `apps/victory/src/run.rs`,
  `victory.example.toml`: the `[input]` section and the setter that hands it to
  the runtime.
- `docs/macos.md`: the Controls table gains the mouse and the new keys, the
  switch table gains the new row.

## Seams

1. `Source` (`pad`, `keys`, `mouse`, `rumble`) is the one place the host is read,
   and the tests already have a fake for it.
2. `fallback` / `stand_in` is where keys become a pad: the layout replaces the
   fixed table and the right stick is the mouse's.
3. `Mac::handed` is already the hand-out edge (called from `GetCurrentReading`
   and `GetTemporalReading`). The motion accumulator clears there.
4. `focused()` drives capture: on, then release and drop pending motion when the
   foreground window is someone else's.
5. `lifecycle`'s stand-in procedure is the only window procedure of ours, so
   `WM_INPUT`, `WM_SETCURSOR` and `ClipCursor` hang on it.
6. `Config` and the `use_*` setters in `run.rs` are how the file reaches the
   runtime, as `fidelityfx::use_host_dir` and `d3d12x::use_shader_cache` do.

## The layout

One table, pad input to key or mouse button. The title decides what a pad input
means in context, so one key can reach different actions on foot, in a car and
in a menu.

| Pad input | Default | What it lands on |
|---|---|---|
| left stick | W A S D | walk, steer, throttle |
| right stick | mouse | look and aim; I J K L kept as the alternative |
| left trigger | right mouse button | aim; brake and reverse |
| right trigger | left mouse button | fire; throttle |
| A | Space, Shift | jump; sprint held; handbrake; confirm |
| B | E | interact, melee empty-handed; back in menus |
| X | F | enter and leave a vehicle |
| Y | C | camera, switch weapon |
| left shoulder | Q | cover; look behind |
| right shoulder | R | reload; horn |
| left stick click | Ctrl | crouch, stealth |
| right stick click | V | melee takedown |
| d-pad up | Up arrow | phone |
| d-pad down, left, right | Down, Left, Right arrows | radio, map zoom, indicator |
| View | Tab | weapon wheel; map |
| Menu | Esc, P | pause; map |
| (menus) | arrows, Enter, Backspace | no pointer; Esc releases the capture |

Conflicts are the title's to resolve, and they are the usual ones: A is jump,
sprint, throttle and confirm; B is interact in the world and back in a menu; Esc
is both the pause menu and the release of the cursor.

## Mouse look

- Read: raw input first. Register with `RegisterRawInputDevices` and a null
  target, so only our foreground window receives; the stand-in's procedure takes
  `WM_INPUT`, `GetRawInputData` gives `RAWMOUSE`'s `lLastX` and `lLastY`, and the
  motion is added to two atomics that the poll thread reads.
- Fallback `mouse = 'cursor'`: `GetCursorPos`, delta from the window centre,
  `SetCursorPos` back to the centre. A late warp answering is dropped by a
  per-poll limit (300 px), and the warp happens only when the pointer is more
  than a few pixels off centre, so the two do not fight.
- Buttons: `GetAsyncKeyState` for the five button keys while captured, appended
  to the key list the layout sees and never to the keyboard device's reading.
- Motion to stick: accumulate the motion since the title last took a reading of
  the stand-in pad. Per axis, stick = clamp(accumulated x sensitivity / 60), then
  scale the pair radially to length 1 at most so a diagonal is not faster. `dy`
  is negated: screen down is stick down.
- This way the turn follows mouse distance, not mouse speed, and a slow frame
  loses nothing: at 2 to 4 fps the title takes one reading per frame and gets
  every pixel since its last one.
- No drift: the value is recomputed from the motion since the last hand-out, so a
  still mouse hands 0 and the stick is centred. Nothing accumulates over time.
- Curve: linear. The title already applies its own stick acceleration and
  possibly aim assist, and a curve on top compounds both. Add `mouse_curve` only
  if the manual check says aiming is twitchy.
- Capture: hide the pointer for the window (`WM_SETCURSOR` returns 1 after
  `SetCursor(null)`, not `ShowCursor`, so no counter is left unbalanced), clip it
  to the window (`ClipCursor` on the foreground window's client rect). Cmd-Tab
  loses the foreground window: release the clip, restore the pointer, drop
  pending motion.
- Esc: hand the pad's Menu and release the capture, so the pointer is free while
  the pause menu is up and the menu stays arrow and Enter driven. A left click in
  the window after that recaptures, and that click is swallowed so it cannot
  fire.
- Wine: one log line on the first `WM_INPUT` after a capture says whether raw
  input reaches us here. If it never comes, `mouse = 'cursor'` is the mode to
  use. `ClipCursor`, `SetCursorPos` and hiding the pointer are all things Wine's
  macOS driver carries.

## Configuration

```toml
[input]
# 'pc' is the table above. 'console' is today's keys: I J K L, no mouse.
layout = 'pc'
# 'cursor' recentres the pointer instead of reading raw input.
mouse = 'raw'
# 1.0 is full stick deflection from 60 px of motion between two polls.
mouse_sensitivity = 1.0
# 'pad': a connected pad takes over, as today. 'both': both drive one pad.
when_pad = 'pad'
```

- Parsed in `victory-core` (its `deny_unknown_fields` extended), handed to the
  runtime from `run.rs`. `VICTORY_MOUSE_SENSITIVITY` overrides the file for
  tuning; the layout has no env var, so it cannot be mistyped at a console.
- Off until measured, as `DEVELOPING.md` asks: the first commits default to
  `layout = 'console'`, which is exactly today's behaviour, and the last commit
  flips the default to `'pc'` once the manual list passes.
- With a real pad, `when_pad = 'pad'` keeps today's rule (`(!any_pad)`); `'both'`
  reuses `mac::merged` and `one_pad` so the keyboard, the mouse and the pad drive
  one pad together.

## Verification

Host tests, `cargo test --workspace` on the Mac, no game and no Wine:

- the default layout names every pad input once, and every key in it names a pad
  input; `'console'` reproduces today's table row for row;
- the fold: right mouse button reaches the left trigger, left the right trigger,
  Shift reaches A, two keys reach one pad input;
- motion to stick: 30 px in one poll at 1.0 is 0.5; both axes give length 1 after
  the radial clamp; no motion gives 0; the `dy` sign; the accumulator survives
  picks and clears on hand-out; the cursor mode drops a 400 px jump;
- focus off: no motion, no buttons, pending motion dropped;
- `[input]`: defaults hold, an unknown key still fails, `VICTORY_MOUSE_SENSITIVITY`
  overrides the file.

Manual checks, in game, normal launch, no pad connected (the user does these;
this plan ran nothing):

1. the camera turns with the mouse; 10 s of a still mouse leaves it still, and
   the `VICTORY_INPUT_WATCH=1` line shows the right stick back at 0.00;
2. right button aims, left fires, R reloads; walking, sprint held, Space jumps;
3. Esc opens the pause menu with the pointer free; arrows and Enter move it; a
   click in the window recaptures without firing;
4. Cmd-Tab away and back: pointer visible, nothing stuck, motion from before the
   switch not applied after it; recapture on click;
5. F enters and leaves a vehicle; W and S drive, Space is the handbrake, E the
   horn, C looks behind;
6. a real pad connected: the keyboard and mouse do nothing and the pad plays as
   before; with `when_pad = 'both'` both work;
7. sensitivity: a known sweep turns a known angle, so 1.0 is either kept or one
   number is written into the file.

## Out of scope

- a mouse device in GameInput (`GetMouseState`, a mouse reading, the kind
  question above): nothing shows the title reading it, so it is a second and
  unproven route;
- a pointer in the title's own menus, which draws no cursor;
- per-title profiles, rebinding in game, gyro, touch;
- aim assist and the title's stick acceleration, which will treat the mouse as a
  stick and cannot be turned off from here.

## Risks

- Wine may not deliver `WM_INPUT` for a mouse. The cursor mode is the fallback,
  but warps can answer late (the 300 px rule drops those) and the pointer can
  reach a screen edge if the clip fails.
- The title caps how fast the stick turns the view in one frame. At 2 to 4 fps
  that cap is reached by a modest sweep, so sensitivity tuned at 30 fps turns
  less at 5 fps. The accumulator keeps motion, not rate.
- Aim assist acts on mouse aim, because the title sees a stick.
- A tap the title samples once a frame can still be missed; `VICTORY_INPUT_LATCH`
  already handles that and stays as it is.
- Mouse buttons read with `GetAsyncKeyState` have the same Wine focus problem
  `VICTORY_INPUT_REFOCUS` fixes for keys: a button let go in another app can stay
  down. The same filter has to cover the buttons.

## What changes, why, what could go wrong

What changes: a layout module turns keys and two mouse buttons into the pad
inputs the title already understands, a mouse module turns motion into right-stick
deflection and owns the capture, the window procedure gains two messages, and
`[input]` carries the layout and the sensitivity.

Why: the pad reading is the only input route the title is known to act on, and it
is already fed by the keyboard. A layout over it needs no title-side support and
no Wine change. Motion as stick deflection, cleared when the title takes a
reading, keeps aim direct and loses nothing at the frame rates this port runs at.

What could go wrong: Wine's raw input may not arrive (cursor mode then, with its
edge and warp limits); the title's per-frame stick cap and aim assist will blunt
fast aim, which no setting here can undo; and the default flip is a real
behaviour change for anyone playing with the keyboard today, which is why it
comes last, behind a measured manual run.
