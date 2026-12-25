# Horizon on iOS

Horizon's game client (`horizon-client`) builds natively for iOS (iPhone and iPad, iOS 15.0+) using
Metal (`wgpu`), `winit`, and a native Pocket Edition-style touch interface.

The desktop launcher (`launcher/`) is not ported to iOS because iOS apps cannot spawn
subprocesses, run a JVM, or download and execute code. Instead, you prepare Minecraft 26.3's
resources once on a desktop computer and copy them into Horizon's Files folder on your device.

## 1. Prepare `horizon-client/26.3` on desktop

**No Mojang files are ever bundled inside `Horizon-iOS.ipa`.** Horizon stays clean-room and never
ships Minecraft jars, textures, sounds, or generated vanilla data (`tools/check_public_tree.py`
enforces this). In addition, `horizon-prepare` relies on Java 25 to run vanilla's data generators
and Horizon's exporters, which cannot run on iOS.

Prepare the `horizon-client/26.3` resource folder on macOS, Windows, or Linux using either option:

### Option A: Horizon Offline Launcher (easiest)

1. Open **Horizon Offline Launcher** on your desktop computer.
2. Select your Minecraft **26.3** installation (or pick the pinned 26.3 client jar via **Choose
   jar…** on the Home screen).
3. Prepare the 26.3 resources (including sounds).
4. Locate the prepared `horizon-client/26.3` folder inside the launcher's data directory under
   `versions/<version>/.local/horizon-client/26.3`:
   - **macOS:** `~/Library/Application Support/horizon-launcher/versions/<version>/.local/horizon-client/26.3`
   - **Windows:** `%APPDATA%\horizon-launcher\versions\<version>\.local\horizon-client\26.3`
   - **Linux:** `~/.local/share/horizon-launcher/versions/<version>/.local/horizon-client/26.3`

### Option B: `horizon-prepare` CLI (from a repository checkout)

With Minecraft 26.3 installed on your desktop and JDK 25 available:

```sh
cargo run --release -p horizon-prepare -- --prepare --complete
```

Use `--minecraft-dir PATH`, `--prism-dir PATH`, or `--client-jar` / `--libraries-dir` /
`--assets-dir` / `--version-json` if your Minecraft copy is not in the default launcher folder.
`--complete` also copies the ~380 MB of vanilla sounds and runs `--check` to verify nothing is
missing. The prepared folder is written to `.local/horizon-client/26.3/` (or the path passed to
`--output`).

## 2. Build and install

Building requires macOS with Xcode (iOS SDK + Simulator) and the Rust iOS targets:

```sh
rustup target add aarch64-apple-ios aarch64-apple-ios-sim
```

### iOS Simulator

Boot an iPhone or iPad simulator in Simulator.app (or via `xcrun simctl boot`), then build,
install, and launch in one command:

```sh
tools/ios/build.sh sim --install
```

This compiles `horizon-client` for `aarch64-apple-ios-sim` with `--profile fast`, assembles and
ad-hoc signs `target/ios/Horizon.app`, installs it on the booted simulator, and launches
`dev.horizon.client`.

To copy your prepared resources into the simulator's `Documents/` folder:

```sh
CONTAINER=$(xcrun simctl get_app_container booted dev.horizon.client data)
mkdir -p "$CONTAINER/Documents/horizon-client"
cp -R .local/horizon-client/26.3 "$CONTAINER/Documents/horizon-client/26.3"
```

### Physical iPhone or iPad (`.ipa` sideloading or Xcode)

Build an `.ipa` (defaults to `--profile fast`; pass `--profile release` for an optimized,
thin-LTO build):

```sh
tools/ios/build.sh ipa --profile release
```

This creates `target/ios/Horizon.app` and `target/ios/Horizon-iOS.ipa` (with `Payload/Horizon.app`
at the archive root and no Mojang data inside). By default, `Horizon.app` is ad-hoc signed, ready
to be re-signed and installed by sideloading tools:

