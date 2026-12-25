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
* **Verification status:** Wave 1 and Wave 2 implementation is complete on `ios-port`. Host Linux
  checks (`cargo fmt`, host unit tests, plist/YAML/shell validation, `check_public_tree.py`) are
  verified locally; macOS cross-compilation (`aarch64-apple-ios` & `aarch64-apple-ios-sim`),
  `Horizon-iOS.ipa` / `Horizon-sim.app.zip` packaging, and macOS host tests run in
  `.github/workflows/ios-check.yaml` (awaiting the next macOS CI run on `ios-port`). Physical
  iPhone/iPad testing has not been run yet (see section 4 and section 7).

## 1. What the project is (map)

See `CLAUDE.md` / `AGENTS.md` (identical) for the full crate map. What matters for iOS:

| Piece | Where | iOS relevance |
|---|---|---|
| Game binary | `crates/horizon-client/src/main.rs` -> `entry::main` -> `game::run_with` | **The thing we port.** `#![forbid(unsafe_code)]` in main.rs. |
| iOS sandbox & window | `crates/horizon-client/src/ios.rs` | `Documents/` sandbox `chdir`, `horizon-client/26.3` default path, default render distance `6`, safe `WindowAttributesExtIOS` landscape/fullscreen setup. |
| Renderer | `crates/horizon-client-render/src/gfx.rs`, `graphics.rs` (wgpu 30, WGSL) | Metal backend forced on iOS (`[Backends::METAL]`). |
| Window/event loop | `crates/horizon-client/src/game.rs`, `game/integrated.rs`, `game/split.rs` | winit 0.30 (`UIApplicationMain`), `Suspended`/`Resumed`/`MemoryWarning` lifecycle + background-save flush, `UIKeyInput` software keyboard Return/IME. |
| Touch controls & pointer | `crates/horizon-client/src/touch.rs`, `game/touch.rs`, `game/pointer_capture.rs` | Pocket Edition native touch engine & vector HUD renderer (Modern Joystick + Classic D-Pad + `MenuTouch`) and logical pointer capture. |
| Controller layer | `crates/horizon-client/src/game/pad.rs`, `pad_menu.rs`, `horizon-client-input/src/gamepad.rs` | Reusable: `PadState` (sticks, triggers, buttons). Touch controls feed this. |
| Resources | `Options::parse` (`game.rs`), `ios::default_resources()`, `no_resources.rs` | Desktop defaults to `.local/horizon-client/26.3`; iOS reads `Documents/horizon-client/26.3` (`Files > On My iPhone > Horizon > horizon-client/26.3`). |
| Bundle, IPA & docs | `ios/Info.plist`, `ios/Entitlements.plist`, `tools/ios/build.sh`, `docs/ios.md` | Builds `Horizon.app` (sim/device) and `Horizon-iOS.ipa` (ad-hoc or signed with Increased Memory Limit). |
| CI | `.github/workflows/ios-check.yaml` | `macos-latest` check for device + simulator, host tests, and `.ipa` / simulator `.app.zip` artifact packaging. |
| Prepare tool | `crates/horizon-prepare` | **Needs a JDK (javac + java).** Runs on desktop; players copy the output onto iOS. |
| Launcher | `launcher/` (separate workspace) | Not ported. |

