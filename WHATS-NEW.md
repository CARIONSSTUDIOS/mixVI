# What's new in MIXVI

MIXVI starts fresh with this build: the larp port made from scratch and measured on a 16 GB M4. Earlier notes are in the repository's history.

This repository has source code only. It contains nothing from the game. Bring your own copy of the game and build the code yourself.

## The exception load (7 December 2026)

A profile counted 14.0 M exceptions in 20 threads over 220 s, about 64,000 a second, and could not say what they were. `VICTORY_EXCEPTION_COUNT=<seconds>` now counts them by code, faulting address and thread, and the answer is one instruction: `clzero`, which the title's six cache-line clear loops run and Rosetta does not have, so each pass is an illegal-instruction exception emulated in the handler. 8.6 M in 300 s in one run, 99% of every exception the process took, in whatever threads were clearing memory. Those loops were already translated to ordinary stores at load, behind a switch; that translation is now on by default (`VICTORY_NATIVE_CLEAR_LOOPS=0` turns it off), and the same 300 s run takes 0.64 M exceptions instead of 8.6 M: 16.9 to 27.2 fps median, 13.0 to 22.3 low5, with the GPU time unchanged at about 31 ms a frame. [Every Mac problem and fix](docs/macos.md#switches-and-what-they-do)

## MIXVI on M4 (6 December 2026)

MIXVI now runs on larp's code for texture streaming and streamed memory, with larp's shader fixes. These pieces are on by default: the streamed-texture system, the stream pager, the per-program code patches, lane pairs for the six tiled cascade-shadow programs, the rain height-range fix and the DirectStorage store. The whole build, its shaders and its Metal pipelines were made again from scratch. [Reproduction and measurements](docs/reproduce-mixvi.md#larps-lane-pairs-for-tiled-shadows)

On the opening route, peak Metal allocation fell from 12,002 to 6,595 MiB and swap stayed flat at 544 MiB. The app used 10.1 to 11.3 GB where it had used 14.3 GB, and the longest frame gap fell from 900 to 548 ms. Characters' hair showed in every capture, including the car-stealing scene where it used to vanish. Two fixes to the ported texture system brought it back: a handle's texture stays in place until a newer one replaces it, and a slot whose texture is not there yet is made again when it arrives.

Still open: the phone scene was not on either test route, so the phone screen is not confirmed. larp's pager can still hang: a bank-route run stopped at about +175 s and the game's watchdog ended it. larp's 13 lighting programs stay off by default, because an earlier build with them lit dark rooms but lost hair and the phone screen. [Lights and shadows](docs/reproduce-mixvi.md#larps-lights-and-shadows)
