# Keyboard keys in the button prompts (phase 2)

Accepted 2026-12-07. Decision: a cap shows the key of the layer in force (on foot or driving), not both. Switching pictures when the player changes device (pad to keyboard and back) comes later, once the probe shows the title asks for the movie again. Read: `docs/plans/keyboard-mouse.md`
("Prompts in keys"), the prompts research and probe reports, the sibling fork's prompt
code, `gameinput_keys.rs` and `gameinput.rs`'s `last_device()`. Only offsets, icon
numbers and names are quoted from the title; none of its files is copied here or into
git.

The prompts are vector shapes in one Scaleform movie the store hands the title as
`memory:$<addr>,<len>,<n>:<tag>`. Its icons are class-named (`…Main_Button_%d`), one
sprite per control: 30-33 A/B/X/Y, 34-37 shoulders and triggers, 38/39 Menu/View, 4-29
d-pad and sticks. One set, and it is ours to replace.

## Scope

In: rewriting that movie's icon shapes; handing the copy back; the label table from
the phase 1 layers; the `device`/`layer` state it reads; tests. Out: the controls-page
pad picture, per-icon art beyond a cap and a label, live re-labelling in branch (a).

## 1. How it is swapped

Port, not research, all on the loading thread:

1. **Install** at `apps/victory/src/run.rs`, beside the larp hooks and before any title
   thread: check the build's BLAKE3, read the pointer at `+0x62f3388`, require it lands
   in `.text`, write ours. Anything else refuses and the pad pictures stay.
2. **Recognise.** Our function calls the title's, reads the request record
   (`{kind, name}`) and the answer text. Kind 0 = the store just read a movie: copy the
   bytes when the header is `GFX` with its own length and ≤256 KiB (the store reuses
   its buffer), and redraw outside any lock.
3. **Redraw** (`gfx`): parse the tag stream, take icon numbers from the class table and
   each icon sprite's still placements back to front, then rebuild the stream — every
   tag copied byte for byte except the replaced `DefineShape3` bodies, and the header
   length rewritten. Matrices, fonts, scripts and bitmaps are not interpreted; the fork
   changes its icons on screen with this much.
4. **Hand back.** A kind 3 request (another movie loads the icon movie by name) is
   answered with our address text through the title's own string assign
   (`+0xebba60`), tagged `victory:<name>` — with the store's tag the fork measured a
   black screen. Our movies are never freed (≤8, 28 KB each).
5. **If the probe shows kind 0 and no kind 3**, the store's address is used directly:
   then overwrite the store's buffer instead (same address), only when ours is not
   longer. One `if` behind the probe's evidence.

**Files.**

| Piece | Lines | Port or fresh |
|---|---|---|
| `victory-formats/src/gfx.rs`: tag stream, sprites, class names, `shape()`, `replace_shapes` | ~950 (≈350 tests) | port whole, GPL header as `detour.rs` |
| `victory-game/src/prompts/hook.rs`: pointer, keep, redraw, serve | ~350 | front half from the probe's reader (`prompts_probe.rs`); keep/serve fresh |
| `victory-game/src/prompts.rs`: icon table, cap and label geometry, `key_caps` | ~750 (≈400 tests) | port; the PlayStation half (~1440) not needed |
| `victory-game/src/prompts/font.rs`: glyph outlines | ~180 | port, one face |
| `victory-core/src/input.rs`: layer tables, `labels()`, `device()`, `layer()` | ~250 (≈120 tests) | tables and state moved from `gameinput_keys.rs`/`gameinput.rs`; labels fresh |
| `victory-game/src/lib.rs`, `run.rs`, `docs/macos.md`, `victory.example.toml` | ~40 | offsets per build, install line, switch |

≈2500 lines with tests, most of it a port.

**Seams.** The pointer is the only place the title asks for a movie's address, and the
answer string is all we change about a request, so no store, loader or render code is
touched. `replace_shapes` works on the movie's own tag stream, so no material or draw
path is involved. `victory-core`'s tables are one source of truth for the fold and the
labels; `gameinput` writes `device`/`layer` where `LAST_DEVICE` and `show_layer` already
are (an atomic each), so the hook reads them without a lock and without `victory-game`
depending on `victory-hle`.

## 2. How we draw a key picture