Upstream ROADMAP.md ("Android, iOS and the browser") lists the missing pieces for mobile:
**touch controls, a mobile interface, packaging, loading the player's own assets, preparing without
Java (#1750)**. Upstream already gated `horizon-dualsense` for iOS (#1813).

## 2. Hard constraints on iOS (why the design looks like it does)

1. **No JVM, no `fork/exec`.** `horizon-prepare` compiles Java oracles and runs vanilla exporters.
   => The prepared resource folder (`horizon-client/26.3/`, includes ~380 MB of sounds) must be built
   on a desktop with the launcher/`horizon-prepare` and **imported** onto the device (Files app /
   Finder file sharing). A pure-Rust prepare is the long-term fix (upstream #1750).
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
6. **Memory (jetsam):** iPhones kill apps at roughly 1.5-3 GB. Render distance defaults to `6` on
   iOS (`ios::DEFAULT_RENDER_DISTANCE`), and worker threads / LOD should stay conservative.
7. **Lifecycle:** iOS forbids Metal submissions once backgrounded and suspends apps without
   notice. Pause Metal frame submissions and flush the world save on `Suspended`, handle
   `MemoryWarning`, and resume rendering on `Resumed` (with `wgpu` reconfiguring/recreating the
   swapchain if lost).
8. **Entitlements:** Increased Memory Limit (`com.apple.developer.kernel.increased-memory-limit`) is
   requested in `ios/Entitlements.plist`; JIT is *not* needed (AOT Rust, and `horizon-mods` stays
   index-only without the WASM runtime).

## 3. Design

* Build the **existing bin** for `aarch64-apple-ios` (device) and `aarch64-apple-ios-sim` with
  `--no-default-features --features audio,friends`.
  No FFI entry point: winit's `run_app` starts `UIApplicationMain` from `main()`.
  Package the executable into `Horizon.app` and `Horizon-iOS.ipa` (`ios/` templates, built by
  `tools/ios/build.sh`; documented in `docs/ios.md`).
* `crates/horizon-client/src/ios.rs`: sandbox setup (`chdir` into `Documents/`), default
  `--resources` (`horizon-client/26.3`), mobile defaults (`DEFAULT_RENDER_DISTANCE = 6`), and safe
  `configure_window()` using `winit::platform::ios::WindowAttributesExtIOS`
  (`ValidOrientations::Landscape`, hidden status bar and home indicator, deferred system screen
  edges).
* **Resources:** the app expects `Documents/horizon-client/26.3/` (same layout as
  `.local/horizon-client/26.3`, shown in iOS Files as `Files > On My iPhone > Horizon >
  horizon-client/26.3`). `UIFileSharingEnabled` + `LSSupportsOpeningDocumentsInPlace` expose
  `Documents/` directly in the Files app. If missing, `no_resources.rs` shows an iOS-specific
  message pointing to `Files > On My iPhone > Horizon` with no dead Quit button.
* **Touch controls:** native Pocket Edition touch engine and vector HUD renderer
  (`crates/horizon-client/src/touch.rs` + `crates/horizon-client/src/game/touch.rs`). Supports
  Modern Joystick (default, floating 360° analog stick + outer-ring sprint + ergonomic action
  cluster) and Classic 5-button D-Pad (with dynamic `↖`/`↗` diagonal forward-strafe slide and
  double-tap center sneak), open-viewport free-look drag / contextual quick tap / hold-to-mine
  expanding circle with pan-while-mining, hotbar tap + hold-to-drop stack + `[•••]` inventory
  button, double-tap Jump flight + vertical Fly Up/Down (`FlyDescend`), and direct-tap `MenuTouch`
  (synthetic mouse/scroll events, `[✕]` close button, and container hold-to-split half stack).
  Feeds `PadState` and direct look/hotbar/fly actions into gameplay.
* **Backends:** `backend_order()` returns `[Backends::METAL]` on iOS.

## 4. Status

### Implemented

* **Platform & compile readiness (Wave 1 + initial WIP):**
  * Metal-only backend selection (`graphics.rs`, `gfx.rs`), iOS Cargo feature/dependency gating
    (`horizon-client*`, `horizon-hdr`), clipboard stub (`clipboard.rs`).
  * `keybinds.rs` iOS fix for missing `KeyEventExtModifierSupplement` (GitHub Actions run
    `44955484809`).
  * `entry.rs` Darwin `RLIMIT_NOFILE` cap (`target_vendor = "apple"`).
  * `ios.rs` flattened `Documents/` sandbox + `configure_window()` landscape/fullscreen settings.
  * `no_resources.rs` & `title.rs` iOS UX cleanup (accurate Files path, removed dead Quit buttons).
* **App bundle, build tooling & documentation (Wave 1):**
  * `ios/Info.plist` (Universal iPhone/iPad, iOS 15.0+, `UILaunchScreen`, `UIFileSharingEnabled`,
    `LSSupportsOpeningDocumentsInPlace`, landscape-only, `CADisableMinimumFrameDurationOnPhone`).
  * `ios/Entitlements.plist` (`com.apple.developer.kernel.increased-memory-limit`).
  * `tools/ios/build.sh` (`sim`, `device`, `ipa`; `fast`/`release`/`dev` profiles; `sips` icons;
    ad-hoc or `IOS_SIGN_IDENTITY` signing; `ditto --keepParent` / `zip` IPA packaging; Simulator
    `--install`).
  * `docs/ios.md` player & developer guide.
* **Pocket Edition touch controls, lifecycle, pointer & keyboard (Wave 2):**
  * `crates/horizon-client/src/touch.rs` & `crates/horizon-client/src/game/touch.rs`.
  * `crates/horizon-client/src/game/pointer_capture.rs` (logical pointer capture).
  * `Suspended`/`Resumed`/`MemoryWarning` lifecycle handling & background-save flush
    (`game.rs`, `game/integrated.rs`, `game/split.rs`, `no_resources.rs`).
  * `UIKeyInput` software keyboard Return and IME text-input support (`game.rs`, `startup_menu.rs`).
  * `.github/workflows/ios-check.yaml` expanded for device + simulator checks, host tests, and
    `.ipa` / `.app.zip` artifact builds.

### Verification status

* **Verified locally on Linux:**
  * `cargo fmt --check` and isolated host unit tests (`cargo test -p horizon-client-input --lib`,
    `cargo test -p horizon-client-lib --lib --no-default-features --features audio,friends -- touch no_resources`,
    and `cargo test -p horizon-client --lib --no-default-features --features audio,friends -- ios`,
    since `ios::tests` compiles in `horizon-client --lib`, not `--bin horizon-client`).
  * `bash -n tools/ios/build.sh` and stub end-to-end smoke tests covering `sim`, `device`, `ipa`,
    `codesign`, `sips`, `plutil`, `ditto`, and `xcrun simctl` branches.
  * `plistlib.loads` validation of `ios/Info.plist` (with `@VERSION@` substituted) and
    `ios/Entitlements.plist`.
  * YAML validation of `.github/workflows/ios-check.yaml` and `python3 tools/check_public_tree.py`.
* **Pending macOS GitHub Actions CI run (`.github/workflows/ios-check.yaml`):**
  * `cargo check` for `aarch64-apple-ios` and `aarch64-apple-ios-sim` with
    `--no-default-features --features audio,friends`.
  * Host macOS unit tests (`horizon-client-input --lib`, `horizon-client-lib --lib`,
    `horizon-client --lib -- ios`).
  * Real Xcode/macOS build & packaging of `Horizon-iOS.ipa` and `Horizon-sim.app.zip`.
* **Remaining / not yet tested on physical iOS hardware:**
  * Booting and playing in the iOS Simulator and on a physical iPhone/iPad (A-series GPU limits,
    texture array layers, GPU culling / OIT, Metal surface recreation across app switching, and
    real-world Jetsam memory behavior).
  * Verifying vendored `third_party/wgpu-hal` Metal HDR CoreGraphics symbols against the iOS SDK.
  * Optional iOS polish: `CoreHaptics` tactile feedback, `UIPasteboard` clipboard integration,
    MFi/Bluetooth controller support (`controllers` feature), and pure-Rust preparation (upstream
    #1750).

## 5. Change log

* **Initial WIP (`58e3419` .. `d104277`):**
  * Added initial unverified iOS port scaffolding: `crates/horizon-client/src/ios.rs`, Metal-only
    backend order (`graphics.rs`, `gfx.rs`), `logging.rs` app-support home, `clipboard.rs` iOS
    stub, `horizon-hdr` and `horizon-client*` `Cargo.toml` target gates, `no_resources.rs` iOS
    copy, initial `.github/workflows/ios-check.yaml` (`macos-latest`), and `IOS_PORT_HANDOFF.md`.
* **Wave 1 (Platform fixes, bundle & docs):**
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
* **Wave 2 (Pocket Edition touch controls, iOS lifecycle, software keyboard & CI):**
  * Added `crates/horizon-client/src/touch.rs` and `crates/horizon-client/src/game/touch.rs`:
    complete Pocket Edition touch controls engine & vector HUD renderer (Modern Joystick + Sprint
    outer ring/pill, Classic 5-button D-Pad with dynamic `↖`/`↗` forward-diagonal slide and
    double-tap center sneak, top bar with Chat / Perspective / Style Switcher / Pause,
    open-viewport free-look drag / contextual tap / hold-to-mine expanding circle +
    pan-while-mining, hotbar tap + hold-to-drop stack + `[•••]` inventory button, double-tap Jump
    flight + vertical Fly Up/Down, and `MenuTouch` `[✕]` close button + container hold-to-split
    half stack).
  * Added `crates/horizon-client/src/game/pointer_capture.rs`: logical pointer capture decoupled
    from unsupported iOS cursor grab.
  * Updated `crates/horizon-client/src/game.rs`, `game/integrated.rs`, `game/split.rs`, and
    `game/no_resources.rs`: handled iOS `Suspended`, `Resumed`, and `MemoryWarning` events by
    pausing Metal frame submissions and flushing world saves on suspend, releasing free memory on
    memory warning, and resuming rendering on `Resumed` (with `wgpu` reconfiguring/recreating the
    swapchain if lost).
  * Updated `crates/horizon-client/src/game.rs` and `game/startup_menu.rs`: added `UIKeyInput`
    software keyboard Return and IME text-input support.
  * Updated `.github/workflows/ios-check.yaml`: checks both `aarch64-apple-ios` and
    `aarch64-apple-ios-sim` with `--no-default-features --features audio,friends`, caches Cargo via
    `Swatinem/rust-cache@v2`, runs isolated macOS host unit tests, packages `Horizon-iOS.ipa` and
    `Horizon-sim.app.zip` via `tools/ios/build.sh`, and uploads logs and build artifacts.

## 6. First steps on a Mac

```sh
rustup target add aarch64-apple-ios aarch64-apple-ios-sim
cargo check --target aarch64-apple-ios -p horizon-client --no-default-features --features audio,friends
cargo check --target aarch64-apple-ios-sim -p horizon-client --no-default-features --features audio,friends
```

If both checks succeed (or after fixing any remaining iOS SDK `cfg`/symbol issues such as
`third_party/wgpu-hal` Metal CoreGraphics names):

```sh
# Build, install, and launch on a booted iOS Simulator:
tools/ios/build.sh sim --install

# Build an ad-hoc sideloadable .ipa for a physical iPhone/iPad (or set IOS_SIGN_IDENTITY):
tools/ios/build.sh ipa --profile release
```

See `docs/ios.md` for copying `horizon-client/26.3` into the Simulator container or
`Files > On My iPhone > Horizon`.

## 7. Known risks / open questions

* **WASM mods** (`horizon-mods`, wasmtime?) need JIT; iOS forbids it. Keep `horizon-mods` on
  `default-features = false, features = ["index"]` so the runtime (`mods` feature) is not pulled in
  on iOS.
* `third_party/wgpu-hal` (vendored 30.0.1) Metal backend: patched for HDR CoreGraphics names on
  macOS. Verify it compiles cleanly against the iOS SDK (it uses `target_vendor = "apple"` for
  deps, but CoreGraphics colour space names can differ on iOS). HDR is off by default; disabling
  the HDR path on iOS is fine.
* `mimalloc` on iOS (`horizon-threads`): `target_vendor = "apple"` paths exist; if the build or the
  run is unstable on device, build with `--features audio,friends,system-allocator`.
* `wgpu` limits on Apple GPUs (A-series): the renderer takes `adapter.limits()` and masks optional
  features by `adapter.features()`, so it should adapt; `check_layers` (texture array layers) and
  GPU culling / OIT features still need physical-device testing on mobile GPUs.
* `std::process::Command` call sites (open folder, `ps`, crash system info) fail on iOS; verify
  they are handled gracefully (`if let Ok`), never `unwrap`.
* Optional future iOS integrations: `CoreHaptics` for touch feedback, `UIPasteboard` for native
  clipboard support (currently stubbed in `clipboard.rs`), and MFi/Bluetooth controller support.
* App Store: apps that run user-supplied game data are fine; apps that download executable code
  are not. Distribute via TestFlight / AltStore / SideStore / Sideloadly / TrollStore first.
