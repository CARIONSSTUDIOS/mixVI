# Performance on the base M4

The first target is a stable 15 rendered FPS with timely texture loading and no motion ghosting. Once the same visible replays meet those conditions, the next target is 20 rendered FPS. [Current issues](current-issues.md) · [Benchmark setup](reproduce-mixvi.md)

Sharing retained texture staging reduced copy traffic from 57,021 MiB to 0 MiB at the log's resolution across two opening-to-prison runs. The shared run used 421 MiB less peak CPU texture staging, and its prison-cell median fell from 13.19 to 12.02 rendered FPS. The switch remains opt-in. [Staging and pacing comparison](reproduce-mixvi.md#shared-staging-with-ready-queue-reuse)

A separate concurrent texture-view lookup trial reached 13.10 rendered FPS in the prison cell, down from 13.50 in its control. Both diner close-ups reproduced the dark phone display. The standard lookup remains in the launcher. [Texture-view replay measurements](reproduce-mixvi.md#concurrent-streamed-texture-view-lookups)

Moving resource cleanup off the present thread reduced bank p95 from 277.9 to 203.6 ms in a paired replay. The longest bank gap rose from 1.03 to 1.27 seconds, and the prison cell slowed from 12.95 to 10.55 median rendered FPS. The two runs advanced through the teller interaction differently. Background cleanup remains opt-in. [Bank cleanup comparison](reproduce-mixvi.md#background-resource-cleanup-comparison)

When the bank replay came under memory pressure, checking descriptor slots only for buffers eligible for eviction cut the median scan from 55.6 to 26.6 ms across 25 paired sweeps. The candidate-only replay reached 11.33 median rendered FPS at the teller with a 122.0 ms p95 present interval. The switch remains opt-in pending a full-scan control. [Residency scan comparison](reproduce-mixvi.md#candidate-only-buffer-residency-scan)

In two visible prison replays, batching deferred descriptor cleanup reduced the longest cleanup from 61.44 to 22.73 ms. The trial recorded a 670 ms transition gap and four discarded Metal command buffers. Batching remains opt-in. [Descriptor cleanup comparison](reproduce-mixvi.md#deferred-descriptor-cleanup)

Batching streamed texture refreshes cut the slowest retirement operation from 195.0 to 66.9 ms and improved the opening and arrest frame intervals. The prison transition still had a 1.44-second present gap, so the switch remains opt-in. [Streamed texture refresh comparison](reproduce-mixvi.md#streamed-texture-descriptor-refresh)

With frame generation active, faster decoded-cache verification cut opening checksum time from 368.5 to 88.4 µs per hit. The prison transition ran faster in the trial, and GPU time in the cell rose from 153.2 to 241.1 ms. The switch remains opt-in. [Decoded-cache comparison](reproduce-mixvi.md#decoded-cache-checksum)

An opt-in texture handoff kept the character's skin visible in the arrest dialogue where the control lost 15 native texture slots. The paired diagnostic recorded worse arrest pacing with the option on. [Texture handoff comparison](reproduce-mixvi.md#same-asset-texture-handoffs-in-the-arrest)

Vertex-buffer relocation now patches only the bindings the command stream emits. The old recorder could overwrite a draw header after skipping redundant bindings. The corrected 535-second replay reached the prison cell with zero rejected streams and zero GPU command-buffer errors. The cell window ran at 11.95 median rendered FPS with a 105.0 ms p95. [Vertex-buffer verification](reproduce-mixvi.md#vertex-buffer-relocation-after-deduplication)

The bridge now keeps the compute argument cache current across direct and indirect dispatches. A native Metal readback confirmed that both indirect paths and the direct dispatch that follows them receive the correct arguments. A subsequent visible replay reached the prison cell with zero rejected streams or GPU errors. It reproduced intermittent black skin in the arrest with the compile HUD idle. [Compute argument verification](reproduce-mixvi.md#compute-arguments-after-an-indirect-dispatch)

Skipping unused clamp scratch reduced the median pooled Metal scratch in the arrest from 85 to 77 MiB. Peak Metal allocation was 7,348 MiB in both runs, and arrest p95 rose from 148.0 to 154.6 ms. The switch remains opt-in. [Clamp scratch comparison](reproduce-mixvi.md#unused-clamp-scratch-for-indirect-compute)

The corrected 1,190-second bank control also finished with zero rejected streams and zero GPU command-buffer errors. It measured 12.52 median rendered FPS at the teller. The wider bank window had a 1,124 ms gap, and the counter and clothing highlights still clipped. [Bank control and reproduction](reproduce-mixvi.md#bank-control-after-the-vertex-relocation-fix)

The ordered-residency trial reached the prison office after the flashback with zero GPU errors. It measured 8.88 median rendered FPS over the bank window, compared with 11.64 in the control. The two runs advanced through the teller interaction differently. Ordered restores remain opt-in. [Ordered residency replay](reproduce-mixvi.md#ordered-residency-replay)

The local NeonFrames page-table trial reached 13.33 median rendered FPS during one prison camera pan. It crashed in the opening during the repeat with the same read-only disk cache in both arms. The trial was removed from the active build. [NeonFrames comparison](reproduce-mixvi.md#neonframes-comparison)

The Metal command-stream cleanup raised the prison cell replay from 12.12 to 13.00 median rendered FPS with the same executable. The p95 frame interval rose from 104.2 to 140.7 ms. The opening arrest scene remained near 11 FPS and still showed a dark face. The switch stays off by default. [Command-stream comparison](reproduce-mixvi.md#state-only-barrier-trial)

The opt-in texture deadline check reduced the peak five-second staging copy volume from 9,724 to 1,345 MiB. In the same-executable comparison, the prison transition's p95 frame interval fell from 534.6 to 179.2 ms. The cell still ran at 11.36 rendered FPS. [Texture deadline replay](reproduce-mixvi.md#texture-staging-after-the-frame-deadline)

Bounding each texture drain to 1,024 ready changes shortened the first prison transition's p95 frame interval from 291.4 to 243.5 ms. The cell ran slower, and the arrest capture showed black skin. The frame trace identified repeated CPU staging copies during the transition even with the bound enabled. [Texture-drain comparison](reproduce-mixvi.md#bounded-texture-drains-at-the-prison-transition)

Reusing the ready texture queue dropped arrest rescans from 2.28 million entries to 41,890 and reduced sampled peak CPU texture staging at the prison transition from 3,445 to 2,512 MiB. Cell median rendered FPS rose from 12.18 to 13.82. The opening slowed and the longest whole-run stall grew, so the switch is opt-in. [Texture queue comparison](reproduce-mixvi.md#reuse-the-ready-texture-upload-queue)

Texture-streaming diagnostics traced 17 of 19 staging peaks of at least 10 ms to a single fresh Metal buffer. The worst acquisition took 26.53 ms in the opening-to-prison replay. The dirty-row fix is active, and late appearance and long frame gaps still occur. [Texture replay](reproduce-mixvi.md#metal-staging-acquisitions-in-the-opening-and-prison)

An opt-in trial kept free staging buffers available during uploads. Across two visible prison replays, slow acquisition reports fell from 19 to 7 and the longest acquisition fell from 44.98 to 31.74 ms. The trial reproduced black skin in the arrest and recorded a longer frame gap during the prison transition. [Staging reuse comparison](reproduce-mixvi.md#metal-staging-acquisitions-in-the-opening-and-prison)

An opt-in texture staging fix preserves coarser mip pixels when a finer read arrives during an unfinished upload. Native Metal readback verified all three levels. The visible trial used the fix on 13 reads, and black faces still appeared in the arrest. [Staging verification](reproduce-mixvi.md#finer-reads-during-a-pending-upload)

The macbox-gdk comparison added thread-safe Metal clock initialization and faster dirty-row bounds. A combined replay also exercised three opt-in changes for rectangle retries, idle DirectStorage scratch and periodic cleanup. The replay reached the teller, where lighting still clipped and the measured window ran at 9.86 median rendered FPS. [Upstream comparison and replay](reproduce-mixvi.md#srt54558-macbox-gdk-combined-replay)

On Wine 11 under Rosetta 2, opt-in texture upload priority restored the affected skin in three earlier opening replays at 1080p spatial MetalFX. A later replay with frame generation enabled advanced 151 uploads and showed faces in the arrest. It also recorded a 906.5 ms frame gap and two discarded Metal command buffers. The switch remains opt-in. [Opening replays](reproduce-mixvi.md#material-priority-with-frame-generation)

A separate opt-in shared-staging run reached the teller with zero logged Metal command errors through that checkpoint. It measured 12.63 median rendered FPS in the prison cell and 9.70 across the bank sequence. Long transition stalls, high swap and clipped bank highlights remain. [Shared-staging replay](reproduce-mixvi.md#wine-11-repeat-through-the-prison)

In a longer Wine 11 comparison, moving completed whole texture reads directly into upload staging improved prison-cell throughput from 10.69 to 13.02 rendered FPS. The same trial had worse frame pacing at the teller and used more CPU staging at the prison checkpoint. Both runs reproduced the clipped bank highlights. The switch stays opt-in. [Whole-read replay](reproduce-mixvi.md#whole-texture-reads-through-the-bank)

An opt-in DirectStorage checksum reduced decoded-cache verification from 301 to 79 µs per hit in the visible opening. Both runs reached the arrest close-up with zero Metal command errors. The measured frame rates were 10.68 and 11.13 rendered FPS in this pair. [Checksum replay](reproduce-mixvi.md#decoded-cache-checksum)

The texture detiling scheduling trial shortened the arrest scene's frame gaps, then nearly quadrupled the longest gap later in the opening. MIXVI retains the existing worker scheduling. [Texture worker comparison](reproduce-mixvi.md#texture-detiling-worker-scheduling)

The 10 December clean rebuild passed the native Metal tests and rendered the opening arrest scene through MetalFX at 1080p. The opening sample ran at 13.5 median FPS. The prelaunch pass using the shader archive and the title executable resolved 27,177 of 28,164 pipeline records. [Rebuild results](reproduce-mixvi.md#clean-rebuild-of-10-december-2026)

The standard native Metal profile on the base M4 running macOS 26 or later prepares 28,163 of 28,164 pipeline records and requires confirmation that the archives saved. This includes two packed graphics and three packed compute pipelines reconstructed from the pack's code and metadata. The remaining record uses a compute wave halt. The measured warm pass took 27.8 seconds, and gameplay reused its receipt. [Preparation results](reproduce-mixvi.md#metal-4-pipeline-preparation)

Metal preparation reports archive writes separately from pipeline resolution. A strict retry reused the first pass's archives and prepared 28,163 of 28,164 records in 29.9 seconds with zero failed writes, skips or drops. Set `MIX_METAL_STRICT_ARCHIVE_WRITES=1` and `MIX_PREWARM_RETRY_ARCHIVE=1` to allow one repeat if the first pass omits the write report. The loading screen retains the unresolved record on cache reuse. [Archive verification](reproduce-mixvi.md#metal-archive-serialization)

On other Metal 4 configurations, set `MIX_PREBUILD_PACK_GRAPHICS=1` to try the two reconstructed single-sample graphics pipelines with packed vertex fetch. [Packed graphics preparation](reproduce-mixvi.md#prepare-packed-vertex-fetch-records)

The opt-in DirectStorage worker handles now close when the title releases their file. All 35 DirectStorage tests passed under Wine and Rosetta 2. A fresh shader pass and strict Metal pipeline validation preserved the opening priorities at 1080p spatial MetalFX. [DirectStorage verification](reproduce-mixvi.md#directstorage-worker-handles)

The standard profile uses spatial MetalFX at 1920×1080. When optical-flow frame generation is enabled, it evaluates frame pairs at every native frame rate. Motion-confidence checks protect cuts, fast pans and pixels that already match in both real frames. [Frame generation verification](reproduce-mixvi.md#optical-flow-motion-check)

The paired capture switch can save an interpolated image and its native follow-up while frame generation stays on. In an open-world replay, it isolated the breakup of a moving shadow and the curb to the interpolated image. [Capture instructions and measurements](reproduce-mixvi.md#compare-native-and-interpolated-frames)

Opening newer archive shards first shortened a mixed-cache prebuild from 148 to 90 seconds on the base M4. The launcher uses that order during preparation. Gameplay keeps number order after the newest-first trial hit a 3.2-second stall. [Archive ordering replay](reproduce-mixvi.md#pipeline-archive-order-after-a-rebuild)

The launcher restores learned pipeline priorities on APFS and exFAT when preparing a cache for the same title and console profile. In the earlier opening replay, this eliminated eight missed draw deadlines for head, skin, and eye pipelines. Both characters' faces were visible in the arrest close-up. [Opening character replay](reproduce-mixvi.md#opening-character-pipeline-readiness)

An opt-in preparation change uses the title's shader hashes to match 63 more of the saved opening pipeline keys. Strict Metal preparation passed with zero archive write failures. Its effect on frame pacing and faces still needs a visible replay. [Preparation comparison](reproduce-mixvi.md#match-prepared-pipelines-to-title-shader-hashes)

The recorded bank replay reached the teller and returned to the prison office with zero Metal command errors. A matched follow-up at the teller ran at 10.4 median FPS with severe overexposure. The residency trial recorded fewer evictions and longer stalls, so it remains opt-in. [Bank residency comparison](reproduce-mixvi.md#live-view-heap-residency-comparison)

The longer replay with frame generation and the texture deadline reached the bank teller at 3.58 median rendered FPS over the bank window. It finished at the time bound with zero Metal command errors and 9,902 MiB peak system swap. A profiling retry measured 7.38 median rendered FPS at the teller and identified mesh and deferred material draws as the most expensive measured program family. The counter and clothing highlights still clip. [Bank replay](reproduce-mixvi.md#bank-replay-with-frame-generation-and-the-upload-deadline) · [GPU profiling](reproduce-mixvi.md#gpu-time-per-pipeline)

In one paired M4 bank replay, batching idle-wrap descriptor checks shortened the longest eviction from 312 to 68 ms. Median rendered FPS rose from 5.72 to 12.05, and the teller highlights still clipped. The switch remains opt-in while the comparison is repeated. [Residency comparison](reproduce-mixvi.md#batched-idle-wrap-descriptor-checks)

An opt-in sparse descriptor lookup reduced the M4 fixture's candidate check from about 5.4 ms to 0.08 ms with the same 128 live buffers protected. The gameplay effect still needs a visible comparison. [Residency fixtures](reproduce-mixvi.md#batched-idle-wrap-descriptor-checks)

The default Mac profile keeps four lighting shader updates and leaves the shader-bin offset update opt-in. Two visible prison replays with that profile measured 14.35 and 14.31 median FPS, with the brighter uniform and bunk detail visible. The longer replay reached the teller with zero Metal command errors and measured 11.27 median FPS from the prison office to the bank. Dark dayroom faces and clipped bank highlights remain. [Lighting replay](reproduce-mixvi.md#lighting-replay-after-the-five-shader-updates)

The texture streamer releases CPU-side staging bytes when it skips a change permanently. Uploads deferred by the frame budget keep their bytes for the next drain. The mip extent trial reduced replacement textures and peak CPU staging. Median FPS fell from 14.18 to 13.68 from the prison cell to the corridor, and the longest gap grew from 169 to 286 ms. The switch remains opt-in. [Texture streaming verification](reproduce-mixvi.md#check-texture-staging-memory) · [Visible comparison](reproduce-mixvi.md#streamed-mip-extent-comparison)

A separate texture-queue trial reached 15.67 median FPS through the prison cell and corridor and 11.63 at the bank teller. The cell capture showed fuller hair, and bank highlights still clipped. The switch remains opt-in because the diner and bank transition had longer stalls. The preparation window now shows the full pack's resolved and unresolved counts, including on receipt reuse. [Queue replay](reproduce-mixvi.md#texture-queue-comparison-through-the-bank)

With cold reap enabled and the diagnostic span override removed, a full replay reached the teller with zero Metal command errors. It showed hair and shoulders in prison at 13.99 median rendered FPS and ran at 12.00 FPS in the teller window. The bank highlights still clipped in two captures. [Residency replay](reproduce-mixvi.md#cold-reap-without-the-span-override)

A draft split the Metal compute work onto a second queue. The standard queue rendered the diner at 12.57 median FPS and kept the uniforms lit in the prison corridor. The draft dropped to 8.49 FPS in the diner and darkened the characters in the corridor, so the standard queue continues to ship. Both runs reached the bank teller, where clipped highlights remain. [Compute queue comparison](reproduce-mixvi.md#separate-metal-compute-queue-comparison)

An opt-in staging change shares retained texture bytes with the upload. The visible diner trial eliminated copies when taking those snapshots and recorded shorter frame intervals, with slightly higher process RSS and different camera angles. [Staging replay](reproduce-mixvi.md#retained-staging-at-the-diner-transition)

An opt-in ray intersection change skips unused calculations and matched every result in the native Metal test. Gameplay verification is pending. [Ray intersection verification](reproduce-mixvi.md#ray-intersection-branches-on-native-metal)

The target is 20–30 rendered FPS with consistent textures and frame pacing on a 16 GB M4. The 7 December opening replay reached 27.2 median FPS and 22.3 low-5% FPS after removing Rosetta's per-instruction exceptions from the hot clear loops. That replay covers the opening only. [Replay notes](../WHATS-NEW.md#the-exception-load-7-december-2026)

Physical-page reads preserve any pending GPU waits when one of the requested pages is unknown. The regression reproduced on the earlier runtime and passed with the fix in the Wine 11 suite. [Validation](reproduce-mixvi.md#physical-page-waits)

## Streaming baseline (6 December 2026)

Measured on a 16 GB M4 with a build made from scratch (every shader, pipeline and texture cache rebuilt), over the 250-second opening route from the arrest, against the same route before the larp port:

| | Before | This build |
| --- | ---: | ---: |
| Peak Metal allocation | 12,002 MiB | 6,595 MiB |
| Swap, start to peak | 736 to 2,249 MiB | 544 to 544 MiB |
| App memory | 14.3 GB | 10.1 to 11.3 GB |
| FPS | 7.6 to 15.2 | 11.2 to 15.3 |
| Longest frame gap | 900 ms | 548 ms |

Neither run had a GPU error or an out-of-memory error. Characters' hair rendered in every capture, including the car-stealing scene where it used to vanish.

Open problems:

- **The game can hang with larp's stream pager.** One bank-route run stopped making progress at about +175 s, and the game's own watchdog ended it.
- **The phone screen is not confirmed yet.** Neither test route reached the phone scene with this build.
- **The render limit varies by scene.** This older opening replay reached about 11 to 15 FPS. The later exception fix improved its measured opening route.
- **larp's hardware ray tracing is not ported.** mixVI keeps its own BVH path.
- **larp's 13 lighting programs are off by default.** An earlier build with them lit dark rooms but lost hair and the phone screen. See [the notes](reproduce-mixvi.md#larps-lights-and-shadows).