**The label is shapes, not text.** Text would need `DefineText`, font tags and the
movie's shared font library, none of which we rewrite; a glyph cannot be scaled to a
64 px cell; and the proof the pictures are shapes is that the fork changes them with a
reader that ignores fonts and bitmaps. Each cap is two shapes: a white rounded square
(the icon's back shape) and a black label (its front), any further shape emptied.

**Letters** are GDI outlines at start (`GetGlyphOutlineW`, `GGO_NATIVE`), one face
(Segoe UI Bold, which Wine substitutes), ASCII labels only: `W A S D`, `Space`,
`Shift`, `Ctrl`, `Tab`, `Esc`, `Enter`, `Backspace`, `LMB`, `RMB`, `Mouse`, `Up`,
`Down`, `Left`, `Right`, `View`, `Menu`. The fork's second face is for the ⏎ ⌫ ← arrows;
we say the words — one face fewer, no glyph Wine might lack, and an arrow later is one
line in the table.

**Which labels, and the clash.** One `PadInput → labels` table per layer, built from
the const tables the fold uses, so keys and pictures cannot drift.

| Option | Cap shows | Cost |
|---|---|---|
| **joint** (recommended default) | both, two rows: `W` over `LMB` | never wrong, a little busy; needs no re-read |
| on foot only | `LMB` | wrong in a car for LT/RT/LB/RB/stick click/d-pad |
| per layer | the layer in force | needs branch (b); without a re-request, nothing changes |

Joint: LB `Tab/LMB` · RB `Q/Space` · LT `S/RMB` · RT `W/LMB` · stick up `W/Shift` ·
stick down `S/Ctrl` (left and right are `A`/`D` either way) · whole-stick `WASD` ·
stick click `Ctrl/E` · d-pad left `Left/Q` · d-pad right `E/H`. The rest is one key:
A `Shift Enter`, B `R Backspace`, X `Space`, Y `F`, RS `Mouse`, up/down `Up`/`Down`,
Menu `Esc P`, View `V`. A pad input with no key in the layer (`console` layout, an
unnamed `[input.keys]` row, the wheel) keeps its picture.

## 3. The two branches the probe decides

The probe has not run (`prompts-dumps/` is empty), so neither is assumed. Both fit one
code path: the hook asks `labels(device, layer)` when it redraws; the branch decides
only the default and what the docs promise.

**(a) Read once at boot.** Labels fixed at the first UI screen, from
`[input] prompts = 'keys' | 'pad' | 'auto'` — `auto` is `last_device()`, and keys before
anything is pressed (the layout defaults to `pc`). Joint labels are then the only
correct table, so `joint` is the default, and `docs/macos.md` says a device change needs
a restart.

**(b) Asked again at the pause menu or a car door.** Each hand-over redraws from the
layer and device of that moment, so the caps follow the last used device and can be per
layer: `auto` then means the per-layer table and is the default, `joint` kept for
anyone who prefers one picture.

## 4. Tests, and what proves what

Host only (`cargo test -p victory-formats -p victory-game -p victory-core`), no game, no
Wine:

- **Well-formed:** the redrawn bytes re-parse as a movie, the tag stream reaches its end
  tag inside the buffer with no trailing bytes, and the header's length is the buffer's;
  golden bodies pin `shape()`'s bytes, so a wrong bit is a byte diff, not a blank screen.
- **Only the intended shapes changed:** the expected movie, built by substituting those
  bodies, compared byte for byte; every other tag's `(code, body)` identical and in
  order; an icon whose shape is placed elsewhere, defined twice, masked or animated is
  left alone.
- **Refusals return the original:** not the icon movie (few icons, no A/B/X/Y, a
  `DefineButton`), a `CFX` movie, one over 256 KiB → the title's own bytes, so the worst
  case is today's pad pictures.
- **Labels and hook:** every row of both tables and every key they name has a label, each
  clash is covered, a key with no glyph leaves that icon alone, drawing twice gives the
  same bytes; the answer text parses back, entries are keyed by name/address/length, and
  a redraw happens once per hand-over (the probe's 12 tests move here).

The dump is the game's bytes: it stays in `~/MIXVI-runs`, never in a fixture or git.

## Out of scope

Hold rings and dots (the title draws them); the `.ttpf` pad picture; a keyboard set the
title does not have; rebinding that needs no restart in branch (a); `CFX` movies.

## Risks

- **A black UI, not a log line.** The store's own tag is never reused, a refusal hands
  back the title's bytes, and a screenshot pair is the check.
- **Wine's fonts.** Segoe UI is absent; substituted outlines may be thin or wide.
- **The offsets are one build's.** Pointer checked against `.text` and the build hash.
- **Boot-time labels** (branch a) contradict "the last used device wins" for prompts.
- **The movie may be unreadable** (compressed, larger): pad pictures, one warning line.
- **Stick and d-pad icons become caps** where the title drew rings and arrows; reverting
  is removing numbers from the icon table.

## What changes, why, what could go wrong

What changes: a movie reader and writer, a redraw that turns each icon into a key cap, a
hook that answers the store with our copy, and the label table the layout already
implies. Why:
the pictures are shapes in one movie ours to hand over, so no texture, font or draw path
changes and none of the title's files is needed.

What could go wrong: the title may cache the movie in a way only the probe shows (then
labels stop following the device), Wine's outlines may look poor, and a wrong picture is
a black screen or a wrong letter rather than a failed test — so the first real check is
a before/after pair of the store's hold-to-aim prompt, with `VICTORY_KEY_PROMPTS=0` as
the way back.

## Decision (2026-12-07)

- Labels: **per layer**, the key the layer in force maps to the button. Not joint.
- If the probe shows the movie is read only at boot: the caps show the on-foot layer's keys, and a car keeps them. Driving labels then wait for a way to make the title ask again.
- Device switching (pad pictures back when a pad is used) is a later step, after the probe.
