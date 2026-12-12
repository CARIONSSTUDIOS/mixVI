# Credits

- Marvisak and the [VIctory contributors](https://github.com/Marvisak/VIctory) developed the original runtime.
- pragyaangaur and the [VIctory for macOS contributors](https://github.com/pragyaangaur/VIctory-macOS) developed the macOS port. The work also draws on [Halfwave](https://github.com/halfwave50/VIctory-macOS-halfwave50), [0xjohnnydev's fork](https://github.com/0xjohnnydev/VIctory-macOS-halfwave50), and ViMac for Apple Silicon and native Metal work.
- larp contributors developed the streamed-texture handles, stream pager, shader lane pairs, rain fix, and DirectStorage store incorporated from the GIMZZY build of 5 December 2026. The upstream code is GPL-3.0-or-later.
- sahib453 and the [WinMac contributors](https://github.com/sahib453/WinMac) developed the placed-view padding fix that MIXVI uses to deduplicate descriptor shapes. [Upstream change](https://github.com/sahib453/WinMac/commit/e405bf250e9b1801ea945bec1f7d2eec72934ee9)
- Horia73 and the [macbox-gdk contributors](https://github.com/srt54558/macbox-gdk) contributed Metal fixes including deferred creation of writable depth copies. [Upstream change](https://github.com/srt54558/macbox-gdk/commit/2df13f8b1e9e3b2cfdd60f51da5678ef0ed98907)
- DaMa02 contributed the once-only Metal clock and dirty-row bounds. dankotatml contributed the lazy rectangle-pipeline retry. The srt54558 fork contributed the idle DirectStorage scratch policy and the periodic sweep staggering. [Clock](https://github.com/srt54558/macbox-gdk/pull/169) · [Dirty rows](https://github.com/srt54558/macbox-gdk/pull/150) · [Rectangle retry](https://github.com/srt54558/macbox-gdk/pull/105) · [Scratch](https://github.com/srt54558/macbox-gdk/commit/f0118a94) · [Sweeps](https://github.com/srt54558/macbox-gdk/commit/93de3b79)
- Ahmet Dedeler contributed the progress-based GPU wait after an error that MIXVI adapts for its shared event and completion callbacks. [Upstream recovery fix](https://github.com/srt54558/macbox-gdk/pull/113)
- DaMa02 fixed the physical-page read path so that a request with an unknown page keeps the GPU waits for the valid pages. [Upstream fix](https://github.com/srt54558/macbox-gdk/pull/195)
- DaMa02 contributed the residency restore ordering fix adapted to the MIXVI backing table. [Upstream fix](https://github.com/srt54558/macbox-gdk/pull/204)
- lukaskraic's trimmed-array detiling test inspired MIXVI's streamed-array upload and Metal readback test. [Upstream test](https://github.com/srt54558/macbox-gdk/pull/186)
- Stefa008 fixed retained CPU staging memory in the texture streamer and added separate reporting for loaded and streamed handles (PR #132).
- potatobeyonddefeat contributed newest-first Metal archive loading (PR #152).
- lilshit123 contributed the opt-in shader NaN handling for native Metal (PR #134).
- froziiik contributed the MetalFX frame-generation experiment (`46db9f55`) and its rollback after startup faults and gameplay hangs (`dd7dd8b0`).
- The broader VIctory work includes contributions from hyphennn, Belobug, DexNom, myokex, avatarmanz, 64bitMango, darkworldhm, trustno1-coder, and paveledits (ScarlettMac).
- CodeWeavers and the Wine contributors maintain the CrossOver Wine source used by setup. The Wine 12 trial carries CodeWeavers’ Unix-call export for MIXVI’s native bridges. SDL contributors provide the controller library.

See the attribution in source comments and commit messages for individual ports. The project licence is [GPL-3.0](LICENSE).
