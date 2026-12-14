# Reproduce mixVI on Apple Silicon

Use mixVI's `main` branch and record `git rev-parse HEAD` with each measurement. This profile runs the x86-64 title and CrossOver Wine under Rosetta 2 and submits graphics through mixVI's Metal bridge. The title uses a 1280×720 output and UI setting, a 1066×600 internal scene, and 1920×1080 spatial MetalFX. The profile keeps the original ray settings.

The first gameplay target is a steady 15 rendered FPS with timely texture loading and no visible ghost trails around moving objects or after camera cuts. Then measure the same scenes against 20 FPS. Use matching visible replays through the opening, prison, and bank. Keep the frame-generation mode matched across runs that compare a different setting. Measure the native present intervals for both targets and record generated presents separately. Compare frame-time percentiles and the longest gaps alongside texture-ready waits and consecutive captures of movement. Set `MIX_METAL_PRESENT_SAMPLES=1` to get `frames_within_66_7_ms` and `frames_within_50_ms` when the report has complete per-present samples. Compare those counts with `present_samples` to see how often the rendered frame met the target interval.

For game-clock windows, periodic percentiles use only reports wholly inside the two capture frames. With `MIX_METAL_TRACE_PRESENT_MS` enabled, `tools/macos/bench/logparse.py` also reports `longest_traced_present_gap_ms` for hitches that end inside those bounds. This includes hitches in partial reports at the window edges. Compare it with `longest_gap_ms`, which still describes the complete reports.

## Set up once