- **AltStore / SideStore:** import `Horizon-iOS.ipa` on your device or via AltServer.
- **Sideloadly:** drag `Horizon-iOS.ipa` onto Sideloadly, sign with your Apple ID, and install.
- **TrollStore** (supported iOS versions): install `Horizon-iOS.ipa` directly with permanent
  signing and entitlements preserved.
- **Apple Developer account / Xcode:** set `IOS_SIGN_IDENTITY` to sign with your certificate and
  embed `ios/Entitlements.plist` (including the Increased Memory Limit entitlement):

  ```sh
  IOS_SIGN_IDENTITY="Apple Development: Your Name (TEAMID)" \
    tools/ios/build.sh ipa --profile release
  ```

  To build only the unpacked `.app` bundle (for Xcode **Window → Devices and Simulators** or
  `xcrun devicectl`), run `tools/ios/build.sh device --profile release`.

`tools/ios/build.sh` also accepts `--profile dev` (debug build), `--out DIR` (or `OUT_DIR`),
`--system-allocator` (build with the iOS system allocator instead of `mimalloc`), `VERSION=X.Y.Z`
(override the bundle version read from `crates/horizon-client/Cargo.toml`), and
`IPHONEOS_DEPLOYMENT_TARGET` (defaults to `15.0`, matching `MinimumOSVersion` in `ios/Info.plist`,
so C dependencies target iOS 15.0 rather than the latest Xcode SDK).

## 3. Copy `horizon-client/26.3` onto your device

Horizon enables `UIFileSharingEnabled` and `LSSupportsOpeningDocumentsInPlace`, exposing its
`Documents/` folder directly in the iOS **Files** app as **`Files > On My iPhone > Horizon`**
(or **`On My iPad > Horizon`**).

1. Launch **Horizon** once so iOS registers its Files folder. If resources are not present yet,
   Horizon shows a notice pointing to `Files > On My iPhone > Horizon`.
2. Copy your prepared `26.3` resources into **`Files > On My iPhone > Horizon`** using either a
   `.zip` archive (recommended over AirDrop / iCloud Drive — far faster than transferring tens of
   thousands of loose files) or the unpacked folder:
   - **Recommended — `.zip` auto-import (Files app / AirDrop / iCloud Drive / Finder):** zip your
     prepared `26.3` folder on desktop (archives with `horizon-resources.json` at the root, inside
     `26.3/`, or inside `horizon-client/26.3/` are all recognized) and drop the `.zip` into
     **`Files > On My iPhone > Horizon`**. On launch — or when you switch back to Horizon from the
     Files app (or tap **Check again**) — Horizon automatically extracts the archive into
     `horizon-client/26.3/`, verifies `horizon-resources.json`, deletes the consumed `.zip` to save
     device storage, and continues loading without requiring a force-quit.
   - **Direct folder copy — Finder (macOS) / Apple Devices (Windows):** connect your device over
     USB, select it in Finder, open the **Files** tab, expand **Horizon**, and drag the
     `horizon-client` folder (with `26.3/` inside) into it.

The resulting layout inside the app's sandbox is:

```text
Files > On My iPhone > Horizon/
  horizon-client/
    26.3/          # prepared resources copied or auto-extracted from .zip
  saves/           # worlds (created by Horizon)
  options.txt      # vanilla settings (created by Horizon)
  horizon-extras.txt  # Horizon touch & extra settings (created by Horizon)
```

Logs and crash reports are written to `Library/Application Support/horizon/` inside the app
container.

## 4. Native Pocket Edition touch controls

Horizon ships with a built-in Pocket Edition-style touch HUD (enabled automatically on iOS; on
desktop you can test it with `HORIZON_TOUCH=1`). All gameplay controls are vector icons and
respect iPhone safe-area insets in landscape orientation.

### Top bar

Centered translucent pills along the top edge:

- **Chat** — opens chat.
- **Camera Perspective** — cycles first-person / third-person camera views.
- **Control Style Switcher** — toggles between **Modern Joystick** (default) and **Classic
  5-Button D-Pad**; your choice is saved automatically.
