# iOS port: handoff for the next agent

> Read this first. It is the single source of truth for the iOS port. Keep the **Status** and
> **Change log** sections current whenever you touch the port.

## 0. TL;DR

* **Project:** Horizon = Minecraft Java 26.3 re-implemented in Rust (wgpu), ~40 crates, plus a GPUI
  desktop launcher (`launcher/`). This repo is the *Offline Launcher fork* (no Microsoft account
  needed to play; see `CLAUDE.md` top section).
* **Goal:** run the **game client** (`crates/horizon-client`, binary `horizon-client`) on iOS.
* **The launcher is NOT ported.** GPUI has no iOS backend, and an iOS app cannot download+exec
  code, spawn processes, or self-update. Its jobs are replaced on iOS (see section 3).
* **Verification status:** Waves 1–4 are committed locally on `ios-port` (`add8ae0`, `1717997`),
  and Wave 5 (first-tap iOS software keyboard `sync_ime`, container `[⇧]` Quick-Move toggle,
  Chat/Command `[/] [⇥] [▲] [▼] [↵]` helper bar, and keyboard-safe top-half Chat layout) is
  implemented on top of it. On Linux, **28+ workspace and core Apple crates** cross-check cleanly
  for `aarch64-apple-ios` via real `rustc` (only `libmimalloc-sys` and `ring` C build scripts
  require Xcode `xcrun`), alongside full `cargo fmt`, `cargo clippy -D warnings`, host unit tests,
  and bundle/YAML/plist checks. Full `horizon-client` iOS linking and `Horizon-iOS.ipa` /
  `Horizon-sim.app.zip` packaging run in `.github/workflows/ios-check.yaml` (awaiting the next
  macOS CI run on `ios-port`). Physical iPhone/iPad testing remains (see sections 4 and 7).

## 1. What the project is (map)

See `CLAUDE.md` / `AGENTS.md` (identical) for the full crate map. What matters for iOS:

| Piece | Where | iOS relevance |
|---|---|---|
| Game binary | `crates/horizon-client/src/main.rs` -> `entry::main` -> `game::run_with` | **The thing we port.** `#![forbid(unsafe_code)]` in main.rs. |
| iOS sandbox, window & `.zip` import | `crates/horizon-client/src/ios.rs` | `Documents/` sandbox `chdir`, `horizon-client/26.3` default path, `extract_resources_zip_in()` safe `.zip` auto-import, safe `WindowAttributesExtIOS` landscape/fullscreen setup. |
| Threads, memory & sysctl | `crates/horizon-threads/src/{lib.rs,ios_platform.rs,process_memory.rs}` | Caps iOS `worker_count()` (`.min(4)`) & `default_workers()` (`.min(2)`), provides safe `sysctlbyname` OS/model/RAM + Mach `MACH_TASK_BASIC_INFO` RSS (zero subprocesses on iOS). |
| Renderer & mobile defaults | `crates/horizon-client-render/src/{gfx.rs,graphics.rs,graphics_ui.rs,hud.rs,settings.rs,audio.rs,crash.rs,telemetry.rs,server_terrain.rs}` | Metal-only (`[Backends::METAL]`), Apple-gated Metal UI options, iOS auto GUI scale cap (`<= 4`), iOS defaults (`render_distance=6`, `simulation_distance=6`, `auto_jump=true`), stable `ios-default` audio fingerprint, `Documents/` `minecraft_dir()`. |
| Window/event loop | `crates/horizon-client/src/{game.rs,no_resources.rs}`, `game/{no_resources.rs,integrated.rs,split.rs}` | Single-`EventLoop` `App::{Missing, Loading, Ready}` (`UIApplicationMain`), `Suspended`/`Resumed`/`MemoryWarning` lifecycle + background-save flush, `UIKeyInput` software keyboard Return/IME. |
| Touch controls & settings | `crates/horizon-client/src/touch.rs`, `game/{touch.rs,pointer_capture.rs,options.rs}`, `horizon-client-render/src/{extras.rs,options_ui.rs}` | Pocket Edition native touch engine & vector HUD (Modern Joystick + Classic D-Pad + `MenuTouch`), logical pointer capture, and `Options -> Controls -> Touch Settings...` persisted in `horizon-extras.txt`. |
| Controller layer | `crates/horizon-client/src/game/pad.rs`, `pad_menu.rs`, `horizon-client-input/src/gamepad.rs` | Reusable: `PadState` (sticks, triggers, buttons). Touch controls feed this. |
| Bundle, IPA & docs | `ios/Info.plist`, `ios/Entitlements.plist`, `tools/ios/build.sh`, `docs/ios.md` | Builds `Horizon.app` (sim/device) and `Horizon-iOS.ipa` (`IPHONEOS_DEPLOYMENT_TARGET=15.0`, optional `--system-allocator`, `NSLocalNetworkUsageDescription`, Increased Memory Limit). |
| CI | `.github/workflows/ios-check.yaml` | `macos-latest` check for device + simulator (`IPHONEOS_DEPLOYMENT_TARGET=15.0`), host unit tests, and `.ipa` / simulator `.app.zip` artifact packaging. |
| Prepare tool | `crates/horizon-prepare` | **Needs a JDK (javac + java).** Runs on desktop; players copy or drop a `.zip` onto iOS. |
| Launcher | `launcher/` (separate workspace) | Not ported. |