1. Use Apple Silicon with macOS 15 or newer, [Homebrew](https://brew.sh), Xcode command-line tools and Rosetta 2. Allow at least 15 GiB for the first build, plus space for local shader caches and swap. The game takes separate space outside the checkout.
2. Download Apple's Game Porting Toolkit from [Apple Developer](https://developer.apple.com/download/all/?q=game%20porting%20toolkit). Leave the DMG in Downloads or set `GPTK_DMG` to its path. If you already extracted the toolkit, set `GPTK_REDIST_LIB` to its `redist/lib` directory. Record the toolkit version in your report.
3. Copy the clone URL from the repository's Code menu. In a native Terminal session, build Wine, the Windows runtime and both halves of the native Metal bridge and thread QoS library.

   ```sh
   repo_url="PASTE_REPO_CLONE_URL_HERE"
   git clone --branch main "$repo_url" mixVI
   cd mixVI
   ./setup.sh
   file target/wine-cx/lib/wine/x86_64-unix/wine target/metal/x86_64-unix/mix_metal.so \
     target/metal/x86_64-windows/mix_metal.dll \
     target/metal/x86_64-unix/mix_thread.so target/metal/x86_64-windows/mix_thread.dll
   ```

   Expect x86-64 binaries for Wine and both libraries. The standard launcher builds the runtime and validates both files of its Metal bridge before shader preparation. It rebuilds a missing or out-of-date bridge under the same lock used by setup. Run setup again when a change requires rebuilding Wine or the thread QoS library.
4. Use your own matching Series S title files. Keep the original archive layout. The commands below expect `game_scarlett_master.exe` and `shaders.rpf` in that directory. Substitute your actual absolute path.

## Verify the native Metal build

From the checkout used for setup, run the Metal GPU fixtures with the built bridge and converter. These fixtures use synthetic inputs and can run without title files.

```sh
export WINEDLLPATH="$PWD/target/metal"
export MIX_METAL_DLL="Z:$(printf '%s' "$PWD/target/metal/x86_64-windows/mix_metal.dll" | tr / '\\')"
export MIX_GPU=metal
tools/macos/test-wine.sh -p mix_gpu --lib metal:: -- --test-threads=1 --nocapture
```

Check the output for `SKIPPED` lines. A fixture that reports `no Metal bridge` did not exercise the GPU. The Wine runner locates the converter in the local toolkit installed by setup.

### Try Wine 12 under Rosetta 2

The launcher uses CrossOver 26.3 with Wine 11.0 by default. Build the Wine 12.0-rc1 trial after `./setup.sh`. Choose a build directory on a volume that supports Unix symlinks, such as APFS. Use separate absolute build and installation paths without spaces. [WineHQ release notes](https://www.winehq.org/news/2026120401)

```sh
build="$HOME/Library/Caches/mixVI/wine12-build"
installed="$HOME/Library/Caches/mixVI/wine-12.0-rc1"
tools/macos/build-wine-12.sh "$build" "$installed"
export WINE="$installed/bin/wine"
export WINESERVER="$installed/bin/wineserver"
export WINEPREFIX="$HOME/Library/Caches/mixVI/wineprefix-12.0-rc1"
WINEDLLOVERRIDES='mscoree,mshtml=;winedbg.exe=d' "$WINE" wineboot --init
"$WINE" cmd /c ver
```

The build keeps the Rosetta host-mapping change, ports the controller and Mac app hooks, and uses upstream Wine’s mapped-view tree. The native Metal and thread QoS bridges require the CrossOver `__wine_unix_call` export, which the trial build restores. The Wine 12 window adapter attaches a Metal layer through Wine’s Cocoa client surface. On the base M4, the unpatched build loaded the bridge library but skipped the GPU fixture. With the export restored, both the NaN compute readback and the graphics binding fixture passed under Rosetta 2. A visible synthetic window then attached a 712×446 Metal layer under both Wine versions.

Use the generated runtime instructions for a visible run from a Documents checkout. Keep `WINE`, `WINESERVER` and `WINEPREFIX` pointed at the Wine 12 install above. Rebuild the native Metal bridge from this checkout before copying it to the runtime directory. Use the same graphics profile, starting save, input route and preparation settings in both runs. Set `MIX_METAL_FRAMEGEN=0` explicitly and record the rendered FPS from the same in-game window. [Install the generated runtime](#install-the-generated-runtime-for-a-game-mode-replay)

The base M4 comparison used the same rebuilt bridge, 1080p spatial MetalFX, frame generation off and two 215-second visible runs. Each run validated 28,163 of 28,164 pipeline records with zero archive write failures. The benchmark sampled +100 to +150 seconds after `GameInputCreate` and both arms recorded zero Metal command errors.

| Runtime | Median rendered FPS | Median frame time | P95 frame time | Peak Metal allocation | Peak system swap |
| --- | ---: | ---: | ---: | ---: | ---: |
| CrossOver Wine 11.0 | 12.11 | 82.5 ms | 121.2 ms | 7,435 MiB | 6,452 MiB |
| Wine 12.0-rc1 | 12.00 | 83.3 ms | 118.0 ms | 7,338 MiB | 6,254 MiB |

The two captures of the same arrest shot show the same black skin shading. Other close-ups show visible faces and hair under both releases. This pair shows similar opening performance and persistent shading artifacts. CrossOver Wine 11.0 remains the default. The comparison covers the opening only.

### Parallel Metal dispatches

Run the `indirect_dispatches_run_their_clamped_records_up_to_the_count` fixture with `MIX_METAL_IMP_CACHE=0` and `1`. Build with `MIX_HELPER_DXC` set to the launcher's DXC helper. Four threads encode pre-enqueued Metal command buffers in parallel. Each buffer must complete 195 compute groups with zero Metal command errors. Measure frame pacing in a matched, visible gameplay replay.

On the base M4, all four buffers returned 195 groups with either setting. The indirect draw fixture also passed in both settings.

### NaN handling in Metal shaders

MIXVI PR #134 adds the opt-in `MIX_NAN_SAFE_MINMAX=1` for explicit handling of NaN values in shader minimum, maximum and saturation operations. It uses a separate shader-cache key. The Direct3D rules preserve the numeric operand when only one is NaN and clamp a NaN to zero. [Direct3D float rules](https://learn.microsoft.com/en-us/windows/win32/direct3d11/floating-point-rules) · [Saturation](https://learn.microsoft.com/en-us/windows/win32/direct3dhlsl/saturate)

The `nan_safe_float_extrema_survive_the_metal_converter` fixture compares the normal and opt-in translations. Both produced the expected minimum, maximum, median and clamp results on a base M4 under Wine and Rosetta 2. The cases include NaNs loaded from memory, NaNs produced by multiplication, infinity and signed zero. The standard launcher resolved 28,161 of 28,164 pipeline records after rebuilding. Each mode translated 25,709 containers and refused 195 containers that lack a supported shader stage.

With an empty opt-in cache on the external drive, shader translation took 434.9 seconds and the Metal pipeline build took 1,236.2 seconds. All 28,161 queued pipelines resolved with zero reported archive drops. This run predates the archive write-failure counter. Three pack records remain unresolved.

For a gameplay comparison, set `MIX_NAN_SAFE_MINMAX=1` and `MIX_PREWARM_REBUILD=1` during both preparation and the trial launch. Verify the trial reused its preparation receipt. Keep the same save, input and graphics settings as the control and compare matching captures and frame times.

### Metal archive serialization

A repeat preparation after rebuilding the bridge resolved 28,161 pipeline states and reported 516 archive additions dropped during serialization. The launcher withheld its preparation receipt. During that check, internal free space fell below 200 MiB while Metal compiler scratch data accumulated. The log did not identify the serialization error.

After archiving 6 GiB of stale compiler scratch data, the normal launcher rechecked the cache with 5.5 GiB initially free. It resolved 28,161 pipeline states in 134 seconds with zero reported archive drops. The next preparation reused the receipt and displayed both the shader and pipeline counts.

The Metal archive summary reports `write_failures` separately from resolved pipeline states. The first recorded failure identifies whether Metal rejected a descriptor, failed to serialize an archive, or could not replace the published file. The default launcher displays the count and retains it on subsequent cache reuse. Set `MIX_METAL_STRICT_ARCHIVE_WRITES=1` to require zero write failures. This setting validates its own receipt. Saturation skips and per-pipeline rescue drops still stop preparation in either mode.

Set `MIX_PREWARM_RETRY_ARCHIVE=1` alongside `MIX_METAL_STRICT_ARCHIVE_WRITES=1` to allow one repeat when preparation completes without the final archive-write report. This also handles Metal's `expecting 'mesh' stage in pipeline` serialization error during a fresh `MIX_PREWARM_REBUILD=1` pass. The loading window shows the retry. The launcher validates once more in a new Wine process using the same prepared shaders and archives. Both attempts stay in the same preparation log. Launch requires matching shader and pipeline coverage and unresolved pipeline records, zero archive write failures and no skipped or dropped archive additions in the retry. The standard base M4 profile enables both settings on macOS 26 or later.

On the base M4, a cold pass translated 25,709 shader containers, refused 195 and resolved 28,163 of 28,164 pipeline records. It reported 130 failed archive writes with this mesh-stage error, so the title stayed closed. A manual retry reused the 25,709 cached translations and matched the first pass's pipeline coverage in 45.1 seconds, with zero reported failed writes. The following visible launch reused the preparation receipt. The launcher fixture covers automatic recovery, receipt reuse, repeated serialization failure and changed coverage on retry.

The fresh texture-key comparison translated 25,709 containers in 433.8 seconds with zero cached translations and 195 refusals. Its first native pass resolved 28,163 of 28,164 records in 472.4 seconds. The automatic retry reused the translations and resolved the same records in 27.2 seconds. Both left `Compute(2646)` unresolved because it uses a wave halt. Neither emitted the archive-write confirmation, so strict preparation kept the title closed. A separate warm check against the same artifacts and diagnostic bridge reproduced the missing confirmation in both passes. A synthetic native Metal test in an independent Wine 11 process reported two saved Metal 4 pipelines and zero archive write failures with that bridge.

The normal launcher's rebuilt bridge then validated the same prepared cache in 26.9 seconds, with 28,019 hits, 144 misses and zero failed, skipped or dropped archive writes. This check explicitly enabled archive prebuild. The successful check changed the bridge build and launcher invocation, so the cause of the missing confirmation remains open. Use the normal bridge and a single verified cache for both texture-key replay arms.

The native Metal fixture flushed two compiled pipelines into a clean archive with zero write failures. With a directory occupying the output filename, both pipelines still ran and the flush counted two failed writes. The launcher fixture confirmed that the default profile reports the failure again on receipt reuse, and that the strict profile rejects the same result.

With the new counter, a warm pass on the same opt-in title cache resolved 28,161 states in 114 seconds and reported 2,436 archive write failures. The first Metal serialization error reported an expected fragment stage while packing the archive. About 3.8 GiB of internal space was free at the first error. A second pass in the default warning mode completed preparation and reported 2,695 failed writes. The link between this archive failure and the opening-scene faces is unverified.

A later standard preparation resolved 28,161 of 28,164 records and reported 11,014 archive write failures. A synthetic native Metal test reproduced the same fragment-stage error with ample free space. A depth-only pipeline saved by itself, and adding a fragment pipeline after that save failed both on the retained archive and after reopening it. Adding both pipelines before the first save succeeded. A bridge trial put the first fragment pipeline in a fresh shard when the existing shard had already been saved without a known fragment stage. Under Wine and Rosetta 2, that trial saved both pipelines with zero failed writes or drops. A fresh process reported two archive hits. The full title still needs verification with the shard change enabled.

On the base M4, a strict pass with a new Metal archive directory resolved 28,163 of 28,164 records in 518.4 seconds and omitted the writer's final report. It published no readiness receipt. A repeat used those archives and the same shader cache, finished pipeline preparation in 29.9 seconds, and reported 28,029 archive hits, 134 misses, 127 new Metal 4 entries and zero failed writes, skips or drops. It reported the same unresolved `Compute(2646)` record. The next launcher check reused the confirmed receipt. The cause of the missing report in the first pass remains open.

A native Metal experiment reproduced that error under Rosetta 2 with two synthetic render pipelines. Both compiled independently. The error occurred when a color pipeline followed a depth-only pipeline using the same vertex function in the same archive. Closing and reopening the archive between additions still reproduced the error. Using separate vertex functions or saving each pipeline in its own archive passed.

A split based only on the presence of a fragment function still reported 4,352 failed writes for 11,185 resolved states during a 125-second title prebuild sample. A second native experiment reproduced the fragment error with the same fragment function on both descriptors. Disabling every color write or removing the color target from one descriptor was enough to trigger the error when the pair shared an archive.

A second split based on writable color attachments still reported 4,188 failed writes for 11,450 states over the same configured duration. Its first error reported a missing vertex stage. Both archive-split trials were removed from the launcher.

A native fixture also reproduced the vertex error by reusing a vertex export name across different shader libraries. In the same fixture, assigning distinct names to those vertex functions and to the color-write variants let the archive save each tested pair. [Metal function naming](https://developer.apple.com/documentation/metal/mtlfunctiondescriptor/specializedname)

The bridge naming trial saved both native fixture pipelines, loaded both from the archive in the next Wine process, and passed the vertex and mesh draw readback checks. The 125-second title prebuild sample resolved only 1,011 of the 28,161 queued states, with zero reported archive write failures. The running launcher script was edited during the experiment and exited after the runtime reported its totals. This sample produced no preparation receipt. The two earlier samples each resolved over 11,000 states. The naming trial covered too few title states to establish that it addressed the title's failures. Its throughput was too low for normal preparation. The launcher retains the write diagnostics and omits the experimental archive changes.

### Metal 4 pipeline preparation

On macOS 26 or later with a Metal 4 device, set `MIX_METAL4_PREBUILD_ARCHIVE=1` for both preparation and play. During preparation, the option collects newly compiled vertex and fragment pipelines with the Metal 4 compiler and saves them in separate archive shards. Set `MIX_METAL4_PREBUILD_MESH=1` as well to prepare mesh and fragment pipelines through the same writer. Compute, fragmentless graphics, geometry emulation and compiler fallbacks use the existing compiler. During gameplay the bridge uses the existing Metal binary archive reader and encoder. The standard launcher enables the extended archive writer, which owns the lock required by the Metal 4 writer. [Metal 4 compilation API](https://developer.apple.com/documentation/metal/using-the-metal-4-compilation-api)

The standard native Metal profile on the base M4 enables both writers, packed graphics, strict write confirmation and one archive retry. Explicit switch settings still apply. Changing the archive or packed graphics options can change coverage and invalidate the receipt. A visible launch through the normal profile on a 16 GB base M4 prepared 28,163 of 28,164 pipeline records in 27.8 seconds with zero failed writes, skips or drops. The launcher reused the receipt and started native Metal with 1080p MetalFX and frame generation active. The remaining record was `Compute(2646)`. The warm measurement excludes the one-time shader translation and archive build.

In the configured Wine test environment, run `shared_shaders_with_distinct_color_writes_flush_to_binary_archives` with an empty `MIX_METAL_CACHE`, `MIX_METAL4_PREBUILD_ARCHIVE=1`, `MIX_METAL_EXTEND_ARCHIVE=1` and `MIX_METAL_PREBUILD_ARCHIVE=1`. Keep the cache and rerun in a fresh Wine process with `MIX_METAL_PREBUILD_ARCHIVE=0`. On the base M4 under Rosetta 2, the first process saved two DXIL pipeline variants with zero compile fallbacks and zero write failures. The second recorded two hits and zero misses, with no Metal 4 writes. A separate GPU readback verified outputs from Metal 4 archives through a legacy render encoder. The legacy archive API also hit all eight tested combinations of color writes, depth format and immutable argument buffers.

The first title prebuild with this switch resolved 28,161 of 28,164 pipeline records in 69.3 seconds. It persisted 3,732 entries through Metal 4 with zero compile fallbacks. The legacy serializer still failed to write 256 entries. The preceding warm pass with the legacy writer resolved the same number of states in 140.7 seconds and reported 2,439 write failures. These passes used the same evolving cache, so the timings do not establish an isolated speedup.

A strict repeat resolved 28,161 records in 56.1 seconds, with 24,086 archive hits. It saved a further 2,502 entries through Metal 4 without compile fallback. The remaining 55 legacy archive failures prevented a strict preparation receipt. The next strict pass completed with zero failed writes. After installing the rebuilt bridge in the checkout, the standard launcher entry point resolved 28,161 states in 40.9 seconds with 26,605 archive hits, zero failed writes and no queue skips or rescue drops. A subsequent launcher check reused that receipt. The two packed graphics fetch stages and one compute wave halt remain unresolved. Visible opening, prison and bank replays remain pending.

#### Mesh archive comparison

Run `shared_mesh_shaders_with_distinct_color_writes_flush_to_binary_archives` using the same cold and new-process procedure as the vertex fixture, with `MIX_METAL4_PREBUILD_MESH=1` set for both invocations. The Rosetta 2 fixture saved two mesh pipelines and recorded two hits after reopening. The separate vertex and mesh draw tests verified GPU pixel output.

The two title preparations used separate copies of the same 12,708 Metal IR entries, 25 vertex-only Metal 4 archive shards and 36 legacy shards. Preparation used the same translated shader cache and a 240-second pipeline budget. The 32 most recent legacy shards were left out of both copies so both runs encountered archive misses.

| Measurement | Vertex only | Vertex and mesh |
| --- | ---: | ---: |
| Resolved pipeline states | 28,161 | 26,973 |
| Pipeline preparation time | 152.2 s | 241.1 s, deadline reached |
| Metal 4 archive entries saved | 2,836 | 7,688 |
| Mesh pipelines compiled by Metal 4 | 0 | 4,906 |
| Failed archive writes | 2,048 | 0 |
| Peak RSS of the largest preparation process | 4,996 MiB | 4,633 MiB |

The mesh pass stopped at its deadline and produced no preparation receipt. Its zero failed writes cover only the states it reached. Continuing on that cache with both Metal 4 options and `MIX_METAL_STRICT_ARCHIVE_WRITES=1` then resolved all 28,161 queued states in 64.1 seconds. It recorded 26,810 archive hits, compiled 1,040 additional mesh pipelines, and reported zero failed writes, queue skips and rescue drops. The next launcher check reused the strict receipt. The mesh option remains off by default because of the longer initial build.

The installed bridge also passed strict preparation with only vertex preparation enabled. It resolved 28,161 states in 43.6 seconds, reported zero failed writes and zero Metal 4 mesh compiles, and reused the receipt on the next launcher check.

## Run the standard profile

The MetalFX frame-generation rollback (`dd7dd8b0`) leaves the standard spatial MetalFX settings in place. On the base M4, the rebuilt launcher and game host passed signature verification. A normal `--prepare` check with the existing opt-in NaN shader cache resolved 28,161 of 28,164 pipeline states in 140.7 seconds. It reported 25,709 available shader containers and 195 refusals, with 2,439 archive writes failing. A second `--prepare` reused the receipt and returned the same coverage and write count. The rollback still needs a visible gameplay replay.

Run these commands from the repo root in a fresh shell. Older exported `MIX_*` values take precedence over launcher defaults.

```sh
game_dir="/path/to/your/title"
export MIX_GAME_DIR="Z:$game_dir"
export MIX_MIXVI_PROFILE=1
export MIX_DIAGNOSTICS=1
export MIX_METAL_HUD=1

tools/macos/mix.sh config

mkdir -p "$HOME/Library/Logs/mixVI"
run_log="$HOME/Library/Logs/mixVI/opening-$(date +%Y%m%d-%H%M%S).log"
tools/macos/play-main-mac.sh "$game_dir/game_scarlett_master.exe" \
  --console series-s 2>&1 | tee "$run_log"
```

The first launch of each mixVI build and profile opens a preparation window and uses available shader and native Metal archive entries. The pipeline row shows resolved and unresolved records out of the full pack. Completed receipts retain those counts and the reported unresolved records. A reused cache shows the same coverage and first reported unresolved record in the window. Hover over the record to see the other reported details. The preparation log retains the record IDs and reasons. Receipts from earlier builds can still validate their caches. Their detail appears after a new preparation records it. The launcher prints the preparation log path. Use the same executable, bridge, converter, profile and Wine prefix to reuse the completed preparation on later launches. The normal launcher uses `target/wineprefix-play` and keeps preparation receipts under `~/Library/Caches/mixVI/Radicle/prewarm` by default.

Playback paths, capture timing, log settings and Git labels share a receipt when the preparation inputs match. GPU pass profiling, the mesh indirect sample, merged render-target clears and dead attachment stores also reuse that receipt. On the base M4, the first preparation took 45 seconds for 28,146 queued pipelines. A second launch check with a different profile folder, input recording and capture destination validated the receipt in under a second.

Offline preparation writes into archive shards 32–99 by default and waits for archive writes when its queue fills. Gameplay reads both sets of shards and writes its new pipelines into 0–31 by default. The `prebuild archive queue` line reports hits, misses, waits, and additions skipped when the queue was saturated.

A warm M4 test with the gameplay write range found 100 readable shards. It resolved all 27,177 queued records in 30.8 seconds, with 15,749 archive hits and 11,428 misses. The write queue skipped 11,045 additions when saturated. The resolved count includes pipelines compiled during preparation. Use the archive counters to measure reuse across launches.

When `MIX_SHADER_CACHE_DIR` selects a custom shader cache, preparation and gameplay share the sibling `pipelines` directory. Preparation reads its `early-pipelines.txt` and takes matching pack records first. A base M4 preparation check loaded 3,280 prior keys from the selected cache. The preceding build had loaded zero during preparation, then found 3,279 from the same cache in gameplay. The 27,177 reconstructable pack records contained 26,935 distinct keys. In the prison recovery replay, 154 of 164 keys that were still compiling after the draw's wait budget had no exact match in the pack listing. Of those, 134 used a shader combination the pack listed with a different pipeline key.

In the launcher's Caches page, **Prepare shaders** runs the same validation as **Play** and leaves the title closed. On the command line, pass `--prepare` before the title executable to do the same thing. A failed preparation leaves the title closed and reports the count of pipelines that resolved.

A measured run prepares too. `tools/macos/bench/run.sh` runs `--prepare` under the game lock before timing starts, with the same title arguments and profile as the timed launch. The timed launch reuses the preparation receipt. On one walk route, the same build saw 2,200 draws and dispatches with no Metal pipeline in a run that skipped preparation (`n31-walk-cold-ctl-a`) and 1 to 7 in prepared runs (`n30-walk-ctl`, `n30-walk-best-a`, `n30-prison-best2`, `n30-walk-rtn`), with 3,741 archive hits against 1,678 misses. Set `MIX_BENCH_PREWARM=0` to measure play without preparation. A cold preparation uses `MIX_METAL_PREBUILD_WORKERS` threads, by default two fewer than the logical CPU count, with a range of 2 to 12. The pack holds 28,164 records.

Preparation waits for archive writes when the queue fills. If the bridge reports any skipped or dropped archive entries, the launcher leaves the title closed and reports the archive counters.

The benchmark stops the timed run on a Metal GPU hang, address fault, rejected submissions or out-of-memory error and records `gpu-fault`. It records an unhandled Windows exception as `title-crash`, even when the launcher returns zero, and gives the crash handler time to write its stack. The GPU error count includes command-buffer failures that arrive after the final frame summary. A first-chance exception can still be handled by the title. Compare only valid runs that reach the required checkpoints.

In one base M4 run of `e019105d`, the latest residency defaults reached the prison cell and then hit an AGX hang near wall time +495 s, with 7.5 GiB of Metal allocation. The title continued announcing frames after the driver rejected all submissions. The texture queue experiment was off for that run. The incomplete replay gives no usable prison-to-bank performance comparison.

For a cold test, set `MIX_PREWARM_REBUILD=1` so the launcher attempts every distinct shader in the pack and resolves the queued pipelines into a fresh native Metal archive. Set `MIX_PREWARM_BUILD_ROOT` to an absolute path outside the repository to place new cache builds on a volume with room for the generated files.

The loading screen reports available and refused shader containers separately from resolved and unresolved pipeline records. Cached shader refusals remain visible on later scans and when a preparation receipt is reused. A cold rebuild requires fresh translations and fresh refusals. On the base M4, a repeat scan of the opt-in shader cache reported 25,709 available translations and 195 cached refusals out of 25,904 containers, with zero new translations.

The mixVI profile gives a new cache the priorities learned in a previously prepared cache of the same executable, shader pack and console profile. The launcher keeps the history alongside Metal preparation receipts. It copies pipeline keys when the target has no early list and the previous list is available. Shader translation and Metal archive preparation run as before. Set `MIX_PREWARM_SEED_EARLY=0` to skip copying the list for a comparison.

The first visible launch of the rebuilt cache loaded zero early priorities and logged 1,698 distinct draw-time pipeline waits through frame 1,661. After restoring 3,414 priorities from the same title and route, the next launch logged two through that frame. That replay used the optional packed compute preparation and reached the prison cell with the character's hair and shoulders visible. The +180 to +240 game-second window still measured 12.85 rendered FPS median and 144.4 ms median p95 present time.

If preparation stops with fewer resolved pipelines than it queued, retain the first `unresolved native Metal record` lines and the final counts. To test whether the refusals recur, set `MIX_METAL_PREBUILD_RETRY=1` and relaunch with the same graphics settings. Failed records get one serial retry after the parallel pass. The launcher still requires every queued record to resolve before starting the game. A warm M4 prebuild with the switch enabled resolved all 27,146 queued records on the first pass. The M5 Pro report in issue #38 needs a repeat with this setting.

The opening visual trial used `MIX_METAL_CULL_ON_REFUSAL=1` for early texture-cache cleanup and `MIX_METAL_PPPC_SCALAR_ORIGINS=1` for four tiled sun-shadow shaders. Both are opt-in. Record the settings and compare them against the normal renderer on the same scene.

The game opens in macOS fullscreen through Launch Services. Check the Metal HUD for Game Mode and leave the game in the foreground for measurements. If the app stops before printing a runtime log, check for a macOS file-access dialog for mixVI. For a deliberately windowed comparison, set `MIX_GAME_MODE=0` for every run in that comparison and record it. For manual controller testing, set `MIX_KEYS=` to disable scheduled Enter presses and leave `MIX_HOST_PADS` at its profile default.

The approximate opening reference is the diner dialogue and phone close-up, the prison title, then the first controllable cell view facing the window. Start from the same story state and compare the same shot when a transition loads at a different wall-clock time.

### Constant f32 class tests

The all-stage integer rewrite from [macbox-gdk PR #189](https://github.com/srt54558/macbox-gdk/pull/189) passed the native Metal readback for floating-point classification masks under Wine 11 and Rosetta 2. Two visible 535-second opening-to-prison runs then used the same runtime, bridge, starting save, input route and read-only decoded cache on the base M4. Both used 720p spatial MetalFX input, 1080p output and active frame generation. Each run freshly translated 25,709 shader containers and refused 195. Both resolved 28,163 of 28,164 packed records. The control reported zero archive write failures, skips and drops. The trial saved archives and opened the title, and its preparation log omitted the writer's final counters.

| Game-clock window | Median rendered FPS, control → trial | P95 present interval | P99 present interval | Longest traced present gap | Median GPU busy time |
| --- | ---: | ---: | ---: | ---: | ---: |
| Opening, +60–95 s | 13.56 → 13.82 | 115.5 → 100.2 ms | 158.2 → 157.8 ms | 233.5 → 221.3 ms | 71.8 → 65.9 ms |
| Arrest, +105–165 s | 10.97 → 11.21 | 160.9 → 145.1 ms | 219.9 → 220.1 ms | 332.0 → 348.8 ms | 88.8 → 91.4 ms |
| Prison transition, +355–370 s | 10.11 → 6.97 | 264.3 → 249.3 ms | 410.0 → 292.8 ms | 763.7 → 401.5 ms | 71.6 → 143.9 ms |
| Prison cell, +440–475 s | 12.68 → 11.91 | 108.7 → 130.6 ms | 145.3 → 164.2 ms | 222.8 → 294.8 ms | 77.7 → 89.2 ms |

Cold Metal pipeline creation took 616.9 → 886.4 seconds. Graphics pipelines began after the compute portion near 87 seconds in the control and 308 seconds in the trial. Peak title Metal allocation was 8,435 → 8,572 MiB, peak RSS was 4,179 → 4,238 MiB and peak system swap was 6,237 → 6,402 MiB. The runs started with 3,178 and 3,410 MiB of system swap. Both completed with zero logged GPU command errors. Native captures for the matched arrest dialogue showed the face and arms in both runs. Hair, shoulders and room props were visible in the sampled cell views. These captures cover those moments only. Keep the all-stage rewrite out of the standard profile because of the prison and cold-build regressions. A pixel-stage trial can isolate the deferred-material optimization from the compute change.

### Opening character pipeline readiness

Two visible opening replays on a 16 GB M4 used runtime `65b03b56`, 1080p spatial MetalFX, identical starting profiles and input scripts, and copies of the same prepared shaders and Metal archives. Both resolved 28,161 of 28,164 pack records and used `MIX_PIPELINE_FIRST_USE_ORDER=1`. The seeded replay ran first with 3,698 locally learned keys. The control started without the list. When reproducing the control, use a cache that has no `pipelines/early-pipelines.txt` and set `MIX_PREWARM_SEED_EARLY=0` so the launcher leaves it empty at startup.

| Measurement | Without saved priorities | With saved priorities |
| --- | ---: | ---: |
| Distinct pipelines still compiling at use through +125 game seconds | 1,451 | 1 |
| Distinct head, skin, and eye pipelines among those misses | 8 | 0 |
| Median rendered FPS, +35 to +125 game seconds | 14.60 | 14.31 |
| Median five-second present p95 | 83.7 ms | 91.3 ms |
| Longest present gap | 2,890.9 ms | 359.9 ms |
| Peak sampled Metal allocation, +35 to +125 game seconds | 7,053 MiB | 7,149 MiB |
| Metal command errors in the measurement window | 2 | 0 |

The seeded replay showed both faces in the arrest close-up and the face at the earlier car-door close-up. The control also showed both faces in the later arrest close-up after the missed draws. The control logged two discarded Metal command buffers near the later arrest sequence, so the FPS and frame-gap measurements describe these runs. A first run with no saved priorities still has to learn the list.

The launcher now restores learned priorities on exFAT caches. The old restore used a hard link, so it silently skipped the priority file on an exFAT drive even when the history pointed to a valid list. The launcher tests passed on APFS and exFAT for both a fresh build and a reused preparation receipt. They also verify that reusing a receipt keeps an existing list. To run the tests on an external drive, point `TMPDIR` to a writable directory there and run `sh tools/macos/tests/metal-hud.sh`. Look for `Metal prewarm: restored … early pipeline keys` during preparation when a cache is missing its list.

On the base M4, a normal preparation run restored all 3,698 learned priorities to the exFAT cache. Their order matched the prior visible opening replay. With the packed vertex-fetch options enabled, strict native Metal preparation resolved 28,163 of 28,164 records. The Game Mode launch still needs a replay through the opening close-ups to check face visibility.

In a separate earlier replay, the frame 1587 and 2057 probes showed head draws writing depth and native textures bound in every declared head and eye slot inspected. Both faces were visible in the arrest capture near +90 game seconds. Capture the same shot when the faces disappear and check both the head draw and the bound textures. Pipeline counts alone cannot show whether a draw produced a visible face.

A later Wine 11 replay used two requested readbacks for the black-skinned arrest shot and the lit close-up that followed. The affected skin was already black in the base-color surface read by tiled lighting at the 1066×600 scene resolution. The head draw changed pixels in that face, and its primary texture and one detail texture had title descriptors naming streamed handles with no native texture bound. The log recorded zero pipeline deadline misses at the captured frame. The nearby stream report showed 1,328 completed changes waiting to upload.

A 210-second visible diagnostic with frame generation enabled compared native captures and material bindings across consecutive presents. It logged the bindings near each present without adding Metal readbacks. All 29 inspected character material records matched across presents 2072 and 2073. The woman's arms and torso changed from lit to black as 11 bindings across nine distinct texture slots switched from a native view to an unbound streaming handle. The face was already dark in the earlier capture. The compile HUD was idle in both images, and the frame 2073 summary showed zero pipeline wait. This identifies a texture handoff to investigate. The trace did not record whether each replacement handle named the same stored asset as its predecessor.

Set `MIX_LARP_PRIORITY_MATERIAL=1` to move completed uploads for missing head and skin textures ahead of fresh background work. Keep the same recorded input, opening save, warmed archive, frame generation off and the default per-frame upload budget. Compare the arrest shot by camera angle and dialogue because its game-clock offset can move between runs. The ordering fixture and the Metal streamed-texture readback fixture passed under Wine 11.

A local trial kept recent head and skin requests across drains that ran before their reads completed. With frame generation off, the +105 to +165 game-second window ran at 10.90 FPS with the existing priority and 11.58 FPS in the trial. The p95 present interval was 154.3 and 154.0 ms. The maximum texture-ready wait was 16 frames in both runs. In the matched arrest dialogue, the trial showed black skin on the arms and chest where the earlier capture showed their textures. Both runs logged zero Metal command errors, and the longer control crashed before reaching prison. The trial stayed out of the published runtime.

Both 175-second priority runs rendered the face, arms and skin in the arrest shot. The control capture from the same dialogue showed black skin. The first priority run moved up 81 uploads. The repeat reused its preparation receipt. Each run reported zero Metal command errors, and preparation covered 28,163 of 28,164 pipeline records with zero archive write failures.

| Opening, +95 to +145 s after input initialization | Standard order | Prioritized uploads | Priority repeat |
| --- | ---: | ---: | ---: |
| Median rendered FPS | 12.22 | 11.83 | 11.74 |
| Median frame time | 81.8 ms | 84.5 ms | 85.2 ms |
| P95 frame time | 129.2 ms | 117.5 ms | 120.8 ms |
| Longest present gap | 283.5 ms | 329.2 ms | 320.4 ms |
| Peak Metal allocation | 7,495 MiB | 7,296 MiB | 7,450 MiB |
| Peak system swap | 6,301 MiB | 6,350 MiB | 6,451 MiB |

The longer Wine 11 run also showed the restored skin in the arrest capture at +109 game seconds. It reached the credits and the beach transition, then exited before the prison. From +105 to +165 game seconds it measured 10.83 median rendered FPS, a median five-second p95 of 131.3 ms, and a longest present gap of 497.5 ms. Peak sampled Metal allocation was 7,369 MiB and system swap peaked at 6,760 MiB. The run used the existing raised wired limit of 13,824 MiB on the 16 GB Mac.

The control rerun reproduced black skin at +108 game seconds and showed the face again about one capture later. The priority run already showed the face and arms at +108. The dialogue matched, and the animation poses differed slightly. In the same +105 to +165 game-second window, the control recorded a median of 11.00 FPS across five-second reports. Of the 565 individual intervals from that window, 7 took 50 ms or less. The p95 was 160.0 ms and the p99 was 241.6 ms.

The system diagnostics recorded firmware-detected GPU lockups in both runs. The priority run restarted near the end of the credits, around +327 game seconds. Rendering resumed for several seconds before the title failed. The control restarted near the first beach scene and again near the end of the credits. It recovered and ran to its 620-second wall-clock bound. Each run used the same build, opening save, input script and display settings. The control also enabled per-frame present logging.

The control reached the prison cell with the character's hair, clothing and bunk visible. Window lighting was washed out and movement stuttered. From +400 to +475 game seconds it measured 8.08 median FPS, with p95 at 273.6 ms, p99 at 427.7 ms, and a longest present interval of 2,076.4 ms. Eight of 521 sampled intervals took 50 ms or less. Peak sampled Metal allocation was 8,597 MiB and system swap peaked at 7,930 MiB. The comparison did not reach the bank. Keep the switch opt-in while testing stability beyond the opening.

For a matching crash, compare the last `metal frame summary` and first `Mix: unhandled exception` with the Wine and WindowServer Metal entries in macOS Console. A discarded command buffer can follow a restart recorded only by the system. Compare at the same cutscene before attributing the failure to an upload switch.

An audit of the control also found two delayed skin-bake pipelines. Nine of the ten character pipeline keys matched the pack exactly. Set `MIX_METAL_OPENING_CHARACTER_EARLY=1` to try compiling these head, skin, eye and skin-bake pipelines when the title creates them, before other background pipeline work. For a matched comparison, start both runs with identical prepared archives, disable saved priorities as above, and toggle only this switch. Check the car-door and arrest close-ups and compare draw-time misses and present intervals. The switch leaves the graphics settings and per-frame wait budget in place. It is off by default pending a visible comparison.

For a separate texture comparison, keep the same learned pipeline priorities in both runs and toggle only `MIX_METAL_RETRY_BUSY_MATERIAL_POLL=1`. When an overlapping upload prevents a character texture refresh from checking its bytes, the next draw can request it again before the usual six-frame interval. Compare the same opening close-ups and present intervals. Use the native Metal fixture `tools/macos/test-wine.sh -p mix_gpu --lib active_material_poll_updates_a_copy_after_the_regular_upload_check -- --nocapture --test-threads=1` with `MIX_GPU=metal` and the bridge configured to verify the retry and read back the updated texture. Leave the switch off for normal play until the visible comparison is done.

On the base M4 under Wine and Rosetta 2, the native fixture reproduced the cooldown after a busy upload with the switch off. Enabling the switch queued the refresh on the next draw in the same frame, and Metal read back the updated BC texture bytes. The normal preparation pass resolved 28,161 of 28,164 pipeline records with the rebuilt runtime.

To check descriptor rebinding after a late Metal release, run `tools/macos/test-wine.sh --release -p mix_gpu --lib late_wrap_cleanup_rebinds_without_another_wrap_arrival -- --nocapture --test-threads=1` with `MIX_GPU=metal` and the bridge configured. The fixture queues a slot after the replacement backing is already live and checks that the next heap sync binds it. Before the fix, the slot stayed on the placeholder until another wrap arrived. Use a visible replay of the same opening close-ups to check whether this also resolves the missing faces in gameplay.

#### Finer reads during a pending upload

An in-place streamed texture can receive a finer mip read while its earlier upload is still waiting on the frame budget. The finer read can cover only the new mip data. Set `MIX_LARP_PRESERVE_PENDING_MIPS=1` to carry the earlier bytes into that read until the upload completes or is deferred. This uses the same shader and pipeline preparation and the same frame upload budget. A full new read can supply its own staging directly.

With the native Metal bridge configured, run `tools/macos/test-wine.sh -p mix_gpu --lib metal::larp_textures::staging_tests -- --nocapture --test-threads=1`. On Wine 11 under Rosetta 2, all nine staging tests passed. The Metal readback returned zeros for both coarse levels when the finer read superseded a partial upload with the switch off. With it on, all three levels matched the bytes supplied by the two reads. A separate fixture verified that a read arriving while the drain is outside the state lock preserves the earlier bytes even when the frame budget defers the upload.

For visible comparisons, keep frame generation enabled, use the same prepared profile, and compare arrest close-ups by dialogue and camera angle. Track `pending_mip_reads_seeded`, `pending_mip_seeded_mib`, and `pending_mip_staging_mib` alongside present intervals, process memory, and swap.

Two 210-second visible opening replays used the same Wine 11 runtime, prepared cache and recorded inputs, with 1080p spatial MetalFX and frame generation enabled. Both validated 28,163 of 28,164 records and ended at their time bounds with zero logged Metal command errors. The opt-in replay seeded 13 reads with earlier mip data.

| Arrest, +105 to +165 game seconds | Switch off | Switch on |
| --- | ---: | ---: |
| Median rendered FPS | 11.12 | 11.21 |
| P95 present interval | 178.5 ms | 173.0 ms |
| P99 present interval | 260.5 ms | 276.4 ms |
| Longest present gap | 434.3 ms | 448.1 ms |
| Median GPU busy | 95.2 ms | 90.7 ms |
| Whole-run peak title Metal allocation | 7,201 MiB | 7,367 MiB |
| Whole-run peak process RSS | 4,318 MiB | 4,080 MiB |
| Whole-run system swap, start to peak | 3,746 to 7,606 MiB | 4,199 to 7,736 MiB |

The control showed the woman's face and the officer's face in the same line of dialogue where the trial showed both faces black. The camera poses differed slightly, and earlier controls reproduced black skin. The trial confirms that gameplay exercises the fixed upload path. Stable character materials and a repeatable pacing improvement remain unverified.

#### Material priority with frame generation

A separate 210-second Wine 11 replay used `MIX_LARP_PRIORITY_MATERIAL=1` and kept pending-mip preservation off. Its control was the 210-second replay above with both options off. The title used the same input and profile and kept frame generation enabled. Both launches validated 28,163 of 28,164 prepared pipelines with zero archive write failures. The priority replay promoted 151 texture uploads.

| Arrest, +105 to +165 game seconds | Standard order | Material upload priority |
| --- | ---: | ---: |
| Median rendered FPS | 11.12 | 9.43 |
| P95 present interval | 178.5 ms | 311.9 ms |
| P99 present interval | 260.5 ms | 499.7 ms |
| Longest present gap | 434.3 ms | 906.5 ms |
| Median GPU busy | 95.2 ms | 85.4 ms |
| Whole-run peak title Metal allocation | 7,201 MiB | 7,441 MiB |
| Whole-run peak process RSS | 4,318 MiB | 2,892 MiB |
| Whole-run system swap, start to peak | 3,746 to 7,606 MiB | 3,982 to 8,110 MiB |

Both runs showed the woman's face and the nearby officer in arrest captures. The scene reached the relevant close-ups at different times. The priority replay completed at its bound after the driver discarded two command buffers during GPU recovery. The control logged zero Metal command errors. These runs leave the source of the different frame gaps and the consistency of the faces unresolved. Keep material priority opt-in.

### Match prepared pipelines to title shader hashes

Set `MIX_PREBUILD_PREFER_ENGINE_SHADER=1` during preparation and launch to prefer the shader database record that matches both the native program and the title's shader hash. The option uses the title hash on the first graphics stage and on compute records. For pixel stages and records without an exact hash match, it takes the first stage-compatible container in source order.

An audit of the shader archive and executable found more than one possible container for 1,492 pack records. Compare two key-only passes per setting with `MIX_PREBUILD_KEYS` pointed at a distinct local file for each pass. Use the same shader archive, executable, Series S profile and input file order. Compare the resulting keys by pack record, then intersect them with a saved `early-pipelines.txt` from the opening or keys logged as unavailable during that route. Keep the key lists outside Git.

| Opening key comparison on base M4 | Standard | Prefer title shader hash |
| --- | ---: | ---: |
| Pack records with a different key between two passes | 2 | 0 |
| Matches among 3,698 saved opening pipeline priorities | 2,650 | 2,713 |
| Matches among 1,495 keys logged as unavailable in an earlier opening | 1,335 | 1,356 |
| Unresolved pack records | 3 | 3 |

The trial kept all opening keys that matched in the standard passes. With the opt-in Metal 4 archive writer enabled, strict preparation resolved all 28,161 queued records in 46.0 seconds with zero failed archive writes, queue skips or rescue drops. The next preparation reused the receipt. A visible replay remains necessary to measure draw-time readiness, frame pacing and face rendering. Keep the option opt-in until that comparison.

A separate audit reconstructed the key of each of those 28,161 records from its saved state and shader containers. It also checked every remaining same-stage container alias against the 3,698 saved opening priorities. Two records could select a different saved key, but another pack record already selected each key. This sample provides no coverage gain from trying more container variants.

### Pipeline archive order after a rebuild

On a base M4 with 16 GB, two visible 160-second replays started from separate copies of one local cache containing 32 legacy and 68 recent archive shards. Both used the same copy of the opening save, the same input recording, 1080p spatial MetalFX, and one archive shard open at launch. Both prepared and reused receipts for 28,161 of 28,164 records. The comparison used a bridge from MIXVI PR #152 with subsecond modification times preserved, on runtime commit `f9a136e3`. To repeat it, set `MIX_METAL_ARCHIVE_NEWEST_FIRST=0` for the control and `1` for the trial.

| Measurement | Number order | Newest first |
| --- | ---: | ---: |
| Native pipeline prebuild | 147.6 s | 89.8 s |
| Pipelines logged as still compiling through the +125 s capture | 1,567 | 1,543 |
| Median rendered FPS, +35 to +125 game s | 12.64 | 13.18 |
| Median five-second present p95 | 100.6 ms | 95.0 ms |
| Longest present gap | 663.8 ms | 3,224.3 ms |
| Median GPU busy | 76.7 ms | 73.2 ms |
| Median CPU encode | 18.0 ms | 18.6 ms |
| Peak Metal allocation | 7,242 MiB | 7,145 MiB |
| Peak process RSS | 4,360 MiB | 4,966 MiB |
| System swap, start to peak | 3,097 to 3,097 MiB | 3,164 to 3,164 MiB |

The two prebuilds recorded the same archive hits and misses, and neither dropped queued archive writes. Both runs had zero Metal command errors. The worst pause in the newest-first run occurred while over 1,000 pipeline jobs were queued at the first scene transition. The opening captures show similar scene progression from different camera positions. The normal launcher uses `prepare`, which keeps newest-first during preparation and uses number order during play. Explicit `1` remains available for comparison.

A follow-up on the updated bridge verified both phases through the normal launcher. It resolved 28,161 records in 51.0 seconds, reused the receipt, and rendered the opening with 1080p MetalFX and zero Metal command errors. The +60 to +95 game-second window measured 13.50 median rendered FPS.

### Texture cache size

On Macs with at least 20 GB and under 32 GB of unified memory, `tools/macos/play-main-mac.sh` uses a 6,144 MiB texture-copy cache, a 1,024 KiB low-detail floor and gives speculative full-resolution copies 75% of the cache (the 29 fps build's settings; it replaced the `MIX_METAL_LARGE_TEXTURE_CACHE` opt-in). Smaller Macs keep 25%. Explicit `MIX_METAL_TEXTURE_CACHE_MB`, `MIX_METAL_TEXTURE_LOW_KB` and `MIX_METAL_TEXTURE_FULL_PCT` values take precedence.

### Optional upgrade of low-detail copies

Set `MIX_METAL_UPGRADE_UNSEEN=1` to let low-detail texture copies be made whole while the cache has room, including those no draw was seen to sample. It is off by default and changes nothing unless set. It only uses room the cache already allows, so it is most useful with the larger cache above.

## The 29 fps defaults

`tools/macos/play-main-mac.sh` starts the profile below, but **it is no longer the build that
measured 29.4-29.9 fps**. That figure (**29.4-29.9 fps median, 24 low, 5th percentile**, opening
route: diner, cell, dorm, corridors, office, store; 600 s, M5 Pro with 24 GB, 2026-12-07, with
`MIX_MIXVI_PROFILE=1` as in "Run the standard profile", ray tracing fully on) belongs to the profile
as it stood before #119. #119 added six values to the same script, measured by its contributor on a
10-core M4 with 16 GB and not re-measured here: `MIX_METAL_EARLY_COMMIT_SEGS=8` (code default 4),
`MIX_METAL_EARLY_COMMIT_US=1200` (code default 800), and `MIX_METAL_EMISSIVE_LAYER_SOURCES=1`,
`MIX_METAL_WORLD_MATERIAL_SOURCES=1`, `MIX_METAL_DECAL_DEFERRED_SOURCES=1` and
`MIX_METAL_SHADOW_PACK=1` (all off in the code when unset). #122 added `MIX_METAL_SHADOW_REFS=1` and
`MIX_METAL_NO_APP_NAP=1`; #124 then moved three of the six and added four more on the same
contributor's hardware, none of them re-measured here: `MIX_METAL_EARLY_COMMIT_SEGS=16` and
`MIX_METAL_EARLY_COMMIT_US=3000`, `MIX_METAL_WORLD_MATERIAL_SOURCES` gone in favour of
`MIX_METAL_WORLD_DEFERRED_SOURCES=1`, a `MIX_METAL_DECAL_DEFERRED_SOURCES=1` that now takes effect,
and `MIX_GHOST_FIX`, on by default since #124, plus `MIX_AMBIENT_FLOOR=0.28` and
`MIX_AMBIENT_REFLECT_FLOOR=0.25` outside the Metal branch, for every backend. So a run of this
script is not a like-for-like rerun of the 29 fps profile: compare the two arms before quoting
either number.

The title caps itself at 30 fps. Build the thread QoS library once
(`sh tools/macos/thread-qos.sh target/metal tools/macos/gnullvm-cc.sh`) or `MIX_THREAD_QOS` does
nothing. The 6 GB texture cache is only the default on Macs with 20 GB or more. Measure with
`python3 tools/macos/bench/logparse.py <game.log> --window 60:560 --json`.

What it still gets wrong (a visual review against the console video): characters' hair is thin or
missing, faces get black masks and some scenes smear (both from the ray-traced lighting: local-light
shadow rays and the screen probes' ray activation), and some rooms overexpose.
`MIX_BVH_BUILDER=0 MIX_RAY_SKIP=resolve,activate,shadow` removes the masks and smears and holds
30 fps, but rooms lose their bounce light and reflections.
Leaving out `resolve` also hides the open sea later in the game, so keep it in with
`MIX_RAY_SKIP=activate,shadow` ([Open water needs the reflection resolve](#open-water-needs-the-reflection-resolve)).

The hair indoors also went silver, which was not the masks: the title lights the hair, the fog, the
glass and the particles from a ray-traced alpha light volume, and the launcher clears that volume
(`MIX_ALPHA_LIGHT=0`, [the macOS switch table](macos.md)) only when the BVH builder is off, because
only then does every ray of it miss and take the sky probe. The profile runs the builder, so it keeps
the volume, and the hair came out silver in a game run on the opening route; setting
`MIX_ALPHA_LIGHT=0` by hand instead took the silver off, with the frame rate difference between the
two arms inside that route's run-to-run spread.

## Headless runs, screenshots and the benchmark

`MIX_HEADLESS=1` presents the frame into an offscreen target under the native Metal backend: nothing is on the screen, the run takes no focus and Game Mode is forced off. The drawable size, the MetalFX target and the number of frames the GPU may hold (three, as a layer's three drawables) are unchanged, so the frame pacing of a headless run is the one a windowed run gets: over the same 300 s bound and window on this Mac, 19.76 fps headless against 19.65 windowed, `p50 33.3 ms` each in the 30 fps scenes. It is off by default; `MIX_GAME_MODE` keeps its own default otherwise. The screenshots and the benchmark require nothing of it, and a windowed comparison is `MIX_HEADLESS=0`.

The window still exists, and it must stay *shown*: the title ends its own process (`ExitProcess(0)` with no runtime log line, so the launcher looks like it exited 0) at the frame where it leaves its splash and makes a new swapchain, if its window is ordered out or at zero alpha. Headless therefore keeps the window opaque and moves it off every display, with the app an accessory that ignores the mouse, so nothing shows and nothing can be clicked. If a run stops within a minute at about frame 863, that is the window, not the title.

`MIX_SHOTS=<folder>` with `MIX_SHOT_TIMES=60,120` writes the final presented image (after MetalFX, with the UI plane over it) as a PNG, that many seconds **after the first presented frame** in the log, not after the launch, so a slow load does not move the shot. Each time is taken once, on the first present at or after it, and each shot logs its frame number and path.

`MIX_SHOT_GAME=300,600` instead writes the shot that many **game** seconds in: the title's own timestep, `min(real frame time, MIX_TIME_STEP_MAX)` summed over the presents, which is the clock an input script's `clock game` counts in. Two runs then reach the same point of the route whatever their frame rate and whatever the loading took, where wall seconds drift apart (the route waits out a load, the wall clock does not: two runs of one route were 5 to 10 game seconds apart by 485 s). Their files are named `game-<game s>-frame-<n>.png` against the wall clock's `shot-<wall s>-frame-<n>.png`, and both carry the title's frame number. `tools/macos/bench/run.sh --shots-at 300,600` is the same list through the runner.

```sh
tools/macos/bench/run.sh --seconds 600 --window 60:590 --shots 30 \
  -- "$game_dir"/game_scarlett_master.exe --console series-s
```

One bounded run, one row. The runner holds `~/Library/Caches/mix-macos/game.lock` with `/usr/bin/lockf`, so only one game runs on the Mac and a queued run waits instead of failing. It drops every inherited `MIX_*` except `MIX_GAME_DIR`, `MIX_CONFIG`, `MIX_METAL_BRIDGE_DIR`, `MIX_MSC_LIB`, `WINEPREFIX`, `WINE` (add more with `--keep`), sets the measured profile, and writes the commit, the dirty flag, every live switch, the chip, macOS, Wine, the Toolkit version and the cache sizes into the head of the run's log. Swap and memory pressure are sampled every 10 s. The row goes to `~/mixVI-reports/results.tsv` and the log, samples and screenshots to `~/mixVI-runs/<run>/`: nothing lands in the checkout.

The frame numbers come from the lines the log already prints, measured inside `--window`: `metal frame summary` for the passes in each five-second window and `metal present intervals` for their percentiles. `median_fps` is the median of the windows' median interval, `low5_fps` the median of their 95th percentiles, `low1_fps` the worst interval of the window; a field the run never printed is `-`.

To compare the same part of a recorded route across replays, pass the two game seconds captured with `--shots-at` to the parser.

```sh
python3 tools/macos/bench/logparse.py "$run/game.log" --game-window 180:240 --json
```

The parser looks up the two capture frames and uses only complete present reports between them. It reports median FPS, median GPU busy and encode time, frame-time percentiles as described above, and the longest gap. It stops with an error if either capture is missing. Peak Metal allocation and GPU error counts still cover the whole run.

For a comparison, let the batch define the floor:

```sh
tools/macos/bench/batch.sh --runs 3 --seconds 600 --shots 30 --trial "MIX_METAL_WRAP_BUDGET_MB=12288" \
  -- "$game_dir"/game_scarlett_master.exe --console series-s
```

It runs control, trial, control, trial ... and prints each arm's median together with the spread of the control runs, which changes nothing and therefore measures the noise of that batch on that Mac. A difference smaller than that spread is reported as `no proven difference`. Reprint a batch with `python3 tools/macos/bench/summary.py --batch <run id prefix>`, and check the parser and the row with `tools/macos/bench/tests/test-report.sh`.

### A/B: two runs of one route, the same moments

Run the same scripted route twice with `MIX_INPUT_SCRIPT` and `--shots-at`, then put the two shot folders side by side:

```sh
route="/absolute/path/to/route.txt"
MIX_INPUT_SCRIPT="Z:$route" \
  tools/macos/bench/run.sh --seconds 600 --shots-at 60,120,300,600 --label ab-a --out runs/ab-a \
  -- "$game_dir"/game_scarlett_master.exe --console series-s
# ... the same for arm B with --label ab-b --out runs/ab-b ...
python3 tools/macos/bench/abdiff.py runs/ab-a/shots runs/ab-b/shots --out runs/ab-a-vs-b
```

`abdiff.py` pairs the shots by game second when both folders have them, and otherwise by the nearest frame number, which is what today's `shot-` folders allow. Per pair it writes `<pair>-side.png` (A left, B right) and `<pair>-diff.png` (the difference, multiplied by `--gain`, 4 by default), and `report.md` lists every pair largest change first with the mean absolute difference of the luma, PSNR and SSIM, so the biggest changes are read first. `--pair wall` pairs equal wall seconds instead, which shows what the clock costs: the same two runs at the same wall second were 214 frames apart by 500 s. Check the tool with `tools/macos/bench/tests/test-abdiff.sh`, which makes known colours and asserts the scores; it needs `ffmpeg` and `ffprobe`.

A route is written by playing it: `MIX_INPUT_RECORD=<file>` records the pad the title receives, after the keyboard and mouse mapping and with every host pad merged in, as a timeline in game seconds that `MIX_INPUT_SCRIPT` reads back. One line per change (`12.40 A down`, `14.05 LY 1.00`); sticks and triggers in steps of 0.05 of their travel, with anything within one step of the centre at rest, so a mouse at rest writes nothing; each batch flushed as it is written. Record with the `pc` layout, and give each arm its own copy of the data folder the walk started from, so both arms load the same saved game. While a route runs the title reads that route's pad and nothing else: the keys you hold, the mouse's look and any controller are ignored, and the window neither captures nor clips the pointer, so the Mac stays usable; the route's last line hands your own input back.

## Repeat a bounded opening test

On a new Wine prefix, go through the title's first-launch screens in a visible window before using an unattended benchmark. The startup key script can reach those screens, and its draw-count heuristic can mistake an animated menu for the world. Confirm the scene in a local capture before reporting gameplay FPS. The benchmark defaults to `MIX_LOG=info` so its parser receives the game clock and frame-timing records. `--set MIX_LOG=...` overrides this for diagnostics.

Set `MIX_METAL_PRESENT_SAMPLES=1` in each arm to record rendered present intervals in microseconds. `tools/macos/bench/logparse.py --game-window A:B` pools the samples in complete reports between the two capture frames. It reports p50, p95, p99, the longest interval, and how many samples took 50 ms or less. For earlier logs or incomplete samples, the parser uses the five-second reports.

For a Game Mode launch that stalls or exits before the first frame, open the local directory printed as `mixVI logs at`. `launcher.log` records whether AppKit started, prewarm passed and Wine started. `game.log` includes preparation errors and Wine stderr. The wrapper returns the child exit status, and `exit-status` records the value from the app. The standalone smoke test `bash tools/macos/tests/game-mode-status.sh` verifies these paths on the macOS desktop without title files.

Set `MIX_PREWARM_IN_APP=0` to compare preparation in the command-line launcher before it opens the Game Mode app. The command-line launcher presents its preparation window and validates the runtime and caches before handoff. Each preparation location accepts the same receipts. If preparation fails, the launcher stops before opening the app. The default performs preparation in the Game Mode app.

In a 220-second M4 opening trial, the command-line launcher validated 28,163 of 28,164 pipeline records. The subsequent launch reused the receipt and the Game Mode app spawned Wine. A process sample showed the Wine child in Rosetta's macOS loader, waiting to open the Wine executable inside the Documents checkout. Both Wine output logs remained empty, and the trial reached no title frames. The benchmark now reports `startup-timeout` when the app starts Wine and both of its output logs are still empty at the bound. The new classifier was also checked against the live trial log.

A later Game Mode startup stopped after Wine printed its two normal msync messages. A process sample showed the title waiting on Wine's server, which was blocked in a file open. The benchmark treats this bootstrap-only output as a startup timeout. The successful retry used the same Wine prefix, a copy of the launcher configuration and matching bridge binaries in an unprotected runtime directory, and a Wine server started from Terminal. It validated 28,163 of 28,164 pipeline records in 34.8 seconds with zero failed writes, skips or drops. The visible replay opened with native MetalFX at 1920×1080 and active frame generation. [Runtime installation](#install-the-generated-runtime-for-a-game-mode-replay)

The texture-key replay reused its verified cache and reached Wine's FidelityFX and controller configuration messages. macOS prompted for removable-volume access while the process waited to open the title. The title began rendering after the access wait, with spatial MetalFX from 720p to 1080p. Most of the replay's time budget had elapsed by then, so the matched comparison needs a fresh bound. Those setup messages now count as startup-only output. The benchmark fixture verifies that setup alone reports `startup-timeout` at the bound and that a later `GameInputCreate` counts as title initialization.

A visible opening replay on the base M4 resolved 28,161 of 28,164 records in the CLI preflight, then reached the 170-second bound with the Game Mode loading screen still at 0%. AppKit had launched its preparation shell, which was still waiting in a file open. Wine produced no output and the replay captured no frames. The benchmark now reports `prewarm-timeout` for this case. Use a replay that reaches the opening close-ups to judge the face regression.

A no-title test reproduced that wait with a synthetic script inside a checkout in Documents. The same signed app ran the same script from a temporary directory in 0.8 seconds. The app now checks the preparation script from the foreground app before starting the shell. On this Mac the direct file open still waited through the 55-second fixture bound, even though Files & Folders showed Documents and Removable Volumes access enabled. The wrapper now reuses the signed app if only the command’s relative or absolute path changed. If needed, reset only mixVI’s Documents grant and use the macOS prompt to approve access for the rebuilt app. [Apple’s Documents folder access documentation](https://developer.apple.com/documentation/bundleresources/information-property-list/nsdocumentsfolderusagedescription)

### Install the generated runtime for a Game Mode replay

After `./setup.sh`, put the built Wine and Metal bridge in a fresh per-user cache directory. Only build products move through these commands. Keep the title, local saves and shader caches in their normal locations. Take the Wine and bridge binaries from the same setup build.

```sh
mkdir -p "$HOME/Library/Caches/mixVI"
runtime=$(mktemp -d "$HOME/Library/Caches/mixVI/runtime.XXXXXXXX")
cp -cRp target/wine-cx "$runtime/wine-cx"
cp -cRp target/metal "$runtime/metal"
tools/macos/build-crossover-wine.sh --relink-runtime "$runtime/wine-cx"
export WINE="$runtime/wine-cx/bin/wine"
export WINEPREFIX="$runtime/wineprefix"
export MIX_WINDOWS_RUNTIME_DIR="$runtime/windows"
export MIX_METAL_BRIDGE_DIR="$runtime/metal"
export MIX_MSC_LIB="$runtime/wine-cx/lib/external/D3DMetal.framework/Versions/A/Resources/libmetalirconverter.dylib"
export MIX_PREWARM_IN_APP=0
WINEDLLOVERRIDES='mscoree,mshtml=;winedbg.exe=d' "$WINE" wineboot --init
"$WINE" cmd /c ver
```

Run the visible launcher from the checkout with those exports. Use the same runtime directory for a benchmark repeat. `MIX_WINDOWS_RUNTIME_DIR` installs `mix.exe` under its SHA-256 and uses the same validated file for preparation and play. `--relink-runtime` makes bundled dependencies resolve from the installed library directory. An already prepared cache is still checked for the installed build and launch profile.

If a Game Mode startup stops after the msync messages, close that test and stop its Wine server for this prefix. Set `MIX_CONFIG` to a copy of the same launcher configuration in the installed runtime directory. With `WINEPREFIX` still set, start the fresh server from Terminal with `WINEMSYNC=1 "$runtime/wine-cx/bin/wineserver" -p120` before the next visible run. The server remains available for 120 seconds between Wine clients, including the handoff from preparation to Game Mode.

On the base M4, the 245-second run validated 28,163 of 28,164 pipeline records with zero archive write failures. It restored 3,698 opening priorities and presented through native MetalFX at 1920×1080. Both faces were visible in an arrest close-up at +112 game seconds. The HUD showed 9.0 rendered FPS and 111.7 ms at that capture, and sampled system swap peaked at 7,059 MiB. Loading and title-card frame rates are excluded from the gameplay result.

For an automatic menu entry, launch with `MIX_KEYS=menu:Enter:4`, `MIX_HOST_PADS=0` and `MIX_PAD_REARM=0`. Apply these settings before the first warm launch and keep them for the measured repeat. Begin the timer at `gameinput: GameInputCreate` in the runtime log. Compare +70–103 s in the diner and +125–155 s around the prison cut, and close the test at +165 s. Record the scenes actually reached. End the run at the first Metal out-of-memory error.

The local storage and memory comparisons optionally use these same overrides for both runs of a pair:

```sh
export MIX_DSTORAGE_WORKERS=10
export MIX_METAL_WRAP_IDLE_FRAMES=32
export MIX_METAL_ROOT_SECTION_SPANS=1
export MIX_METAL_TRIM_IDLE_ROOT_SPANS=1
export MIX_METAL_SERIALIZE_SPAN_CREATION=1
export MIX_METAL_LOW_MIP_POOL=1
export MIX_METAL_PPPC_WAVE64=1
export MIX_METAL_PPPC_SCALAR_ORIGINS=0
```

Use the base profile first. Add the overrides before warming both runs only when comparing against a log that uses them. Some local tests also read an SSD mirror or a range cache built from completed reads of the same title. Record the drive and cache state in your results. See the local range-cache recipe if testing that path.

### Visible replay after strict archive recovery

The 535-second replay used a base M4 with 16 GB of unified memory, Wine 11 under Rosetta 2, Game Mode, native Metal, spatial MetalFX from 1280×720 to 1920×1080 and active frame generation. Preparation confirmed 28,163 of 28,164 pipeline records with zero failed writes, skips or drops. The launcher reused the same receipt to play. The replay reached the prison cell and stopped at its time bound with zero logged GPU command-buffer errors. Frame generation completed 6,514 extra presents.

| Game-clock window | Median rendered FPS | P95 present interval | P99 present interval | Longest present gap | Present intervals at or below 66.7 ms |
| --- | ---: | ---: | ---: | ---: | ---: |
| Opening, +60–95 s | 14.27 | 123.5 ms | 182.0 ms | 256.9 ms | 208 of 450 |
| Arrest, +105–165 s | 11.65 | 162.1 ms | 222.8 ms | 386.3 ms | 82 of 594 |
| Prison transition, +355–370 s | 12.65 | 255.1 ms | 548.4 ms | 548.4 ms | 27 of 93 |
| Prison cell, +440–475 s | 13.81 | 105.9 ms | 156.0 ms | 177.5 ms | 81 of 405 |

Outside those four windows, a 2,808 ms gap occurred after the prison transition capture. The interval between present requests was 2,799 ms. The trace also recorded a 2,470 ms GPU busy span near that report. These timings do not establish which operation delayed the next present request. Peak title Metal allocation was 8,218 MiB, peak process RSS was 4,298 MiB, and system swap rose from 3,113 MiB to a peak of 6,306 MiB.

The native arrest captures at +110 and +112 game seconds showed the face and hair. The +455-second cell capture showed the character's hair and shoulders, window, bedding and nearby props. The +60-second generated capture showed blocky warping on the face and shoulder. The corresponding native capture showed intact edges. A local Metal fixture confirmed that interpolating the source confidence between neighboring flow blocks preserves matched motion and softens a boundary between valid and invalid flow. The change still needs a timed visible comparison with frame generation enabled.

### Bank replay with standard strict preparation

The visible replay used the base M4 with 16 GB of unified memory, the runtime from `3d3337aa`, Wine 11 under Rosetta 2, Game Mode, native Metal and spatial MetalFX from 1280×720 to 1920×1080. It kept frame generation enabled. The launcher changes published in `33fa953e` prepared 28,163 of 28,164 pipeline records in 27.8 seconds with zero failed archive writes, saturated skips or rescue drops. Gameplay reused the receipt. The remaining record, `Compute(2646)`, halts its wave.

Run the standard profile with a separate copy of the opening save and a locally recorded route that reaches the teller. Set `profile`, `route`, `title_exe` and `out` to absolute local paths. Keep the decoded SSD cache read-only for this comparison. The run enabled the ready texture queue and left shared retained staging off.

```sh
tools/macos/bench/run.sh --seconds 1190 --window 860:1000 --scene bank-flashback --out "$out" \
  --shots-at 60,95,105,110,112,165,355,370,440,455,475,605,655,820,860,895,945,960,1000,1040 \
  --set "MIX_DATA_DIR=Z:$profile" --set "MIX_INPUT_SCRIPT=Z:$route" \
  --set MIX_HEADLESS=0 --set MIX_GAME_MODE=1 --set MIX_PREWARM_WINDOW=1 --set MIX_PREWARM_IN_APP=0 \
  --set MIX_METAL_FRAMEGEN=1 --set MIX_METAL_FRAMEGEN_PRESENT=1 --set MIX_METAL_CAPTURE_FRAMEGEN_PAIR=1 \
  --set MIX_LARP_REUSE_READY_QUEUE=1 --set MIX_LARP_SHARE_RETAINED_STAGING=0 --set MIX_LARP_UPLOAD_TIMING=1 \
  --set MIX_DSTORAGE_STORE_FREE_MIB=524288 --set MIX_METAL_PREBUILD_RETRY=1 \
  --set MIX_METAL_PRESENT_SAMPLES=1 --set MIX_METAL_TRACE_PRESENT_MS=160 \
  --set MIX_HOST_PADS=0 --set MIX_PAD_REARM=0 --set MIX_KEYS= \
  -- "$title_exe" --console series-s
python3 tools/macos/bench/logparse.py "$out/game.log" --game-window 860:1000
```

| Game-clock window | Median rendered FPS | P95 present interval | P99 present interval | Longest traced gap | Median GPU busy |
| --- | ---: | ---: | ---: | ---: | ---: |
| Opening, +60–95 s | 11.58 | 127.0 ms | 200.8 ms | 390.0 ms | 91.2 ms |
| Arrest, +105–165 s | 9.69 | 179.4 ms | 268.4 ms | 454.4 ms | 107.2 ms |
| Prison transition, +355–370 s | 9.96 | 300.2 ms | 327.0 ms | 1,046.6 ms | 90.9 ms |
| Cell, +440–475 s | 13.42 | 97.5 ms | 132.9 ms | 236.6 ms | 73.7 ms |
| Corridor, +475–605 s | 12.50 | 138.9 ms | 200.2 ms | 583.9 ms | 81.9 ms |
| Bank, +860–1,000 s | 9.83 | 165.9 ms | 393.9 ms | 709.8 ms | 107.8 ms |
| Teller, +960–1,000 s | 9.37 | 140.5 ms | 177.4 ms | 512.9 ms | 111.0 ms |

Use the capture-based `--game-window` for the table. The runner's saved row uses elapsed time after input initialization. Percentiles use complete present sample reports inside each capture window. Individual long-gap traces also cover the partial reports at the window edges. The 1,046.6 ms prison transition gap included 1,035.6 ms between present requests and 16.5 ms from request to delivery. The logged upload, synchronization and encoding times may overlap and account for only part of the delay. The longest bank gap included a 579.1 ms request gap and 124.3 ms of reported residency reaping.

The replay stopped at 1,190.3 seconds with zero logged Metal command-buffer errors. Peak title Metal allocation was 8,636 MiB and peak process RSS was 4,887 MiB. System swap rose from 3,648 to a peak of 6,068 MiB. The frame-generation reports counted 12,952 completed follow-up present commands and 399 motion-pair rejections. The worst reported callback lateness was 52.59 ms.

In the +110-second arrest pair, the face, clothing and shoulder appeared in the native image. The interpolated image broke up along the woman's face and shoulder strap and around the officer's outline. The +455-second native view showed the character's hair, shoulders, bedding and other room props. At +860 and +1,000 seconds, the clothing and teller counter still showed clipped highlights in the native frames with the compile HUD idle. The last capture at +1,040 seconds still showed the teller and the aim prompt. This route needs a more reliable input sequence to verify the return to the prison office.

#### Background resource cleanup comparison

In the standard bank replay, the three slowest present-worker timings in the +860–1,000 second window were 192.16, 184.96 and 142.33 ms. Their reports recorded 189.15, 182.09 and 141.33 ms of resource cleanup, respectively. Drawable waits in the same three reports were below 1 ms.

For a matched pair on this route, add `--set MIX_METAL_TRACE_REAP_MS=10` to both commands and toggle only `MIX_RAMLINE_BESIDE` between `0` and `1`. Use the same runtime and bridge, fresh copies of the same starting save, and the same script. Keep frame generation enabled. Compare the native captures at matching dialogue and camera angles. Read `worker_ms` and `drawable_wait_ms` in `metal slow present delivery`, plus the separately timed phases in `metal slow reaping phase`. With background cleanup, the ordinary cleanup timer also includes work outside the present thread. Record the cumulative `ramline_runs` and `ramline_skips`, frame-time percentiles, Metal allocation, process RSS and starting and peak system swap in each arm.

Both visible replays completed the 1,190-second bound with zero logged Metal command-buffer errors. Prelaunch validated 28,163 of 28,164 pipelines in each arm with zero failed archive writes, saturated skips or rescue drops. Both used Wine 11 under Rosetta 2, identical runtime and bridge binaries, the same starting save and route, spatial MetalFX at 1080p and frame generation.

| Game-clock window | Median rendered FPS, inline → background | P95 present interval | P99 present interval | Longest traced gap | Median GPU busy | Median CPU encode |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Opening, +60–95 s | 14.10 → 13.22 | 146.6 → 145.0 ms | 237.7 → 337.1 ms | 261.0 → 712.3 ms | 63.1 → 79.0 ms | 29.4 → 34.7 ms |
| Arrest, +105–165 s | 8.12 → 10.85 | 315.4 → 227.9 ms | 478.1 → 384.2 ms | 662.5 → 797.6 ms | 128.2 → 89.2 ms | 40.5 → 36.2 ms |
| Prison transition, +355–370 s | 4.19 → 7.45 | 510.8 → 355.6 ms | 968.8 → 664.1 ms | 968.8 → 664.1 ms | 84.3 → 93.0 ms | 50.1 → 43.8 ms |
| Cell, +440–475 s | 12.95 → 10.55 | 118.2 → 211.6 ms | 162.2 → 343.0 ms | 225.8 → 406.2 ms | 75.2 → 83.8 ms | 21.8 → 59.0 ms |
| Corridor, +475–605 s | 12.01 → 13.01 | 138.2 → 136.5 ms | 198.2 → 211.5 ms | 419.9 → 530.3 ms | 79.8 → 77.7 ms | 29.7 → 27.1 ms |
| Bank, +860–1,000 s | 11.99 → 11.70 | 277.9 → 203.6 ms | 615.2 → 405.7 ms | 1,025.2 → 1,266.1 ms | 80.5 → 85.7 ms | 47.7 → 33.2 ms |
| Teller, +960–1,000 s | 12.55 → 12.07 | 146.5 → 130.2 ms | 215.2 → 155.6 ms | 439.0 → 289.3 ms | 78.5 → 83.2 ms | 46.0 → 20.7 ms |

The longest logged present-worker time in the bank window fell from 379.4 to 129.5 ms. The inline event included 370.8 ms of recorded cleanup. In the background arm, that worker's longest reported event included a 123.2 ms drawable wait. The background arm's 1,266.1 ms bank gap included 1,246.3 ms between requests. The longest whole-run gap rose from 1,025.2 to 1,718.5 ms. The background arm's last report counted 13,980 completed cleanup runs and seven skipped requests.

Peak title Metal allocation was 8,428 → 8,628 MiB and peak process RSS was 4,373 → 4,819 MiB. System swap rose from 3,528 to 6,676 MiB in the inline arm and from 3,847 to 6,912 MiB in the background arm. Frame generation logged 12,663 and 13,469 completed follow-up commands, respectively.

Both runs showed black skin in native arrest captures and visible hair, shoulders and furnishings in the cell. The native teller captures showed clipped counter and clothing highlights. The inline capture still showed the aim prompt at +1,040 seconds. The background run reached the cash pickup at +1,000 seconds and showed a later cut inside the bank at +1,040. The different interaction stages limit the teller timing comparison. Background cleanup remains opt-in because cell pacing, the longest bank gap and peak memory all worsened in this pair.

### A/B: the cold reap of span buffers and typed buffer views

The cold reap is off by default (`MIX_METAL_REAP_COLD=1` asks for it): a retire releases a span, which takes it out of the GPU's residency set itself, and nothing puts it back, which is what lost the walk's hair on the defaults. So a pair run is the same route twice with the pass turned on in one arm only. Everything else stays identical, including `MIX_METAL_TRIM_IDLE_ROOT_SPANS`, which the pass now implies; leave it out of both arms.

```sh
# arm A, the control: the defaults, which keep the span set for the run
MIX_METAL_TRACE_PRESENT_MS=155 \
  tools/macos/bench/run.sh --seconds 540 --shots-at 60,180,360,540 --label reap-default --out runs/reap-default \
  -- "$game_dir"/game_scarlett_master.exe --console series-s
# arm B, the trial: the same line plus MIX_METAL_REAP_COLD=1
```

Read three things in each arm. `metal retired cold span buffers` (`retired`, `mib`, and `roots` for the root-view share) and `metal retired cold typed views` (`views`) say the pass ran; the control prints neither. The frame line's `own_buffers_mib`, `owned_spans_mib` and `shadows_mib`, and the system's swap, should hold level over 540 s in arm A and come down in arm B. `MIX_METAL_TRACE_REAP_MS=25` names any sweep the pass made slow (`metal slow reaping phase`, phases `idle span retirement` and `cold typed views`), which is the number to watch before recommending it beyond a trial. Compare the shots with `abdiff.py` before drawing a conclusion about the picture: a memory change that passes every test has still drawn wrong pictures in this game.

### Reproduce the 16 GB memory failure

Start with the restored profile on the same title build, using ordinary prewarm and a warm pipeline archive. Keep the same story state, input settings and graphics settings in both runs. The recorded memory comparison used windowed mode, `MIX_KEYS=menu:Enter:4`, `MIX_METAL_TRACE_PRESENT_MS=155`, and the profile defaults for host controllers. For the trial, add only `MIX_METAL_TRIM_IDLE_ROOT_SPANS=1`. Watch for `metal retired cold span buffers` and the first `kIOGPUCommandBufferCallbackErrorOutOfMemory`. Stop at that first error and record the preceding frame summary. The launcher may still report zero `gpu_errors` in that summary because the Metal error arrives asynchronously.

On the 16 GB M4, the restored reference reached the prison window. The root-trim trial reclaimed 264 buffers during its run, including 261 root-only buffers, and still hit the first Metal out-of-memory error around +127 s. Its last complete sample showed 11,840 MiB of Metal allocation. The longest present gap after +70 s was 1,411 ms. Treat that run as a reproduced failure. Compare memory and frame pacing through the same prison shot before extending a candidate to the bank flashback route.

For the headroom comparison, keep `MIX_METAL_TRIM_IDLE_ROOT_SPANS=1` in both runs. On this M4, add `MIX_METAL_WRAP_BUDGET_MB=11100` to the trial only. This requests earlier residency cleanup while keeping the draw settings fixed. Confirm `working_set_mib=12124` and `budget_mib=11100` in the launch log before comparing this configuration. The trial completed 205 s with no Metal command errors and a peak Metal allocation of 11,128 MiB. It reached 7.11 FPS over +126–152 s, and its longest gap after +70 s was 1,519 ms. The cell wall and bunk appeared by +200 s. The clothing still showed triangular gaps. Initial system swap was about 474 MiB, compared with 1,656 MiB in the root-trim failure. Repeat with comparable starting conditions and check the bank sequence before recommending this target for normal play.

To compare physical-section reuse, start from the standard profile and use the following overrides in both 250-second runs. Set `MIX_METAL_ROOT_SECTION_SPANS=0` for the control and `MIX_METAL_ROOT_SECTION_SPANS=1` for the trial. Use the launch command above with a separate log for each run.

```sh
export MIX_GAME_MODE=0 MIX_HOST_PADS=0 MIX_PAD_REARM=0
export MIX_METAL_TRIM_IDLE_ROOT_SPANS=1 MIX_METAL_WRAP_BUDGET_MB=11100
export MIX_METAL_TRACE_PRESENT_MS=155 MIX_METAL_TRACE_REAP_MS=25
export MIX_METAL_TRACE_SPAN_CREATIONS=1
export MIX_KEYS='menu:Enter:4,174:K:2,181:L:4,188:S:5,195:D:3,201:Enter,207:W:5,218:A:3,224:W:5'
```

The scripted input attempts to move Lucia once the cell becomes controllable. At low frame rates the earlier inputs can arrive during the cutscene. Use the last captured shot to confirm which scene the run reached.

In one M4 pair, both runs completed 250 s with zero Metal command errors. The trial reached the guard opening the cell door at +248 s while the control still faced the window. The bank flashback remains unverified. Peak sampled Metal allocation changed from 11,670 to 11,543 MiB, the longest post-opening gap from 884 to 954 ms, and diner FPS from 6.76 to 5.93. The +155–187 s window improved from 8.18 to 9.86 FPS. Starting system swap differed by 692 MiB. Keep physical-section reuse opt-in and recheck the same shots before drawing a performance conclusion.

Keep the live runtime log on the internal SSD while collecting frame timings, as in the launch command above. The fullscreen launcher also creates its native logs on the internal drive. A 250-second replay with section reuse off and the live log moved to the SSD reached the guard, recorded zero Metal command errors, and measured a 756 ms maximum post-opening gap and 11.28 FPS over +156–186 s. Peak sampled Metal allocation was 11,871 MiB. Continue to report the actual swap and story state for each comparison.

For an isolated descriptor comparison, keep section reuse off in both runs and set `MIX_METAL_BUFFER_METADATA_ONCE=1` for the trial. Continue using the same warm caches, internal log storage and 250-second input sequence. This opt-in decodes buffer address words and stride together. Both M4 runs reached the cell with zero Metal command errors. The trial peaked at 11,530 MiB of sampled Metal allocation, with a 730 ms longest gameplay gap and 11.62 FPS over +155–186 s. Retain the standard profile for the first baseline. The trial had higher peak swap and still needs bank verification.

### Check deferred texture uploads

The Metal regression `oversized_single_mip_refusals_do_not_starve_later_deferred_slots` fills most of a small test cache, refuses 40 large single-mip speculative copies, and checks that the smaller textures later in the descriptor heap still load. Run it under Wine with the native Metal bridge enabled. It also checks that later passes cool down repeated refusals of the same large textures.

### Metal texture key validation

Set `MIX_METAL_FAST_TEXTURE_KEYS=1` to validate the console swizzle without laying out the mips when a Metal texture key needs only the swizzle. The same checks cover both planes of depth-stencil formats. The fallback target lookup reuses the sampled texture's shape and ownership epoch with a normalized swizzle. Changing the switch reuses the prepared shader and pipeline receipt for the same build.

Run `tools/macos/test-wine.sh -p mix_gpu --lib metal::texture::tests -- --nocapture --test-threads=1` with a configured native Metal bridge. All 36 tests passed with the switch off and on under Wine 11 and Rosetta 2, including target aliasing, compressed streamed arrays, and valid and invalid swizzle cases. The console format suite passed 84 tests with nine ignored. A standalone x86-64 benchmark under Rosetta 2 measured 255.8 ns per full layout and 9.8 ns per validated swizzle across seven synthetic descriptors and five measurements per mode.

Two visible 575.4-second replays used the same bridge, runtime, starting save, scripted route and strict preparation receipt covering 28,163 of 28,164 records. Both used Wine 11 under Rosetta 2, 720p-to-1080p spatial MetalFX and frame generation. Only `MIX_METAL_FAST_TEXTURE_KEYS` changed. The control and trial logged zero GPU command-buffer errors and completed 7,166 and 8,022 follow-up presents respectively. Rendered FPS is measured separately. [Archive validation](#metal-archive-serialization)

| Game-clock window | Median rendered FPS, control → trial | P95 present interval | P99 present interval | Longest recorded gap |
| --- | ---: | ---: | ---: | ---: |
| Opening, +60–95 s | 14.25 → 14.22 | 150.3 → 93.5 ms | 307.6 → 153.0 ms | 645.4 → 228.0 ms |
| Prison cell, +440–475 s | 12.68 → 13.39 | 124.8 → 90.4 ms | 148.3 → 102.3 ms | 187.3 → 152.7 ms |

Both arms showed hair, uniform and furnishings in the +455 s cell capture. The trial advanced farther in the arrest by +95 s and had entered the diner by +370 s while the control still showed the closing credit card. Use the cell figures to compare pacing in the same setting and treat the opening figures as a clock-window comparison. Across the full replays, the longest traced gaps were 981.5 and 979.1 ms. The replays ended before the bank. The pair leaves timely texture loading and consistent arrest materials unverified.

Peak title Metal allocation changed from 8,505 to 8,287 MiB, peak process RSS from 3,706 to 4,529 MiB, and peak system swap from 7,638 to 6,218 MiB. Starting swap was 4,444 and 4,163 MiB respectively. The switch remains opt-in. Repeat in reverse order and align the transition captures before attributing the change in memory pressure or the timing outside the cell.

### Check texture staging memory

Export the settings under [Verify the native Metal build](#verify-the-native-metal-build), then run `sh tools/macos/test-wine.sh -p mix_gpu --lib larp_textures -- --nocapture`. Check that the output has no `SKIPPED` lines. The staging regression covers both a skipped change and a change deferred by the upload budget. The skipped change releases its bytes. The deferred change returns to the queue with its bytes available for upload.

For a visible replay, compare the `larp mips (5 s)` lines after the same scene loads. When `waiting=0` and `drain_partial=0`, check `staging_mib`, `staging_loaded_mib` and `staging_streamed_mib`. The loaded field counts CPU copies retained for those texture handles. The streamed field counts CPU staging on other handles and can rise while uploads arrive. Before the fix, one bank replay reached 603 MiB of staging with the queue empty. The contributor's 16 GB M4 verification reported 133–138 MiB total staging and no measured streamed staging across 72 five-second samples.

An update with missing staging now exits before allocating a replacement texture. The streamer keeps the current texture in that case. The native Metal regression fixture checks first uploads and replacements in both streaming modes.

Use game captures to confirm the scene before comparing frame rates or memory. A saved-game prompt that sits at 30 FPS can look like a successful run in frame timing alone. If the test save cannot load, start a new game using a separate test profile and match that profile and route across both arms.

An independent visible replay on the 16 GB M4 used the merged fix, a fresh test save, and 1080p spatial MetalFX. It reached the prison dayroom and recorded zero Metal command errors. Across 86 samples with neither queued nor partial uploads, CPU staging peaked at 173 MiB and streamed staging stayed at 0 MiB. From the cell to the dayroom, median FPS was 11.48, the median of the five-second p95 frame intervals was 131.0 ms, and the longest gap was 480.2 ms. Peak sampled Metal allocation in that interval was 8,344 MiB. Over the replay, process RSS peaked at 3,900 MiB and system swap rose from 2,184 MiB to a peak of 4,318 MiB. The fresh save changed the opening timing, so the replay ended in the dayroom and supplies no matched bank result.

Set `MIX_LARP_KEEP_COMPLETE_TEXTURES=1` to try the upload-failure guard. When a replacement upload loses a piece, the guard keeps the previously displayed texture and retires the incomplete replacement after the GPU is finished with it. The switch is off by default. The `a_replacement_with_missing_texture_bytes_keeps_the_displayed_mip` fixture uses deliberately truncated texture data and checks that the coarse texture survives. Use `MIX_LOG=info,mix_gpu::metal::larp_textures=debug` to log when the guard acts during play.

Set `MIX_LARP_SHARE_RETAINED_STAGING=1` to share completed staging bytes between a loaded or CPU-readable texture handle and the unlocked upload. A later read that writes while the upload holds a snapshot gets a separate copy, so both readers see their own bytes. The switch is off by default. `retained_staging_snapshot_mib` counts bytes handed to drains in the five-second report, including repeated snapshots. `retained_staging_copy_mib` counts the copies made while taking those snapshots. `staging_cow_mib` separately counts payload bytes copied when a later write modifies staging shared with an upload or a pending mip. Compare the copy volume alongside queue take time and process memory in the diner and bank transitions.

Set `MIX_LARP_REUSE_WHOLE_READ=1` to move an exact, successful whole-range read directly into texture staging. An upload already holding the previous bytes keeps its snapshot. Other reads keep the existing range update. The five-second `whole_read_reused_mib` counter measures bytes moved into staging without copying. Compare it with present intervals, staging peaks and matching captures before selecting this option for gameplay.

For a captured scene, run `python3 tools/macos/bench/logparse.py <log> --game-window A:B --json`. `window_peak_device_mib` gives the Metal allocation peak in that scene's retained summaries. `texture_staging` includes staging peaks, idle streamed staging, and copy and reuse totals from complete reports inside the measured window. The idle samples require an empty upload queue and no partial transfers. Use the saved system samples for process RSS and swap.

Use `ready_wait_med` and `ready_wait_max` to measure the game frames from a texture read's completion to the first drain that handles it. Budget deferrals preserve the original completion frame, and later pieces of one upload do not count again. Earlier logs could report a one-frame maximum even while thousands of changes remained queued.

Two 650-second Wine 11 replays compared the existing queue against a draft that reused the deduplicated queue until a new completion arrived. Both reused prepared receipts covering 28,163 of 28,164 pipelines, played at 1080p spatial MetalFX with generation off, reached the prison corridor and logged zero Metal command errors. The corrected counter reached 47 frames in the control while textures waited for their first upload attempt.

| Game-clock window | Ready entries rescanned, control → draft | Median rendered FPS | P95 frame time | Peak streamed staging |
| --- | ---: | ---: | ---: | ---: |
| Opening, +105–165 s | 1,942,437 → 257,912 | 12.35 → 11.14 | 138.2 → 133.1 ms | 86 → 5 MiB |
| Prison cell window, +400–475 s | 429,835 → 178,984 | 12.80 → 9.67 | 136.5 → 167.6 ms | 125 → 533 MiB |
| Cell to corridor, +475–605 s | 249,203 → 106,509 | 13.03 → 10.62 | 95.2 → 131.6 ms | 4 → 446 MiB |

The +475 s window shots show the hair, prison clothing and furnishings in both runs. The later corridor shots show a different camera position and guard animation. Both +400 s captures are still in the diner, and the credits and helicopter transition advanced at different rates. Peak process RSS was 3,840 and 4,059 MiB, and system swap peaked at 8,061 and 7,833 MiB. The queue draft stayed outside the published build after these results.

Set `MIX_LARP_UPLOAD_TIMING=1` to split the slowest drain's upload time in each five-second report. `upload_stage_ms` covers planning and acquiring the Metal staging buffers. `upload_detile_ms` covers the CPU detile work, including time waiting for its workers. Compare both against the total upload time in `drain_parts_ms`. The switch is off by default and uses the same prewarm receipt.

In the interrupted 4 ms upload-budget replay, five of 67 reports showed a staging phase above 10 ms. Every one involved a single upload, including the 28.86 ms staging sample with 0.01 ms of detiling. The longest sampled detiling phase was 40.59 ms across a 7.24 MiB drain. The title stopped before the 6 ms arm could run, so the logs establish two sources of delay and provide no comparison of the budgets.

The same timing switch reports independent staging and detiling peaks with `upload_stage_peak_ms` and `upload_detile_peak_ms`. `staging_acquire_ms` and the chunk counters describe the drain with the staging peak. A pooled chunk reuses an existing buffer. A fresh chunk gets a new Metal buffer, which can be a region of an existing heap. A wrapped chunk uses the virtual-memory fallback. `staging_oversized_chunks` counts requests larger than the standard pool chunk. `staging_acquire_ms` includes time waiting inside the acquisition path. The benchmark parser keeps the acquisition time and chunk counts together as `texture_staging.slowest_upload_stage`.

#### Metal staging acquisitions in the opening and prison

A 550-second visible replay on the 16 GB M4 used Wine 11 under Rosetta 2, 720p input and 1080p spatial MetalFX, with frame generation off and a 4 ms upload budget. Strict prelaunch preparation covered 28,163 of 28,164 packed records. The replay used the standard staging pool with rectangle retry, compact idle scratch and staggered sweeps off. It kept the retained-staging sharing option on.

Nineteen five-second reports recorded a staging peak of at least 10 ms. Seventeen of those peaks acquired exactly one fresh Metal buffer and no pooled or wrapped chunks. The highest spent 26.53 ms in the acquisition. The separately measured texture detiling phase reached at least 30.24 ms in the opening. The largest texture-ready waits in the two later windows were 40 and 35 rendered frames.

To test reuse of those shared staging buffers, set `MIX_METAL_STAGING_POOL_IDLE=1` with `MIX_LARP_UPLOAD_TIMING=1`. On the 16 GB M4 this lets the existing four 4 MiB free chunks survive a sweep for up to one second after the latest standard-sized request. The ordinary sweep can then trim back to one chunk. Upload bytes and texture settings stay the same. The prelaunch receipt is reusable when changing only this switch. All 34 tests in the native Metal texture suite passed under Wine and Rosetta 2 in both modes.

Two 535-second visible replays used the same runtime code, input route, starting profile and read-only decoded SSD cache. They ran under Wine 11 and Rosetta 2 with frame generation and 1080p spatial MetalFX enabled. The control prepared 28,163 of 28,164 Metal pipeline records with zero failed archive writes. The trial reused that receipt. Both reached the prison cell and finished at the time bound. Each recorded one reported Metal stream decode failure and zero GPU command-buffer errors.

| Whole-run sample | Standard trimming | Idle-aware trimming |
| --- | ---: | ---: |
| Five-second upload reports | 105 | 105 |
| Reports with at least 10 ms in their slowest staging acquisition | 19 | 7 |
| Longest staging acquisition | 44.98 ms | 31.74 ms |
| Pooled chunks in the sampled peak drains | 10 | 23 |
| Fresh chunks in the sampled peak drains | 109 | 95 |
| Peak CPU texture staging | 2,812 MiB | 2,948 MiB |
| Peak title Metal allocation | 8,522 MiB | 8,362 MiB |
| Peak process RSS | 3,318 MiB | 4,097 MiB |
| System swap, start to peak | 3,395 to 9,220 MiB | 4,142 to 9,101 MiB |

These counts describe the peak staging drain in each five-second report. All slow acquisitions used fresh buffers within the standard chunk size. Keep logging `staging_oversized_chunks` for routes with larger uploads.

| Game-clock window | Median rendered FPS | P95 present interval | P99 present interval | Longest gap |
| --- | ---: | ---: | ---: | ---: |
| Opening, +60–95 s | 14.17 → 16.22 | 145.7 → 102.6 ms | 229.6 → 156.5 ms | 380.8 → 253.1 ms |
| Arrest, +105–165 s | 11.91 → 11.37 | 158.1 → 165.3 ms | 243.6 → 254.5 ms | 416.4 → 412.5 ms |
| Prison transition, +355–370 s | 14.65 → 12.10 | 117.2 → 258.8 ms | 160.2 → 578.9 ms | 192.8 → 578.9 ms |
| Prison cell, +440–475 s | 12.35 → 12.05 | 159.3 → 95.8 ms | 213.1 → 114.6 ms | 318.4 → 119.1 ms |

Values show control → trial. At +60 s the control still displayed a title card and the trial showed the first in-engine scene. During the +440 s capture, the control was still fading into the cell and the trial showed the character at the window. The control also showed the character's hair, shoulders and the cell furniture in a later shot. The trial reproduced black skin in an earlier arrest capture with the compile HUD idle. The difference in scene timing limits the FPS and visual comparison. Keep this switch opt-in while collecting equivalent scenes and tracking stream decode failures.

On later bridge builds, look for `mix_metal: command stream rejected` alongside the Rust stream error. The new line records the command kind, declared length and active encoder before the bridge closes it. The native test `a_rejected_render_command_does_not_drop_later_work` verifies that a draw outside a render pass reports kind 14 with no active render encoder and that a subsequent command buffer still completes and writes the expected bytes.

| Game-clock window | Median rendered FPS | P95 frame time | Longest gap |
| --- | ---: | ---: | ---: |
| +60–95 s | 14.57 | 111.8 ms | 211.9 ms |
| +105–165 s | 10.68 | 178.6 ms | 399.3 ms |
| +345–400 s | 11.07 | 209.7 ms | 398.9 ms |
| +400–475 s | 12.65 | 149.8 ms | 674.6 ms |

Two arrest captures taken two game seconds apart show the faces going from dark to visible. The same replay logged zero Metal command errors with `MIX_METAL_PROGRESS_WAIT=1`, so it provides no live recovery-path sample. Peak process RSS was 3,702 MiB, Metal driver allocation peaked at 11,123 MiB, and system swap rose from 3,524 to 8,482 MiB.

The 16 native-Metal texture fixtures passed under Wine 11 and Rosetta 2. The buffer-ownership fixture checks that the successful whole read becomes the handle's staging, the earlier upload still sees its previous bytes, and the completion still enters the upload queue. The launcher receipt fixture confirms that toggling the staging option reuses validated preparation.

A 240-second visible run with shared staging and whole-read reuse moved 3,290 MiB of completed reads directly into staging. It ended at the time bound with zero logged Metal command errors. The normal launch validated 28,163 of 28,164 pipeline records with zero archive write failures. The arrest capture kept the face and clothes visible. From +105 to +165 game seconds, the shared-only run measured 11.29 median FPS with a 141.0 ms p95. Adding whole-read reuse measured 11.02 FPS with a 140.6 ms p95. Keep the option off by default while checking memory and frame pacing in longer matched runs.

The follow-up adjusted the recorded movement timings for a fresh test profile. It reached the bank teller at the 1,160-second bound with 1080p spatial MetalFX and zero Metal command errors. Between +860 and +1,000 game seconds, median rendered FPS was 8.31, the median of five-second p95 present intervals was 226.4 ms, and the longest gap was 1,141.2 ms. Peak sampled Metal allocation in that interval was 8,784 MiB. Across the full replay, peak process RSS was 4,525 MiB and peak system swap was 4,183 MiB. Streamed staging again measured 0 MiB in all 140 samples with no queued or partial uploads.

The prison cell and corridor captures still show gaps in the ponytail and uniform. The affected cell capture had 106 MiB evicted and no nearby pipeline skips. The bank counter and hood highlights still clipped. These captures establish the remaining visual failures with the upload-failure guard enabled.

With `MIX_METAL_KEEP_NAMED_RESIDENT=1`, each residency scan now reads a descriptor chunk once and the span budget looks up protected buffers in that snapshot. The native Metal descriptor fixture verifies that an active slot protects its backing and that clearing the slot removes this protection. Set `MIX_METAL_TRACE_REAP_MS=3` to time the `named descriptor spans` and `named descriptor buffers` scans in a visible comparison.

For the mip allocation comparison, use `MIX_LARP_MATCH_MIP_EXTENT=1` in the trial and keep the native launcher's in-place streaming and mip allocation settings in both arms. Compare matching cell and corridor captures, along with `textures_made`, `remakes`, `levels_in_place`, Metal allocation and the longest present intervals. Use the same settings for texture uploads and residency in both arms.

With the native bridge configured, run `sh tools/macos/test-wine.sh -p mix_gpu --lib a_reduced_mip_allocation_keeps_its_texels_when_reused_or_grown -- --nocapture`. The fixture reads back all visible mips after filling an existing allocation and after making a larger one. It checks that the fresh levels carry their new texels and that the coarser levels keep theirs.

Set `MIX_LARP_SPENT_ROOM_FAST=1` to leave later ready textures queued once the frame has spent its existing upload byte budget. The oldest pending work can still make progress, and subsequent changes keep their staging bytes and order. Compare visible replays with identical caches and controls. Use `spent_room_fast_drains` to confirm the path ran, and compare `drain_parts_ms`, peak staging memory and present intervals at each scene transition. The switch is off by default.

#### Bounded texture drains at the prison transition

Two visible 515-second runs used the same runtime, Wine 11 under Rosetta 2, input route, starting save, read-only decoded SSD store and 1080p spatial MetalFX. They validated 28,163 of 28,164 pipeline records with zero archive write failures. Frame generation was off. Set `MIX_LARP_BURST_FIX=1` for the second arm to limit each drain to 1,024 ready changes. Check `burst_fix=1` in the five-second texture report.

| Game-clock window | Median rendered FPS, off → on | P95 present interval, off → on | Longest gap, off → on |
| --- | ---: | ---: | ---: |
| Arrest, +105 to +165 s | 11.03 → 11.42 | 134.7 → 133.1 ms | 236.0 → 262.4 ms |
| Transition, +335 to +355 s | 14.60 → 14.21 | 204.3 → 164.1 ms | 953.1 → 342.2 ms |
| Transition, +355 to +370 s | 11.39 → 12.61 | 291.4 → 243.5 ms | 308.7 → 309.8 ms |
| Cell, +440 to +475 s | 12.12 → 10.24 | 104.2 → 159.6 ms | 215.8 → 233.8 ms |

At +355 to +370 s, 20 control frames and 15 trial frames logged at least 100 ms of CPU upload work. The highest five-second retained staging copy volume was 11,500 MiB in the control and 11,889 MiB in the trial. This is cumulative copying of snapshots, including repeated copies, and the actual peak process RSS was 4,084 and 3,867 MiB, respectively. Peak title Metal allocation increased from 8,486 to 8,719 MiB and peak system swap stayed near 8,470 MiB.

Both runs finished with zero logged Metal command errors. The cell captures showed hair, clothing and bunk detail with an empty ready queue. At the matching arrest dialogue, the trial showed black skin on the arms and chest where the control showed their textures. The switch remains off by default. The repeated CPU staging copies warrant a separate comparison that leaves ready work queued once the frame's time budget expires.

#### Texture staging after the frame deadline

Set `MIX_LARP_SPENT_TIME_FAST=1` in the trial. If a frame's existing time allowance has expired, the drain prepares only the first live ready change and keeps later staging in the queue. The first drain of the next frame gets its own allowance. `spent_time_fast_drains` confirms the deadline path ran. Keep the byte budget and `MIX_LARP_BURST_FIX` at their defaults when isolating the change.

The two visible 515-second runs used the same executable, Wine 11 under Rosetta 2, route, starting save, graphics settings and read-only SSD store. Both validated 28,163 of 28,164 pipelines with zero archive write failures and reached the prison cell with zero logged Metal command errors. The 16 Rust drain tests and 16 native Metal texture tests under Wine passed.

| Measurement | Switch off | Switch on |
| --- | ---: | ---: |
| Highest cumulative staging copies in a five-second report | 9,724 MiB | 1,345 MiB |
| Peak CPU texture staging | 4,733 MiB | 3,744 MiB |
| Peak title Metal allocation | 8,529 MiB | 8,527 MiB |
| Peak system swap | 8,519 MiB | 8,441 MiB |
| Transition, +355 to +370 s, p95 present interval | 534.6 ms | 179.2 ms |
| Transition, +355 to +370 s, longest interval | 598.0 ms | 611.3 ms |
| Cell, +440 to +475 s, median rendered FPS | 10.44 | 11.36 |

At +355 to +370 s, median CPU upload time for present intervals traced at 160 ms or longer fell from 197.9 to 8.9 ms. The 611.3 ms frame included 598.1 ms between present requests and 6.1 ms of reported CPU upload work. The trial's first arrest capture showed face and arm textures, then both went dark in the next capture. Both were dark in the matching switch-off captures. Opening arrest p95 rose from 137.9 to 147.0 ms. The switch stays opt-in. Bank performance and continuous motion remain unverified.

#### Texture detiling worker scheduling

The draft requested the host's interactive class for the three parallel detiling workers, using the existing thread library and its Wine fallback. The comparison kept `MIX_THREAD_QOS=1`, `MIX_LARP_UPLOAD_TIMING=1`, a 4 ms upload budget and `MIX_METAL_FRAMEGEN=0` in both arms. Worker count, image settings and the prewarm receipt were shared.

Both 295-second visible Wine 11 replays at 720p spatial MetalFX to 1080p validated the same 28,163 of 28,164 pipeline records. The host accepted all three worker requests in the trial. The seven QoS tests, the shared launch-receipt fixture and the asset policy passed. All 16 native Metal texture tests passed under Wine 11 and Rosetta 2.

| Game-clock window | Median rendered FPS | P95 present time | Longest gap | Peak streamed staging | Peak timed detile phase |
| --- | ---: | ---: | ---: | ---: | ---: |
| Early opening, +60–95 s | 17.27 → 17.37 | 91.0 → 93.6 ms | 228.1 → 167.3 ms | 65 → 0 MiB | 14.07 → 10.19 ms |
| Opening arrest, +105–165 s | 10.55 → 11.39 | 160.7 → 127.6 ms | 293.2 → 235.7 ms | 304 → 188 MiB | 14.36 → 18.60 ms |
| Later opening, +225–275 s | 19.19 → 17.83 | 70.7 → 104.8 ms | 160.5 → 595.5 ms | 9 → 0 MiB | 2.14 → 37.79 ms |

Both runs completed with zero Metal command errors. The arrest captures showed faces, hair and clothing with small differences in animation timing. Peak runtime RSS was 3,926 → 3,770 MiB, peak driver allocation was 9,808 → 9,546 MiB, and peak swap was 6,707 → 6,928 MiB. In the arrest window, median GPU busy time was 97.3 → 91.1 ms and median CPU encode time was 12.0 → 11.9 ms. The trial shortened the arrest gaps and worsened the later frame-time tail. The worker scheduling draft was dropped after the comparison. A control sample around the credits separately spent 45.97 ms staging a single upload and 0.01 ms detiling it.

#### Texture queue comparison through the bank

Both visible replays used `319eceb0` on the 16 GB M4 with the Series S profile, 1080p spatial MetalFX, `MIX_LARP_KEEP_COMPLETE_TEXTURES=1`, and the same route and initial test profile. The newer residency defaults had hung in the prison cell, so both runs used `MIX_METAL_KEEP_NAMED_RESIDENT=0`, `MIX_METAL_REAP_COLD=1` and `MIX_METAL_SPAN_BUDGET_MB=512` for this comparison. The span setting affects the diagnostic runs' cached span buffers. The queue switch was the only rendering switch changed between arms.

With `MIX_PREBUILD_PACK_COMPUTE=1`, each preparation resolved 28,161 of 28,164 records, with zero archive queue skips or rescue drops. The remaining records involved two graphics pipelines with separate vertex-fetch stages and a debug compute program with a wave halt. Both timed launches reused their preparation receipts. The second preparation could reuse entries added to the shared cache by the first.

| Game-time window | Median FPS, off → on | Present p95, ms | Longest gap, ms | Median GPU busy, ms | Median encode, ms |
| --- | ---: | ---: | ---: | ---: | ---: |
| Opening, +60 to +95 s | 14.84 → 14.34 | 88.9 → 84.5 | 170.0 → 157.1 | 62.0 → 67.5 | 9.9 → 9.1 |
| Diner transition, +350 to +415 s | 13.64 → 11.31 | 169.0 → 186.5 | 440.8 → 481.5 | 71.3 → 81.6 | 14.6 → 15.8 |
| Prison cell to corridor, +475 to +605 s | 11.39 → 15.67 | 107.4 → 77.2 | 262.4 → 226.7 | 86.6 → 63.4 | 10.1 → 10.6 |
| Bank sequence, +860 to +1000 s | 11.69 → 11.40 | 116.7 → 116.7 | 556.3 → 798.4 | 86.3 → 88.4 | 11.9 → 12.1 |
| Teller, +960 to +1000 s | 11.72 → 11.63 | 106.7 → 102.1 | 208.5 → 176.0 | 86.3 → 87.2 | 10.6 → 10.7 |

The p95 column gives the median of the five-second p95 present intervals. In the diner, the trial cut ready entries taken from roughly 13.9 million to 5.1 million across 13 reports. This count includes repeated visits to the same pending entries. The longest sampled drain in each five-second report sometimes still spent more time in the queue with the switch on.

Both runs ended at the 1,180-second bound with zero Metal command errors. Across the full runs, peak Metal allocation fell from 9,057 to 8,925 MiB and peak CPU staging from 2,866 to 2,548 MiB. Peak process RSS rose from 4,832 to 5,314 MiB. Machine-wide swap moved from 2,609 to a peak of 5,302 MiB in the control and from 2,782 to a peak of 4,705 MiB in the trial.

The trial's prison cell capture showed a fuller ponytail and visible bunk detail. The camera at the corridor capture differed, so the prison timing gain needs a repeat with closer visual alignment. Both teller captures still showed clipped highlights. The diner and full bank sequence had longer gaps with the switch on, so it remains opt-in.

#### Named buffers with the earlier cold reap settings

A follow-up on `8c786b16` used the same route and cache, kept the earlier cold reap and span settings, and enabled `MIX_METAL_KEEP_NAMED_RESIDENT=1` with the texture queue shortcut off. This build includes the updated launcher and Metal diagnostics, with encoder error collection off. The launcher reused its preparation receipt and displayed 28,161 resolved and three unresolved pack records before opening the title.

The visible replay passed the earlier prison failure point and ended at the 690-second bound with zero Metal command errors. The cell capture showed a full ponytail and lit bunk detail. The later capture showed hair and both shoulders in the corridor sequence. From +475 to +605 game seconds, median FPS was 13.90, the median five-second p95 interval was 101.3 ms, the longest gap was 314.3 ms, median GPU busy time was 75.0 ms and median CPU encode time was 10.1 ms. Metal allocation reached 7,409 MiB in that interval. It peaked at 8,335 MiB across the run, process RSS peaked at 5,110 MiB, and system swap grew from 2,543 to a peak of 4,390 MiB.

This replay covers the opening and prison. It gives a single successful data point for named retention with cold reap and the earlier span setting. Repeat with the span override unset before changing the regular launch profile.

#### Cold reap without the span override

A full replay on `d864d7c6` kept `MIX_METAL_KEEP_NAMED_RESIDENT=1` and `MIX_METAL_REAP_COLD=1`, left `MIX_METAL_SPAN_BUDGET_MB` unset, and kept the texture-queue shortcut off. It reused the prepared 28,161 of 28,164 Metal pipelines on the same 16 GB M4 route at 1080p spatial MetalFX. It passed the earlier prison hang, reached the teller and finished at the 1,180-second bound with zero Metal command errors.

| Game-time window | Median FPS | Present p95, ms | Longest gap, ms | Median GPU busy, ms | Median encode, ms |
| --- | ---: | ---: | ---: | ---: | ---: |
| Diner transition, +350 to +415 s | 11.27 | 178.0 | 563.0 | 85.9 | 15.6 |
| Prison cell to corridor, +475 to +605 s | 13.99 | 82.1 | 188.3 | 70.7 | 10.5 |
| Bank sequence, +860 to +1000 s | 11.61 | 131.7 | 813.1 | 89.2 | 12.1 |
| Teller, +960 to +1000 s | 12.00 | 115.3 | 189.5 | 87.5 | 10.7 |

Peak Metal allocation was 8,753 MiB, peak process RSS was 4,914 MiB, peak CPU staging was 2,200 MiB, and machine-wide swap rose from 2,622 to a peak of 4,458 MiB. The two prison shots showed hair, shoulders and bunk detail. The prison frame-time tail improved relative to the shorter replay with the span override, while the diner transition had a longer gap. The teller image continued to show clipped highlights at two captures 40 game seconds apart. The regular launch profile still leaves cold reap opt-in while this one-run comparison is repeated.

#### Batched idle-wrap descriptor checks

On a base M4 with 16 GB, two visible replays on `3dda3211` used Rosetta 2, 1080p spatial MetalFX, matching input and starting save copies, and the same starting pipeline priorities. Both kept named residency and cold reaping enabled. Both prepared 28,161 of 28,164 pack records. Set `MIX_METAL_EVICT_NAMED_SNAPSHOT=1` for the trial and `0` for the control. Set `MIX_METAL_TRACE_REAP_MS=12` in both arms to record slow cleanup phases.

| Bank window, +860 to +1000 game seconds | Control | Trial |
| --- | ---: | ---: |
| Median rendered FPS | 5.72 | 12.05 |
| Median five-second present p95, ms | 315.4 | 167.3 |
| Longest present gap, ms | 867.8 | 803.5 |
| Median GPU busy time, ms | 164.5 | 82.0 |
| Longest idle-wrap eviction, ms | 311.67 | 67.99 |
| Longest wrap-residency sweep, ms | 396.73 | 139.75 |
| Peak sampled Metal allocation, MiB | 8,479 | 8,604 |
| Peak process RSS, MiB | 3,193 | 3,195 |
| Peak system swap, MiB | 4,309 | 4,328 |
| Metal command errors | 0 | 0 |

The trial batched live descriptor checks once per large idle-wrap eviction. It retains the original live-slot checks for any wrap absent from the snapshot. The largest stalls fell and the teller remained overexposed in both captures. Camera positions varied and median GPU time also changed. Keep the switch opt-in while repeating the pair on the current renderer.

For the direct slot-scan comparison, enable `MIX_METAL_EVICT_NAMED_SNAPSHOT=1` in both arms and toggle `MIX_METAL_SCAN_RESIDENT_SLOTS`. A synthetic M4 scan of 9,500 candidate IDs across a dense descriptor heap kept the same 2,967 live wraps and took 1.13 ms median, down from 1.92 ms through the index. The sparse test favored the index, which remains the fallback. Native Metal fixtures passed in both modes. Record gameplay separately and use the `named descriptor slot scan`, `named descriptor buffers`, and `idle wrap named descriptor snapshot` timings to find which work overlaps a slow present.

The indexed scan now collects distinct live wrap IDs with the same routine as the direct scan. It still selects descriptor chunks through the reverse index and still reads the live slot words. On a synthetic M4 workload of 262,144 slot words, 50 alternating samples per implementation returned identical sets. Median collection time fell from 1.48 to 0.38 ms with one slot per run of IDs, from 1.40 to 0.22 ms with eight slots per run, and from 1.59 to 0.36 ms with eight slots per run and a candidate filter. Under Wine and Rosetta 2, the native fixtures kept a bound buffer resident during a large sweep and reclaimed it once its slot was cleared. Both scan modes passed. The full residency sweep and the effect on gameplay frame time still need a visible comparison.

Set `MIX_METAL_SPARSE_SLOT_LOOKUPS=1` to look up candidate wrap IDs inside sparse reverse-index shards. Dense requests can still walk a smaller shard, and each path checks current descriptor slots for live bindings. In a native M4 fixture with 196,608 historical IDs and 320 candidates, both paths protected the same 128 live buffers. Across three Wine and Rosetta 2 processes, median lookup time per process went from 5.36–5.41 ms to 0.080–0.083 ms. A separate idle sweep kept a bound buffer resident and reclaimed it after its slot was cleared with the switch off and on.

For a visible trial, use `MIX_METAL_EVICT_NAMED_SNAPSHOT=1` and `MIX_METAL_SCAN_RESIDENT_SLOTS=0` in both runs, toggle only sparse lookups, and record idle-wrap eviction time, present gaps, and matching scene captures. On the M4, the strict packed-graphics profile validated 28,163 of 28,164 pipeline records with zero archive write failures and preserved the opening priorities. Turning sparse lookups off reused the same receipt. The fixture times cover the candidate lookup and slot scan. Gameplay FPS remains unmeasured with the switch.

The idle eviction check now looks for any live descriptor binding once when named residency protection is enabled. Run `tools/macos/test-wine.sh --release -p mix_gpu --lib one_named_wrap_check_protects_the_same_read_and_write_slots -- --nocapture --test-threads=1` with the native bridge configured. The fixture covers 192 candidate IDs across eight chunks, including read-only views, UAVs, stale index entries and unseen IDs. Both versions kept the same 128 live IDs. The three process runs measured 0.50–1.24 ms for the previous checks and 0.17–0.36 ms for the single check. With named protection disabled, a separate native sweep test verified the existing UAV protection. Use `idle wrap eviction` timings in a visible replay to measure the effect on frame pacing.

#### Candidate-only buffer residency scan

Set `MIX_METAL_CANDIDATE_SLOT_SCAN=verify` to compare the full descriptor scan with the scan limited to backing buffers eligible for eviction. Each sweep alternates scan order and keeps every buffer either scan protects. Read `reference_us`, `filtered_us`, `reference_only` and `filtered_only` from the comparison lines. For a visible comparison of one scan at a time, use `0` and `1` with otherwise identical settings. Both modes reuse the same preparation receipt.

One 1,190-second visible M4 replay used Wine 11 under Rosetta 2, 1080p spatial MetalFX and active frame generation. It reached the bank teller, captured the return to the prison office and exited at its time bound with zero logged Metal command errors. Preparation resolved 28,163 of 28,164 records with zero archive write failures. The 25 paired sweeps covered up to 3,499 candidate buffers. Median scan time was 55.6 ms for the full scan and 26.6 ms for the candidate-only scan. No candidates were protected only by the full scan. The candidate-only scan protected one additional buffer during the return to prison.

| Game-clock window | Median rendered FPS | P95 present interval | P99 present interval | Longest gap | Median GPU busy |
| --- | ---: | ---: | ---: | ---: | ---: |
| Opening, +60 to +95 s | 13.96 | 114.7 ms | 161.1 ms | 340.9 ms | 60.2 ms |
| Prison cell, +440 to +475 s | 12.43 | 88.6 ms | 96.9 ms | 136.3 ms | 79.5 ms |
| Bank, +860 to +1,000 s | 7.39 | 445.8 ms | 723.2 ms | 1,108.4 ms | 96.0 ms |
| Teller, +960 to +1,000 s | 7.55 | 442.8 ms | 723.2 ms | 794.8 ms | 95.3 ms |

Peak sampled title Metal allocation was 8,802 MiB and process RSS was 4,142 MiB. System swap rose from 3,526 to 9,371 MiB. Frame generation recorded 12,526 extra presents. The native arrest capture still showed black skin, and the native teller capture still showed clipped highlights. The timing table describes the diagnostic with both scans active. Measure the gameplay effect with one scan per run.

The native Metal fixture `slots_made_from_a_wrap_are_null_once_it_goes` passed under Wine 11. It also verifies that the candidate scan protects a live descriptor and allows an unbound backing to remain eligible for eviction. The launcher fixture verifies that changing the scan mode reuses the prepared shader and pipeline receipt.

The candidate-only follow-up ran for 1,190 seconds with the same visible route, preparation coverage and graphics settings. It reached the teller and returned to the prison office with zero logged Metal command errors. The bank window ran at 10.77 median rendered FPS, with a 254.8 ms p95, 573.1 ms p99 and 755.5 ms longest gap. The teller window ran at 11.33 FPS, with a 122.0 ms p95. Peak title Metal allocation was 8,545 MiB, process RSS was 3,892 MiB, and system swap rose from 3,509 to 9,069 MiB. Frame generation completed 13,044 extra presents.

The teller's native capture still showed clipped highlights. Among phases logged above the 10 ms threshold, the candidate-only descriptor scan including backing lookup took at most 39.1 ms, while deferred descriptor cleanup took up to 187.2 ms. The earlier diagnostic ran both scans on every sweep, so a full-scan-only run is needed to attribute any gameplay timing difference to the candidate scan.

#### Deferred descriptor cleanup

In the visible idle-wrap comparison above, the deferred ID phase reached 83.8 ms in the control and 86.4 ms in the trial. That phase also handles completed GPU tokens and page-table IDs. The `deferred descriptor cleanup` timing measures the heap work separately. Set `MIX_METAL_BATCH_FORGET_WRAPS=1` to trial clearing completed wraps together.

A native Metal fixture under Wine and Rosetta 2 cleared 256 retired wrap IDs across eight shared descriptor chunks and a partial chunk. Both paths cleared and requeued the same slots and preserved a slot already rebound to a live wrap. Across three fixture processes, the median times were 1.44–1.49 ms per batch with individual wrap scans and 0.081–0.085 ms with grouped scans.

Two 535-second visible replays used Wine 11 under Rosetta 2, 1080p spatial MetalFX, frame generation, the same recorded inputs and a read-only decoded SSD store. The two checkout revisions differed in documentation and prewarm receipt handling. They used the same shader and renderer source and native Metal bridge. The control used `MIX_METAL_BATCH_FORGET_WRAPS=0`, the trial used `1`, and both kept candidate-only residency and material upload priority off. The trial reused the preparation receipt for 28,163 of 28,164 pipeline records. Both replays reached the prison and ended at their time bounds.

| Game-clock window | Median rendered FPS | P95 present interval | P99 present interval | Longest gap | Median GPU busy | Median CPU encode |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Opening, +60–95 s | 13.24 → 13.70 | 135.6 → 120.5 ms | 214.2 → 164.8 ms | 274.0 → 249.9 ms | 63.0 → 64.2 ms | 13.8 → 12.8 ms |
| Arrest, +105–165 s | 10.09 → 10.87 | 246.2 → 176.2 ms | 394.7 → 294.0 ms | 530.9 → 476.1 ms | 85.3 → 97.2 ms | 22.5 → 15.1 ms |
| Prison transition, +355–370 s | 7.48 → 9.66 | 287.2 → 216.3 ms | 469.7 → 670.0 ms | 469.7 → 670.0 ms | 115.7 → 91.2 ms | 23.1 → 16.4 ms |
| Prison cell, +440–475 s | 13.31 → 12.82 | 91.4 → 122.9 ms | 131.9 → 197.6 ms | 167.5 → 228.7 ms | 73.8 → 76.5 ms | 11.6 → 11.9 ms |

The table shows control → trial. Deferred descriptor cleanups above the 10 ms logging threshold fell from 41 to 6, with the longest falling from 61.44 to 22.73 ms. The trial recorded four discarded Metal command buffers. The control recorded two. The longest sampled system GPU allocation gap was 1,328 MiB in the control and 1,330 MiB in the trial. Peak title Metal allocation was 8,275 → 8,315 MiB and peak process RSS was 4,080 → 4,066 MiB. System swap rose from 3,970 to 9,097 MiB in the control and from 3,919 to 8,878 MiB in the trial. Frame generation completed 6,337 and 6,431 follow-up presents.

The native arrest captures showed the woman's and the officer's faces during the same dialogue. The window view in the cell showed hair, shoulders and clothing in both runs. Batching reduced the cleanup phase measured here. The trial had a longer transition stall and slower cell pacing. Keep batching opt-in and repeat under matched conditions before attributing a gameplay change or enabling it by default.

The freed-memory sweep now verifies the original wrap instance before releasing it. Run `tools/macos/test-wine.sh --release -p mix_gpu --lib freed_wrap_sweep_preserves_replacement_at_the_same_address` to check that reusing a title address preserves the new Metal backing while an earlier sweep is in progress.

#### Ordering a backing's return to Metal residency

Set `MIX_METAL_ORDERED_RESTORE=1` to keep a backing pending until the native Metal residency call returns. A new touch of that backing waits for the restore. Touches of other backings can still use the table, and an older restore cannot publish into a reused handle. This adapts the ordering fix from macbox-gdk to MIXVI's backing table and per-thread touch cache. Changing this switch reuses the prepared shader and pipeline receipt. [Upstream restore ordering](https://github.com/srt54558/macbox-gdk/pull/204)

The 25 residency tests and the native Metal readback passed under Wine 11 and Rosetta 2 with the switch enabled. The readback removes a buffer from residency, resolves the same GPU address again, submits a write and copy, and checks the copied bytes. The concurrency tests check overlapping touches, access to unrelated backings and handle reuse. For gameplay, compare the same bank route with the switch off and on. Confirm `taken_back_in` rises in both runs. It remained zero in both staging-buffer replays, while a prior bank replay logged 1,133 returns. Track frame intervals, stalls, Metal allocation, swap and graphics faults before increasing the switch's scope. [Bank route](#candidate-only-buffer-residency-scan)

##### Bank control after the vertex relocation fix

The visible control completed its 1,190-second wall-clock bound after the vertex-buffer relocation fix. Wine 11 ran under Rosetta 2 with native Metal, spatial MetalFX from 1280×720 to 1920×1080, frame generation enabled, and the candidate-only descriptor scan in both arms. The normal launcher reused a receipt covering 28,163 of 28,164 pipeline records. The trial started with the same input, starting save and prepared cache, changing `MIX_METAL_ORDERED_RESTORE` from `0` to `1`.

| Game-clock window | Median rendered FPS | P95 present interval | P99 present interval | Longest gap | Median GPU busy | Median CPU encode |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Prison transition, +355–370 s | 7.64 | 311.3 ms | 415.9 ms | 415.9 ms | 99.4 ms | 22.7 ms |
| Prison cell, +440–475 s | 11.43 | 148.7 ms | 199.7 ms | 330.4 ms | 86.5 ms | 17.2 ms |
| Prison dayroom, +655–720 s | 13.10 | 94.3 ms | 131.5 ms | 299.8 ms | 75.5 ms | 13.5 ms |
| Bank, +860–1,000 s | 11.64 | 215.2 ms | 485.2 ms | 1,124.0 ms | 83.8 ms | 19.2 ms |
| Teller, +960–1,000 s | 12.52 | 126.7 ms | 164.3 ms | 241.6 ms | 79.6 ms | 18.3 ms |

The control logged zero rejected streams and zero GPU command-buffer errors. It recorded 1,792 evictions and 624 restores over the run. Complete frame summaries inside the bank window accounted for 824 evictions and 230 restores. The longest bank gap coincided with 126.7 ms of resource reaping, 117.1 ms of CPU encoding and 213.6 ms of completed GPU work. These times can overlap. Peak title Metal allocation was 8,429 MiB, peak process RSS was 4,274 MiB, and system swap rose from 4,090 to 9,179 MiB. Frame generation completed 12,891 extra presents.

The arrest capture showed black skin while frame summaries bracketing the shot reported zero pipeline waits. Hair, uniform and furnishings were visible in the cell, and the counter and clothing still overexposed in the bank. The +1,080-second capture remained at the teller. Compare the actual scene in each arm before assigning a later time window to the return to prison.

##### Ordered residency replay

The trial with ordered restores also finished at 1,190 wall-clock seconds, with zero rejected streams and zero GPU command-buffer errors. The two checkout revisions differed only in documentation. The trial reused the same 28,163-record preparation receipt. Frame generation completed 13,322 extra presents.

| Game-clock window | Median rendered FPS, control → trial | Present p95 | Longest gap | Median GPU busy |
| --- | ---: | ---: | ---: | ---: |
| Prison cell, +440–475 s | 11.43 → 12.91 | 148.7 → 95.3 ms | 330.4 → 128.2 ms | 86.5 → 76.3 ms |
| Bank, +860–1,000 s | 11.64 → 8.88 | 215.2 → 303.0 ms | 1,124.0 → 986.9 ms | 83.8 → 108.6 ms |
| Teller, +960–1,000 s | 12.52 → 8.97 | 126.7 → 139.9 ms | 241.6 → 215.7 ms | 79.6 → 108.6 ms |

Both arms had zero restores through the cell. Complete summaries in the bank window showed 824 → 1,653 evictions and 230 → 721 restores. Whole-run restores were 624 → 827. Peak title Metal allocation went from 8,429 to 8,609 MiB, and peak RSS from 4,274 to 4,219 MiB. System swap went from 4,090 to 9,179 MiB in the control and from 3,639 to 9,268 MiB in the trial.

At +960 game seconds the control displayed aim instructions and the trial displayed the threat interaction. The trial captured the cash prompt at +1,000 and returned to the prison office by +1,080, with the character's face, hair and uniform visible. Both arms showed clipped highlights on the bank counter and clothing. The different progression and residency activity limit attribution of the timing differences. Keep ordered restores opt-in.

#### Separate Metal compute queue comparison

Two 1,180-second visible runs used the same local build of the MIXVI PR #138 draft, a base M4 with 16 GB, spatial MetalFX from 1280×720 to 1920×1080, and Rosetta 2. Both used the same input script and copies of the same save, with `MIX_LARP_KEEP_COMPLETE_TEXTURES=1`, `MIX_METAL_KEEP_NAMED_RESIDENT=1`, `MIX_METAL_REAP_COLD=1` and `MIX_LARP_SPENT_ROOM_FAST=0`. Both left the span override unset and frame generation off. The switch `MIX_METAL_ASYNC_QUEUE` changed from `0` to `1` in the test build.

Each run reused its prelaunch receipt for 28,161 of 28,164 pipeline records with `MIX_PREBUILD_PACK_COMPUTE=1`. The draft included corrections for upload ordering and retirement after a queue went idle. The native Metal test verified both cases in both modes. The visible replays captured the opening, diner, prison and teller, then stopped at the time bound with zero Metal command errors.

| Game-time window | Median rendered FPS | Present p95, ms | Longest gap, ms | Median GPU busy, ms | Median CPU encode, ms |
| --- | ---: | ---: | ---: | ---: | ---: |
| Opening, +60 to +95 s | 16.41 → 12.90 | 84.3 → 93.2 | 151.7 → 169.7 | 59.5 → 68.3 | 9.2 → 10.6 |
| Diner, +350 to +415 s | 12.57 → 8.49 | 191.4 → 251.0 | 435.1 → 820.1 | 78.6 → 89.8 | 14.3 → 15.8 |
| Prison, +475 to +605 s | 13.28 → 13.70 | 91.9 → 91.1 | 250.9 → 231.5 | 78.7 → 71.6 | 10.3 → 11.3 |
| Bank, +860 to +1000 s | 12.67 → 11.01 | 314.5 → 286.4 | 722.5 → 704.6 | 79.3 → 85.4 | 12.6 → 15.8 |
| Teller, +960 to +1000 s | 12.69 → 12.00 | 310.7 → 96.5 | 391.9 → 389.0 | 78.3 → 79.1 | 12.3 → 14.5 |

Values show standard queue → separate compute queue. Present p95 is the median of the five-second p95 present intervals. GPU intervals overlapped by a median of 4.5–6.4 ms per frame across these windows with the draft enabled. Title memory-value waits were frequent while explicit fence waits were rare in the queue counters. Peak Metal allocation was 8,583 → 8,832 MiB, peak process RSS was 5,219 → 4,724 MiB, and peak CPU texture staging was 3,149 → 2,565 MiB. System swap went from 2,676 to 4,272 MiB in the standard run and from 2,364 to 4,507 MiB with the separate queue.

At the +605 s corridor dialogue, the standard queue showed hair and uniform detail while both characters were nearly black with the separate queue. The cell capture also showed less detail in the ponytail and uniform. Camera angles varied at some timestamps. Both bank runs showed clipped teller and hood highlights. The draft stays out of the gameplay build because the visual regression and slower diner outweigh the shorter GPU time in prison. The standard queue remained below 20 rendered FPS in the measured windows.

After restoring `main`, the normal launcher rebuilt the runtime and native bridge and reused a new preparation receipt for 28,161 pipelines. The restored build showed hair and cloth detail in the opening arrest with 1080p MetalFX and measured 17.04 median rendered FPS from +60 to +95 game seconds.

#### Reuse the ready texture upload queue

Set `MIX_LARP_REUSE_READY_QUEUE=1` to leave work that missed the upload budget in the existing queue. Only rescan the queue after a handle completes again. The newest completion keeps its position, including during an upload that runs while the queue is unlocked. Run `sh tools/macos/test-wine.sh -p mix_gpu --lib staging_tests -- --test-threads=1` with the configured Metal bridge. All ten staging tests passed with the switch off and on.

Two 535-second visible replays ran the same runtime under Wine 11 and Rosetta 2 on the 16 GB M4. They used the same save, input route, read-only decoded SSD cache, 1280×720 spatial MetalFX input and 1920×1080 output. Frame generation stayed active. The control prepared 28,163 of 28,164 pipeline records with zero failed writes, skips or drops. The trial reused its receipt. Both reached the prison cell and stopped at the time bound with zero logged GPU command-buffer errors.

| Game-clock window | Median rendered FPS, control → trial | P95 present interval | P99 present interval | Longest traced present gap |
| --- | ---: | ---: | ---: | ---: |
| Opening, +60–95 s | 14.32 → 13.68 | 94.8 → 95.8 ms | 143.5 → 154.7 ms | 197.5 → 303.1 ms |
| Arrest, +105–165 s | 11.73 → 11.59 | 143.4 → 143.4 ms | 218.0 → 204.5 ms | 383.1 → 377.7 ms |
| Prison transition, +355–370 s | 7.58 → 8.09 | 400.7 → 347.5 ms | 718.3 → 762.1 ms | 804.8 → 762.1 ms |
| Prison cell, +440–475 s | 12.18 → 13.82 | 93.1 → 87.5 ms | 128.9 → 106.3 ms | 205.6 ms → below the 160 ms trace threshold |

Across ten complete five-second reports in the arrest, entries rescanned fell from 2,275,016 to 41,890, and total queue take time fell from 472.93 to 379.58 ms. In the two complete prison-transition reports, peak CPU texture staging fell from 3,445 to 2,512 MiB while queue take time rose from 1,011.03 to 1,060.73 ms. The same staging counter includes pending CPU texture data. Retained staging copies peaked at 7,852 and 10,068 MiB across five-second reports over the full runs. Those volumes can include repeated copies of the same bytes.

Whole-run peak title Metal allocation was 8,808 → 8,585 MiB, peak process RSS was 4,758 → 5,052 MiB, and system swap started at 3,734 → 4,159 MiB and peaked at 6,159 → 6,291 MiB. The longest whole-run gap rose from 804.8 to 985.5 ms. Both native arrest captures showed the face, hair and clothing, and both cell captures showed the ponytail, uniform, window and room props. Camera poses differed slightly at the capture times. The queue stays opt-in because the opening slowed and the largest whole-run stall grew.

#### Retained staging at the diner transition

Two 495-second visible runs on `cb27a189` used the same 16 GB M4, route, starting profile, bridge and 1080p spatial MetalFX settings. Both used named residency and cold reap with the span override unset, and both reused their prepared cache. Only `MIX_LARP_SHARE_RETAINED_STAGING` changed. Both completed with zero Metal command errors. The native Metal loaded-texture fixture passed in both modes, and the staging fixture verified that a newer read leaves an existing upload snapshot intact.

| Diner transition, +350 to +415 game s unless noted | Copy | Share |
| --- | ---: | ---: |
| Median rendered FPS | 11.76 | 12.91 |
| Median five-second present p95 | 219.3 ms | 156.2 ms |
| Longest frame gap | 542.2 ms | 450.1 ms |
| Median GPU busy | 87.2 ms | 74.7 ms |
| Median CPU encode | 15.9 ms | 14.3 ms |
| Retained snapshot volume across 12 complete staging reports | 16,731 MiB | 2,863 MiB |
| Copies made when taking those snapshots | 16,731 MiB | 0 MiB |
| Highest queue take within each report's longest drain | 35.30 ms | 24.48 ms |
| Peak process RSS, whole run | 5,028 MiB | 5,183 MiB |
| Peak Metal allocation, whole run | 8,549 MiB | 8,491 MiB |
| System swap, start to peak | 2,506 to 4,205 MiB | 2,690 to 4,133 MiB |

The trial confirms that taking a shared snapshot avoids an immediate copy. The captures show the same scene at different camera angles, and the total volume of requested snapshots differed. The frame-time comparison is provisional and the switch remains opt-in. The shorter route ended before the bank.

##### Wine 11 repeat through the prison

A repeat used the same Wine 11 build, fresh copies of the opening save, input route, per-frame logging and 1080p spatial MetalFX settings as the later control in the [opening comparison](#opening-character-pipeline-readiness). Texture priority stayed off. Both arms prepared 28,163 of 28,164 pipeline records with zero archive write failures. The existing 13,824 MiB GPU wired-memory setting remained in place on the 16 GB Mac.

| Game-time window | Median rendered FPS, copy → share | P95, ms | P99, ms | Longest present interval, ms |
| --- | ---: | ---: | ---: | ---: |
| Opening, +105 to +165 s | 10.73 → 11.29 | 160.0 → 141.0 | 241.6 → 212.8 | 299.6 → 296.0 |
| Prison transition, +345 to +370 s | 7.93 → 5.80 | 274.7 → 3,070.4 | 467.9 → 3,361.9 | 4,385.4 → 3,361.9 |
| Prison cell, +400 to +475 s | 8.08 → 12.63 | 273.6 → 153.7 | 427.7 → 255.4 | 2,076.4 → 311.9 |

The shared run kept the face visible in the arrest shot where the control had black skin. Both prison-cell captures show the ponytail, clothing and bunk, with washed-out window lighting still visible. The control recovered from two GPU restarts. The shared run recorded zero Metal command errors through the cell, but it took substantially longer to pass the prison transition. The difference in GPU recovery makes the cell FPS gain provisional.

Through the +475 s capture, the copy path logged 52,617 MiB cumulatively copied while taking snapshots. The shared path logged zero immediate copies across 36,560 MiB of snapshots. Peak process RSS fell from 4,178 to 3,709 MiB. Peak CPU staging rose from 2,349 to 2,786 MiB, and system swap peaked at 7,930 and 7,985 MiB respectively. The shared run had about 850 MiB of internal disk space left during the prison transition. Moving an inactive Wine test prefix off the internal disk restored about 1 GiB after that transition.

The shared run continued to the bank teller and ended at its 1,120-second wall-clock bound with zero logged Metal command errors. From +860 to +1,000 game seconds it measured 9.70 median rendered FPS, a 250.9 ms p95, a 430.7 ms p99 and a longest interval of 767.8 ms. Peak Metal allocation was 8,827 MiB and system swap peaked at 8,199 MiB over the full run. The counter and hood highlights remained clipped. The control ended earlier, so there is no matched bank comparison on this build. Keep shared staging opt-in pending a repeat of the transition and bank windows.

##### Shared staging with ready queue reuse

The two 535-second visible runs kept `MIX_LARP_REUSE_READY_QUEUE=1`, the same runtime, save, input route, read-only decoded store, frame generation and 1080p spatial MetalFX. Only `MIX_LARP_SHARE_RETAINED_STAGING` changed. Both validated 28,163 of 28,164 Metal pipeline records with zero archive failures and finished with zero GPU command-buffer errors.

Across 105 five-second reports per run, copies made when taking retained snapshots fell from 62,787 MiB to zero. The shared run handed uploads 56,340 MiB of snapshots. Later copy-on-write traffic is outside this counter. Whole-run peak CPU texture staging was 3,442 → 2,918 MiB, peak title Metal allocation was 8,585 → 8,919 MiB, and peak process RSS was 5,052 → 4,631 MiB. System swap started at 4,159 → 3,654 MiB and peaked at 6,291 → 6,249 MiB. The longest whole-run present gaps were 985.5 and 850.4 ms.

The +110 game-second capture showed the arrest in the copy run and a title card in the shared run. At +370 seconds the runs showed different parts of the prison transition. Those intervals cannot establish an FPS gain. The +455-second native captures both showed the ponytail, uniform, window and bunk, with different tutorial prompts. Median rendered FPS over the cell window was 13.82 → 13.12 and p95 present time rose from 87.5 to 103.5 ms. Shared staging stays opt-in.

The next pair ran for 575.3 seconds per arm with the same runtime, bridge, route, starting save, 1080p spatial MetalFX, and frame generation. Only `MIX_LARP_SHARE_RETAINED_STAGING` changed. The control validated 28,163 of 28,164 packed Metal pipelines with zero failed, skipped, or dropped archive writes. The shared run reused the same receipt. Both finished at the time bound with zero logged GPU command-buffer errors. Frame generation completed 7,386 and 7,502 follow-up presents respectively.

In 112 complete five-second reports per arm, snapshot copy traffic fell from 57,021 to 0 MiB. Both arms recorded 0 MiB of copy-on-write traffic at the log's whole-MiB resolution. The shared run handed uploads 68,054 MiB of snapshots. The control's busiest report copied 9,714 MiB. These totals include work repeated across uploads. Peak CPU texture staging fell from 3,749 to 3,328 MiB and peak title Metal allocation fell from 8,508 to 8,361 MiB. Peak process RSS rose from 4,485 to 4,901 MiB. System swap peaked at about 5,950 MiB in both runs, with starting values of 3,551 and 3,988 MiB.

| Game-clock window | Median rendered FPS, control → shared | P95 present interval | P99 present interval | Longest traced gap |
| --- | ---: | ---: | ---: | ---: |
| Opening, +60–95 s | 14.22 → 14.04 | 103.6 → 99.8 ms | 190.4 → 139.9 ms | 278.4 → 234.1 ms |
| First transition window, +355–380 s | 5.82 → 10.27 | 439.9 → 270.4 ms | 528.1 → 667.5 ms | 613.4 → 930.0 ms |
| Second transition window, +380–440 s | 9.30 → 10.92 | 296.7 → 290.9 ms | 457.3 → 440.3 ms | 559.1 → 696.9 ms |
| Prison cell, +440–475 s | 13.19 → 12.02 | 84.2 → 94.9 ms | 104.1 → 116.1 ms | 193.5 → 251.5 ms |

Both +455 s native captures show the ponytail, uniform, bunk and room props. In the shared run the +370 s capture shows the two diner entrants, and the +380 s native close-up shows a diner character's face nearly black with the compile HUD idle. The control captured different cuts at those times. Median GPU busy time in the comparable cell window rose from 74.5 to 81.8 ms. The shared run's 930 ms transition gap included 902 ms between present requests. Delivery from the new request took 32.4 ms, including 26.8 ms in the submit queue and 5.5 ms on the present worker. Keep sharing opt-in and profile the work before the next present request in the transition. The pair ended before the bank.

Set `MIX_METAL_STALL_DIAGNOSTICS=1` and `MIX_METAL_STALL_DIAGNOSTICS_MS=500` to sample active frame sites and long-held locks during transition hitches. The default diagnostic threshold is 2,000 ms. The short threshold accepts 100–2,000 ms. Match stall lines to the frame in `metal slow present delivery` or the immediately preceding frame. Each lock is logged once per stall, and the full queue state is still logged after eight seconds. Use an uninstrumented replay for performance comparisons. Both diagnostic options can reuse the prepared receipt.

##### Concurrent streamed-texture view lookups

An experimental build let concurrent view lookups share the streamed handle table's read lock. Uploads and handle changes kept exclusive access. Both modes returned an empty view before upload and after handle release, and matched the native Metal pixel readback after upload. The two visible 575.3-second replays used the same runtime, bridge, input route, starting save, 1080p spatial MetalFX, and frame generation. The trial reused the control's receipt covering 28,163 of 28,164 packed pipelines. Both completed at the time bound with zero logged GPU command-buffer errors and logged 7,939 and 7,821 completed follow-up presents, respectively.

| Game-clock window | Median rendered FPS, control → shared reads | P95 present interval | P99 present interval | Longest traced gap |
| --- | ---: | ---: | ---: | ---: |
| Opening, +60–95 s | 14.41 → 13.67 | 98.3 → 92.8 ms | 160.7 → 157.5 ms | 270.9 → 221.5 ms |
| Arrest, +105–165 s | 12.13 → 11.58 | 133.5 → 141.2 ms | 205.3 → 215.9 ms | 299.2 → 318.8 ms |
| First transition window, +355–380 s | 10.56 → 10.24 | 285.8 → 279.2 ms | 556.1 → 494.2 ms | 780.3 → 521.3 ms |
| Second transition window, +380–440 s | 11.42 → 11.94 | 260.3 → 208.6 ms | 435.9 → 371.0 ms | 693.5 → 525.9 ms |
| Prison cell, +440–475 s | 13.50 → 13.10 | 84.7 → 87.9 ms | 100.2 → 109.4 ms | 162.8 → 202.9 ms |

Both +455 s native captures show the same cell view with the ponytail, uniform, bunk and props visible. Median GPU busy time there was 73.2 → 75.4 ms and median CPU encode time was 9.1 ms in both arms. The transition included different cuts at the same game-clock times. The +380 s native captures both show a dark phone display in the diner close-up with the compile HUD idle. The pair ended before the bank.

Peak title Metal allocation was 8,432 → 8,230 MiB, peak process RSS was 5,049 → 4,922 MiB, and peak CPU staging was 2,760 → 2,832 MiB. System swap peaked at 5,927 → 5,885 MiB and started at 3,448 → 4,041 MiB. The timing and memory results support keeping the existing view lookup in the gameplay build.

#### Whole texture reads through the bank

Repeat the visible bank route with the same fresh test save, Wine 11 runtime, Series S profile, 1280×720 input and 1920×1080 spatial MetalFX. Set `MIX_METAL_FRAMEGEN=0`, `MIX_LARP_SHARE_RETAINED_STAGING=1`, and `MIX_METAL_PRESENT_SAMPLES=1` in both arms. Change `MIX_LARP_REUSE_WHOLE_READ` from 0 to 1 in the trial. Use a 1,120-second bound and capture at +400, +475, +605, +655, +895, +945 and +960 game seconds. Keep the input route and initial test profile identical.

Both arms validated 28,163 of 28,164 pipeline records with zero archive write failures and reused their prepared receipts for gameplay. The remaining program uses a compute wave halt. The existing DirectStorage decoded cache served both runs with appends disabled. The trial started near its 8 GiB disk reserve and later overlapped a background file deletion. The control used a 512 GiB reserve to keep appends disabled with more disk space available. Treat the results as one comparison under those conditions.

| Capture window | Median rendered FPS, control → trial | P95 frame time | P99 frame time | Longest gap | Streamed staging peak |
| --- | ---: | ---: | ---: | ---: | ---: |
| Prison cell, +400–475 s | 10.69 → 13.02 | 182.6 → 150.6 ms | 295.5 → 378.6 ms | 516.1 → 660.0 ms | 82 → 608 MiB |
| Cell to corridor, +475–605 s | 11.31 → 10.69 | 142.9 → 181.2 ms | 184.9 → 214.6 ms | 338.2 → 303.0 ms | 144 → 30 MiB |
| Teller aim prompt, +945–960 s | 12.69 → 7.21 | 109.2 → 168.7 ms | 147.9 → 195.9 ms | 158.4 → 195.9 ms | 0 → 0 MiB |

The +475 s captures show similar cell views with the hair, uniform and furnishings visible. Both dayroom captures still show mottled hair and dark faces. The control reached the bank sooner, so the wider +860–1000 s window covers different mixes of scenes. The +945 and +960 captures show the teller with the aim prompt in both arms, at slightly different angles. The hood and counter highlights clip in both.

Peak process RSS was 3,594 → 3,768 MiB and peak driver allocation was 11,143 → 10,588 MiB. System swap peaked at 8,219 → 8,079 MiB. The trial recovered from two discarded Metal command buffers in the opening, and the control logged zero. Keep whole-read reuse off in the standard profile while measuring staging and GPU time independently.

#### Streamed mip extent comparison

Both visible runs used `92b27727` on the base M4 with 16 GB, 1080p spatial MetalFX, `MIX_LARP_KEEP_COMPLETE_TEXTURES=1`, and the same script and isolated starting profile. Set `MIX_LARP_MATCH_MIP_EXTENT=0` for the control and `1` for the trial. Each arm ended at the 780-second bound. Pass `--set MIX_PREWARM=1` to the benchmark to prepare each arm with the full environment before timing it, then verify that the timed launch reused the receipt. With `MIX_PREBUILD_PACK_COMPUTE=1`, both preparation passes resolved 28,161 of 28,164 pack records with zero archive queue skips and zero rescue drops.

The frame timings cover +475 to +605 game seconds from the cell to the corridor. Memory peaks and texture counts cover each full run. The p95 row is the median of the five-second windows' p95 present intervals.

| Measurement | Control | Match mip extent |
| --- | ---: | ---: |
| Median rendered FPS | 14.18 | 13.68 |
| Present interval p95 | 83.1 ms | 91.4 ms |
| Longest present gap | 168.8 ms | 285.8 ms |
| Median GPU busy time | 70.2 ms | 72.5 ms |
| Median CPU encode time | 11.1 ms | 11.8 ms |
| Peak Metal allocation | 8,328 MiB | 8,652 MiB |
| Peak process RSS | 4,556 MiB | 5,215 MiB |
| System swap, start to peak | 1,967 to 3,829 MiB | 2,280 to 4,022 MiB |
| Peak CPU texture staging | 2,858 MiB | 2,063 MiB |
| Texture replacements | 12,235 | 4,150 |
| Metal command errors | 0 | 0 |

Both runs showed the prison character's face, uniform and hair and reached the dayroom. The diner was overexposed in both captures. The dayroom views differed in character position and brightness, so the captures cannot establish a lighting improvement. The trial reduced staging and replacements in this pair. The longer present gaps and higher Metal and RSS peaks keep it opt-in. The comparison ended before the bank flashback.

#### Lighting replay after the five shader updates

Build `768ad3fd` reused 25,899 translations and translated the five updated shaders. It resolved all 28,161 queued pipelines in 81.9 seconds, with zero archive queue skips or rescue drops. The visible run reused that preparation receipt and rendered at 1080p with spatial MetalFX. The title reached the bank teller and finished at the 1,180-second bound with zero Metal command errors.

| Route by game clock | Median FPS | Present interval p95 | Longest gap | Median GPU busy time |
| --- | ---: | ---: | ---: | ---: |
| Prison cell to corridor, +475 to +605 s | 7.39 | 219.2 ms | 869.4 ms | 137.1 ms |
| Prison office to bank, +860 to +1,000 s | 11.04 | 135.6 ms | 536.4 ms | 90.8 ms |

Whole-run peaks were 8,665 MiB of sampled Metal allocation, 4,657 MiB of process RSS and 4,414 MiB of system swap. Swap started at 2,186 MiB. Sampled peak CPU texture staging was 3,369 MiB. This build includes other runtime and bridge changes, and the replay enabled targeted readbacks. Compare these numbers with a repeat on the same build before assigning the FPS change to an individual fix.

Use `MIX_METAL_PROBE_FRAME=request:2`, `MIX_METAL_TRACE_LIGHTING_SURFACES=1`, `MIX_METAL_TRACE_LIGHT_RESOLVE=1` and local probe directories to capture lighting inputs. Request one frame near +655 game seconds in the dayroom and another near +960 seconds at the bank. Keep readbacks outside Git.

In the dayroom capture, a dark face had nonzero base color in the material input. Its corresponding lighting output had near-zero RGB before compositing or MetalFX. At the bank, bright areas were already high in the HDR lighting output. In the subsequent composite, 2.5% of sampled pixels had at least one RGB channel at its maximum. These captures locate both symptoms before upscaling. They leave the contributing light inputs and shaders to be isolated.

A follow-up used the same runtime and bridge, the same controls and profile, and the original seven hashes in `MIX_HALVES_WHOLE_WAVE_LDS`. Both arms began with the same archive and shader seeds and reused validated receipts. The follow-up ended at the 720-second bound with zero Metal command errors. The original list reached 13.22 median FPS from +475 to +605 game seconds, with a 90.2 ms present interval p95, a 286.2 ms longest gap and 75.4 ms median GPU busy time. The capture at +475 shows darker shadowed bunk and uniform details than the updated list. Dayroom faces still go dark with both lists.

##### Prison and bank replay with four lighting updates

The standard launcher leaves `CS_GenerateShaderBinOffsets` (`8dd8d739047fe557`) out of the whole-wave LDS list. It keeps the other four lighting shader updates. Set `MIX_HALVES_SHADER_BIN_LDS=1` to add the shader-bin offset update for comparison. An explicit `MIX_HALVES_WHOLE_WAVE_LDS` list takes precedence.

The four-shader profile ran at 14.35 and 14.31 median FPS between +475 and +605 game seconds in two separate visible runs. In the longer run the p95 present interval was 88.7 ms, the longest gap was 220.2 ms and median GPU busy time was 70.9 ms. The replay kept the brighter cell details, reached the bank teller and finished at the 1,180-second bound with zero Metal command errors. From +860 to +1,000 game seconds, it measured 11.27 median FPS, a 125.4 ms p95 present interval and a 604.7 ms worst gap. The bank highlights still clip. Both runs enabled the upload-failure guard and the optional prebuild of the three packed compute programs.

Peak Metal allocation in the full replay was 8,804 MiB. Process RSS peaked at 5,017 MiB and system swap rose from 2,334 to 4,808 MiB. All three peaks were higher than in the five-shader replay.

### Extended prison replay

Keep the internal log, the 11,100 MiB soft residency target and root trimming from the 250-second comparison. For the recorded run, enable `MIX_METAL_BUFFER_METADATA_ONCE=1` and leave section reuse off. Append `,247:W:6,262:W:6,279:W:6,298:W:6,321:W:6,347:W:6` to its `MIX_KEYS` sequence. End at +650 s or the first Metal out-of-memory error. Record the furthest scene reached.

This run reached prison gate A106 with zero Metal command errors, 11,941 MiB peak sampled Metal allocation, and a 1,113 ms longest post-opening gap. It averaged 7.28 FPS through the dayroom interval and 10.34 FPS at the gate. The fixed sequence ended in the prison. A bank comparison needs additional movement and confirmation of the flashback scene.

### Reproduce the flashback failure

Use the extended profile and route above. For turns and short movement holds during the replay, set `MIX_KEYS_FILE` to a dedicated Wine-visible local text file before launching. For example, set `keys_file="$HOME/Library/Logs/mixVI/replay.keys"` and export `MIX_KEYS_FILE="Z:$keys_file"`. From a second terminal, write space-separated keys to that file. `W A S D` move, `I J K L` turn the camera, and `Enter` is the stand-in pad's A button. Each write lasts up to two seconds. Write again to extend a hold, or clear the file to release the keys.

For shared manual play, launch with `MIX_HOST_PADS=1`, `MIX_ONE_PAD=1`, and empty `MIX_KEYS` and `MIX_INPUT_SCRIPT` values. The keyboard, connected controllers, and input file feed the same in-game pad. The input file can start empty. Changing its path reuses the prepared shader and pipeline caches.

For a controller-only prompt check, add `MIX_KEY_PROMPTS=0` before launching and leave the input script unset. Connect the pad before launch. The game log's `input watch: pad 0` line records real stick or button input with `MIX_INPUT_WATCH=1`. Keep imported saves in a local `MIX_DATA_DIR` so manual progress stays independent of benchmark runs. [Controller setup](macos.md#game-controllers)

The mixVI profile's FPS HUD shows native compile activity beneath the frame-time graph. `METAL: COMPILING` marks an active shader conversion or an archive-miss pipeline build. `METAL COMPILE: RECENT` also catches work that completed between presents. The title's pipeline miss log covers unavailable draws, including work still queued before it reached the Metal bridge. Compare it with `ready_wait_max` and `upload_job_ms` when textures or frame pacing change. `MIX_METAL_COMPILE_HUD=0` hides the bar and reuses the same preparation receipt.

Follow the guard from the cell through the dayroom. Give the guard room to pass at A106 and follow through the open gate. At A107, turn into the open side door on the left and let the prison office conversation run. Confirm the outdoor flashback on screen. Continue toward the teller only while the Metal log is free of out-of-memory errors.

With the same Series S profile and an 11,100 MiB soft residency target, the M4 replay reached the outdoor flashback and stopped at its first Metal out-of-memory error around +578 s. The last complete sample reported 12,320 MiB of sampled device allocation against a 12,124 MiB recommended working set and 0.62 FPS. Its longest gameplay gap was 3,271 ms.

A repeat with a 10,600 MiB soft target reached the teller's aim tutorial before its first Metal out-of-memory error. Hold `Z` for the stand-in pad's left trigger and use `J` or `L` in short pulses to turn while aiming. The trial reached the second aim prompt, then fell to 0.68 FPS and sampled 13,139 MiB of Metal allocation. The soft target remains a test override. Record how far the replay advances before comparing the two memory peaks.

#### Recorded 16 GB M4 route

On 10 December, a 930-second replay of `76be3c41` reached the teller, completed the interaction and returned to the prison office. It used the normal residency profile, a copied local save, the prelaunch shader and pipeline gate, and span diagnostics. It recorded zero Metal command errors. Peak sampled Metal allocation was 8,515 MiB, peak process RSS was 4,663 MiB, and system swap went from 3,000 to 4,025 MiB at peak.

From +600 to +755 seconds after input initialization, the bank segment averaged 9.33 FPS with a median of 10.27 FPS and a longest present gap of 947.6 ms. The bank interior and teller interaction were visible. The character's hood and clothing and parts of the counter were severely overexposed. A diner capture also showed a character's face nearly black.

Keep the input recording local and replay it with `MIX_INPUT_SCRIPT="Z:$route"` from another copy of the same starting profile. The benchmark header records the route's content hash. Compare the teller and exposure at matching captured positions before promoting any performance switch.

The visible `56cae13d` replay reproduced the bank overexposure and stayed at the teller through the 850-second capture. In the +600 to +755 second input window it measured 11.72 FPS median, 148.1 ms p95 frame time, and a 603.9 ms longest present gap. Peak Metal allocation was 8,222 MiB and peak system swap was 4,055 MiB. The benchmark recorded zero Metal command errors. Compare the lighting at the bank entrance and teller separately from completion of the interaction.

A later visible replay disabled title sharpening in a copied profile. In the bank entrance capture, the left wall sample rose from 11 to 149 on the 8-bit luma scale, and the central ceiling tube's sampled edge widened from 2.5 to 3.2 pixels. Lighting and animation differed between the replays. A flat ceiling patch measured 1.57 and 1.59 of 255 high-frequency luma RMS. The bank probe measured that patch at 0.00020 RMS after temporal AA and 0.00284 after the color composite, in their respective stored luma scales.

#### Bank replay with frame generation and the upload deadline

The 1,120-second visible replay of `b7b48db6` used the standard Metal bridge, Wine 11 under Rosetta 2, the recorded input route, the original graphics profile and spatial MetalFX at 1920×1080. It enabled `MIX_LARP_SPENT_TIME_FAST` and frame generation. The existing 13,824 MiB GPU wired-memory setting was in effect. The prelaunch pass validated 28,163 of 28,164 pipelines with zero archive write failures, and the decoded SSD store was read-only.

| Game-clock window | Median rendered FPS | P95 present interval | Longest gap | Median GPU busy |
| --- | ---: | ---: | ---: | ---: |
| Opening, +60 to +95 s | 14.85 | 113.4 ms | 498.2 ms | 68.2 ms |
| Arrest, +105 to +165 s | 11.52 | 135.6 ms | 305.4 ms | 85.1 ms |
| Prison transition, +355 to +370 s | 11.61 | 179.1 ms | 753.1 ms | 73.3 ms |
| Prison cell, +440 to +475 s | 12.62 | 102.9 ms | 360.2 ms | 78.9 ms |
| Prison corridor, +475 to +605 s | 12.32 | 118.4 ms | 336.1 ms | 81.5 ms |
| Bank, +860 to +1,000 s | 3.58 | 730.4 ms | 1,432.5 ms | 293.7 ms |
| Teller, +960 to +1,000 s | 4.03 | 611.2 ms | 1,010.0 ms | 293.6 ms |

The replay reached the teller and was still at the aim prompt when it finished at the time bound. It recorded zero Metal command errors. Peak title Metal allocation was 8,827 MiB and peak title RSS was 3,154 MiB. System swap rose from 3,210 to 9,902 MiB, and system GPU driver allocation peaked at 11,761 MiB. The largest five-second volume of staging copies was 851 MiB. Frame generation logged 11,504 extra presents, 379 rejected motion pairs.

The cell capture shows hair, clothing and room props. The corridor capture shows edge warping around the moving guard. The bank still shows clipped counter and clothing highlights. This run verifies that the combined profile reaches the bank with frame generation active. Earlier bank runs used different builds or settings, so the timing does not isolate the effect of frame generation or the upload deadline.

At the 753 ms prison transition hitch, 735 ms elapsed between the title's present requests. CPU uploads took 3.24 ms on the measured frame. This narrows the stall to work before the request. The cause of that gap remains open.

Two 480×270 optical-flow fixtures produced the same flow and confidence counters as their controls. Cutting off losing block searches raised median kernel time from 0.61 to 1.11 ms across seven measured iterations per mode. Counting motion blocks on the CPU reduced the median from 0.67 to 0.61 ms across nine measured iterations per mode. Both trials were dropped after fixture testing. The latter saved 0.06 ms in the fixture and has no measured gameplay benefit.

#### Live view-heap residency comparison

Two 890-second visible replays of `5f4ffc89` used the same input route, profile seed, prepared cache and 1080p spatial MetalFX. Only the trial set `MIX_METAL_KEEP_NAMED_RESIDENT=1`. The frame statistics use complete reports between the +605 and +750 game-second captures. Memory peaks cover the whole run.

| Measurement | Default | Keep named backings |
| --- | ---: | ---: |
| Median rendered FPS | 10.40 | 10.34 |
| Median p95 present interval | 138.9 ms | 211.8 ms |
| Longest present gap | 546.6 ms | 1,656.3 ms |
| Median GPU busy time per frame | 100.2 ms | 90.2 ms |
| Median CPU encode time per frame | 17.0 ms | 49.1 ms |
| Peak Metal allocation | 8,459 MiB | 8,641 MiB |
| Peak evicted Metal memory | 797 MiB | 392 MiB |
| Peak sampled process RSS | 4,331 MiB | 4,770 MiB |
| System swap, start to peak | 2,250 to 4,155 MiB | 2,357 to 4,461 MiB |
| Metal command errors | 0 | 0 |

Both prison captures at +210 game seconds show the full ponytail and shoulders. At the bank entrance in the +605 capture, some counter surfaces are dark in the trial and lit in the control. At +685 the counter is visible in both captures, and the hood and counter highlights still overexpose. The guard engaged at the flashback and recorded 220,859 cumulative candidate protections, including repeated protections of the same backing. The trial also overlapped background compilation shortly before the bank. One run per setting leaves normal variability unmeasured. Keep the guard opt-in.

#### Prison character check after shader preparation

Use `tools/macos/play-main-mac.sh` with the standard prepared cache, the recorded route and a copy of the starting profile. Keep the title's sharpening enabled and the native MetalFX output at 1080p. Compare the character's hair, neck and shoulder in the prison cell around +210 seconds after input initialization. For pipeline readiness, compare the log's `title pipelines to start early` and `still compiling after wait budget` lines over the same section of both runs.

A trial that omitted the composite's final color dither started with zero keys from earlier play and showed distorted hair and shoulder geometry at 2.3 FPS in the +210-second capture. The repeat restored the original composite and started with 2,332 keys from the trial. The hair and shoulder rendered at the same checkpoint, and the capture showed 12.1 FPS. They remained visible at the cell doorway in the +275-second capture at 14.2 FPS. The shader and cache history both changed, so the comparison leaves the cause of the bad draw open. The normal launch uses the original composite and the standard prepared cache.

### Compact read-only buffer views

Keep both runs at the 11,100 MiB soft target and enable `MIX_METAL_COMPACT_BUFFER_SRVS=1` in the trial. The switch reduces padding in large spanning raw and structured read-only views while preserving the declared descriptor range. The native Metal fixture wrote across the original mappings, checked the bytes in title memory, and verified span reuse and recreation after an unmap. The first compact allocation logged during play covered a 2,621,440-byte request in a 2,883,584-byte buffer. The original mapping covered 8,388,608 bytes.

Thirteen native memory fixtures passed with the switch enabled. The existing `a_physical_section_is_one_small_buffer_of_its_own` fixture failed with either switch setting because it expects a 4 MiB physical section and the current build uses 32 MiB.

Replay `vimac-rebuilt-memory-bank-compact-srv-motion-20261205-035635` averaged 10.51 FPS in the diner and 8.92 FPS at the prison cut. The guard's torso was visible at the A107 doorway, where the earlier adaptive replay had gaps during the same sequence at another camera angle. The trial sampled 12,242 MiB at peak and stopped at its first Metal out-of-memory error near +580 s at the bank entrance. The longest gameplay gap was 2,389 ms. Keep the change opt-in and match the scene position before comparing memory or visual quality.

A follow-up with the same settings and `MIX_METAL_LOW_MIP_POOL=1` finished 800 seconds at prison gate A106 with zero Metal command errors. It peaked at 11,748 MiB and had a 985 ms longest gameplay gap. Diner and prison-cut FPS were 5.11 and 6.90, with missing body parts visible at the prison gate. Keep the separate low-mip heaps disabled for the repeat. This run ended before the flashback, so its peak describes the opening and prison route only.

### Compact linear texture backing

The recorded bank route logged two linear texture creation requests totaling 1.08 MiB. The original path used 64 MiB of Metal buffer spans to wrap their title memory. Set `MIX_METAL_COMPACT_LINEAR_TEXTURES=1` to keep the complete row-padded texture range while rounding newly created large spans to 256 KiB. This affects sampled, single-mip linear textures backed directly by shared title memory.

On the base M4, the native Metal fixture measured 16 MiB of additional device allocation for a synthetic texture spanning two title mappings. With the switch enabled, the same texture added 512 KiB. Both modes returned identical pixels from both halves and read updated pixels after a remap replaced the backing. Run `linear_texture_crossing_wraps_preserves_rows_after_remap` with the native Metal fixtures and `MIX_METAL_KEEP_LINEAR_PARENTS=1` to repeat the check.

For a gameplay comparison, keep the standard MetalFX profile and prepared caches. Enable `MIX_METAL_TRACE_SPAN_CREATIONS=1` in both runs and toggle only the compact linear texture switch. The `metal direct span allocation site` lines report requested and allocated bytes for the texture code. Compare those totals, peak Metal allocation, swap, and matching opening and bank captures. Gameplay memory savings are pending a visible comparison.

### GPU wired-memory limit and the flashback

Each bank replay with the default macOS GPU limit stopped at its first Metal out-of-memory error as the outdoor flashback loaded. At the failure, the bridge logged `device 12.0 GiB allocated of 11.8 GiB working set`. Under `MIX_METAL_TRACE_SPAN_CREATIONS=1`, 99% or more of owned Metal span bytes lie over pages whose wraps are still named (`owned_span_named_wrap_mib`). Metal counts those pages twice, about 1.1–1.9 GiB on this route. Only about 85 MiB of spans come from runs crossing a 32 MiB physical section (`section_boundary_only_span_mib`), so larger sections do not remove them.

The same 800-second replay was repeated with only the GPU limit raised, using `sudo sysctl iogpu.wired_limit_mb=13824`. The setting resets at reboot, and `sudo sysctl iogpu.wired_limit_mb=0` restores the default. Both runs used the 11,100 MiB soft target, compact buffer SRVs, single-pass buffer metadata and warm caches:

| M4, 16 GB | Default limit | 13,824 MiB limit |
| --- | ---: | ---: |
| First Metal OOM | +424 s, flashback entry | none in 800 s |
| Peak sampled Metal allocation | 12,284 MiB | 13,223 MiB |
| Longest gap after +70 s | 2,194 ms | 988 ms |
| Gaps of at least 999 ms | 4 | 0 |
| System swap, start to peak | 2,050 to 3,993 MiB | 1,880 to 3,314 MiB |
| Late prison FPS | 12.38 | 12.88 |
| Flashback FPS | 5.27 before the OOM | 5.62 while loading, 10.52 after |

The raised-limit run passed the prison office and reached a later boat flashback. The HUD reported about 15.5 GB of app memory. Faces in the office still showed stepped banding at the edges and overexposure. The default-limit failure remains open until span memory stops being counted twice. Use the raised limit only for comparison runs, and record it.

### Metal command encoder failures

For an isolated fault replay, pass `--set MIX_METAL_ENCODER_ERRORS=1 --set MIX_METAL_PROFILE_LABELS=1` to `tools/macos/bench/run.sh`. Metal can attach encoder execution states to a failed title command buffer. Match its `encoder faulted` or `encoder affected` label to the `metal pipeline identity` lines in the local log. The label identifies the encoder's first pipeline. An encoder can run several pipelines. Metal may return no encoder details after a firmware reset. The benchmark stops on the first reported hang, rejected submission or out-of-memory error and marks the run `gpu-fault`. Use an ordinary replay for timing, because collecting encoder status can change CPU and GPU cost.

The benchmark combines errors in title submissions, the MetalFX input and scaling buffers, the primary present and the frame-generation follow-up. Presentation errors identify both the stage and the title frame and have their own `perr` total in `stats/frame`. Rejected submissions have a separate log allowance so a burst of rejections still leaves room for the original fault. The `fg2` field counts completed follow-up command buffers.

The rebuilt normal launcher completed a 150-second visible opening check with profiling disabled. It prepared 28,163 of 28,164 pipelines with zero archive write failures and logged 2,347 completed follow-up command buffers and zero title or presentation command errors. The benchmark fixture verifies that reports from each presentation stage are counted alongside title errors even if the process ends before the next frame summary.

### Sparse title arena trial

An opt-in trial put one sparse Metal buffer behind each direct title reservation. It mapped the buffer's 64 KiB pages onto placement-heap sections as the title mapped them, so runs across sections needed no second no-copy buffer. Native fixtures passed with the switch on: a GPU write across two sections landed in both, typed views resolved to a section, unmapping released the pages, and the descriptor, list, memory and alias suites matched the results with the switch off. In the game, the title's two 16 GiB reservations exceed Metal's buffer limit and were split into 4 GiB arenas. With the arenas in the residency set, the first submissions failed with `residency set 43.1 GiB in 296 allocations`, because the set charges a sparse buffer its whole virtual length. Without them, shader reads through GPU addresses returned zeros and the opening showed only particles and lights. The trial was removed. The patch is kept locally. Sparse buffers cannot remove the double count on this route.

### GPU time per pipeline

Instruments does not attach its Metal layer to the x86-64 Wine process under Rosetta 2, so `tools/macos/profile/` records no title GPU work on this host. Set `MIX_METAL_PASS_TIMING=1` and `MIX_METAL_PROFILE_LABELS=1`. Every five seconds, the bridge prints `pass time/frame` and the top pipelines by GPU time. The `metal pipeline identity` lines map compute ids to shader hashes. In the opening replay, the totals were 48 ms per frame in the diner and 63–66 ms in the prison, matching `gpu_ms`. The costliest compute shader, `6d7fe7745ab9c6d8`, took up to 6.9 ms per frame. The 15 costliest pipelines covered only about 25 ms, so GPU time is spread over many passes. The opening averaged about 1,700 dispatches and 554 compute memory barriers per frame.

Use `MIX_GPU_PASS_STATS=1` for named program estimates. Run `python3 tools/macos/bench/logparse.py <log> --game-window A:B --json` and read `gpu_programs` to summarize the sampled windows between matching captures. Each report lists its busiest programs, and each program's `listed_windows` shows how often it appeared. The bridge apportions time from shared encoders by invocation count. Compare `lost_samples` and the sampled time with the ordinary frame summaries before interpreting the program rankings.

Set `MIX_METAL_TRACE_LONG_GPU_MS=80` to log up to 64 completed title command buffers with a GPU span of at least 80 ms. Each line records the serial, timestamps, encoder counts and the first compute and render pipeline handles. With `MIX_METAL_PROFILE_LABELS=1`, look up those handles in `metal pipeline identity`. A command buffer can cover several passes and wait for dependencies, so its span measures the whole buffer. `MIX_PERF_STATS=1` adds CPU site timing alongside GPU counters. CPU rows can include nested work, concurrent threads and time waiting on a lock.

On the base M4, a 495-second diagnostic replay used these three switches, Wine 11 under Rosetta 2, 1080p spatial MetalFX and frame generation. Preparation validated 28,163 of 28,164 pipeline records with zero failed archive writes. The replay reached the prison cell and finished with zero logged Metal errors. The native cell capture showed the character's hair, uniform and bedding. The trace reached its 64-report limit. Its longest reported GPU span was 673.31 ms just before the +355-second capture. The buffer contained four compute and seven render encoders and 41 direct mesh dispatches. A nearby present gap was 938.83 ms, with 896.58 ms between requests. The trace identifies a long-running buffer, and attributing its duration to one pass requires more detail.

Across the +355–370-second capture window, three complete counter reports estimated 16.94 ms per frame for `CS_RaytracingResolve`, the highest named cost. Those reports covered 69 present intervals and lost 282 samples. Texture resolution was the largest recorded CPU site in the two roughly five-second reports immediately after the long GPU buffer. The site totaled 498 and 474 ms per rendered frame across recording threads, including waits. Use the timings to choose changes to isolate. Use a replay with the counters off to measure a speedup.

On long routes, set `MIX_METAL_PASS_TIMING_GAME_WINDOW=start:end` alongside `MIX_GPU_PASS_STATS=1` to attach encoder counters only during the requested game-clock interval. The clock matches `MIX_SHOT_GAME` and advances from the first present, with each step capped at the title's configured maximum. The bridge logs when sampling starts and stops. Give the window a few seconds of margin on both ends and compare only complete report batches between the scene captures. The reporter skips empty samples outside the interval. Use the same route with counters off for performance comparisons.

The first bank profiling attempt set the counter window to +835–1,040 game seconds. It passed preparation with 28,163 of 28,164 pipelines, kept frame generation active and captured through +165 game seconds. At 226 seconds of wall time, macOS logged a GPU hang in Wine and Metal rejected further commands. Counters had yet to start, so this attempt provides no bank attribution. The earlier unprofiled replay reached the teller.

A 180-second opening replay used the same bridge, Wine 11, 1080p spatial MetalFX, texture deadline and active frame generation. The counters opened at +55.036 and closed at +95.246 game seconds. The +45–55 and +100–120 capture windows had no encoder samples. The +60–90 window had five full reports covering 386 native present intervals. Their encoder timestamps accounted for 53.25 ms per frame, including an estimated 7.64 ms for `CS_RaytracingResolve`, with 1,368 lost counter samples. The ordinary frame summary reported 57.4 ms median GPU busy time. The window ran at 17.60 median rendered FPS with a 111.6 ms p95 interval and a 255.4 ms longest gap. The arrest window at +105–135 fell to 10.83 median rendered FPS. The run logged zero Metal command errors, 2,541 extra presents. Peak system swap was 8,023 MiB. Faces rendered in the +90 capture, and the generated frame still distorted the edges of the raised fingers.

The next visible retry finished at the 1,190-second bound with frame generation enabled. It logged 10,654 completed follow-up command buffers, 381 rejected motion pairs. It recovered from four discarded title command buffers before the bank. Peak title Metal allocation was 8,676 MiB, peak process RSS 3,217 MiB, and system swap rose from 3,570 to 9,402 MiB. Preparation resolved 28,163 of 28,164 packed pipelines with zero archive write failures.

The timer sampled from +835.033 to +1,040.060 game seconds. The +860 capture was still in the prison office. Use the +960–1,000 interval, which shows the teller and the aim prompt in this and the earlier unprofiled replay. The profiled interval ran at 7.38 median rendered FPS, with a 199.9 ms p95 present interval, a 335.6 ms longest gap, 139.2 ms median ordinary GPU busy time and 25.8 ms median CPU encode time. Seven full counter reports covered 254 native present intervals, with 852 lost samples. The longest gaps, ordering of scene transitions, and earlier GPU recovery differ enough that the runs do not establish a speedup.

| Program family at the teller | Estimated GPU time per rendered frame |
| --- | ---: |
| `MS_VS_TransformD` + `PS_DeferredTextured` | 25.71 ms |
| `CS_RaytracingResolve` | 11.51 ms |
| `MS_VS_PedTransformPreSkinD` + `PS_DeferredPedTexturedNC` | 7.38 ms |

The counters accounted for 108.31 ms per rendered frame, including 61.48 ms in the listed top programs. The mesh and material families are the largest measured cost. The captures still show clipped clothing and counter highlights and torn motion edges.

A static audit of the two deferred pixel shader families found 3,057 eligible constant-mask f32 class tests across 751 `PS_DeferredTextured` variants and 354 across 104 `PS_DeferredPedTexturedNC` variants. The exact integer lowering in macbox-gdk PR #189 covers those masks. This count describes the archive. The Metal result and GPU time saved in the active variants still need a fresh build and a matched replay. The 385 mesh variants in the two profiled families use 128-thread groups. Applying the upstream exact mesh counts to them requires verifying that all lanes in the group receive the same counts. [macbox-gdk PR #189](https://github.com/srt54558/macbox-gdk/pull/189)

On the Wine 11 shared-staging profile with 1080p spatial MetalFX, `CS_RaytracingResolve` led the sampled rankings in the opening and prison. Prelaunch validation resolved 28,163 of 28,164 pipeline records with zero archive write failures. The timed launch reused its receipt.

| Game-time window | Median rendered FPS | Median GPU busy, ms | Attributed ray resolve, ms/frame | Lost counter samples |
| --- | ---: | ---: | ---: | ---: |
| Opening, +105 to +165 s | 9.54 | 112.9 | 8.52 | 2,709 |
| Prison cell, +400 to +475 s | 12.89 | 76.2 | 12.45 | 3,178 |
| Cell to corridor, +475 to +605 s | 13.03 | 78.3 | 7.46 | 7,210 |
| Late prison, +720 to +820 s | 14.88 | 67.7 | 8.67 | 6,654 |

The profiled replay ended after an unhandled title exception near the bank transition and logged a GPU address fault and one discarded buffer. It supplies no teller timing. Dayroom faces still went dark, and some clothing details were dark in the opening capture. Use profiling to select candidates and disable it for the gameplay A/B.

### Attachment traffic and indirect mesh work

Three opening runs on the same base M4 used the same Wine 11 runtime, native Metal bridge, copied start profile, 1080p spatial MetalFX and active frame generation. Each arm passed preparation with 28,163 of 28,164 packed pipeline records and no archive write failures. The trial arms separately enabled `MIX_METAL_DEAD_STORES=1` and `MIX_METAL_MERGE_CLEARS=1`.

| Game-time window | Median rendered FPS, control → dead stores | P95 present interval | Longest present gap |
| --- | ---: | ---: | ---: |
| Opening, +60–95 s | 15.18 → 14.01 | 122.6 → 125.7 ms | 228.2 → 288.1 ms |
| Arrest, +105–165 s | 10.87 → 11.18 | 160.7 → 163.6 ms | 342.2 → 402.5 ms |

The dead-store run removed two stores and zero loads out of 216,570 reported attachments. Both arms finished at the 195-second limit with zero Metal errors. The trial's +110 arrest capture showed black skin where the control showed the face and arms, with a slightly different pose and subtitle. Merged clears recorded zero merges before an unhandled title exception at 110.5 seconds. Neither switch was promoted.

A synthetic native Metal fixture compared the existing indirect mesh draws with a GPU-generated indirect command buffer on the same M4 under Rosetta 2. Both paths produced the same pixels for 2,048 possible draws at each density. The table uses the medians of 36 samples per mode and includes the GPU command packing pass. [Metal indirect command encoding](https://developer.apple.com/documentation/metal/indirect-command-encoding)

| Active draws | CPU encode, current → packed | GPU time, current → packed |
| ---: | ---: | ---: |
| 64 | 0.525 → 0.125 ms | 0.195 → 0.502 ms |
| 256 | 0.538 → 0.146 ms | 0.245 → 0.482 ms |
| 1,024 | 0.565 → 0.157 ms | 0.418 → 1.353 ms |
| 2,048 | 0.574 → 0.172 ms | 0.633 → 3.513 ms |

A separate 1,190-second visible route counted 24,406,539 indirect mesh jobs in 222 bridge reports. Every counted job requested one argument record. Seven full reports within the teller window counted 779,085 jobs. The replay reached the teller and ran at 10.90 median rendered FPS over +960–1,000 game seconds, with a 270.1 ms p95 frame interval and 81.8 ms median GPU busy time. The full bank window had a 1.93-second longest gap. Peak title Metal allocation was 8,290 MiB and peak system swap was 9,808 MiB. Frame generation completed 11,597 extra presents. One title command buffer was discarded before the bank, and the teller capture still showed clipped highlights with the compile HUD idle.

From +860 to +1,000 game seconds, all 35 frame summaries reported zero queued pipelines and zero pipeline wait. Among the 317 separately logged slow presents, the three longest gaps were 1.93, 1.37 and 1.37 seconds. They coincided with 324–410 ms of residency or retirement work, 219–237 ms of CPU command encoding and 124–219 ms of completed GPU work. These counters can overlap. The same window also recorded a peak five-second average of 258.5 ms per frame for upload jobs. Compare those phases as well as native FPS when tuning this transition.

The next fixture measured the clamp that prepares those records for the existing draws. It gave each single-record mesh job one lane, up to 64 per Metal threadgroup. Across 60 samples per mode and arm on the base M4 under Rosetta 2, GPU time went from 0.1794 to 0.0622 ms for 2,048 sparse jobs and from 0.0765 to 0.0291 ms for 2,048 dense jobs. Clamp outputs and accounted work matched byte for byte below the work limit, including GPU count-buffer entries, and a 73-job case exercised the partially filled last group. The saturation case stayed within the command buffer's work limit. A prototype handled mixed batches too, but raised measured GPU time from 0.0674 to 0.8131 ms in that fixture. The revised version sends mixed batches through the existing clamp kernel.

Four visible 195-second repeats alternated the packed kernel and control on the same runtime and bridge. All validated 28,163 of 28,164 pipelines at 1080p spatial MetalFX. Frame generation stayed active. The earlier comparison used two runtime builds and was excluded from the table.

| Run order | Opening median FPS | Opening p95 | Arrest median FPS | Arrest p95 | Arrest GPU median |
| --- | ---: | ---: | ---: | ---: | ---: |
| Packed | 13.94 | 126.6 ms | 11.10 | 184.2 ms | 88.1 ms |
| Control | 14.28 | 135.6 ms | 10.94 | 192.1 ms | 95.0 ms |
| Packed | 15.21 | 114.6 ms | 10.95 | 180.2 ms | 91.2 ms |
| Control | 14.19 | 115.3 ms | 11.28 | 162.5 ms | 89.6 ms |

Packing removed about 2,243 and 2,294 clamp threadgroups per rendered frame in the two arrest windows. The frame-rate and p95 changes varied across repeats. One packed run reported a discarded Metal command buffer and finished at the time limit. The measurements leave the standard clamp in the launcher. Opening and arrest windows are +60–95 and +105–165 game seconds.

### Encoder fence dependencies

The opt-in `MIX_METAL_ENCODER_FENCES=deps` setting omits a fence wait only when no earlier encoder dependency is found. A later dispatch or blit can use a resource that the opening command leaves untouched. The scan checks those later commands before omitting their shared wait. The new tests cover both cases plus a barrier that closes a blit encoder.

Run `cargo test -p mix_gpu --lib encfence`. For a visible comparison, use `MIX_METAL_ENCODER_FENCES=0` for the control and `deps` for the trial. The switch changes command submission and both modes can validate against the same shader and pipeline receipt. With `MIX_METAL_STATS=1`, check the bridge's `fen(k= s= f=)` counters along with GPU time, frame timing, and matching captures. Leave the setting opt-in while checking visual consistency and performance.

All 36 encoder dependency tests passed. Both 210-second Wine 11 replays reused their launch receipts covering 28,163 of 28,164 Metal pipelines. During +105–165 game seconds, the trial omitted a median of 95.0 waits per frame, and median GPU busy time went from 106.8 to 92.4 ms. Median rendered FPS went from 9.69 to 11.17, with a p95 of 151.6 → 136.8 ms and a longest gap of 287.1 → 310.6 ms. Both runs logged zero Metal command errors. Peak process RSS was 4,115 → 4,078 MiB and system swap peaked at 6,458 → 6,395 MiB.

### Physical-page waits

Run `tools/macos/test-wine.sh -p mix_hle --lib modules::xmem::tests`. The invalid-page regression puts a wait on a valid page followed by an unknown page in the request. The runtime validates the full page list under the physical-page lock so a rejected request leaves the wait available. [Upstream change](https://github.com/srt54558/macbox-gdk/pull/195)

Set `MIX_XMEM_PUBLISH_GPU_WAITS=1` to retain a valid wait while a caller waits outside the page-table lock. The next caller sees the same token. When the first caller wakes, it checks the page list again and waits on any newer token before using the backing. Both settings passed 26 XMem tests under Wine 11 and Rosetta 2. The concurrency fixture simulates a pending token, an incomplete wait in a second reader and a newer unmap during the first reader's wait. For a visible replay, keep the same prepared cache and use `MIX_METAL_UNMAP_STATS=1` to confirm that the route exercised submission waits.

The trial's +110 s arrest capture showed the faces more clearly. At +115 s, it showed additional dark patches on the hat and face in the same credits shot. The setting remains experimental while those visual differences are investigated.

#### Repeat the opening checksum and fence comparisons

Record a route and choose a clean local title-data directory before running this comparison. Select CrossOver Wine 11 and the prepared native Metal installation from setup. Use the same configuration, shader and Metal caches, Wine prefix and local input for both arms. The title writes in the new run directory for each arm.

```sh
title_dir="/absolute/path/to/title"
test_profile="/absolute/path/to/starting-title-data"
route_file="/absolute/path/to/recorded-input.txt"
config="/absolute/path/to/local/mix.toml"
metal_cache="/absolute/path/to/metal-cache"
work_dir=$(mktemp -d "${TMPDIR:-/tmp}/mixvi-opening.XXXXXX")
switch=MIX_DSTORAGE_FAST_STORE_CRC
trial_value=1
# For the fence comparison use switch=MIX_METAL_ENCODER_FENCES and trial_value=deps.

run_arm() {
  out="$work_dir/$1"
  mkdir -p "$out"
  test ! -e "$out/title-data" || return 1
  cp -R "$test_profile" "$out/title-data" || return 1
  tools/macos/bench/run.sh --seconds 210 --window 95:175 --scene opening \
    --arm "$1" --label "opening-$1" --out "$out" \
    --shots-at 105,108,109,110,115,120,140,155,165,175 \
    --set MIX_HEADLESS=0 --set MIX_GAME_MODE=1 --set MIX_PREWARM_IN_APP=0 \
    --set MIX_PREWARM_WINDOW=1 --set MIX_METAL_FRAMEGEN=0 \
    --set MIX_METAL_PRESENT_SAMPLES=1 --set MIX_METAL_TRACE_PRESENT_MS=160 \
    --set MIX_LARP_PRIORITY_MATERIAL=0 --set MIX_LARP_SHARE_RETAINED_STAGING=1 \
    --set MIX_LARP_REUSE_WHOLE_READ=0 --set MIX_DSTORAGE_STAGE_STATS=1 \
    --set MIX_DSTORAGE_HANDLE_PER_WORKER=1 --set MIX_DSTORAGE_STORE_FREE_MIB=524288 \
    --set MIX_METAL_STRICT_ARCHIVE_WRITES=1 --set MIX_METAL4_PREBUILD_ARCHIVE=1 \
    --set MIX_METAL4_PREBUILD_MESH=1 --set MIX_PREBUILD_PACK_GRAPHICS=1 \
    --set MIX_METAL_PREBUILD_WORKERS=5 --set MIX_METAL_PREBUILD_RETRY=1 \
    --set MIX_PREBUILD_PREFER_ENGINE_SHADER=1 --set MIX_NAN_SAFE_MINMAX=1 \
    --set MIX_BVH_SINGLE_TAIL_LOAD=1 --set MIX_METAL_BATCH_FORGET_WRAPS=0 \
    --set MIX_METAL_EVICT_NAMED_SNAPSHOT=1 --set MIX_METAL_SCAN_RESIDENT_SLOTS=0 \
    --set MIX_METAL_SPARSE_SLOT_LOOKUPS=1 --set MIX_KEYS= --set MIX_HOST_PADS=0 \
    --set MIX_PAD_REARM=0 --set "MIX_CONFIG=$config" --set "MIX_GAME_DIR=Z:$title_dir" \
    --set "MIX_DATA_DIR=Z:$out/title-data" --set "MIX_INPUT_SCRIPT=Z:$route_file" \
    --set "MIX_METAL_CACHE=$metal_cache" --set "MIX_SHADER_CACHE_DIR=Z:$metal_cache/shaders" \
    --set "$switch=$2" -- "$title_dir/game_scarlett_master.exe" --console series-s
}

run_arm control 0 && run_arm trial "$trial_value"
```

The trial used an existing decoded cache with appends disabled. The 512 GiB disk reserve exceeds the free space on the test Mac. Choose a reserve above available free space on a larger disk if you need the same condition. Run the prewarm on each arm, compare the measured windows between +105 and +165 s with `logparse.py --game-window 105:165 --json`, and check the +110 s captures before comparing frame timing. Keep the entire run directory outside Git.

### Fresh shader denormal comparison

Set `MIX_SHADER_DAZ=1` to test the translation that uses the host's treatment of denormals. The Wine 11 trial used the same input route, graphics settings and shared texture staging as the control. It freshly translated 25,709 shader containers, and the strict retry validated 28,163 of 28,164 pipeline records before launch. Both ran at 1080p spatial MetalFX with frame generation off through the prison cell and corridor.

| Game-time window | Median rendered FPS | P95 frame time | P99 frame time | Longest gap |
| --- | ---: | ---: | ---: | ---: |
| Opening, +105 to +165 s | 11.29 → 11.58 | 141.0 → 125.6 ms | 212.8 → 216.0 ms | 296.0 → 334.0 ms |
| Prison cell, +400 to +475 s | 12.63 → 13.69 | 153.7 → 115.5 ms | 255.4 → 194.4 ms | 311.9 → 481.3 ms |
| Cell to corridor, +475 to +605 s | 12.91 → 13.68 | 98.5 → 112.6 ms | 133.9 → 163.2 ms | 296.3 → 251.0 ms |

The prison-cell captures showed the hair, uniform and room details in both runs. Dayroom characters still appeared dark in the trial. The live menu enabled optical flow shortly after +655 seconds, so the bank capture verifies that the title reached the teller and its highlights still clipped. A frame-generation-off replay is needed to compare the bank windows. The denormal switch remains opt-in pending repeat frame-pacing and image checks.

### Optical-flow motion check

Use `MIX_METAL_FRAMEGEN=1` on the normal Wine 11 launcher with spatial MetalFX at 1080p and a prepared cache. The native frame interval sets the delay between presents. Pairs are evaluated throughout the native FPS range. Leave `MIX_METAL_FRAMEGEN_OCCL` unset to use the motion safeguard. Record native frame times, rejected flow pairs (`fgrep`) and completed follow-up present commands (`fg2`) separately. The bridge can cancel a follow-up when a newer frame completes or when it cannot acquire a drawable. In historical logs, `fgskip` is a fixed zero and provides no count of these cancellations. `fglate` reports scheduler callback lateness in milliseconds, as mean and worst for each report.

An earlier M4 opening replay exposed a close-up with warped skin and uniform edges at 8.9 native FPS even with whole-frame motion checks. The former timing guard displayed the rendered image at that subtitle and generated extra presents in faster sections. The Metal pixel test separately checks the first frame of a cut or pan and verifies that interpolation resumes on a matched pair.

Across +105 to +165 game seconds, the earlier trial measured 9.59 median rendered FPS and a 228.3 ms p95. With the timing guard, the same window measured 12.05 FPS and a 134.2 ms p95. Both runs logged zero Metal command errors. The guarded run logged 1,337 timing bypasses and 554 extra presents across its full 195-second bound.

The source guard is on by default. It checks the original, unsmoothed motion at the pixel sampled from the previous frame. It uses the current rendered pixel for poor matches and samples outside the image. It also compares the color of the displaced taps and protects pixels that already agree in both real frames. To isolate the guard in a comparison, set `MIX_METAL_FRAMEGEN_SOURCE_GUARD=0` in one arm and keep frame generation and the disocclusion mask enabled in both.

Run `sh tools/macos/framegen-rule-test.sh --metal` to replay the moving-edge fixture. The fixture checks the unchanged background, the displaced sample of a valid translation, a poor source match, a warp outside the image, a cut, and a fast pan.

Two isolated x86-64 Metal trials on the base M4 tested initializing the motion block count from the grid size and reusing the previous frame's luminance taps across candidate vectors. Each matched the original motion textures byte for byte and reproduced all three confidence counts on static, moving, cut and odd-size grids. Across nine alternating samples per case, the median differences were under 0.017 ms per motion estimation dispatch.

Two visible 195-second replays used Wine 11 on the base M4, Rosetta 2, and 720p spatial MetalFX to 1080p. Both validated 28,163 of 28,164 packed pipeline records and used the same cache. The window between the +45 and +95 game-clock captures ran at 16.32 median rendered FPS with the guard off and 16.15 with it on. The p95 frame times were 90.5 and 90.7 ms. The guard-off replay logged 456 extra presents, zero Metal command errors, and 6,727 MiB peak system swap. The guarded replay logged 505 extra presents, one Metal command discarded during GPU recovery, and 6,748 MiB peak system swap. The guarded replay later rendered the arrest again after a black capture with interpolation bypassed. The slower close-ups and timing differences mean the captures do not establish a change in rippling during gameplay.

The earlier 155-second guarded repeat restored the arrest shot at the same +110 game-clock capture and logged zero Metal command errors. The former timing guard disabled interpolation in that shot.

Two later visible 195-second M4 runs both evaluated frame pairs throughout the FPS range. The second added the guard's full-color check and protection for pixels that already match in both real frames. Preparation resolved 28,163 of 28,164 pipelines with zero archive write failures in both runs. They logged 2,969 and 2,779 extra presents. Both runs recorded zero Metal command errors. The later capture of the same arrest dialogue showed less tearing across the hat and arm, with some artifacts at their edges and dark skin still visible on the other character. From +105 to +165 game seconds the native median was 11.87 and 10.91 FPS, with p95 at 130.5 and 171.7 ms. The first and second runs had peaks of 7,497 and 7,508 MiB of system swap. The guard passed the added native pixel fixture for a false translation while keeping valid translation interpolated. The run did not cover prison or bank motion.

#### Compare native and interpolated frames

Keep frame generation enabled and set `MIX_METAL_CAPTURE_FRAMEGEN_PAIR=1` alongside `MIX_SHOTS` and `MIX_SHOT_GAME`, or pass it via `--set` on the visible benchmark. When a capture has a generated primary and a native follow-up, both PNGs use the same game time and title frame number. The native file ends in `-native.png`. A compare pair needs both files. The pacer can skip a follow-up when the next present takes precedence, and a whole-frame confidence rejection already displays the native pixels in the primary. Keep both PNGs local.

On the 200-second open-world replay from the imported save, the +93-second interpolated image broke up a pedestrian's shadow and the curb. Those edges were intact in the same title frame's native follow-up. Over +55–110 and +110–167 game seconds, median rendered FPS was 7.92 and 9.94, and p95 was 325.8 and 251.1 ms. Peak title Metal allocation was 7,788 MiB and system swap peaked at 7,733 MiB. The replay logged one discarded Metal command buffer and completed with 2,324 extra frames. This capture locates one movement artifact in interpolation. Continue checking surface visibility and upload latency in the native captures.

The follow-up moved PNG encoding to a separate queue in pair-capture mode. The 200-second replay saved 12 pairs and completed with 2,013 extra presents and zero Metal command errors. It reached fewer capture times than the first run, so use the result to verify the capture path.

A local backward-motion trial estimated flow in both directions and reduced interpolation where the two vectors disagreed. The Metal pixel fixtures kept a valid translation and protected an exposed edge with a mismatched reverse vector. The two directions also recovered a four-pixel shift in a 480×270 fixture. Median GPU time across 25 measured iterations per mode went from 0.426 to 0.853 ms for flow estimation. Two 155-second visible runs used the same Windows runtime and Metal bridge. Both ended at the time bound without a Metal command error. Through +55–120 game seconds, median rendered FPS was 8.69 and 9.77, p95 was 285.5 and 253.3 ms, and the longest measured gap was 582.2 and 714.4 ms. The timed controls led to different camera paths, so the pair cannot establish a performance gain. The experimental +93-second capture still broke up an arch edge in interpolation. A similarly timed transition also made the coat dark in both the interpolated image and its native follow-up. Keep the backward check local until it can be compared on the same source frames.

### Ray intersection branches on native Metal

Set `MIX_BVH_BRANCH_TYPES=1` to translate a ray intersection so each lane runs only the triangle or box calculation for its node type. Instance and procedural nodes take the existing miss result. The switch is off by default and uses separate shader cache keys.

With the native bridge configured, run `sh tools/macos/test-wine.sh -p mix_gpu --lib bvh_node_type_branches_match_the_cpu_reference_on_metal -- --nocapture`. Both translations matched the CPU reference bit for bit on 512 synthetic rays, covering all eight node types, both pointer widths, root descriptors and pointers read from root constants.

Prepare the caches separately for each arm. For pass attribution, use `MIX_METAL_PASS_TIMING=1`, `MIX_METAL_PROFILE_LABELS=1` and `MIX_GPU_PASS_STATS=1` in both arms. Record `CS_RaytracingResolve` timing alongside frame pacing and matching lighting captures. On the first profiled control, an unhandled Windows exception ended the replay before the diner, so that run provides no paired gameplay result. Retry the frame-time comparison with pass profiling disabled in both arms.

Set `MIX_BVH_ORDER_BOX_SLABS=1` to choose each box plane's near and far distance before multiplication. The Metal fixture checks the returned words with both pointer widths and both branch settings. Leave the switch off for the regular profile until it has a matched visible replay.

Run the same fixture with `MIX_BVH_FIXTURE_TIMING=1` to verify 65,536 synthetic rays per dispatch and time the variants. Set `MIX_BVH_FIXTURE_BOXES=1` to restrict the workload to both box node types, or `MIX_BVH_FIXTURE_TRIANGLES=1` to exercise the four packed triangle types. Use one workload switch per run. The fixture rotates the order of the variants and uses Metal command-buffer GPU timestamps from 16 batches of 16 dispatches per variant. Each batch orders repeated writes to the output buffer.

| Synthetic M4 workload | Both off | Branches | Ordered slabs | Both on |
| --- | ---: | ---: | ---: | ---: |
| Mixed nodes, 32-bit pointers | 111.6 µs | 113.0 µs | 113.4 µs | 112.7 µs |
| Mixed nodes, 64-bit pointers | 106.3 µs | 107.2 µs | 108.4 µs | 108.2 µs |
| Box nodes, 32-bit pointers | 122.3 µs | 119.9 µs | 120.7 µs | 119.9 µs |
| Box nodes, 64-bit pointers | 121.8 µs | 123.5 µs | 125.6 µs | 127.6 µs |

Values are median GPU times per dispatch across three runs of the fixture. All variants matched the CPU reference. The small gain for 32-bit box nodes did not carry over to wider pointers or mixed nodes. Keep both switches opt-in. A visible comparison is still needed to measure their effect on the title's full reflection pass.

A separate trial merged predicates for packed vertices and shared the axis and winding selection across a triangle. With the launcher's Metal converter settings, all nine fixture runs matched the CPU reference for both pointer widths. Median GPU time in the 64-bit mixed workload was 106.53 µs before and 106.52 µs with the change. The 64-bit triangle-only workload went from 92.27 to 92.83 µs. The trial was removed after these timings. The triangle-only workload remains available for comparisons.

Set `MIX_BVH_SINGLE_TAIL_LOAD=1` to resolve a box32 node's tail page before reading it. The normal lowering issues the read through the head buffer before replacing the result for lanes that cross a 64 KiB boundary. The trial chooses the view and byte offset first, then reads from that view. This avoids issuing a tail read beyond the first buffer's range when the two pages use separate views.

The native Metal fixture splits the head and tail across separate view indices and checks results against its CPU reference. On the base M4 with the launcher's converter bounds setting, all three repeats matched for both pointer widths. Median GPU time stayed within 1.4% of the control in the mixed-node and box-only workloads. For the wide pointer used by the profiled ray-tracing pass, mixed-node time was 107.8 to 108.0 µs per dispatch. Keep the trial opt-in pending a visible comparison. These results verify the boundary read and give no evidence of a gameplay FPS improvement.

The normal preparation command freshly translated 25,709 shader containers with 195 refusals. The first strict archive pass resolved 28,161 pipelines and reported 273 failed writes. The warm retry with `MIX_METAL4_PREBUILD_MESH=1` saved 701 mesh pipelines through Metal 4 and resolved 28,161 of 28,164 records with zero archive write failures. The next preparation reused that receipt.

A second box trial used native extrema after replacing NaN slab distances with neutral values and kept invalid slabs as misses. It matched the CPU reference on Metal for both pointer widths, including NaN extents, planes and inverse directions. Across three processes per workload, baseline and trial median dispatch times were 111.80 and 111.99 µs for 32-bit mixed nodes, 109.84 and 109.98 µs for 64-bit mixed nodes, 121.69 and 122.72 µs for 32-bit boxes, and 122.01 and 121.89 µs for 64-bit boxes. The differences stayed within the spread of the control runs, so the trial was removed.

### Deferred compute barrier trial

A bridge-only trial emitted each compute barrier just before the next dispatch in the same encoder. It dropped barriers that an encoder closed first, because the encoder's fence already orders the following work. The Metal and list fixtures had the same results with the trial on and off. Two 250-second opening replays used the raised GPU limit and per-pass timing, starting from a fresh save:

| Opening, M4 | Control | Deferred barriers |
| --- | ---: | ---: |
| Compute barriers per frame | 555.6 | 514.6 |
| FPS +73–103 s | 13.56 | 14.04 |
| FPS +128–153 s | 13.35 | 13.44 |
| FPS +158–189 s | 10.31 | 10.12 |
| FPS +194–249 s | 13.22 | 13.23 |
| Longest gap after +70 s | 468 ms | 541 ms |
| Peak sampled Metal allocation | 11,188 MiB | 11,261 MiB |

Both runs recorded zero GPU errors and no out-of-memory error. The trial removed about 7% of barriers without a measurable change in FPS or GPU time, so it was not kept. Frame time is set by 50–75 ms of GPU shader work spread across many passes.

### State-only barrier trial

Set `MIX_TINY_DISPATCH_OPT=1` to skip a barrier when only state changes follow the previous barrier, along with zero-group dispatches and consecutive identical fills from the recognized zeroing shader. The visible trial ran for 655 seconds and the follow-up control ran for 515 seconds. Both used the same runtime, Wine 11 under Rosetta 2, 1080p spatial MetalFX, frame generation off, the same starting save and input script, and a read-only 20.73 GB decoded disk store. Before gameplay, both resolved 28,163 of 28,164 pipeline records with zero archive write failures. Both reached the prison cell with zero logged Metal command errors.

| Game-clock window | Median rendered FPS, off → on | P95 present interval, off → on | Share of present time in gaps ≥100 ms, off → on |
| --- | ---: | ---: | ---: |
| Opening, +60 to +95 s | 15.13 → 17.73 | 93.1 → 92.7 ms | 6.79% → 6.04% |
| Arrest, +105 to +165 s | 11.03 → 10.85 | 134.7 → 150.2 ms | 40.31% → 43.95% |
| Transition, +370 to +400 s | 10.81 → 11.41 | 231.8 → 275.0 ms | 65.37% → 61.78% |
| Prison cell, +440 to +475 s | 12.12 → 13.00 | 104.2 → 140.7 ms | 9.46% → 21.94% |

The switch dropped 864,889 barrier records through frame 8,192. Neither dispatch shortcut fired. During the cell pan, the median count of command buffers per frame fell from 28.5 to 13.2 while encoded compute barriers stayed close at 1,327.2 and 1,326.1. Both pan captures showed hair, a uniform and nearby props with an empty ready-upload queue. At the matching arrest dialogue, both arms showed lit skin on the arms and chest and a dark face. An earlier control measured 7.42 FPS in the cell, so its larger difference overstated the gain seen with the same executable.

Only 16 of 360 trial intervals met the 15 FPS frame interval in the cell. Peak sampled title Metal allocation within that window was 7,340 MiB with the switch off and 7,407 MiB with it on. Peak system swap was 8,471 MiB for the 515-second control and 8,269 MiB for the 655-second trial. The switch stays off by default because p95 was worse in the prison and arrest scenes. The bank and motion continuity still need validation.

### DirectStorage worker handles

Use `MIX_DSTORAGE_HANDLE_PER_WORKER=1` to give each DirectStorage worker a private handle to each file it reads. The title's file object owns these handles and releases them when it closes. Workers keep using the shared handle for any archive they cannot reopen. The normal profile leaves the option off.

Run `sh tools/macos/test-wine.sh --release -p mix_hle --lib modules::dstorage -- --test-threads=1` to check concurrent reads, fallback and handle release while a worker remains alive. For a gameplay comparison, keep `MIX_DSTORAGE_STAGE_STATS=1` and the worker count fixed in both runs. Compare the opening and bank captures, file-read time, present gaps, and memory with the option off and on.

All 35 DirectStorage tests passed under Wine and Rosetta 2 on the base M4. With the option enabled, the normal launcher freshly translated 25,709 shader containers and reported 195 refusals. The strict packed-graphics profile resolved 28,163 of 28,164 pipeline records in 107.1 seconds with zero archive write failures, after the 485.8-second shader pass. It kept the restored opening priority list byte for byte. The second preparation reused the receipt. This run ended before the title opened.

The per-worker option also applies to packed SSD pages selected by `MIX_DSTORAGE_READ_CACHE`. It opens an independent handle to the already-validated cache file for each worker and keeps the original shared handle as fallback. An incomplete cache read still retries the full range from the title archive. The 37-test Wine and Rosetta 2 run verified distinct cache handles and identical returned bytes.

For a visible packed-cache comparison, set `MIX_DSTORAGE_TRACE_FILE` to the title's archive path and `MIX_LOG=info,mix_hle::asset_reads=trace` to record completed reads. Use `tools/macos/pack-dstorage-cache.sh` to copy the selected ranges to the internal SSD. Point `MIX_DSTORAGE_READ_CACHE` at that local cache in both arms. Toggle the worker handle option and compare SSD hits, read time and frame gaps on the same route. Keep the packed data and trace outside Git.

### Decoded cache checksum

The decoded DirectStorage store verifies each hit before copying the bytes into the destination. Set `MIX_DSTORAGE_FAST_STORE_CRC=1` to try the eight-byte checksum. It preserves the file format and validates every record with the same CRC-32. The `MIX_DSTORAGE_STAGE_STATS=1` logs give separate `store_read` and `store_crc` measurements.

The base M4 ran an x86-64 checksum fixture under Rosetta 2 with matching reference checksums, byte offsets and tail lengths. It measured 432.6 → 1,829.7 MiB/s on 64 KiB records and 437.3 → 1,773.3 MiB/s on 4 MiB records read from memory. All 38 DirectStorage tests passed with the option enabled under Wine and Rosetta 2. The launcher test switched the checksum mode without invalidating its preparation receipt.

For a gameplay comparison, use the same populated store and recorded route in both arms. Start with the same free-space reserve and keep archive reads, cache hits and frame-time distributions together when interpreting the result.

In two 210-second visible runs, the only playback option changed was `MIX_DSTORAGE_FAST_STORE_CRC`. Both used Wine 11, a 512 GiB cache write reserve and 1080p spatial MetalFX with frame generation off. Both reused prepared receipts covering 28,163 of 28,164 pipelines. The +110 s captures showed the same arrest close-up, and each run served more than 226,000 decoded cache hits with zero bad records, zero appends and zero Metal command errors.

| Opening, +105–165 game seconds | Control | Faster checksum |
| --- | ---: | ---: |
| Mean checksum time per hit | 301.1 µs | 78.9 µs |
| Mean decoded cache read time per hit | 306.9 µs | 330.5 µs |
| Median rendered FPS | 10.68 | 11.13 |
| P95 / P99 frame time | 146.8 / 202.6 ms | 137.4 / 207.3 ms |
| Longest gap | 334.5 ms | 272.4 ms |
| Peak Metal allocation in the window | 7,462 MiB | 7,390 MiB |

Across the full runs, peak process RSS moved from 3,810 to 4,330 MiB and system swap peaked at 6,661 and 6,512 MiB. Starting swap differed by 374 MiB. The lower checksum cost is measurable in this pair. Repeat alternating runs before attributing the small FPS difference, and leave the switch opt-in.

The follow-up ran two visible 535-second opening-to-prison replays with frame generation enabled, 720p spatial MetalFX input and 1080p output. Both used the same Wine 11 and Rosetta 2 build, bridge, save, input and read-only decoded cache. Texture descriptor batching was on in both arms. Preparation validated 28,163 of 28,164 pipelines with zero archive write failures, and the trial reused the receipt. Complete cache reports counted 634,698 and 634,500 hits, with zero bad or written records in either arm.

| Game-clock window | Median rendered FPS, control → trial | P95 present interval | Longest individually traced present gap | Mean checksum time per hit |
| --- | ---: | ---: | ---: | ---: |
| Opening, +60–95 s | 13.77 → 14.54 | 116.9 → 112.8 ms | 204.9 → 192.1 ms | 368.5 → 88.4 µs |
| Arrest, +105–165 s | 11.16 → 11.08 | 167.8 → 157.7 ms | 481.6 → 460.4 ms | 321.4 → 89.4 µs |
| Prison transition, +355–370 s | 7.32 → 10.46 | 294.6 → 211.9 ms | 678.2 → 541.1 ms | 262.0 → 62.0 µs |
| Prison cell, +440–475 s | 6.54 → 4.17 | 196.2 → 311.3 ms | 274.6 → 378.6 ms | 347.8 → 119.2 µs |

Peak title Metal allocation was 8,468 → 8,357 MiB, peak process RSS was 4,196 → 4,067 MiB, and peak system swap was 8,980 → 8,799 MiB. Starting swap was 3,801 and 4,015 MiB. Both arms completed with zero GPU command-buffer errors. The cell captures showed hair, uniform shoulders and room props in both arms. The arrest captures showed different poses during the same line of dialogue, with dark skin in the control and visible facial detail in the trial. They leave the material flicker unresolved. Median GPU busy time in the cell rose from 153.2 to 241.1 ms, with relatively few decoded reads in either run. The checksum remains opt-in while the cell GPU slowdown is isolated and frame pacing is checked in an alternating repeat.

### larp's code patches and the DirectStorage store

Two pieces of larp (a GPL-3.0 Windows fork of VIctory, GIMZZY build) run on the Mac. The standard launcher turns both on when it can.

**Code patches** (`MIX_CODE_PATCHES=<file>`). larp swaps stretches of single programs' console code before translation, for wave64 code with no exact form on 32-lane waves. Examples are the water tile list's slot election, which drew black blocks in the water reflection, the waterline transmission programs, tiled local lights, the character cut-out shaders and the GPU heap defrag scan. The table holds the title's instruction words, so it never enters the repository. Write it once from your copy of the larp source:

```sh
python3 -I tools/macos/larp-code-patches.py <larp source folder> ~/Library/Caches/mixVI/larp/code-patches.txt
```

`play-main-mac.sh` passes the file when it exists. The translation cache keys on the table, so the first launch after a new table translates every shader again (about 5 minutes on M4). The prewarm log's `code patches N applied:` line names the programs that matched.

**DirectStorage store** (`MIX_DSTORAGE_STORE=<Windows path of a folder>`). Every finished read from a file is kept in the folder, in `data.bin` and `index.bin`. The same request later is served from the internal SSD instead of the game's archive on the external drive. `MIX_DSTORAGE_STORE_GB` caps it: 16 GB by default, and 32 GB from `play-main-mac.sh` when the disk has 40 GB free. The store stops adding entries at the cap, and a store found 95% full at a start begins again empty (there is no eviction of single entries). A replayed bank route with a 32 GB cap kept the 16.4 GB store, grew it to 20.6 GB and served 94% of requests from it. `MIX_DSTORAGE_STORE_KINDS=bcpack` keeps only BCPack requests, as larp does. `play-main-mac.sh` uses `~/Library/Caches/mixVI/dstorage-store` when that folder exists or the disk has 24 GB free. Set `MIX_DSTORAGE_STORE=` to turn it off. A `dstorage store (10 s)` line reports what it served and stored.

Set `MIX_DSTORAGE_STORE_FREE_MIB` to reserve free space on the disk that holds the store. When the next append would cross the reserve, the writer discards queued cache writes and keeps serving existing entries for the rest of the run. Cache misses continue through DirectStorage. The reserve defaults to zero. To verify it on a warm route, choose a reserve above the current free space and look for `dstorage store: free space reserve reached` followed by a report with served entries and zero new writes.

The 175-second opening test on Wine 11 enabled an 8,192 MiB reserve and stopped writes at 6,729 MiB of free space. One subsequent ten-second sample served 10,694 entries and wrote zero. The run reached the arrest and later close-ups with zero Metal command errors. All 36 DirectStorage tests passed under Wine and Rosetta 2.

Measured on the 16 GB M4 bank route (420 s, Series S profile, raised wired limit):

| Bank route, M4 | Merged main | Patches + store, first run | Patches + store, warm store |
| --- | ---: | ---: | ---: |
| Requests served from the store | – | 62% (filling an empty store) | 96% (447,133) |
| Read stage, busy s per s | 8.47 | 7–8 (misses only) | 0.25 |
| FPS by window | 11.9 / 7.1 / 9.9 / 13.3 / 13.4 / 4.3 | 13.7 / 11.2 / 12.2 / 16.9 / 14.2 / 13.0 | 11.6 / 9.0 / 10.6 / 11.1 / 12.9 / 11.9 |
| Longest gap after +70 s | 688 ms | 497 ms | 774 ms |
| Peak sampled Metal allocation | 11,630 MiB | 11,866 MiB | 12,266 MiB |
| Peak swap | 2,335 MiB | 2,332 MiB | 2,284 MiB |

All three runs recorded zero GPU errors and no out-of-memory error. 19 of the 24 code patches applied on the route, and the same 195 programs were refused as without them. FPS stays GPU-bound and varies by run. The store removes the read bottleneck, and the first store run reached the prison scenes earlier on the timed route. One route fills about 14 GB of store.

### Shader converter without bounds checks or coherent views

`play-main-mac.sh` sets `MIX_METAL_IR_NO_BOUNDS=1` and `MIX_METAL_IR_NOT_COHERENT=1` (`tools/macos/metal-bridge.sh`). The converted libraries then skip resource bounds checks and globally coherent views, and they get a cache folder of their own. Set either to `0` to compare.

| Opening, 16 GB M4, 250 s | Default converter | Both options |
| --- | ---: | ---: |
| GPU ms per frame, +70–103 / +125–160 / +160–250 s | 47.8 / 68.2 / 62.4 | 48.9 / 69.9 / 50.8 |
| Frames | 3,608 | 3,862 |
| Longest gap after +70 s | 900 ms | 501 ms |
| Peak sampled Metal allocation | 12,002 MiB | 11,634 MiB |
| Peak swap | 2,249 MiB | 1,785 MiB |

An earlier pair measured 54.4 / 70.6 / 60.3 against 51.7 / 69.1 / 53.3 ms. With the options as defaults, the 420 s bank route drew 7,125 frames, against about 6,150 in the runs before. It recorded no GPU errors or out-of-memory error, a longest gap of 609 ms, a 11,459 MiB peak and a 1,647 MiB swap peak. Characters' broken clothing shows with and without the options.

### larp's streamed-texture system

`play-main-mac.sh` turns on larp's streamed-texture system when the mip table is available. Set `MIX_LARP_MIPS=0` to compare with the title's own streaming. The hooks in `apps/mix/src/larp_mips_hooks.rs` replace the title's mip-streaming functions with larp's. A handle identifies the memory for a texture's streamed levels. The next texture refresh detiles and uploads new levels, and Metal copies retained levels from the previous texture. The separate pager table enables larp's streaming allocator.

For the supported build, the launcher checks the local executable's hash and generates missing mip, pager and rain tables under `~/Library/Caches/mixVI/larp/generated-series-1.0.2.1`. Installed tables and explicit overrides take precedence. The three generated tables matched the manually installed Rust tables on the base M4 after ignoring comments and formatting. Generated code stays in the local cache. [Launcher setup](../README.md#set-up)

To supply the mip table manually, use a compatible local copy of the larp source:

```sh
python3 -I tools/macos/larp-mips-table.py <larp source folder> ~/Library/Caches/mixVI/larp/mips-table.rs
export MIX_LARP_MIPS_TABLE=$HOME/Library/Caches/mixVI/larp/mips-table.rs   # at build time
MIX_LARP_MIPS=1 tools/macos/play-main-mac.sh <game executable>
```

`MIX_LARP_MIPS=verify` only compares the 25 functions and call sites with the executable. A `larp mips (5 s)` line reports handles, textures made and memory.

Bank route, 16 GB M4, 420 s, after the fixes below:

| | Main | `MIX_LARP_MIPS=1` |
| --- | ---: | ---: |
| FPS by window | 13.9–17.2 | 9.9–17.0 |
| Longest gap after +70 s | 609 ms | 538 ms |
| Peak sampled Metal allocation | 11,459 MiB | 11,709 MiB |
| Peak swap | 1,647 MiB | 2,548 MiB |
| mixVI texture copies / larp textures | 1,707 / 0 MiB | 37 / 1,711 MiB |
| Title sections mapped | 8,883 MiB | 9,656 MiB |

Neither run recorded GPU errors or an out-of-memory error. About 57,000 handles were handed out and 251,000 textures made. In the captures, characters' clothing showed no torn patches in the scenes reached. Texture memory moved from mixVI's copies to larp's textures, and the title's own memory did not shrink: that saving needs larp's stream pager too. Three earlier runs found and fixed out-of-memory failures: a texture per completed change in one refresh, a staging chunk per texture (26 GB for a burst of 8,700 loaded textures), and per-handle CPU staging kept for the handle's life (8.4 GB). It is on by default whenever the table is present.

### larp's stream pager

With larp's streamed-texture system on, `play-main-mac.sh` also replaces the title's streaming pager with larp's allocator (`crates/mix_gpu/src/larp_pager.rs`, `apps/mix/src/larp_pager_hooks.rs`) whenever its table exists. On the console the pager maps the whole stream pool, 63,632 pages or 3,977 MiB as a Series S, under its windows at the graphics init, so mixVI backed all of it with Metal heaps. larp's allocator publishes one arena of plain title memory as both windows instead. It commits pages only where it hands memory out, and texture levels take none of it because they live under handles. Each commit is wrapped for the GPU. A block given back has its wraps removed without a wait, and its pages are freed once the GPU work queued before that has finished. A hand-out of such pages takes them as they are. DirectStorage keeps the destinations of requests in flight, so a block a read still writes is not handed out again. Write the table once:

```sh
python3 -I tools/macos/larp-pager-table.py <larp source folder> ~/Library/Caches/mixVI/larp/pager-table.rs
```

Bank route, 16 GB M4, 420 s, with the texture system:

| | Main | larp pager + textures |
| --- | ---: | ---: |
| Peak sampled Metal allocation | 11,459 MiB | 8,374 MiB |
| Title sections mapped | 8,883 MiB | 1,908 MiB |
| Swap, start to peak | 876 to 1,647 MiB | 881 to 1,690 MiB |
| FPS by window | 13.9–17.2 | 9.8–15.7 |
| Longest gap after +70 s | 609 ms | 810 ms |

Neither run recorded GPU errors, an out-of-memory error or a hang, and the characters rendered whole. The first working run peaked at 7,152 MiB with a 976 MiB swap peak, but it unwrapped given-back pages with a wait for the GPU under the title's pager lock. A later run hung there until the title's watchdog ended it (+197 s). Keeping the pages committed instead let reused blocks show their old owner's bytes, so characters' meshes broke into shards. The deferred release above fixes both. One pager run showed a "COULDN'T AUTOSAVE" screen after reaching the beach. Later runs did not reach that point, so it is not settled whether main does the same there.

### larp's lights and shadows

larp marks 20 of the title's lighting and shadow programs whose console waves must be computed whole on a host of 32-lane waves (larp's `by_hash` `WHOLE`). One wave there is a tile or a probe, and each half-wave on its own computes half-tile results. Adding larp's 13 wave-wide and console-branches programs to `MIX_HALVES_WHOLE_WAVE_LDS` (not a default: see below), mixVI's list of programs whose whole-wave walk orders the wave's group memory. They are hair shadow masks, irradiance-cache shading and its secondary pass, world-space cluster lights, tiled local lights, the deferred sky-probe fallback, the particle light atlas, projected decal resolve, density readback gathering, shader-bin offsets, diffusion gathering and opaque tiling. larp's six lane-pairs programs, the tiled cascade-shadow passes, have their own form (next section).

Bank route, 16 GB M4, 420 s, with larp's texture system and pager:

| | Without the 13 | With them |
| --- | ---: | ---: |
| FPS by window | 14.3 / 11.5 / 13.3 / 15.7 / 11.9 / 9.8 | 13.8 / 11.1 / 13.5 / 18.1 / 12.7 / 8.7 |
| Peak sampled Metal allocation | 8,374 MiB | 8,202 MiB |
| Peak swap | 1,690 MiB | 1,433 MiB |
| Longest gap after +70 s | 810 ms | 720 ms |

In the same scenes, the couch room and the diner were lit where they had been dark: the room's indirect light and the diner's interior behind the waitress. Neither run recorded GPU errors or an out-of-memory error.

Watching the run live, the phone screen did not light up and characters' hair did not appear. So the 13 are off by default again while the programs that break hair and the phone are found. `CS_GenerateShadowMasks_HairOnly` (`0a5ecfee6b79e13b`) and the projected decal and light-atlas programs are the first suspects. To try the list, add the 13 hashes after the default ones in `MIX_HALVES_WHOLE_WAVE_LDS`.

### larp's lane pairs for tiled shadows

larp translates the six tiled cascade-shadow programs (`CS_ShadowRenderTiledCascades*` and `CS_ShadowRenderTiledMiscAlphaPPPC`, larp's `Rule::LanePairs`) as the console runs them, with every host thread carrying two console lanes. Each console wave is one 8 x 8 tile whose depth range and votes are wave-wide. Split into two 32-lane waves, each half gets its own. Paired, one 32-lane host wave holds the whole console wave, so nothing crosses between host waves. mixVI now has the same form: the structurizer keeps each branch on a lane mask as the wave's one decision (`structure::structure_wide`), the lowering lowers the program for 64-lane waves with those branches as wave votes, and larp's pass (`emit/bitcode/pairs.rs`) rewrites the module for 32-lane waves (`Shader::pair_lanes`). It is on by default for those six programs (`crates/mix_gpu/src/mac_switches.rs`). `MIX_LARP_LANE_PAIRS=0` turns it off. A program the pairing refuses keeps its other forms. `mix translate --cache` prints a `lane pairs` line naming each of the six as paired or refused, when the translation is fresh.

Fresh build, every cache made again (shaders, pipelines, textures), opening route from the arrest, 16 GB M4, 250 s, with larp's texture system, pager, rain fix and lane pairs, against the same route on main before them:

| | Main (before) | Fresh build with larp |
| --- | ---: | ---: |
| Peak sampled Metal allocation | 12,002 MiB | 6,595 MiB |
| Swap, start to peak | 736 to 2,249 MiB | 544 to 544 MiB |
| Peak process memory (RSS) | 7.2 GB | 3.5 GB |
| App memory in the overlay | 14.3 GB | 10.1 to 11.3 GB |
| FPS by window | 9.6 / 7.6 / 15.2 / 13.4 | 14.4 / 11.2 / 12.8 / 15.3 |
| Longest gap after +70 s | 900 ms | 548 ms |

All six programs paired, 25,694 programs translated (the 195 refused are containers without a program, as before) and 27,146 native Metal pipeline states resolved. Neither run recorded GPU errors, an out-of-memory error or a hang on this route. Characters' hair was present in every capture, from the car-stealing scene to the couch room. The phone scene was not on this route, so the phone screen is not confirmed yet.

The same build carries three fixes to the ported texture system. A slot whose handle has no texture yet is made again when the texture arrives. A released handle's texture stays in its slots until the title writes them again, as larp lets it linger: hair was gone for a moment at each hand-over before. Handle textures that the GPU draws into, such as the phone's screen, are made targets instead of being refused. And larp's pager calls off texture copy-backs into pages it gives back before freeing them, against one cause of the hang at +290 s seen earlier.

The pager can still hang. The same fresh build on the bank route, which also started at the arrest, ran cleanly to about +175 s (peak Metal 6,597 MiB, swap flat at 544 MiB, longest gap 289 ms) and then stopped making progress: DirectStorage served nothing more, and the title's watchdog ended it about 30 seconds later with its write to address 0. This intermittent hang with larp's pager is the main open problem.

### larp's rain height range

In rain the title draws a top-down depth map around the camera and turns it into the world heights that the fog march and the weathering read. The build reads the height range from the rain phase when the render thread records it, and by then the next tick may have written the next frame's range, so the ground fog jumps for a frame whenever the range changes. larp copies the range at the phase's prepare, where the view is copied, and points the build's two reads at the copy (`apps/mix/src/larp_rain_hooks.rs`). Its table holds the title's code, so write it once outside the checkout; `play-main-mac.sh` builds it in whenever it exists, and `MIX_LARP_RAIN=0` leaves the title's reads:

```sh
python3 -I tools/macos/larp-rain-table.py <larp source folder> ~/Library/Caches/mixVI/larp/rain-table.rs
```

The game prints `larp rain      on` at the start when the hooks are placed.

### Thread quality of service

`MIX_THREAD_QOS=1` asks macOS for a QoS class per thread (see [macOS notes](macos.md#thread-quality-of-service-mix_thread_qos-off)). Build the library once, then run the standard profile as usual:

```sh
sh tools/macos/thread-qos.sh target/metal tools/macos/gnullvm-cc.sh
```

The game prints `thread qos     on: ...` at the start. If the library is missing it prints `off`, or one `thread qos: ... did not load` warning, and nothing changes. **Not yet measured in a game run here; this is what such a run has to show.**

Two arms, three runs each, same route and settings, from the same warm cache, alternating: `MIX_THREAD_QOS=0` and `MIX_THREAD_QOS=1`.

- Frames: the median and the 5th-percentile frame time over the same elapsed window, from the `frame` field of the Metal frame summary, as [above](#check-and-report-the-result). A change under about 3 % is noise on this port.
- Where the threads actually ran, which the frame times alone cannot show:
  - `ps -M <pid> -o pid,tid,pri,state` twice a second during the run: a thread's `pri` follows its class, and the count of threads at each value shows whether the title's threads ask for the same class in both arms.
  - Cluster residency: `sudo powermetrics --samplers cpu_power -i 1000 -n 30`, reported as the P-cluster and E-cluster idle percentages. With the switch on and the shader translators at `UTILITY`, the E cluster should be busier while the P cluster's idle stays as low; on this Mac powermetrics needs a password.
  - The class a thread ended up with is only visible from inside the process. A run where the title set a thread's priority before the class was asked for logs one `thread qos: ... was refused` line naming the class, which is the `EPERM` in the Mac notes showing up.

The switch is expected to help most when the performance cores are contended (a world load, a first pass through an area, compiling while drawing) and to be invisible in a steady frame where nothing is compiling.

### Restart from the opening

The title autosaves during replays, so a later launch resumes mid-story. Move your own save folder, `drive_c/users/crossover/AppData/Local/mix/data/<title id>/saves` in the play prefix, aside once under a new name. Before each later opening comparison, remove only the `saves` folder the previous test run created.

## Check and report the result

- Record the commit from `git rev-parse HEAD` and whether the source contains local edits. Include the Mac chip, unified memory, macOS build, Toolkit version, title build, game drive, cache warm state and any launcher overrides.
- Check separately for `native Metal backend enabled`, the 1066×600 scene request with the render-scale patch applied, and `MetalFX spatial enabled` with a 1920×1080 output. The MetalFX HUD reports the size of the texture passed to MetalFX. It can show 1280×720 while the title uses 1066×600 scene buffers. Compare the shader cache directory between prewarm and play. Report the shader hits and misses plus the number of pipelines resolved and skipped. A previous M4 warmup resolved all 27,146 queued pipelines from 28,164 records. The remaining 1,018 records were skipped. Counts can change with the source and title.
- Count frames over the same elapsed-time window using the `frame` field of `metal frame summary`. To record long gaps, set `MIX_METAL_TRACE_PRESENT_MS=155` for both runs. Report the longest present interval, peak `device_mib`, GPU error count and separately sampled process RSS and system swap. `sysctl vm.swapusage` measures system swap. Keep the log on the same type of storage for both runs.
- Compare the phone, faces, clothing, cell wall and bunk, window exposure, and ceiling lighting at equivalent shots. The opening has reached the cell on M4, with intermittent missing assets and uneven lighting. The bank flashback can still exhaust Metal memory on the 16 GB machine. See the test history for individual runs.
- Share sanitized settings and numeric results. Keep game files, shader and archive caches, dumps, screenshots, local saves, full logs, and artwork outside Git.

## Upstream comparisons

### srt54558 macbox-gdk combined replay

The review started at [`101846be`](https://github.com/srt54558/macbox-gdk/tree/101846bea0a18ceb9826917634043ddbacc2aa2a), 220 commits beyond the common revision with `0xjohnnydev/macbox-gdk`. The first PR inventory included 77 open and 76 closed records. While MIXVI ran the combined replay, both upstream branches moved to [`c8d697e3`](https://github.com/srt54558/macbox-gdk/tree/c8d697e365), adding 77 commits. The updated inventory includes those changes and the experimental RT/GI branch, which is already in that history. The table covers the changes selected from the inventories for source comparison.

| Area | Upstream change | MIXVI decision |
| --- | --- | --- |
| Concurrent Metal clock | [PR 169](https://github.com/srt54558/macbox-gdk/pull/169) | Initialize the timebase once. Eight concurrent callers invoked the old initializer eight times and the ported initializer once. |
| Dirty texture rows | [PR 150](https://github.com/srt54558/macbox-gdk/pull/150) | Derive the column range from the endpoints of monotonic patterns. The layout fixture compares the result with the complete scan across tile sizes, mip tails, arrays, volumes and compressed elements. A configured render XOR texture uses the existing full-read fallback. |
| Late rectangle geometry | [PR 105](https://github.com/srt54558/macbox-gdk/pull/105) | `MIX_METAL_RECT_GS_RETRY=1` allows a later retry after a native compiler failure. An unsupported translation is cached, and a retry waits at least a second from the previous attempt. |
| Idle DirectStorage scratch | [`f0118a94`](https://github.com/srt54558/macbox-gdk/commit/f0118a94) | `MIX_DSTORAGE_COMPACT_SCRATCH=1` lowers the retained idle scratch pool from 128 to 32 MiB. Active requests still allocate the bytes they need. MIXVI uses its existing allocator. |
| Periodic evictions | [`93de3b79`](https://github.com/srt54558/macbox-gdk/commit/93de3b79) | `MIX_METAL_STAGGER_SWEEP=1` spreads the existing texture, copy and wrap sweeps over successive completed presents. It keeps their order, the existing thresholds and the in-flight retirement rules. |
| Depth copies and freed reservations | [`2df13f8b`](https://github.com/srt54558/macbox-gdk/commit/2df13f8b) and [`87f470d8`](https://github.com/srt54558/macbox-gdk/commit/87f470d8) | MIXVI already defers writable depth copies and walks a released reservation across split wraps. |
| Integer clears, NaNs and compute UNORM | [`8b0bbd23`](https://github.com/srt54558/macbox-gdk/commit/8b0bbd23) and [PR 171](https://github.com/srt54558/macbox-gdk/pull/171) | The current bridge already clamps integer clear values in double precision, enables compute FloatToUnorm and places a barrier after UAV clears. MIXVI has native shader fixtures for `v_med3_f32` NaNs and signed zeros. |
| Image UAV coherence, discard and one-dimensional clears | [PR 180](https://github.com/srt54558/macbox-gdk/pull/180) | The new device-fence analysis needs a native global-ticket readback test in MIXVI. MIXVI preserves contents on discard and represents 1D resources as height-one 2D Metal textures. The fork's native 1D clear kernels require its texture representation. |
| Residency and cached views | [`8747af9d`](https://github.com/srt54558/macbox-gdk/commit/8747af9d), [PR 113](https://github.com/srt54558/macbox-gdk/pull/113) | The placed-shape padding fix is already available in MIXVI. The wait change can be tested with `MIX_METAL_PROGRESS_WAIT=1`. The page-table and cached-view changes remain separate because MIXVI uses different backing-retirement paths. |
| Writable GPU textures and write-watch | [PR 176](https://github.com/srt54558/macbox-gdk/pull/176), [PR 109](https://github.com/srt54558/macbox-gdk/pull/109) | Dedicated writable allocations bypass MIXVI's existing target heaps and alias retirement. The fork's watch-lock change targets its native hot-path implementation. Both need evidence from their corresponding MIXVI paths before changing the game launch. |
| GPU detiling | [PR 86](https://github.com/srt54558/macbox-gdk/pull/86) | The source tests paged detiling against its own buffer layout. MIXVI's streamed handles hand over CPU staging snapshots. The port needs a matching larp fixture for partial uploads and retirement of each backing. |
| Direct indirect compute | [PR 162](https://github.com/srt54558/macbox-gdk/pull/162) | MIXVI already tested a narrow indirect dependency path. Its visible replay still showed missing character details. The upstream option needs an equivalent transition and dependency test before it can replace it. |
| Cross-command-buffer synchronization | [PR 114](https://github.com/srt54558/macbox-gdk/pull/114) | MIXVI already chains submitted buffers and presents with an `MTLSharedEvent`. The fork's MetalFX exchanges need a separate check in a different temporal path. |
| Wave64 lockstep and half-wave barriers | [`d63a5665`](https://github.com/srt54558/macbox-gdk/commit/d63a5665), [`e0b6a1de`](https://github.com/srt54558/macbox-gdk/commit/e0b6a1de), [PR 129](https://github.com/srt54558/macbox-gdk/pull/129) | The paired-wave foundation is already present. These later changes alter how shader branches converge and how lanes publish data. They need native lighting fixtures and a fresh shader-cache comparison. |
| Software BVH dispatch | [`3bbaf352`](https://github.com/srt54558/macbox-gdk/commit/3bbaf352) | MIXVI already has separate opt-in node-type dispatch and single tail loads. The fork also guards node-header loads before type selection. Test that additional change against the existing native BVH fixture before enabling it. |
| Render-target compression | [`d172af1b`](https://github.com/srt54558/macbox-gdk/commit/d172af1b) and [`c8d697e3`](https://github.com/srt54558/macbox-gdk/commit/c8d697e365) | The fork enabled compression and then switched it back to opt-in after a rendering issue. Its format-view changes need coverage for the typeless, depth and sRGB views MIXVI reuses. |
| Archive prewarming and cleanup | [PR 82](https://github.com/srt54558/macbox-gdk/pull/82), [PR 122](https://github.com/srt54558/macbox-gdk/pull/122), [`c8d697e3`](https://github.com/srt54558/macbox-gdk/commit/c8d697e365) | MIXVI already prewarms and validates its archives. Immutable writes and cache pruning are separate changes. The upstream revision retains recent variants to preserve warm caches during comparisons. MIXVI keeps its current receipts and cache directories available for both arms. |
| Fresh upstream compiler recovery and audio | [`9a0213e8`](https://github.com/srt54558/macbox-gdk/commit/9a0213e8) and [`974a44da`](https://github.com/srt54558/macbox-gdk/commit/974a44da) | The longer retry applies to the fork's existing transient-compile wrapper. A MIXVI version should stay away from render-thread waits. The XMA gain lookup can preserve the original calculation and is a separate candidate from the running graphics bundle. |
| Descriptor page guards | [PR 223](https://github.com/srt54558/macbox-gdk/pull/223) | The trial reduced guard calls in a synthetic submission loop. MIXVI's standard native Metal view heap receives patched descriptor-write notifications and skips installing a page tracker for that heap. The recent prison profiling logs reported zero view-heap pages checked by the fallback. Any applicability to sampler heaps or the write-watch fallback needs its own measurement. |
| Optical flow for native rendering | [PR 220](https://github.com/srt54558/macbox-gdk/pull/220) | The fork regularizes motion vectors and checks forward and backward consistency before supplying its field to MetalFX frame interpolation. MIXVI uses block flow with a custom midpoint compositor and spatial MetalFX output. Motion-boundary weighting is a candidate for an independent native and generated frame comparison at 1080p. |
| Separate compute queue and hardware rays | [`e1ee5b99`](https://github.com/srt54558/macbox-gdk/commit/e1ee5b99), [PR 153](https://github.com/srt54558/macbox-gdk/pull/153) | The draft separate queue made the corridor characters nearly black in an earlier MIXVI comparison. Hardware rays require the fork's acceleration structures and shader lowering. The fork's enablement commit excluded 16 GB Macs. |
| MetalFX temporal and generated frames | [`1e13414f`](https://github.com/srt54558/macbox-gdk/commit/1e13414f), [PR 128](https://github.com/srt54558/macbox-gdk/pull/128) | The temporal path relies on a title exposure, depth and motion input contract. The combined replay keeps spatial MetalFX at 1080p and frame generation off to verify real renders and isolate its motion and lighting from generated frames. |

Use Wine 11 under Rosetta 2 and run the three `MIX_*` options above together through the standard launcher. Use 1280×720 input, 1920×1080 spatial MetalFX output, the same recorded local route and a fresh copy of the same test profile. Keep `MIX_METAL_FRAMEGEN=0`, `MIX_LARP_UPLOAD_TIMING=1` and `MIX_METAL_PRESENT_SAMPLES=1`. A 1,120-second bound covers the known opening, prison and bank route. Record the strict preparation receipt and compare matching shots before judging lighting or texture changes.

The combined build passed 28 native texture tests, four Wine Metal pipeline tests and 38 Wine DirectStorage tests. The 24 pooled Metal memory fixtures passed, and the separate unpooled fixture passed with `MIX_METAL_POOL_SECTIONS=0`. The concurrent bridge-clock fixture, native frame-generation pixel fixtures, launch receipt fixture and asset policy also passed.

The visible bundle finished at the 1,120-second bound on the 16 GB M4. The launcher validated 28,163 of 28,164 packed pipeline records. The remaining compute program uses a wave halt. Two command buffers were discarded during GPU recovery. Peak process RSS was 3,773 MiB, driver allocation peaked at 11,515 MiB, and system swap rose from 2,820 to 9,145 MiB.

| Game-clock window | Median rendered FPS | P95 | P99 | Longest gap | Median GPU busy | Median CPU encode |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Opening arrest, +105–165 s | 11.42 | 181.6 ms | 325.1 ms | 411.8 ms | 90.2 ms | 16.9 ms |
| Diner to cell, +400–475 s | 12.39 | 215.2 ms | 378.3 ms | 760.6 ms | 84.0 ms | 16.0 ms |
| Cell to corridor, +475–605 s | 13.30 | 133.6 ms | 289.6 ms | 614.2 ms | 76.9 ms | 14.1 ms |
| Teller, +960–1000 s | 9.86 | 146.9 ms | 235.4 ms | 315.3 ms | 102.4 ms | 17.3 ms |

The cell capture shows the ponytail, uniform and bunk. The opening capture with the matching arrest dialogue has black faces that were visible in the earlier main replay. The teller is reachable, and the hood, sunlight and counter still clip. The earlier full-route reference used another revision and advanced through cuts at different speeds. It provides context for the regression, while the same-build opening check compares the experimental switches against their defaults.

The 195-second same-build replay reused the preparation receipt with all three experiments off. At the matching arrest dialogue, both faces were visible, with some color differences remaining across captures. In +60–95 game seconds, median rendered FPS was 17.40, p95 was 88.4 ms and the longest gap was 187.5 ms. In +105–165 game seconds, median rendered FPS was 11.62, p95 was 126.0 ms and the longest gap was 296.6 ms. The replay logged zero Metal command errors. The clock and dirty-row fixes remain active. Rectangle retry, compact idle scratch and staggered sweeps remain opt-in pending follow-up tests.

#### GPU completion after recovery

Set `MIX_METAL_PROGRESS_WAIT=1` to keep a memory-release wait alive while GPU completions continue after an error. The bridge samples both the shared event and the completion callbacks, since some discarded buffers complete without signaling the event. After an error, the option keeps the existing 200 ms bailout for an interval without any completion progress. The related [macbox-gdk change](https://github.com/srt54558/macbox-gdk/pull/113) uses a longer interval in its different device-revocation path. The MIXVI switch is off by default and shares the same prewarm receipt.

The wait fixtures cover an advancing queue that takes 750 ms to reach the target, and a queue that makes no progress for 200 ms after an error. A visible run exercises the recovery path only when the log contains `metal: waiting for completion progress after a GPU error`. A `no completion progress during GPU recovery wait` warning records the existing bailout condition and includes the completed and requested serials.

- VODKA's detiling and decode work are relevant to texture delivery. MIXVI already parallelizes row-band detiling before Metal upload. Measure the DirectStorage inflate stage before trialling VODKA's libdeflate path. [Detiling changes](https://github.com/skuza-oss/vodka/commit/bcda79bda6e29e756bcb60dd17c4a03e30eb623a) · [Decoder changes](https://github.com/skuza-oss/vodka/commit/682324b983cb97ff99b9f62ac58497bcca8785d3)
- VODKA's refusal backoff targets repeated streamed-memory allocation failures. The visible and earlier bank routes had zero budget or room refusals in 136 samples each from +70 to +755 seconds. The visible run spent a median of 0.39 ms per frame in page commits and decommits, with a 5.80 ms peak before the transition. A page-retention experiment should account for the additional committed memory and compare both that transition and system swap. [Refusal backoff](https://github.com/skuza-oss/vodka/commit/bcda79bda6e29e756bcb60dd17c4a03e30eb623a) · [Arena retention](https://github.com/skuza-oss/vodka/commit/682324b983cb97ff99b9f62ac58497bcca8785d3)
- macbox-gdk and WinMac both tested separate Metal archive shards for compute, vertex rendering, mesh rendering, and geometry emulation. Compare binary hits by pipeline kind after a fresh process opens the prepared archive. Count late draws in the same gameplay window. [macbox-gdk archive PR](https://github.com/srt54558/macbox-gdk/pull/82) · [WinMac archive PR](https://github.com/sahib453/WinMac/pull/2)
- macbox-gdk's GPU detiler has a bit-for-bit check for textures spread across 64 KiB wraps. In the visible M4 bank run, three consecutive samples showed 7.4–15.0 ms waiting for texture uploads and 0.08–0.72 ms in CPU detiling. Compare the upload planning, staging, and larp timings separately before attributing the wait to the detiler. [GPU detiling PR](https://github.com/srt54558/macbox-gdk/pull/86)
- MIXVI's streamed-array test resumes uploads from a 256-byte budget and checks every retained mip and array slice with native Metal readback. It passed for RGBA8, BC1 and BC7 with one or two base mip levels trimmed, using Wine 11 under Rosetta 2. With the native bridge configured, run `tools/macos/test-wine.sh -p mix_gpu --lib streamed_array_uploads_preserve_slices_after_trimming_base_mips -- --nocapture --test-threads=1`. The fixture covers synthetic streamed pixels. In-game texture arrival and material binding still need separate verification. [Upstream detiler test](https://github.com/srt54558/macbox-gdk/pull/186)
- macbox-gdk's lazy-wrap release fix addresses stale allocations after a whole reservation is freed. MIXVI already walks the whole reservation in its default split-wrap configuration. Reproduce a leftover wrap or rising Metal allocation before changing the residency layout. [Upstream release fix](https://github.com/srt54558/macbox-gdk/commit/87f470d834cde4136cdea0a246186107c0f4c4e6)
- WinMac's batched shadow refresh is a candidate when profiling shows repeated CPU reads of typed-view shadows. MIXVI already excludes the Apple 9 converter flag associated with flat colours. Its ambient estimate checks for invalid lighting history and compiles with fast math disabled. [Typed shadow batching](https://github.com/sahib453/WinMac/commit/03ecabaf0751d4d46c307fa0b0192bfb870473a0) · [Apple 9 lighting fix](https://github.com/sahib453/WinMac/commit/e9291b1e23a7e026e31721eb0598d41475c24aac)
- WinMac and macbox-gdk clear padding from the keys for inline placed views to stop duplicate shapes from growing the process heap. MIXVI carries the same code behind `MIX_VIEW_SHAPE_PADDING`. Compare `0` and `1` with `MIX_VIEW_INLINE=all`, identical saves and inputs, and validated caches before both launches. Record `placed_shapes` from `metal frame summary` alongside process RSS, system swap, frame time, present gaps and matching scene captures. [WinMac shape fix](https://github.com/sahib453/WinMac/commit/e405bf250e) · [macbox-gdk memory changes](https://github.com/srt54558/macbox-gdk/commit/8747af9d8a)

### NeonFrames comparison

The local `MIX_METAL_ATOMIC_PAGE_NAME=1` trial published each Metal memory page's descriptor index and owner base in one aligned 64-bit store while retaining the read-only flag. The existing shader reads both words together. Both arms used the same translated shaders and Metal pipeline caches. [NeonFrames page-table change](https://github.com/Stefan2142/macbox-gdk-neonframes/commit/7fe9fa2e552cc9eba3a19543cbd54499f7528fda)

NeonFrames also tested submitting a command buffer before a selected indirect vegetation pass. Its fixture read stale arguments with a texture-only barrier, while a full barrier already produced the correct result. MIXVI records a buffer-ordering barrier in its native indirect path. Verify that MIXVI reproduces stale arguments at the affected pass before adding another submission boundary. [Vegetation workaround](https://github.com/Stefan2142/macbox-gdk-neonframes/commit/1b78ce74) · [GPU fixture](https://github.com/Stefan2142/macbox-gdk-neonframes/commit/b69dcbd7)

MIXVI already uses multiple Metal residency sets and has an opt-in implementation that follows the mip levels requested by active views. Its live page table publishes some new GPU addresses while earlier submissions are active, so those allocations need to become resident before publication. NeonFrames' deferred residency queue commits at the next submission boundary. Verify resource visibility before adapting that queue. [Deferred residency](https://github.com/Stefan2142/macbox-gdk-neonframes/commit/b4ff180b) · [Mip following](https://github.com/Stefan2142/macbox-gdk-neonframes/commit/0dc8a788)

The open NeonFrames change to recheck tracked hot pages after 360 samples applies to guard-based write tracking. The macOS 26 launcher disables that path by default because of Rosetta's cross-page store behavior. [Hot-page PR](https://github.com/Stefan2142/macbox-gdk-neonframes/pull/1)

NeonFrames measured fewer hitches at similar rendered FPS on a 48 GB M5 Pro. For the same hitch threshold on this M4, compare `frames_at_least_100_ms` and `present_time_at_least_100_ms_pct` from the exact present samples. Keep the multi-GiB decoded RAM cache out of the 16 GB comparison. [Reported comparison](https://github.com/Stefan2142/macbox-gdk-neonframes#2-comparison-with-upstream-and-with-another-fork)

The 655-second M4 reference replay used Wine 11, spatial MetalFX at 1080p, frame generation off, and `MIX_METAL_STALL_DIAGNOSTICS=1`. It completed at the time bound with zero logged Metal command errors and reached the prison exit. Preparation resolved 28,163 of 28,164 pipeline records with zero archive write failures. The arrest window at +105 to +165 game seconds rendered at 10.79 median FPS and spent 52.4% of measured present time in intervals of 100 ms or longer. The cell camera pan at +440 to +475 seconds rendered at 10.63 median FPS and spent 39.71% of present time in those intervals. The cell showed the uniform, hair and nearby props while the ready-upload queue stayed empty in the sampled reports. Its median GPU busy time was 98.9 ms per frame. System swap peaked at 9,283 MiB. The page-entry trial was off for this run, and sampled captures cannot establish ghost-free motion through the corridor or bank.

The initial opt-in replay also reached the prison exit at the 655-second bound with zero Metal command errors. During the cell pan, median rendered FPS was 13.33, p95 fell from 137.1 to 93.9 ms, and the share of present time in intervals of at least 100 ms fell to 5.57%. Both cell captures showed the uniform, hair, and props. At the earlier transition from +370 to +400 seconds, median FPS fell from 12.55 to 9.07 and p95 rose from 201.8 to 301.9 ms. Peak system swap rose to 9,923 MiB. The decoded SSD store was 10.79 GB at the reference's first report and 18.90 GB at the trial's first report, so cache warming makes the performance difference uncertain. Ten native page-table and BVH fixtures passed with the switch off and ten passed with it on.

The matched repeat kept the same runtime and route, disabled writes to the 20.73 GB decoded SSD store in both arms, and validated 28,163 of 28,164 pipelines. The reference completed the 655-second run and reached the prison exit. The trial exited after 166.9 seconds during the opening with unhandled title access violations and zero logged Metal command errors. In the shared +60 to +95 game-second window, median rendered FPS was 16.69 in the reference and 15.83 in the trial. P95 was 100.1 and 103.0 ms, respectively. The trial supplied no matching prison samples, so the initial prison improvement remains unconfirmed. The trial was removed from the active build and kept locally with the test records. The repeat does not establish what caused the crash.

## Clean rebuild of 10 December 2026

Apple M4 with 16 GB, macOS 26.7.3, Game Porting Toolkit 4.0 beta 3. Wine, the x86-64 Mix runtime, both bridges and the native launcher built from source. The workspace suite reported 1,841 passed and 32 ignored. The Metal filter reported 176 passing entries, including three fixtures skipped under the default switches. Separate runs exercised those three fixtures with their required switches.

A cold pass translated 25,694 containers with zero cache hits and reported 195 refusals. The initial cold archive run stopped after 1,513 of 27,146 queued pipelines had resolved. A separate launch used the freshly translated shaders with the previous local archive. The runtime reported a 1066×600 scene and confirmed spatial MetalFX at 1920×1080.

With the previous archive, the visible test reached the opening dialogue with subtitles over a black scene. Fourteen five-second samples ran at 1.7 median FPS and spent a median 2,451 ms per window waiting on pipelines. The log reported 1,691 distinct unavailable pipeline keys. We closed that run and resumed the cold compile in its own cache.

The resumed pass resolved all 27,146 queued Metal pipelines. The pack contains 28,164 records. The prebuilder skipped 1,018 it could not reconstruct from its inputs, mostly rasteriser states. The launcher then completed a second full validation pass in 29.5 seconds, saved a receipt covering 77 archive shards, and reused that receipt before opening the title.

A later native scan matched depth-stencil states for 13 more records and blend states for three more, using the pack's original state hashes. The next prelaunch pass resolved all 27,162 queued Metal pipelines in 29.9 seconds. It reused 25,889 cached shader containers and skipped 1,002 pipeline records. The 851 graphics records with missing rasteriser states share five unresolved state hashes.

The launcher now passes the title executable along with the shader archive. Three program IDs found only in the executable supplied the shaders for 15 more pipeline records. That prebuild resolved 27,177 pipelines. It skipped 851 records with unnamed rasterizer states, 126 with unnamed depth-stencil states, eight with missing shader containers, and two with unsupported shader stages. Changing the title executable invalidates the preparation receipt so the new build's embedded shaders are checked before launch.

### Shadow rasterizer coverage

A visible prison replay supplied the depth-bias clamp and slope combinations for the five unnamed rasterizer states. The prebuilder tries those scaled combinations and accepts a candidate only when its complete compact state hashes to the pack's requested state. On the base M4, prelaunch preparation resolved all 28,028 queued records in 31.6 seconds. The 136 skipped records comprised 126 unnamed depth-stencil states, eight missing shaders and two unsupported shader stages. The archive logged 12,675 hits, 15,353 misses and 14,155 additions skipped while the write queue was full.

The next pass tried depth flags on the candidates decoded from the pack's register images, accepting only exact state hashes. It recovered five depth-stencil states and resolved 118 more records. Of the 28,164 pack records, 18 remain skipped. Eight have unnamed depth-stencil states, eight have missing shader containers, and two use unsupported stages.

A follow-up checked stencil masks and face operations that can survive in the stored state after the hardware ignores them. It named the depth-stencil state for seven more records. Preparation resolved five of those and found unnamed blend states for the other two. The M4 resolved all 28,151 queued records in 40.3 seconds. The 13 skipped records comprised one unnamed depth-stencil state, two unnamed blend states, eight missing shader containers and two unsupported stages.

The next preparation resolved all 28,158 queued pipelines in 106.8 seconds. Matching the compact state hashes recovered both disabled blend states and the last stencil state. The recovered stencil pipeline's key matches a pipeline exercised in the visible prison replay. The executable already contained the shaders for four other graphics records. Reading their uncompressed FSSM entries in XDAT recovered those records using the same native translator as the compressed entries.

The separate fresh shader pass translated 25,709 containers and retained 195 refusals, the same refusal count as the earlier clean rebuild. The final pipeline validation used those freshly translated shaders with the existing content-keyed Metal archives. The six unresolved records comprise four compute programs without matching input containers and two graphics pipelines with vertex-fetch helpers whose vertex and pixel containers are also missing from the indexed inputs.

The standard mixVI profile sets `MIX_PREBUILD_PACK_COMPUTE=1` to prepare three more compute pipelines from the pack's own native instructions, register state and FSPX metadata. The Metal archive test recorded three hits and zero misses when the same programs were supplied in different DXBC containers. Set `MIX_PREBUILD_PACK_COMPUTE=0` to compare with the 28,158-record preparation. The fourth compute program uses a wave halt, which MIXVI leaves unresolved. The two graphics pipelines still need their vertex and pixel containers.

A follow-up confirmed that the remaining compute program requests an active wave halt. The two graphics records share the same vertex and pixel code and a separate vertex-fetch helper. Their saved input layouts match the helper's position and color formats and offsets. A search of the local shader archive, title executable and bundled runtime libraries found no matching vertex or pixel container. Preparation still reports all three unresolved records.

The preparation log identifies the graphics records as `Graphics(25457)` and `Graphics(25459)` and the halted compute record as `Compute(2646)`. The launcher verified the same 28,161 resolved records and reused the preparation receipt on the next check.

A body comparison in the shader archive and 17 executable modules scanned 2,238 vertex and 12,114 pixel programs. It found no equal instruction body for either graphics stage, even after allowing different or absent build markers. The compute record's reachable instructions include `s_sethalt 1` at offset `0x60`. That audit left all three records unresolved.

The two graphics records are the only pack records with those exact stage bodies. Both vertex programs call the separate fetch helper, which returns to the vertex program after loading position and color. Reconstructing those records would require handling the call and recovering the compact stage metadata for resource bindings and interpolation. The compute record reaches its halt without a conditional branch. Replacing it with an ordinary dispatch would change its behavior.

Both records use the same pixel program. Its MRT 0 export uses two explicit FP16 packing instructions. A scan of compatible single-target records found 4,708 records with the same format value and a compressed MRT 0 export encoding, including repeated programs. AMD lists separate export formats for FP16, normalized and integer data. [RDNA 2 export instruction](https://www.amd.com/content/dam/amd/en/documents/radeon-tech-docs/instruction-set-architectures/rdna2-shader-instruction-set-architecture.pdf#page=107) · [AMD color export formats](https://www.amd.com/content/dam/amd/en/documents/radeon-tech-docs/programmer-references/CIK_3D_registers_v2.pdf#page=171)

Run `tools/macos/test-wine.sh --release -p mix_gpu --lib packed_fp16 -- --nocapture --test-threads=1` with the native Metal bridge and DXC configured. The fixture translates a synthetic FP16 color export, draws to a 32-bit floating-point render target and checks every pixel, including channel order and round-toward-zero. The same test verifies that an unselected MRT and an unrecognized packing instruction are refused. The shader cache separates translations by export mask.

A local probe translated both shared stages with provisional metadata. The vertex probe substituted position and color inputs for the fetch call and used a descriptor table for its two resource reads. The pixel probe supplied a color signature and interpolation state.

The default-off FP16 build on the base M4 produced 25,709 shader translations and recorded 195 refusals. Wine stopped in the first pass. The retry reused 12,459 entries from the new cache and translated the remaining 13,250 with `RUST_MIN_STACK=8388608` for that invocation. Strict preparation resolved 28,161 of 28,164 pipeline records in 87.8 seconds with zero archive write failures. The next launcher check reused that receipt.

The validated launch rendered the opening arrest scene with faces, hair, clothes, street lighting and subtitles visible in a local capture. Ten five-second windows from +65 to +115 seconds after input initialization ran at 13.5 median FPS (10.3–22.3 FPS), with a median 0.25 ms of pipeline waits per window and 6,786 MiB peak Metal allocation. The logs reported 42 distinct unavailable keys after that sample. The runs reached the opening at different wall times.

The same launch reached the playable prison corridor with character hair, clothing, bars and lighting visible. In the ten five-second windows following that capture, performance ranged from 10.2 to 14.4 FPS with 68.4–75.2 ms of GPU time per frame. Pipeline waits and Metal command errors stayed at zero throughout those windows. Sustained 20–30 FPS and texture consistency along the rest of the route remain to be verified.

### Prepare packed vertex-fetch records

Use the normal `--prepare` command with `MIX_PREBUILD_PACK_GRAPHICS=1`, the documented Metal 4 archive and mesh options, and `MIX_METAL_STRICT_ARCHIVE_WRITES=1`. The option checks the native fetch helper against the saved vertex layout, confirms the caller can use the resulting attributes without the helper's scratch registers, and translates both stages with the saved graphics state. Reproduce the parser checks with `tools/macos/test-wine.sh --release -p mix --features diagnostics --bin mix packed_graphics -- --nocapture --test-threads=1`.

Apple's converter rejected sample-frequency barycentrics for the shared pixel program. The two records use one sample. A device probe measured its default location at `(0.5, 0.5)`, so the fallback evaluates interpolation at that same point and preserves whether it is perspective-correct. The option requires one sample. [Apple's default sample positions](https://developer.apple.com/documentation/metal/mtldevice/getdefaultsamplepositions%3Acount%3A?language=objc)

On the base M4, the strict pass prepared 28,163 of 28,164 records in 68.1 seconds. It saved two Metal 4 pipelines with zero archive write failures or compile fallbacks. A fresh Wine process resolved the same 28,163 records in 49.4 seconds, with 27,190 archive hits, 973 misses and zero additions or write failures. The check without packed graphics had 27,188 hits and the same 973 misses. The remaining record is `Compute(2646)`, whose wave-halt instruction remains unsupported. Gameplay still needs to confirm when these two pipelines are drawn and how they render.

Disassembly of the local `Compute(2646)` container showed a straight-line program that writes a NaN bit pattern, then executes `S_SETHALT 1` before its end instruction. The program unconditionally enters AMD's debugger-resumable halt state. Reaching the ordinary end instruction requires resuming the wave. MIXVI reports this record as unresolved while that behavior lacks a native implementation. [AMD wavefront debugging reference](https://rocm.docs.amd.com/projects/ROCgdb/en/docs-7.14.1/ROCgdb/gdb/doc/gdb/AMD-GPU.html#AMD-GPU-Wavefronts)

### Instrumented opening and prison replay

For a repeatable run, copy your existing local settings and saves into an isolated `MIX_DATA_DIR` for each arm. The fresh profiles in this test stopped at the first-launch legal screens. Their readings were excluded from gameplay comparisons. The copied profile reached the opening dialogue, diner and prison cell in a 400-second run, with the normal shader and pipeline preparation gate enabled.

From +70 to +290 seconds after input initialization, the run averaged 11.94 FPS with a median of 12.80 FPS. The median of the five-second windows' 95th-percentile present intervals was 94.3 ms, and the longest gap was 919.1 ms. Peak sampled Metal allocation was 7,725 MiB. The process RSS peaked at 3,395 MiB, system swap rose from 1,980 to 3,526 MiB, and the log recorded zero Metal command errors.

With per-program timings on, reflection resolve was the most expensive named program family in much of the opening. Its estimated GPU time peaked at 17.75 ms per frame. The DirectStorage workers averaged 36.04 ms per file read and 0.80 ms per inflate request. These figures point to testing read concurrency before adopting a new decompressor. Native Metal telemetry counted up to 183,148 retained placed-view shapes with padding normalization off. The paired run compares the shape count, memory use, frame pacing and scene captures with normalization on.

The bridge now counts each submission once under the lock used by the `stats/frame` reporter. Earlier bridge logs counted several command totals twice, including command buffers, dispatches and barriers. Compare GPU times and present intervals directly across those builds. Use the corrected bridge for command-count comparisons.

### Placed-view metadata on the 16 GB M4

The paired replay used `8f0ca113`, identical isolated profile copies, the same timed controls, and the default inline buffer-copy optimization. Both arms passed prewarm and ended at the 435-second bound. The frame-rate window starts at +145 seconds after input initialization to exclude an offline shader scan that overlapped the earlier control segment.

| Measurement | Padding kept | Padding cleared |
| --- | ---: | ---: |
| Peak retained placed-view shapes | 292,980 | 27,146 |
| Median FPS, +145–350 s | 16.43 | 15.64 |
| Average FPS, +145–350 s | 16.03 | 15.33 |
| Longest present gap, +145–350 s | 261.4 ms | 267.4 ms |
| Peak sampled Metal allocation | 8,013 MiB | 8,021 MiB |
| Peak sampled process RSS | 3,712 MiB | 4,202 MiB |
| System swap, start to peak | 1,812 to 4,133 MiB | 2,180 to 3,345 MiB |
| Metal command errors | 0 | 0 |

Both arms reached the prison cell with the character's hair and clothing visible. The camera angles and dialogue timing differed, so the captures establish scene coverage. Clearing padding reduced the retained shape count by about 91%. The observed process RSS and Metal allocation were higher in that arm. Leave `MIX_VIEW_SHAPE_PADDING=1` as an opt-in pending a longer matched route.

### Narrow indirect clamp barriers

On the base M4, two 335-second runs of `76be3c41` used the same isolated profile copies, input timings, graphics settings, and prelaunch gate. The trial used `MIX_METAL_NARROW_CLAMP_BARRIER=1`. The following measurements cover +145–255 seconds after input initialization, except peak Metal allocation and command errors, which cover the full runs.

| Measurement | Full barrier scope | Buffer-only clamp barrier |
| --- | ---: | ---: |
| Average FPS | 15.03 | 16.26 |
| Median FPS | 14.71 | 15.69 |
| Median GPU time per frame | 67.8 ms | 63.0 ms |
| Median CPU encode time per frame | 15.1 ms | 12.4 ms |
| Longest present gap | 418.0 ms | 205.1 ms |
| Peak sampled Metal allocation | 7,982 MiB | 8,115 MiB |
| Metal command errors | 0 | 0 |

Both runs reached the prison cell with the character, clothing, furnishings and window lighting visible. The timed inputs produced different camera positions and the cutscenes advanced at different rates. Leave the trial opt-in until the gain is repeated with matching scene positions and several alternating runs.

The visible repeat on `da3e6ad5` used four 335-second runs in A/B/A/B order, with 1080p spatial MetalFX, the same recorded inputs and separate copies of the same save. The capture frame numbers bound the +180 to +240 game-second window. The table uses only the timing reports wholly inside that window. Memory peaks cover the entire run.

| Measurement | Default A1 | Buffer-only B1 | Default A2 | Buffer-only B2 |
| --- | ---: | ---: | ---: | ---: |
| Median FPS | 13.97 | 12.74 | 13.72 | 14.37 |
| Median p95 present interval | 82.9 ms | 92.5 ms | 81.8 ms | 79.9 ms |
| Longest present gap | 147.2 ms | 245.6 ms | 180.3 ms | 145.6 ms |
| Median GPU busy time per frame | 71.6 ms | 77.8 ms | 71.8 ms | 69.2 ms |
| Median CPU encode time per frame | 15.4 ms | 17.2 ms | 15.9 ms | 15.5 ms |
| Peak Metal allocation | 8,240 MiB | 8,076 MiB | 8,205 MiB | 8,053 MiB |
| Peak system swap | 3,592 MiB | 4,320 MiB | 3,566 MiB | 4,318 MiB |
| Metal command errors | 0 | 0 | 0 | 0 |

The buffer-only trial was slower in the first pair and faster in the second. The regular wall-clock benchmark also showed a 2.5% difference within the controls' 3.5% spread. Keep the default clamp barrier. At the +210-second close-up, B2 showed a shorter ponytail and about 103 MiB reported evicted. The controls showed a full ponytail and zero reported evictions at that checkpoint. Test the existing named-buffer residency guard in its own comparison to isolate that difference.

### Direct dispatch argument barrier

`MIX_METAL_NARROW_DIRECT_BARRIER=1` is a separate opt-in. It scopes the barrier before a single direct indirect compute dispatch to buffers. The dispatch reads its arguments from title memory. Explicit barriers and the counted or multi-record clamp path retain their existing scopes. Keep `MIX_METAL_NARROW_CLAMP_BARRIER=0` when comparing this switch.

The native Metal producer fixture passed with either setting. It writes an argument record on the GPU, then reads it from a direct indirect dispatch in the same encoder.

Two 210-second Wine 11 opening replays reused prepared receipts covering 28,163 of 28,164 pipelines. With frame generation off, median rendered FPS at +105–165 game seconds was 10.22 → 10.96 and median GPU busy time was 102.1 → 94.9 ms. P95 frame time fell from 153.5 to 138.9 ms, and the longest gap grew from 252.2 to 511.5 ms. Both runs logged zero Metal command errors. Peak process RSS rose from 4,144 to 4,832 MiB, and whole-run driver allocation peaked at 9,543 and 9,645 MiB.

The cut timing diverged after the arrest. At +108 s, both captures show the same subtitle and the trial shows a darker face, torso and arm. The arm and face are visible in a later trial close-up. Keep the full argument barrier in the standard profile.

### Vertex-buffer relocation after deduplication

The interrupted bank control with the decoder diagnostics reported six rejected commands during render encoding and two discarded GPU command buffers. It was stopped at 337 seconds before reaching the bank or exercising buffer restores. The first rejected command had kind 6,880 and a declared length of 31,670 words, well outside the stream format. Five subsequent failures shared the same word offset and malformed header fields.

When the encoder omitted redundant vertex bindings, the recorder still added title-address fixups using their original slots. If it omitted the entire binding command, the fixup could land on the next draw's header. Fixups now use the locations of the bindings actually emitted. Deduplication also includes the title address and length, because two virtual ranges sharing a buffer during recording can resolve to different buffers at submission.

Run `sh tools/macos/test-wine.sh -p mix_gpu --lib metal::stream::tests -- --nocapture --test-threads=1` with the native bridge configured. The old recorder failed the regression that remaps a vertex buffer after a skipped bind and overwrote the next draw's command header. The fixed recorder passed the complete stream and render-state suites. The native Metal input-layout fixture remapped the buffer, skipped the redundant bind, rendered both triangles and verified all 4,096 target pixels under Wine 11 and Rosetta 2.

The corrected 535-second visible replay used Wine 11 under Rosetta 2, the same starting profile and input, spatial MetalFX at 1920×1080, and frame generation. The normal launcher validated 28,163 of 28,164 pipeline records with zero archive write failures. Both faces and hair appeared in the arrest capture, and the prison window shot showed the character's hair, shoulders, clothing and furnishings. The replay ended at its time bound with zero rejected streams and zero GPU command-buffer errors. Frame generation completed 6,613 extra presents.

| Game-clock window | Median rendered FPS | P95 present interval | P99 present interval | Longest gap | Median GPU busy | Median CPU encode |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Opening, +60–95 s | 14.00 | 104.7 ms | 146.6 ms | 239.1 ms | 65.1 ms | 12.8 ms |
| Arrest, +105–165 s | 11.33 | 165.4 ms | 283.8 ms | 411.9 ms | 88.8 ms | 16.1 ms |
| Prison transition, +355–370 s | 8.16 | 271.2 ms | 401.7 ms | 401.7 ms | 92.8 ms | 19.4 ms |
| Prison cell, +440–475 s | 11.95 | 105.0 ms | 129.2 ms | 160.7 ms | 82.6 ms | 9.8 ms |

Peak title Metal allocation was 8,509 MiB, peak process RSS was 3,979 MiB, and system swap rose from 3,861 to 9,469 MiB. The arrest and prison screenshots establish that those shots rendered on the corrected build. Stable 15 rendered FPS, consistent materials across other cuts and the bank flashback remain open. The ordered residency comparison restarted on this build after the replay passed.

### Compute arguments after an indirect dispatch

An indirect compute dispatch changed the Metal argument buffer offset without updating the cached offset and length. When a later direct dispatch repeated its earlier bytes, the encoder could keep reading the indirect dispatch's arguments. The bridge now uses one binding path for ordinary, uncounted indirect and clamped indirect compute dispatches.

Run `sh tools/macos/test-wine.sh -p mix_gpu --lib indirect_dispatches_run_their_clamped_records_up_to_the_count -- --nocapture --test-threads=1` with the native bridge and DXC configured. Use `MIX_METAL_DIRECT_INDIRECT_COMPUTE=1` and `MIX_METAL_CLAMP_RESTART=0` to exercise both sequences in the same compute encoder. On the base M4 under Wine 11 and Rosetta 2, the old bridge returned `[1, 4]` for the uncounted sequence and `[1, 7]` for the clamped sequence. The fixed bridge returned the expected `[2, 3]` and `[2, 6]` and passed the parallel encode check. The subsequent 535-second visible replay used Wine 11 under Rosetta 2, identical recorded inputs and starting profile, spatial MetalFX from 1280×720 to 1920×1080, frame generation enabled, and the read-only decoded cache. The normal launcher validated 28,163 of 28,164 pipelines with zero archive write failures. The replay reached the prison cell and finished at the time bound with zero rejected Metal streams and zero GPU command-buffer errors. Frame generation completed 6,363 extra presents.

| Game-clock window | Median rendered FPS | P95 present interval | P99 present interval | Longest gap |
| --- | ---: | ---: | ---: | ---: |
| Opening, +60–95 s | 14.40 | 101.2 ms | 195.3 ms | 296.4 ms |
| Arrest, +105–165 s | 10.55 | 219.9 ms | 354.1 ms | 502.1 ms |
| Prison transition, +355–370 s | 9.73 | 210.1 ms | 229.3 ms | 229.3 ms |
| Prison cell, +440–475 s | 11.66 | 131.9 ms | 189.5 ms | 228.3 ms |

Peak Metal allocation was 8,384 MiB and peak process RSS was 3,262 MiB. System swap rose from 3,842 to 8,972 MiB. At +110 game seconds the woman's skin appeared black in a native arrest capture. Facial detail appeared in the next close-up at +112 seconds, and the compile HUD read idle in both captures. The +475-second cell capture showed the character's hair, uniform shoulders and nearby furnishings. The compute fix passes the native reproduction, and consistent character materials and stable 15 rendered FPS remain open.

### Unused clamp scratch for indirect compute

Set `MIX_METAL_SKIP_UNUSED_CLAMP_SCRATCH=1` to skip clamp scratch for a single uncounted indirect compute record that reads its arguments directly from the title's buffer. The bridge uses the same test when sizing scratch, assembling clamp batches and encoding the dispatch. Counted and multi-record paths still allocate scratch. Changing this switch reuses the prepared shader and pipeline receipt.

Run the native Metal indirect compute fixture above in separate processes with the switch set to `0` and `1`. The ordinary dispatch warmed 1 MiB of argument storage. The subsequent uncounted indirect dispatch used 2 MiB of pooled scratch with the switch off and 1 MiB with it on. GPU readbacks matched in both modes, including the mixed counted dispatches and four parallel encoders.

The two visible 235-second opening replays used the same bridge, starting save, recorded route, and decoded cache. Both used Wine 11 under Rosetta 2, 1280×720 spatial MetalFX input, 1920×1080 output, and frame generation enabled. The control validated 28,163 of 28,164 pipelines with zero archive write failures. The trial reused that receipt. Both finished at the time bound with zero rejected streams and zero GPU command-buffer errors.

| Game-clock window | Median rendered FPS, control → trial | P95 present interval | P99 present interval | Longest gap |
| --- | ---: | ---: | ---: | ---: |
| Opening, +60–95 s | 14.23 → 13.78 | 100.5 → 116.6 ms | 188.1 → 167.6 ms | 404.8 → 265.0 ms |
| Arrest, +105–165 s | 11.33 → 11.44 | 148.0 → 154.6 ms | 224.2 → 236.4 ms | 303.1 → 365.6 ms |

The arrest ran roughly 1,150 direct indirect compute records per rendered frame and logged zero compute clamp batches in either run. Median pooled scratch in that window fell from 85 to 77 MiB, with a 92 MiB peak in both arms. Whole-run peak Metal allocation was 7,348 MiB in both arms, peak process RSS went from 4,201 to 3,995 MiB, and peak system swap went from 7,721 to 7,917 MiB. The switch stays opt-in.

Both +110-second native captures show facial detail in the same arrest dialogue. Later captures advanced through the shots at different speeds. This comparison covers the opening.

### Streamed texture descriptor refresh

Set `MIX_LARP_BATCH_TEXTURE_REQUEUES=1` with `MIX_LARP_MIPS_LINGER=1` to mark the views of a drain's replaced textures in batches. The views keep their previous backing until the normal descriptor sync binds the replacement. The launcher reuses the prepared shader and pipeline receipt when this setting changes.

Run `sh tools/macos/test-wine.sh -p mix_gpu --lib batched_texture_refresh_keeps_the_entries_until_sync -- --nocapture --test-threads=1` with the native bridge configured. The Metal fixture marked the same 12,032 views in both modes, preserved each native entry until sync, and successfully rebound a marked slot. Timings were 10.70–11.89 ms for individual scans and 2.06–2.77 ms for batches.

Both 535-second visible runs used the same Wine 11 and Rosetta 2 runtime, Metal bridge, starting save, input route, read-only decoded store, 1280×720 spatial MetalFX input, 1920×1080 output and active frame generation. Strict preparation validated 28,163 of 28,164 pipeline records with zero archive write failures, and the trial reused the receipt. Both finished at their time bounds with zero Metal command-buffer errors or rejected streams.

| Game-clock window | Median rendered FPS, control → trial | P95 present interval | P99 present interval | Longest gap |
| --- | ---: | ---: | ---: | ---: |
| Opening, +60–95 s | 13.94 → 14.78 | 121.6 → 104.1 ms | 177.8 → 176.8 ms | 302.1 → 211.2 ms |
| Arrest, +105–165 s | 11.02 → 11.44 | 200.9 → 140.9 ms | 314.0 → 264.6 ms | 593.1 → 430.7 ms |
| Prison transition, +355–370 s | 8.11 → 8.34 | 358.1 → 513.0 ms | 484.8 → 1,442.7 ms | 484.8 → 1,442.7 ms |
| Cell, +440–475 s | 12.15 → 12.59 | 102.6 → 143.9 ms | 168.8 → 181.3 ms | 183.9 → 217.1 ms |

Median texture-retirement time per complete five-second report fell from 109.25 to 18.52 ms in the opening and from 154.45 to 60.37 ms in the arrest. The arrest reports marked 1,764 and 1,756 views. The whole-run maximum for one retirement operation fell from 194.98 to 66.88 ms. The longest trial stall in the prison transition included 1,446.9 ms between present requests and 54.2 ms from request to presentation.

Peak title Metal allocation was 8,401 → 7,993 MiB, peak process RSS was 3,999 → 4,190 MiB, and peak system swap was 9,009 → 8,912 MiB. Both runs showed the characters' faces in the sampled arrest dialogue and rendered the hair, uniform, and furnishings in the cell. Keep batching opt-in while checking the transition and bank on matched repeats.

### Same-asset texture handoffs in the arrest

Set `MIX_LARP_KEEP_SAME_TEXTURE_HANDOFF=1` to keep the previous view in a read-only 2D slot during a handoff to a deferred streaming handle for the same file-backed texture. The bridge checks the asset identity, sample format and channel mapping. It retries the replacement through the normal descriptor sync. Changing the option can reuse the prepared shader and pipeline receipt.

Run `MIX_LARP_MIPS=1 MIX_LARP_DRAIN_MS=0 MIX_METAL_KEEP_STALE=1 MIX_GHOST_FIX=1 sh tools/macos/test-wine.sh -p mix_gpu --lib streamed_handoff_keeps_only_the_same_file_texture_until_ready -- --nocapture --test-threads=1` with the native Metal bridge configured. Run it twice with the handoff switch at `0` and `1`. Both modes passed on the base M4 with Wine 11 and Rosetta 2. The trial preserved the previous view after the old handle was released and finished rebinding to the new uploaded texture. The unrelated asset and changed channel mapping cleared the old view in both modes.

The two 245-second visible diagnostics used the same Metal bridge build, Wine 11 under Rosetta 2, 720p spatial MetalFX input, 1080p output, frame generation enabled, and matching starting saves and inputs. Both used the packed profile covering 28,163 of 28,164 records with zero archive write failures. Texture descriptor batching was off. During the same arrest dialogue, the control lost 17 bindings across 15 distinct slots in 29 matched material records as the woman's skin went black. The trial lost none in the sampled pair. Five bindings across four slots kept the previous native view after the title selected a new streaming handle, and the face, arms and torso remained visible. The compile HUD read idle throughout these captures.

| Game-clock window | Median rendered FPS, control → trial | P95 present interval | P99 present interval | Longest gap |
| --- | ---: | ---: | ---: | ---: |
| Opening, +60–95 s | 14.19 → 14.09 | 129.5 → 131.6 ms | 160.2 → 189.4 ms | 175.2 → 307.5 ms |
| Arrest, +105–165 s | 11.22 → 10.13 | 155.7 → 249.0 ms | 240.7 → 326.2 ms | 316.0 → 449.9 ms |

Whole-run peak Metal allocation was 8,321 → 8,258 MiB, peak process RSS was 3,037 → 3,841 MiB, and peak system swap was 7,735 → 8,378 MiB. System swap started at 3,755 and 4,122 MiB respectively. Both runs completed at their bounds with zero GPU command-buffer errors. The option stays off by default. Repeat without the material trace to measure pacing and check other opening cuts, prison and bank.


### Open water needs the reflection resolve

On a Mac under 24 GB the launcher used to leave out the reflection resolve (`CS_RaytracingResolve_*`) together with the screen probes' ray activation and the shadow rays, with `MIX_RAY_SKIP=resolve,activate,shadow`. Without the resolve, the open sea is not drawn in the mission after the boat cutscene. Water shows only along the coasts. With the resolve running again, the sea is drawn. The launcher now leaves out only `activate,shadow` on these Macs, as it does on Macs with 32 GB or more. The mixVI profile still runs every pass (`MIX_RAY_SKIP=0`).

The runs used a MacBook Pro with an M1 Pro (Apple7 GPU family, no ray-tracing hardware) and 16 GB, macOS 27.2.1, D3DMetal from Game Porting Toolkit 4.0 beta 4, and title build Series 1.0.2.1. mixLauncher started the native Metal mixVI profile as Series S, with title output at 1280×720, MetalFX spatial upscaling to 1920×1080, frame generation off, and warm shader and pipeline caches. The override box held `MIX_BVH_BUILDER=0`, `MIX_ALPHA_LIGHT=0`, `MIX_AMBIENT=estimate` and `MIX_RENDER_SCALE=0.6667` (an 853×480 scene), plus the `MIX_RAY_SKIP` value in the table. Both runs loaded the autosave at the start of the mission and played it. The source was `fccfd77` with four local diagnostic commits that stay off in normal play. The launcher block this change touches is the same on `dev`.

| `MIX_RAY_SKIP` | Open sea | Gameplay | Median rendered FPS | P10 FPS | Median GPU time | Peak Metal device memory |
| --- | --- | ---: | ---: | ---: | ---: | ---: |
| `resolve,activate,shadow` | Not drawn, water only along the coasts | 5.8 min | 9.9 | 8.4 | 96 ms | 6.91 GiB |
| `activate,shadow` | Drawn | 7.6 min | 9.6 | 8.7 | 101 ms | 6.96 GiB |

FPS and GPU time are medians of the 5-second `metal frame summary` windows with more than 20 ms of GPU time, which leaves out menus and loading screens. The difference is within run-to-run variation on this Mac. Neither run reported a GPU error.

A local trace of the texture copy-back (`MIX_TEXTURE_BACK`, not part of this change) ruled out the water simulation in the first run. About two minutes into the mission its compute programs started. From then until the run ended four minutes later, they wrote all four copied-back textures in every 5-second window, through views the copy-back follows, and the copies reached title memory. `MIX_STREAM_WATCH=5` showed no streaming request left waiting for more than a few seconds after the mission loaded. Two earlier runs with `resolve` left out, on 13 and 14 December, showed the same missing sea.