- **Pause** — opens the pause menu.

### Movement styles

- **Modern Joystick (default):** touch anywhere in the bottom-left movement zone for a floating
  360° analog thumbstick. Pushing forward past the outer ring (≥ 90%) triggers sprint; a compact
  **Sprint** toggle pill sits above the stick.
- **Classic 5-Button D-Pad:** translucent cross (`▲` Forward, `▼` Back, `◀` Left, `▶` Right, and
  center `[◇]`).
  - While holding **`▲` (Forward)**, top-left **`↖`** and top-right **`↗`** diagonal buttons
    appear so you can slide smoothly into diagonal forward-strafe with one thumb.
  - **Double-tap center `[◇]`** to toggle Sneak.

### Camera and world interaction (both styles)

- **Free-look drag:** swipe anywhere in the open viewport to turn the camera 1:1.
- **Quick tap:** contextual world action — tap a block or air to place/use, tap a hostile or
  attackable entity to attack, or tap an interactable entity to interact.
- **Hold to mine / use + pan-while-mining:** hold stationary on the open viewport to mine (an
  expanding Pocket Edition circle appears under your finger and grows with mining progress) or
  hold-use a consumable/chargeable item. Once latched, drag the same finger to keep aiming while
  mining or using.
- **Modern action cluster (Joystick mode):** bottom-right arc with dedicated **Attack / Mine**,
  **Place / Use** (both support dragging the finger while held to pan the camera), **Jump**,
  **Sneak** toggle, plus contextual **Swap Offhand** and **Dismount** (while riding) pills.

### Jumping and flying

- Tap or hold **Jump** to jump.
- When flight is permitted (Creative, Spectator, or fly-enabled modes), **double-tap Jump** to
  toggle flying.
- While flying, the jump cluster switches to vertical **Fly Up (`▲`)** and **Fly Down (`▼`)**
  buttons with slide-between support. Descending while flying is kept separate from Sneak so
  touching down does not leave you crouched.

### Hotbar and inventory

- **Tap** any of the 9 hotbar slots to select it.
- **Hold** a hotbar slot stationary to fill a green progress bar across the slot and **drop the
  selected stack**.
- Tap the **`[•••]`** button beside slot 9 to open your inventory.

### Menus and containers

- Tap buttons directly; drag vertically to scroll lists.
- In container and inventory screens:
  - **Quick tap** a slot to pick up or place a stack (left-click).
  - **Hold stationary** on a slot (when not carrying an item) to **split half a stack**
    (right-click).
  - Tap the top-right **`[⇧]` Quick-Move toggle pill** (beside `[✕]`) to enable Shift-click mode:
    while highlighted, tapping any slot moves stacks directly between your inventory, hotbar,
    chests, furnaces, and crafting tables without dragging. Quick-Move resets automatically when
    you close the container.
  - Drag to scroll scrollable screens.
- Tap the top-right **`[✕]`** button to close the current menu or container (`Esc`).

### Chat, commands, and on-screen keyboard

- **Automatic first-tap keyboard:** tapping the top-bar **Chat** button — or placing a Sign,
  opening a Book & Quill or Command Block, or tapping an Anvil / Creative / Recipe Search text
  field — opens the iOS software keyboard immediately on the first tap.
- **Keyboard-safe Chat layout:** on iOS, the chat input box and recent messages sit in the top
  half of the screen so the on-screen keyboard never hides your text.
- **Touch command helper bar:** while Chat is open, 5 compact vector buttons appear immediately to
  the left of **`[✕]`**:
  - **`[/]`** — inserts `/` to start a command (tap again for `//`).
  - **`[⇥]`** — `Tab` autocomplete for commands, coordinates, and player names.
  - **`[▲]`** / **`[▼]`** — cycles backward and forward through chat and command history.
  - **`[↵]`** — sends the message or runs the command (`Enter`).

### Touch Settings

Customize touch controls in-game under **Options → Controls → Touch Settings…** (saved in
`horizon-extras.txt`, keeping vanilla `options.txt` clean):