Upstream ROADMAP.md ("Android, iOS and the browser") lists the missing pieces for mobile:
**touch controls, a mobile interface, packaging, loading the player's own assets, preparing without
Java (#1750)**. Upstream already gated `horizon-dualsense` for iOS (#1813).

## 2. Hard constraints on iOS (why the design looks like it does)

1. **No JVM, no `fork/exec`.** `horizon-prepare` compiles Java oracles and runs vanilla exporters.
   => The prepared resource folder (`horizon-client/26.3/`, includes ~380 MB of sounds) must be built
   on a desktop with the launcher/`horizon-prepare` and **imported** onto the device (Files app /
   Finder file sharing, or dropped as a `.zip` that Horizon extracts automatically). A pure-Rust
   prepare is the long-term fix (upstream #1750).
2. **Never ship Mojang files.** The `.ipa` must contain no jar/assets/prepared resources
   (`tools/check_public_tree.py` enforces this for the repo). The app reads them from its own
   `Documents/` sandbox.
3. **Sandbox:** the cwd is not writable. The game keeps saves/options/caches in the *working
   directory* (`--game-dir` default) => on iOS we `chdir` directly into `Documents/` at startup so
   the Files app shows `Files > On My iPhone > Horizon > horizon-client/26.3` without a redundant
   nested `Horizon/Horizon` folder.
4. **No OS pointer capture, no physical keyboard/mouse assumed.** `set_cursor_grab` returns
   `NotSupported` (handled via logical pointer capture in `game/pointer_capture.rs`); text fields
   rely on `UIKeyInput` software keyboard Return/IME events.
5. **No Vulkan/GL.** Only Metal. wgpu's `gles`/`vulkan` features still *compile* (vulkan backend is
   compiled on all native targets), but must not be tried at runtime.
6. **Memory (jetsam):** iPhones kill apps at roughly 1.5-3 GB. Render distance and simulation
   distance default to `6` on iOS (`settings.rs` / `ios::DEFAULT_RENDER_DISTANCE`), and worker
   threads are capped (`worker_count().min(4)`, `default_workers().min(2)`).
7. **Lifecycle & single `EventLoop`:** iOS forbids Metal submissions once backgrounded, suspends
   apps without notice, and `UIApplicationMain` never allows creating a second `EventLoop`. Pause
   Metal frame submissions and flush the world save on `Suspended`, handle `MemoryWarning`, resume
   rendering on `Resumed` (with `wgpu` reconfiguring/recreating the swapchain if lost), and run
   `Missing -> Loading -> Ready` inside a single `EventLoop` `App`.
8. **Entitlements:** Increased Memory Limit (`com.apple.developer.kernel.increased-memory-limit`) is
   requested in `ios/Entitlements.plist`; `com.apple.developer.networking.multicast` is intentionally
   omitted so free Apple ID / AltStore / SideStore / Sideloadly signing continues to work (direct IP
   and Play with Friends work with `NSLocalNetworkUsageDescription` alone). JIT is *not* needed
   (AOT Rust, and `horizon-mods` stays index-only without the WASM runtime).

## 3. Design

* Build the **existing bin** for `aarch64-apple-ios` (device) and `aarch64-apple-ios-sim` with
  `--no-default-features --features audio,friends` (plus optional `--system-allocator` flag in
  `tools/ios/build.sh` appending `,system-allocator`), with `IPHONEOS_DEPLOYMENT_TARGET=15.0`
  exported (and `SDKROOT` left unset so `cc-rs` auto-detects `iphoneos` vs `iphonesimulator`).
  No FFI entry point: winit's `run_app` starts `UIApplicationMain` from `main()`.
  Package the executable into `Horizon.app` and `Horizon-iOS.ipa` (`ios/` templates, built by
  `tools/ios/build.sh`; documented in `docs/ios.md`).
* `crates/horizon-client/src/ios.rs`: sandbox setup (`chdir` into `Documents/`), default
  `--resources` (`horizon-client/26.3`), mobile defaults (`DEFAULT_RENDER_DISTANCE = 6`), safe
  `extract_resources_zip_in(game_dir, target)` for automatic `.zip` import, and safe
  `configure_window()` using `winit::platform::ios::WindowAttributesExtIOS`
  (`ValidOrientations::Landscape`, hidden status bar and home indicator, deferred system screen
  edges).
* **Resources & seamless `.zip` import:** the app expects `Documents/horizon-client/26.3/` (same
  layout as `.local/horizon-client/26.3`, shown in iOS Files as `Files > On My iPhone > Horizon >
  horizon-client/26.3`). `UIFileSharingEnabled` + `LSSupportsOpeningDocumentsInPlace` expose
  `Documents/` directly in the Files app. Players can copy the folder directly OR drop a `.zip`
  archive containing `horizon-resources.json` (at root, `26.3/`, or `horizon-client/26.3/`) into
  `Files > On My iPhone > Horizon`: `extract_resources_zip_in()` safely extracts via
  `enclosed_name()` (rejecting zip-slip/symlinks, skipping `__MACOSX/` & `._*`) and deletes the
  consumed `.zip` to save storage. If missing at startup, the single-`EventLoop` `App::Missing`
  screen points to `Files > On My iPhone > Horizon` with a `"Check again"` (`Action::Retry`) button
  and also auto-extracts/re-checks on `Resumed` (switching back from Files), transitioning directly
  to `App::Loading -> App::Ready` on the same `Window` + `Renderer` without force-quitting.
* **Touch controls & settings:** native Pocket Edition touch engine and vector HUD renderer
  (`crates/horizon-client/src/touch.rs` + `crates/horizon-client/src/game/touch.rs`). Supports
  Modern Joystick (default, floating 360° analog stick + outer-ring sprint + ergonomic action
  cluster) and Classic 5-button D-Pad (with dynamic `↖`/`↗` diagonal forward-strafe slide and
  double-tap center sneak), open-viewport free-look drag / contextual quick tap / hold-to-mine
  expanding circle with pan-while-mining, hotbar tap + hold-to-drop stack + `[•••]` inventory
  button, double-tap Jump flight + vertical Fly Up/Down (`FlyDescend`), and direct-tap `MenuTouch`
  (synthetic mouse/scroll events, `[✕]` close button, container hold-to-split half stack, `[⇧]`
  container Quick-Move Shift-click toggle, and Chat `[/] [⇥] [▲] [▼] [↵]` helper bar). On iOS,
  Chat uses a keyboard-safe top-half layout (`chat_height_for` / `Chat::draw_with_height`) and
  `sync_ime()` opens the software keyboard on first tap across Chat, Signs, Books, Command Blocks,
  Anvils, and Search fields.
  Customizable in **Options → Controls → Touch Settings…** (`Page::Touch` in `options_ui.rs`,
  `TouchSettings` persisted in `horizon-extras.txt`: style, button size `0.75..=1.50`, sensitivity
  `0.50..=2.00`, opacity `0.25..=1.00`, swap Jump & Sneak), synced with the in-game top-bar style
  switcher. iOS auto GUI scale is capped at `4` (`hud::auto_scale_for`) so iPads do not overlap the
  hotbar with touch buttons, and `auto_jump` defaults to `true`.
* **Backends:** `backend_order()` returns `[Backends::METAL]` on iOS; Metal-unsupported graphics
  settings (`GraphicsApi`, `TranslucentBatching`, `GpuCulling`) are hidden via
  `target_vendor = "apple"`.

## 4. Status

### Implemented

* **Waves 1–3 (committed locally at `add8ae0` on `ios-port`):**
  * Platform & compile fixes: Metal-only backend, `keybinds.rs` `KeyEventExtModifierSupplement`
    iOS gate, `entry.rs` Apple `RLIMIT_NOFILE` cap, `horizon-threads/src/process_memory.rs`
    macOS-only `proc_pidinfo` gate, flattened `Documents/` sandbox + `configure_window()`,
    removed dead Quit buttons (`no_resources.rs`, `title.rs`).
  * Bundle, build tooling & docs: `ios/Info.plist`, `ios/Entitlements.plist`, `tools/ios/build.sh`,
    `docs/ios.md`, `.github/workflows/ios-check.yaml`.
  * Pocket Edition touch controls & lifecycle: `touch.rs` + `game/touch.rs` (including `FlyDescend`
    hold-latch / stationary landing fixes & `DropSelectedStack` guard), `pointer_capture.rs`,
    `Suspended`/`Resumed`/`MemoryWarning` + `flush_save_for_suspend()`, and `UIKeyInput` software
    keyboard Return/IME support.
* **Wave 4 (committed locally at `1717997` on `ios-port` — real-device ergonomics, Touch Settings, `.zip` reload & CI hardening):**
  * `hud.rs` iOS auto GUI scale cap (`<= 4`), `graphics_ui.rs` & `options_ui.rs`
    `target_vendor = "apple"` Metal UI gates, `settings.rs` iOS defaults (`render_distance=6`,
    `simulation_distance=6`, `auto_jump=true`), `audio.rs` stable `ios-default` fingerprint,
    `server_terrain.rs` `Documents/` path, and clean iOS guards for `open_folder`/`open_uri`
    (`packs/folder.rs`, `packs.rs`, `title/world_management.rs`).
  * `horizon-threads`: iOS `worker_count().min(4)` & `default_workers().min(2)` caps; safe
    `ios_platform` (`sysctlbyname` OS/model/RAM + Mach `MACH_TASK_BASIC_INFO` RSS) wired into
    `process_memory::resident_bytes()`, `crash.rs`, and `telemetry.rs`.
  * `extras.rs`, `options_ui.rs`, `en_us.json`, `touch.rs`, `game/touch.rs`, `game/options.rs`,
    `game.rs`: `TouchSettings` persisted in `horizon-extras.txt`, translated `Page::Touch` UI,
    and live button scale / sensitivity / opacity / swap Jump & Sneak / top-bar style sync.
  * `ios.rs`, `no_resources.rs`, `entry.rs`, `game/no_resources.rs`, `game.rs`:
    `extract_resources_zip_in(game_dir, target)` + single-`EventLoop`
    `App::Missing -> App::Loading -> App::Ready` state machine reusing `Window` + `Renderer`,
    automatic `.zip` extraction on launch / `Resumed` / `"Check again"` (`Action::Retry`) with
    on-screen status feedback.
  * `ios/Info.plist`, `tools/ios/build.sh`, `.github/workflows/ios-check.yaml`, `docs/ios.md`:
    added `NSLocalNetworkUsageDescription` (omitting multicast from `ios/Entitlements.plist`),
    `IPHONEOS_DEPLOYMENT_TARGET=15.0` (with `SDKROOT` unset for `cc-rs`), `--system-allocator`
    flag, explicit PR paths, and expanded macOS host unit tests.
* **Wave 5 (Pocket Edition Touch Ergonomics):**
  * First-tap iOS software keyboard opening (`Game::sync_ime()` wired in `open_chat`, `close_chat`,
    `handle_touch_event`, and post-`tick_pad` in `RedrawRequested`).
  * Container `[⇧]` Quick-Move toggle pill (`MenuOverlayMode::Container` in `touch.rs`, wired into
    `Game::has_shift_down()` with automatic reset on cancel / leaving container).
  * Pocket Edition Chat/Command helper bar (`MenuOverlayMode::Chat`: `[/]`, `[⇥]` Tab, `[▲]` /
    `[▼]` history, `[↵]` Enter pills beside `[✕]`, pure vector icons).
  * Keyboard-safe top-half Chat layout on iOS (`Chat::draw_with_height` in
    `horizon-client-render/src/chat.rs` + `chat_height_for` / `chat_ui_height` in `game/chat.rs`),
    plus updated `.github/workflows/ios-check.yaml` (`-- ios no_resources ios_chat_height`) and
    `docs/ios.md`.

### Verification status

* **Real `aarch64-apple-ios` `rustc` cross-check on Linux (pre-flight audit #24 & #34):**
  * **28+ workspace & core Apple crates compiled cleanly with 0 errors** for `aarch64-apple-ios`:
    21 workspace crates (`horizon-core`, `horizon-items`, `horizon-command`, `horizon-protocol`,
    `horizon-world`, `horizon-assets`, `horizon-client-core`, `horizon-client-input`,
    `horizon-hdr`, `horizon-narrator`, `horizon-telemetry`, `horizon-bench`, `horizon-friends`,
    `horizon-theme`, `horizon-optifine`, `horizon-polytone`, `horizon-shader-api`,
    `horizon-shaders`, `horizon-anticheat`, `horizon-chat-filter`, `horizon-mods` index-only),
    plus core Apple deps (`wgpu-hal`, `wgpu`, `cpal`, `coreaudio-rs`, `fs4`, `rustix@1.1.5`,
    `horizon-mcp`) and `horizon-threads/src/{ios_platform.rs,process_memory.rs}` against
    `libc 0.2.190` (`wgpu-hal` & `horizon-client-input` also verified on `aarch64-apple-ios-sim`).
  * Only `libmimalloc-sys` and `ring 0.17.14` C build scripts require Xcode `xcrun` on macOS;
    line-by-line audit of the remaining 5 workspace crates found zero iOS compile/link blockers.
* **Verified locally on Linux:**
  * `cargo fmt --check`, `cargo clippy -D warnings` (both `--no-default-features --features
    audio,friends` and default desktop features), and isolated host unit tests (`horizon-threads`,
    `horizon-client-input`, `horizon-client-render` `hud`/`settings`/`extras`/`options_ui`/
    `graphics_ui`/`server_terrain`/`crash`/`telemetry`/`audio`/`chat`, `horizon-client-core`
    `lang`, `horizon-client-lib` `touch`/`no_resources`/`title`, and `horizon-client --lib -- ios
    no_resources ios_chat_height`).
  * `bash -n tools/ios/build.sh` + stub smoke tests (`sim`, `device`, `ipa`, `--system-allocator`,
    `IPHONEOS_DEPLOYMENT_TARGET`, `codesign`, `sips`, `plutil`, `ditto`, `xcrun simctl`),
    `plistlib.loads` on `ios/Info.plist` & `ios/Entitlements.plist`, `ruby -ryaml` on
    `.github/workflows/ios-check.yaml`, and `python3 tools/check_public_tree.py`.
* **Pending macOS GitHub Actions CI run (`.github/workflows/ios-check.yaml`):**
  * `cargo check` for `aarch64-apple-ios` and `aarch64-apple-ios-sim` with
    `IPHONEOS_DEPLOYMENT_TARGET=15.0` and `--no-default-features --features audio,friends`.
  * Host macOS unit tests (`horizon-threads`, `horizon-client-input`, `horizon-client-render`,
    `horizon-client-lib`, `horizon-client --lib -- ios no_resources ios_chat_height`).
  * Real Xcode/macOS build & packaging of `Horizon-iOS.ipa` and `Horizon-sim.app.zip`.
* **Remaining / not yet tested on physical iOS hardware:**
  * Booting and playing in the iOS Simulator and on a physical iPhone/iPad (A-series GPU limits,
    texture array layers, GPU culling / OIT, Metal swapchain recovery across app switching,
    real-world Jetsam behavior, `mimalloc` `tpidrro_el0` TLS slot safety, and `cpal` post-call
    `AVAudioSession` interruption recovery).
  * Optional iOS polish: `CoreHaptics` tactile feedback, `UIPasteboard` clipboard integration,
    MFi/Bluetooth controller support (`controllers` feature), and pure-Rust preparation (upstream
    #1750).

## 5. Change log

* **Initial WIP (`58e3419` .. `d104277`):**
  * Added initial unverified iOS port scaffolding: `crates/horizon-client/src/ios.rs`, Metal-only
    backend order (`graphics.rs`, `gfx.rs`), `logging.rs` app-support home, `clipboard.rs` iOS
    stub, `horizon-hdr` and `horizon-client*` `Cargo.toml` target gates, `no_resources.rs` iOS
    copy, initial `.github/workflows/ios-check.yaml` (`macos-latest`), and `IOS_PORT_HANDOFF.md`.
* **Wave 1 (Platform fixes, bundle & docs — included in `add8ae0`):**
  * `crates/horizon-client-input/src/keybinds.rs`: gated `KeyEventExtModifierSupplement` behind
    `#[cfg(not(target_os = "ios"))]` with an iOS no-op `learn_layout` to fix the `aarch64-apple-ios`
    compile error from CI run `44955484809`.
  * `crates/horizon-client/src/entry.rs`: widened `raise_open_file_limit()` from
    `target_os = "macos"` to `target_vendor = "apple"` so iOS caps `RLIMIT_NOFILE` at `10_240`.
  * `crates/horizon-client/src/ios.rs`: flattened `game_dir_in()` directly to `Documents/`
    (removing nested `Documents/Horizon/`), added safe `configure_window()` using
    `winit::platform::ios::WindowAttributesExtIOS` (`ValidOrientations::Landscape`, hidden status
    bar and home indicator, `ScreenEdge::ALL` deferred system gestures), and fixed the pre-existing
    `ios::DEFAULT_RENDER_DISTANCE` type mismatch (`u32` -> `i32` to match `game.rs:734`).
  * `crates/horizon-client/src/no_resources.rs` & `crates/horizon-client/src/title.rs`: updated
    Files path to `Files > On My iPhone > Horizon`, omitted dead Quit buttons on iOS (guarding
    empty button layout in `no_resources::draw`), and expanded `Options...` to full width on the
    iOS title screen.
  * Added `ios/Info.plist` (`UILaunchScreen`, `UIFileSharingEnabled`,
    `LSSupportsOpeningDocumentsInPlace`, Universal iPhone/iPad, landscape orientations, 120 Hz
    ProMotion `CADisableMinimumFrameDurationOnPhone`, app icon entries), `ios/Entitlements.plist`
    (`com.apple.developer.kernel.increased-memory-limit`), executable `tools/ios/build.sh`
    (`sim|device|ipa`, `--profile fast|release|dev`, `--install`, `--out DIR`), and `docs/ios.md`.
* **Wave 2 & Wave 3 audit fixes (committed at `add8ae0`):**
  * Added `crates/horizon-client/src/touch.rs` and `crates/horizon-client/src/game/touch.rs`:
    complete Pocket Edition touch controls engine & vector HUD renderer (Modern Joystick + Sprint
    outer ring/pill, Classic 5-button D-Pad with dynamic `↖`/`↗` forward-diagonal slide and
    double-tap center sneak, top bar with Chat / Perspective / Style Switcher / Pause,
    open-viewport free-look drag / contextual tap / hold-to-mine expanding circle +
    pan-while-mining, hotbar tap + hold-to-drop stack + `[•••]` inventory button, double-tap Jump
    flight + vertical Fly Up/Down, and `MenuTouch` `[✕]` close button + container hold-to-split
    half stack).
  * Fixed Wave 3 audit bugs before committing `add8ae0`: restricted `libc::proc_pidinfo`/
    `proc_taskinfo` in `horizon-threads/src/process_memory.rs` to `target_os = "macos"`, preserved
    `KeyCode::ShiftLeft` while `touch_fly_descend` is active (`play_input.rs`, `game.rs`), added
    `TouchControls::sync_flying()` to clear `FlyDescend` on stationary landing, and guarded
    `DropSelectedStack` against menu/spectator `pad.drop_stack` leaks.
  * Added `crates/horizon-client/src/game/pointer_capture.rs`, handled iOS `Suspended`/`Resumed`/
    `MemoryWarning` lifecycle + `flush_save_for_suspend()` (`game.rs`, `game/integrated.rs`,
    `game/split.rs`, `game/no_resources.rs`), added `UIKeyInput` software keyboard Return/IME
    support (`game.rs`, `game/startup_menu.rs`), and expanded `.github/workflows/ios-check.yaml`.
* **Wave 4A & Wave 4B (committed at `1717997` — real-device readiness, Touch Settings, `.zip` reload & CI hardening):**
  * `crates/horizon-client-render/src/hud.rs`: added `auto_scale_for(window, limit, ios)` capping
    iOS auto GUI scale at `4` so iPad Air/Pro hotbar + `[•••]` never overlaps touch action buttons.
  * `crates/horizon-client-render/src/{graphics_ui.rs,options_ui.rs}`: switched Metal-unsupported
    rows from `target_os = "macos"` to `target_vendor = "apple"`.
  * `crates/horizon-threads/src/{lib.rs,ios_platform.rs,process_memory.rs}` +
    `crates/horizon-client-render/src/{crash.rs,telemetry.rs}`: capped iOS `worker_count().min(4)`
    & `default_workers().min(2)`; added safe `sysctlbyname` OS/model/RAM + Mach
    `MACH_TASK_BASIC_INFO` RSS helpers wired into `resident_bytes()`, crash reports, and telemetry
    (zero subprocesses on iOS).
  * `crates/horizon-client-render/src/{settings.rs,audio.rs,server_terrain.rs}` +
    `crates/horizon-client/src/{game/packs/folder.rs,game/packs.rs,title/world_management.rs}`:
    iOS defaults (`render_distance=6`, `simulation_distance=6`, `auto_jump=true`), stable
    `ios-default` audio fingerprint, `Documents/` `minecraft_dir()`, and clean iOS `open_folder`/
    `open_uri` guards.
  * `crates/horizon-client-render/src/{extras.rs,options_ui.rs}`,
    `crates/horizon-client/assets/horizon/lang/en_us.json`,
    `crates/horizon-client/src/{touch.rs,game.rs,game/touch.rs,game/options.rs}`: added
    `TouchSettings` (`horizon-extras.txt`), translated `Page::Touch` under `Page::Controls`, and
    live scaling/sensitivity/opacity/swap-jump-sneak/top-bar style sync (including legacy
    `horizon.txt` style sync when switching back to `Joystick`).
  * `crates/horizon-client/src/{ios.rs,no_resources.rs,entry.rs,game/no_resources.rs,game.rs}`:
    added `extract_resources_zip_in()` supporting root, `26.3/`, and `horizon-client/26.3/`
    archives with zip-slip/symlink protection and cleanup of consumed zips; folded `Missing` into
    the single-`EventLoop` `App::{Missing, Loading, Ready}` state machine reusing `Window` +
    `Renderer` (`take_loading`), wired auto-extraction on startup, `Resumed`, `Focused(true)`, and
    iOS `"Check again"` (`Action::Retry`) with on-screen status feedback.
  * `ios/Info.plist`, `tools/ios/build.sh`, `.github/workflows/ios-check.yaml`, `docs/ios.md`:
    added `NSLocalNetworkUsageDescription` (keeping multicast entitlement omitted from
    `ios/Entitlements.plist`), exported `IPHONEOS_DEPLOYMENT_TARGET=15.0` (keeping `SDKROOT` unset
    for `cc-rs`), added `--system-allocator` flag to `tools/ios/build.sh`, listed explicit PR
    paths, and expanded macOS host unit tests (`horizon-threads`, `horizon-client-render`).
    (`UIPasteboard` was intentionally deferred because `objc2-ui-kit` methods are `unsafe` under
    `horizon-client-input`'s `#![forbid(unsafe_code)]` and depending on `horizon-threads` pulls
    `libmimalloc-sys` into pure-Rust `horizon-client-input`.)
* **Wave 5 (Pocket Edition Touch Ergonomics):**
  * `crates/horizon-client/src/{game/chat.rs,game/touch.rs,game.rs}`: wired `Game::sync_ime()` on
    `open_chat`, `close_chat`, `handle_touch_event`, and post-`tick_pad` so iOS opens the software
    keyboard on the first tap for Chat, Signs, Books & Quill, Command Blocks, Anvils, and Search.
  * `crates/horizon-client/src/{touch.rs,game/touch.rs,game.rs}`: added `MenuOverlayMode`
    (`None`, `CloseOnly`, `Container`, `Chat`), container `[⇧]` Quick-Move toggle pill wired into
    `Game::has_shift_down()` (auto-resetting on cancel / leaving containers), and 5-button
    pure-vector Chat/Command helper bar (`[/]`, `[⇥]` Tab, `[▲]` / `[▼]` history, `[↵]` Enter)
    beside `[✕]` with unit tests.
  * `crates/horizon-client-render/src/chat.rs` & `crates/horizon-client/src/game/chat.rs`: added
    `Chat::draw_with_height` and `chat_height_for` / `chat_ui_height` (keyboard-safe top-half Chat
    layout on iOS, desktop unchanged) + unit tests.
  * `.github/workflows/ios-check.yaml`, `docs/ios.md`, `IOS_PORT_HANDOFF.md`: added `no_resources`
    and `ios_chat_height` to the `horizon-client --lib` workflow test step, documented `[⇧]`
    Quick-Move, first-tap keyboard, and Chat/Command helper bar + top-half layout, and recorded
    Wave 4 (`1717997`) and Wave 5 in handoff docs.

## 6. First steps on a Mac

```sh
rustup target add aarch64-apple-ios aarch64-apple-ios-sim
export IPHONEOS_DEPLOYMENT_TARGET=15.0  # keep SDKROOT unset so cc-rs picks the right SDK
cargo check --target aarch64-apple-ios -p horizon-client --no-default-features --features audio,friends
cargo check --target aarch64-apple-ios-sim -p horizon-client --no-default-features --features audio,friends
```

Build and package with `tools/ios/build.sh` (which sets `IPHONEOS_DEPLOYMENT_TARGET=15.0`
automatically):

```sh
# Build, install, and launch on a booted iOS Simulator:
tools/ios/build.sh sim --install

# Build an ad-hoc sideloadable .ipa for a physical iPhone/iPad (or set IOS_SIGN_IDENTITY):
tools/ios/build.sh ipa --profile release

# Fallback build using the iOS system allocator instead of mimalloc:
tools/ios/build.sh ipa --profile release --system-allocator
```

See `docs/ios.md` for copying `horizon-client/26.3` (or dropping a `.zip`) into the Simulator
container or `Files > On My iPhone > Horizon`.

## 7. Known risks / open questions

* **WASM mods** (`horizon-mods`, wasmtime?) need JIT; iOS forbids it. Keep `horizon-mods` on
  `default-features = false, features = ["index"]` so the runtime (`mods` feature) is not pulled in
  on iOS.
* **`libmimalloc-sys` (vendored mimalloc v3) watchpoint:** C compilation is iOS-safe, and Apple
  `ld64`/`ld_prime` `-Wl,-stack_size,0x800000` is verified safe, but `prim.h:373-379` uses hardcoded
  `tpidrro_el0` TLS slots 108/109 on `__APPLE__`. If any real iOS version collides on TLS slots or
  exhibits Jetsam instability, rebuild with `tools/ios/build.sh ... --system-allocator` (passes
  `--features audio,friends,system-allocator`).
* **`cpal 0.16` `AVAudioSession` on physical devices:** compiles and links cleanly (`RemoteIO` +
  default `SoloAmbient` session), and `audio.rs` returns a stable `ios-default` fingerprint, but
  audio recovery after phone-call / Siri interruptions still needs physical-device testing.
* **`third_party/wgpu-hal` (vendored 30.0.1) Metal backend:** cross-checked cleanly for both
  `aarch64-apple-ios` and `aarch64-apple-ios-sim` (macOS AppKit HDR code is gated on
  `target_os = "macos"`).
* **`wgpu` limits on Apple GPUs (A-series):** the renderer takes `adapter.limits()` and masks
  optional features by `adapter.features()`, so it should adapt; `check_layers` (texture array
  layers) and GPU culling / OIT features still need physical-device testing on mobile GPUs.
* **Local Network vs multicast discovery:** `ios/Info.plist` includes
  `NSLocalNetworkUsageDescription` so direct IP and Play with Friends work with free sideloading;
  automatic LAN broadcast discovery (`224.0.2.60:4445`) requires Apple's restricted
  `com.apple.developer.networking.multicast` entitlement (intentionally omitted from
  `ios/Entitlements.plist`).
* **Optional future iOS integrations:** `CoreHaptics` tactile feedback, `UIPasteboard` native
  clipboard (deferred in Wave 4A to keep `horizon-client-input` pure-Rust & `#![forbid(unsafe_code)]`),
  MFi/Bluetooth controller support (`controllers` feature), and pure-Rust preparation (#1750).
* **App Store:** apps that run user-supplied game data are fine; apps that download executable code
  are not. Distribute via TestFlight / AltStore / SideStore / Sideloadly / TrollStore first.