- **Control Style:** switch between **Modern Joystick** (default) and **Classic 5-Button D-Pad**
  (also synced with the top-bar style switcher).
- **Button Size:** scale the touch controls (`75%`–`150%`, default `100%`).
- **Touch Sensitivity:** adjust touch camera look speed (`0.5×`–`2.0×`, default `1.0×`).
- **Opacity:** adjust touch HUD translucency.
- **Swap Jump & Sneak:** swap the Jump and Sneak button positions in the action cluster.

On iOS, **Auto-Jump** also defaults to **On** for comfortable touch movement (adjustable under
**Options → Controls**).

## 5. Known limitations and troubleshooting

- **Local network & LAN multiplayer:** `ios/Info.plist` includes `NSLocalNetworkUsageDescription`,
  so iOS prompts once for Local Network permission. **Direct IP connections** (**Multiplayer →
  Direct Connection / Add Server**) and **Play with Friends** work out-of-the-box with free Apple
  ID sideloading (AltStore / SideStore / Sideloadly). Automatic **LAN broadcast discovery**
  (`224.0.2.60:4445`) requires Apple's restricted `com.apple.developer.networking.multicast`
  entitlement, which is intentionally omitted from `ios/Entitlements.plist` so free Apple ID
  sideloading continues to work. To use LAN auto-discovery on iOS, sign with a paid Apple Developer
  profile that enables multicast networking; otherwise connect using the host's local IP and port.
- **Jetsam memory limit and Increased Memory Limit entitlement:** iOS terminates apps (Jetsam)
  that exceed roughly 1.5–3 GB of memory, depending on device RAM. `ios/Entitlements.plist`
  requests `com.apple.developer.kernel.increased-memory-limit`, which raises the ceiling when
  signed with a provisioning profile that allows it (paid Apple Developer account via Xcode, or
  TrollStore). Free Apple ID sideloading tools usually cannot grant this entitlement, so devices
  with less RAM will hit Jetsam sooner.
- **Render distance defaults to 6:** on first launch on iOS, Horizon defaults to a render distance
  of **6 chunks** (desktop defaults to 12) to stay within mobile RAM and GPU budgets. If iOS
  closes Horizon while exploring or generating new chunks, lower render distance in **Options →
  Video Settings**.
- **Background save on app switch:** iOS suspends background apps without warning and forbids
  submitting GPU work while backgrounded. On suspend, Horizon pauses Metal frame submissions and
  flushes the active singleplayer world save to disk; on resume, it resumes rendering (with `wgpu`
  reconfiguring or recreating the swapchain if it was lost). Still, pause and let saving finish
  before force-closing the app.
- **Resources missing screen on launch:** drop a `.zip` of your prepared `26.3` folder into
  `Files > On My iPhone > Horizon` and switch back to Horizon (or tap **Check again**), or verify
  that the unpacked folder sits directly at `Files > On My iPhone > Horizon > horizon-client > 26.3`
  (not nested inside an extra `Horizon/` or `26.3/` folder, and not inside a hidden `.local/`
  dot-folder, which the Files app hides). Verify your desktop copy with `horizon-prepare --check`
  before transferring.
- **Feature scope on iOS:** `tools/ios/build.sh` builds with `--no-default-features --features
  audio,friends` (Metal renderer, audio, and Play with Friends enabled; desktop-only features
  such as `discord`, `heartbeat`, `controllers`, native mods, and WASM JIT mod execution are
  excluded).
- **Display and orientation:** `ios/Info.plist` locks Horizon to landscape (`LandscapeLeft` /
  `LandscapeRight`), enables full native Retina resolution via `UILaunchScreen`, hides the status
  bar, and enables 120 Hz ProMotion via `CADisableMinimumFrameDurationOnPhone`.
- **Allocator troubleshooting (developers):** if any iOS version encounters memory, Jetsam, or
  TLS slot instability with `mimalloc`, pass `--system-allocator` to `tools/ios/build.sh` (which
  adds `system-allocator` to `--features audio,friends`).
