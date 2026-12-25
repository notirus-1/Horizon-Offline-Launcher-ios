//! Native Minecraft: Pocket Edition (Bedrock) touch controls engine and HUD renderer.
//!
//! Translates multi-touch [`winit::event::Touch`] streams into virtual gamepad inputs
//! ([`PadState`]) plus direct camera/hotbar/flight outputs ([`TouchOutput`]) during
//! gameplay, and translates touch gestures into cursor, scroll, half-stack split, and
//! close actions ([`MenuTouchOutput`]) while menus or containers are open.
//!
//! Every visual element is rendered with pure geometric shapes (`Ui::rounded`,
//! `Ui::border`, `HudBatch::fill`, `HudBatch::fill_quad`) with zero hardcoded
//! user-facing strings, matching the design-system dp coordinate space of
//! [`crate::ui_theme::Ui`].

use crate::gamepad::{Button, PadSettings, PadState};
use crate::hud::{HudAtlas, HudBatch};
use crate::ui_theme::{Ui, color};
use std::f32::consts::{FRAC_1_SQRT_2, TAU};
use std::time::{Duration, Instant};
use winit::dpi::PhysicalPosition;
use winit::event::{ElementState, MouseButton, Touch, TouchPhase};
use winit::keyboard::KeyCode;

// ---- Timing & gesture thresholds ----

/// Maximum interval between taps for double-tap Jump (flight toggle) and double-tap D-pad center (sneak).
const DOUBLE_TAP_WINDOW: Duration = Duration::from_millis(320);
/// Stationary viewport hold before latching mining or in-air item use.
const VIEWPORT_HOLD_THRESHOLD: Duration = Duration::from_millis(180);
/// Maximum duration of a stationary viewport tap to count as a quick tap pulse.
const VIEWPORT_QUICK_TAP_MAX: Duration = Duration::from_millis(220);
/// Movement threshold (dp) before a viewport touch becomes immediate 1:1 free-look.
const LOOK_SLOP_DP: f32 = 9.0;
/// Stationary hold duration on a hotbar slot before dropping the selected stack.
const HOTBAR_DROP_HOLD: Duration = Duration::from_millis(450);
/// Maximum drift (dp) allowed while holding a hotbar slot to drop its stack.
const HOTBAR_HOLD_SLOP_DP: f32 = 14.0;
/// Stationary hold duration on a container slot before triggering Pocket Edition half-stack split.
const CONTAINER_SPLIT_HOLD: Duration = Duration::from_millis(350);
/// Movement threshold (dp) before a menu/container touch switches into scroll mode.
const MENU_SCROLL_DEADZONE_DP: f32 = 8.0;
/// Duration of one-shot button/trigger pulses (> 1 vanilla 50 ms tick so no tap is dropped).
const PULSE_DURATION: Duration = Duration::from_millis(65);
/// Step length for synthetic double-jump sequences (D-pad center fly toggle).
const DOUBLE_JUMP_STEP: Duration = Duration::from_millis(65);

// ---- Safe-area & layout constants (dp) ----

const SAFE_LEFT_DP: f32 = 24.0;
const SAFE_RIGHT_DP: f32 = 24.0;
const SAFE_BOTTOM_DP: f32 = 14.0;
const SAFE_TOP_DP: f32 = 6.0;

const TOP_PILL_W_DP: f32 = 40.0;
const TOP_PILL_H_DP: f32 = 32.0;
const TOP_PILL_GAP_DP: f32 = 8.0;
const TOP_BAR_BOTTOM_DP: f32 = SAFE_TOP_DP + TOP_PILL_H_DP + 8.0;

const STICK_RADIUS_DP: f32 = 52.0;
const STICK_KNOB_RADIUS_DP: f32 = 22.0;
const STICK_SPRINT_Y_THRESHOLD: f32 = 0.90;
const STICK_SPRINT_RESET_Y: f32 = 0.70;
const LEFT_MOVE_ZONE_FRAC: f32 = 0.42;

const DPAD_CELL_DP: f32 = 46.0;
const DPAD_GAP_DP: f32 = 4.0;

const MENU_CLOSE_SIZE_DP: f32 = 36.0;
const MENU_CLOSE_MARGIN_RIGHT_DP: f32 = 48.0;
const MENU_CLOSE_TOP_DP: f32 = 12.0;

// ---- Vanilla hotbar geometry (GUI pixels, matching `hud_layout.rs`) ----

const HOTBAR_HALF_W_GUI: f32 = 91.0;
const HOTBAR_SLOT_W_GUI: f32 = 20.0;
const HOTBAR_HIT_H_GUI: f32 = 26.0;
const HOTBAR_DRAW_H_GUI: f32 = 22.0;
const INV_BTN_OFFSET_X_GUI: f32 = 93.0;
const INV_BTN_SIZE_GUI: f32 = 22.0;

// ---- Palette (translucent plates readable over bright skies and dark caves) ----

const PLATE_IDLE: u32 = color::hex(0x0B0E14, 118);
const PLATE_PRESSED: u32 = color::hex(0x1E2534, 184);
const PLATE_SUBTLE: u32 = color::hex(0x0B0E14, 84);
const BORDER_IDLE: u32 = color::hex(0xFFFFFF, 96);
const BORDER_PRESSED: u32 = color::hex(0xFFFFFF, 210);
const GLYPH_IDLE: u32 = color::hex(0xFFFFFF, 224);
const GLYPH_ACTIVE: u32 = color::hex(0xFFFFFF, 255);
const DROP_GREEN_FILL: u32 = color::hex(0x38D96C, 195);
const DROP_GREEN_EDGE: u32 = color::hex(0x7CFF9E, 240);
const MINING_RING_COL: u32 = color::hex(0xFFFFFF, 210);
const MINING_FILL_COL: u32 = color::hex(0xFFFFFF, 72);

// ---- Public types ----

/// On-screen movement control layout.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum TouchStyle {
    /// Modern Bedrock analog thumbstick + ergonomic right-side action cluster.
    #[default]
    Joystick,
    /// Classic Minecraft: Pocket Edition 5-button translucent cross D-pad.
    Dpad,
}

impl TouchStyle {
    /// Stable preference name stored in `horizon.txt`.
    pub fn name(self) -> &'static str {
        match self {
            TouchStyle::Joystick => "joystick",
            TouchStyle::Dpad => "dpad",
        }
    }

    /// Parse a saved preference value; unknown strings fall back to [`TouchStyle::Joystick`].
    pub fn parse(value: &str) -> Self {
        match value.trim().to_ascii_lowercase().as_str() {
            "dpad" | "classic" => TouchStyle::Dpad,
            _ => TouchStyle::Joystick,
        }
    }

    /// Switch between modern Joystick and classic D-Pad layouts.
    pub fn toggle(self) -> Self {
        match self {
            TouchStyle::Joystick => TouchStyle::Dpad,
            TouchStyle::Dpad => TouchStyle::Joystick,
        }
    }
}

impl From<crate::extras::TouchLayoutStyle> for TouchStyle {
    fn from(style: crate::extras::TouchLayoutStyle) -> Self {
        match style {
            crate::extras::TouchLayoutStyle::Joystick => TouchStyle::Joystick,
            crate::extras::TouchLayoutStyle::Dpad => TouchStyle::Dpad,
        }
    }
}

impl From<TouchStyle> for crate::extras::TouchLayoutStyle {
    fn from(style: TouchStyle) -> Self {
        match style {
            TouchStyle::Joystick => crate::extras::TouchLayoutStyle::Joystick,
            TouchStyle::Dpad => crate::extras::TouchLayoutStyle::Dpad,
        }
    }
}

/// Read the saved `"touchStyle"` preference from `horizon.txt` in `dir`.
pub fn load_style(dir: &std::path::Path) -> Option<String> {
    crate::ui_theme::preference(dir, "touchStyle")
}

/// Persist the chosen [`TouchStyle`] as `"touchStyle"` in `horizon.txt` in `dir`.
pub fn save_style(dir: &std::path::Path, style: TouchStyle) {
    crate::ui_theme::set_preference(dir, "touchStyle", Some(style.name()));
}

/// What is currently under the crosshair when a viewport tap occurs.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum TouchTarget {
    #[default]
    BlockOrAir,
    AttackEntity,
    InteractEntity,
}

/// Per-frame gameplay state supplied to [`TouchControls`] for hit-testing and rendering.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TouchContext {
    pub screen_px: [u32; 2],
    pub gui_size: (f32, f32),
    pub gui_scale: f32,
    pub flying: bool,
    pub may_fly: bool,
    pub sneaking: bool,
    pub sprinting: bool,
    pub riding: bool,
    pub spectator: bool,
    pub has_offhand_or_main: bool,
    pub target: TouchTarget,
    pub can_hold_use_in_air: bool,
    /// Current block-breaking progress in `0.0..=1.0`, driving the expanding PE mining circle.
    pub mining_progress: f32,
}

impl Default for TouchContext {
    fn default() -> Self {
        Self {
            screen_px: [1280, 720],
            gui_size: (640.0, 360.0),
            gui_scale: 2.0,
            flying: false,
            may_fly: false,
            sneaking: false,
            sprinting: false,
            riding: false,
            spectator: false,
            has_offhand_or_main: false,
            target: TouchTarget::BlockOrAir,
            can_hold_use_in_air: false,
            mining_progress: 0.0,
        }
    }
}

/// Direct non-gamepad events emitted by [`TouchControls`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum TouchOutput {
    /// Immediate 1:1 camera rotation delta in dp.
    Look { dx_dp: f32, dy_dp: f32 },
    /// Player tapped hotbar slot `0..9`.
    SelectHotbar(usize),
    /// Player held a hotbar slot long enough to drop the selected stack.
    DropSelectedStack,
    /// Hold-to-descend while flying, kept separate from sneak-toggle so landing never leaves crouch stuck.
    FlyDescend(bool),
    /// Persist the updated control layout to `horizon.txt`.
    SaveStyle(TouchStyle),
}

/// Which top-right touch overlay controls [`MenuTouch`] renders and hit-tests.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MenuOverlayMode {
    /// No overlay controls (title screen, pause menu, death screen).
    None,
    /// Single top-right `[✕]` close pill (options, signs, books, command blocks, etc.).
    CloseOnly,
    /// Inventory/container screen: `[⇧]` Quick-Move toggle + `[✕]` close pill,
    /// plus Pocket Edition 350 ms long-press half-stack split.
    Container,
    /// Chat/command screen: `[/] [⇥] [▲] [▼] [↵]` helper bar + `[✕]` close pill.
    Chat,
}

impl MenuOverlayMode {
    pub fn shows_close(self) -> bool {
        !matches!(self, MenuOverlayMode::None)
    }

    pub fn is_container(self) -> bool {
        matches!(self, MenuOverlayMode::Container)
    }
}

/// Synthetic pointer, scroll, close, and chat helper events emitted by [`MenuTouch`] on UI screens.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum MenuTouchOutput {
    CursorMoved(PhysicalPosition<f64>),
    MouseInput {
        button: MouseButton,
        state: ElementState,
    },
    ScrollPixels {
        dx: f64,
        dy: f64,
    },
    Escape,
    ChatSlash,
    ChatKey(KeyCode),
}

// ---- Geometry & layout helpers ----

/// Compute `(dp_w, dp_h, density)` using the exact formula of [`Ui::new`].
fn dp_metrics(screen_px: [u32; 2]) -> (f32, f32, f32) {
    let pw = (screen_px[0] as f32).max(1.0);
    let ph = (screen_px[1] as f32).max(1.0);
    let density = (pw / 1040.0).min(ph / 700.0).clamp(1.0, 4.0);
    (pw / density, ph / density, density)
}

#[derive(Clone, Copy, Debug)]
struct RectDp {
    x: f32,
    y: f32,
    w: f32,
    h: f32,
}

impl RectDp {
    const fn new(x: f32, y: f32, w: f32, h: f32) -> Self {
        Self { x, y, w, h }
    }

    fn contains(self, p: [f32; 2]) -> bool {
        (self.x..=self.x + self.w).contains(&p[0]) && (self.y..=self.y + self.h).contains(&p[1])
    }

    fn contains_padded(self, p: [f32; 2], pad: f32) -> bool {
        ((self.x - pad)..=(self.x + self.w + pad)).contains(&p[0])
            && ((self.y - pad)..=(self.y + self.h + pad)).contains(&p[1])
    }

    fn center(self) -> [f32; 2] {
        [self.x + self.w * 0.5, self.y + self.h * 0.5]
    }
}

#[derive(Clone, Copy, Debug)]
struct CircleDp {
    cx: f32,
    cy: f32,
    r: f32,
}

impl CircleDp {
    const fn new(cx: f32, cy: f32, r: f32) -> Self {
        Self { cx, cy, r }
    }

    fn contains(self, p: [f32; 2]) -> bool {
        (p[0] - self.cx).hypot(p[1] - self.cy) <= self.r
    }

    fn center(self) -> [f32; 2] {
        [self.cx, self.cy]
    }
}

/// Unified geometry computed once per event or frame so hit-testing and drawing never disagree.
#[derive(Clone, Copy, Debug)]
struct Layout {
    dp_w: f32,
    dp_h: f32,
    density: f32,
    gui_w: f32,
    gui_h: f32,
    gui_scale: f32,
    // Top bar pills
    top_chat: RectDp,
    top_perspective: RectDp,
    top_style: RectDp,
    top_pause: RectDp,
    // Hotbar + [•••] inventory button in dp (for exclusion / rendering)
    hotbar_excl_dp: RectDp,
    inv_btn_dp: RectDp,
    // Joystick mode left controls
    stick_rest: CircleDp,
    sprint_pill: RectDp,
    // Classic D-pad left cells
    dpad_up: RectDp,
    dpad_down: RectDp,
    dpad_left: RectDp,
    dpad_right: RectDp,
    dpad_center: RectDp,
    dpad_up_left: RectDp,
    dpad_up_right: RectDp,
    // Joystick mode right action cluster
    joy_fly_up: CircleDp,
    joy_fly_down: CircleDp,
    joy_jump: CircleDp,
    joy_sneak: CircleDp,
    joy_attack: CircleDp,
    joy_use: CircleDp,
    joy_swap: CircleDp,
    joy_dismount: CircleDp,
    // Classic D-pad mode right controls
    dpad_jump: CircleDp,
    dpad_fly_up: RectDp,
    dpad_fly_center: RectDp,
    dpad_fly_down: RectDp,
    dpad_swap: CircleDp,
    dpad_dismount: CircleDp,
    scale: f32,
}

impl Layout {
    #[cfg(test)]
    fn from_context(ctx: &TouchContext) -> Self {
        Self::from_context_with(ctx, &crate::extras::TouchSettings::default())
    }

    fn from_context_with(ctx: &TouchContext, settings: &crate::extras::TouchSettings) -> Self {
        let (dp_w, dp_h, density) = dp_metrics(ctx.screen_px);
        let gui_scale = ctx.gui_scale.max(1.0);
        let gui_w = if ctx.gui_size.0 > 0.0 {
            ctx.gui_size.0
        } else {
            (ctx.screen_px[0] as f32).max(1.0) / gui_scale
        };
        let gui_h = if ctx.gui_size.1 > 0.0 {
            ctx.gui_size.1
        } else {
            (ctx.screen_px[1] as f32).max(1.0) / gui_scale
        };
        Self::build(dp_w, dp_h, density, gui_w, gui_h, gui_scale, settings)
    }

    fn from_ui_with(ui: &Ui, settings: &crate::extras::TouchSettings) -> Self {
        Self::build(
            ui.w,
            ui.h,
            ui.density,
            ui.batch.width,
            ui.batch.height,
            ui.batch.scale.max(1.0),
            settings,
        )
    }

    fn build(
        dp_w: f32,
        dp_h: f32,
        density: f32,
        gui_w: f32,
        gui_h: f32,
        gui_scale: f32,
        settings: &crate::extras::TouchSettings,
    ) -> Self {
        let s = settings.clamped().button_scale;

        // Centered 4-pill top bar.
        let top_total_w = 4.0 * TOP_PILL_W_DP + 3.0 * TOP_PILL_GAP_DP;
        let top_x0 = (dp_w - top_total_w) * 0.5;
        let step_top = TOP_PILL_W_DP + TOP_PILL_GAP_DP;
        let top_chat = RectDp::new(top_x0, SAFE_TOP_DP, TOP_PILL_W_DP, TOP_PILL_H_DP);
        let top_perspective =
            RectDp::new(top_x0 + step_top, SAFE_TOP_DP, TOP_PILL_W_DP, TOP_PILL_H_DP);
        let top_style = RectDp::new(
            top_x0 + 2.0 * step_top,
            SAFE_TOP_DP,
            TOP_PILL_W_DP,
            TOP_PILL_H_DP,
        );
        let top_pause = RectDp::new(
            top_x0 + 3.0 * step_top,
            SAFE_TOP_DP,
            TOP_PILL_W_DP,
            TOP_PILL_H_DP,
        );

        // Hotbar and [•••] button mapped from vanilla GUI pixels to dp.
        let gui_to_dp = gui_scale / density;
        let center_gui = gui_w * 0.5;
        let hb_left_gui = center_gui - HOTBAR_HALF_W_GUI;
        let inv_left_gui = center_gui + INV_BTN_OFFSET_X_GUI;
        let hotbar_excl_dp = RectDp::new(
            hb_left_gui * gui_to_dp,
            (gui_h - HOTBAR_HIT_H_GUI) * gui_to_dp,
            (inv_left_gui + INV_BTN_SIZE_GUI - hb_left_gui) * gui_to_dp,
            HOTBAR_HIT_H_GUI * gui_to_dp,
        );
        let inv_btn_dp = RectDp::new(
            inv_left_gui * gui_to_dp,
            (gui_h - HOTBAR_DRAW_H_GUI) * gui_to_dp,
            INV_BTN_SIZE_GUI * gui_to_dp,
            INV_BTN_SIZE_GUI * gui_to_dp,
        );

        // Modern PE Joystick resting position and Sprint toggle pill.
        let stick_r = STICK_RADIUS_DP * s;
        let stick_cx = SAFE_LEFT_DP + 22.0 * s + stick_r;
        let stick_cy = dp_h - SAFE_BOTTOM_DP - 22.0 * s - stick_r;
        let stick_rest = CircleDp::new(stick_cx, stick_cy, stick_r);
        let sprint_pill = RectDp::new(
            stick_cx - 24.0 * s,
            stick_cy - stick_r - 38.0 * s,
            48.0 * s,
            26.0 * s,
        );

        // Classic PE 5-button cross D-pad (+ dynamic ↖ / ↗ diagonal cells).
        let dpad_cell = DPAD_CELL_DP * s;
        let dpad_gap = DPAD_GAP_DP * s;
        let dpad_step = dpad_cell + dpad_gap;
        let dpad_x0 = SAFE_LEFT_DP + 12.0;
        let dpad_y0 = dp_h - SAFE_BOTTOM_DP - (3.0 * dpad_cell + 2.0 * dpad_gap) - 8.0;
        let cell = |col: f32, row: f32| {
            RectDp::new(
                dpad_x0 + col * dpad_step,
                dpad_y0 + row * dpad_step,
                dpad_cell,
                dpad_cell,
            )
        };
        let dpad_up_left = cell(0.0, 0.0);
        let dpad_up = cell(1.0, 0.0);
        let dpad_up_right = cell(2.0, 0.0);
        let dpad_left = cell(0.0, 1.0);
        let dpad_center = cell(1.0, 1.0);
        let dpad_right = cell(2.0, 1.0);
        let dpad_down = cell(1.0, 2.0);

        // Right-side anchor respecting safe-area insets.
        let rx = dp_w - SAFE_RIGHT_DP;
        let by = dp_h - SAFE_BOTTOM_DP;

        // Modern PE Joystick ergonomic right-side action cluster.
        // Fly Up is always the upper slot and Fly Down the lower slot; on ground,
        // `swap_jump_sneak` swaps the Jump and Sneak button positions.
        let joy_fly_down = CircleDp::new(rx - 30.0 * s, by - 28.0 * s, 22.0 * s);
        let joy_fly_up = CircleDp::new(rx - 30.0 * s, by - 92.0 * s, 26.0 * s);
        let (joy_jump, joy_sneak) = if settings.swap_jump_sneak {
            (joy_fly_down, joy_fly_up)
        } else {
            (joy_fly_up, joy_fly_down)
        };
        let joy_attack = CircleDp::new(rx - 102.0 * s, by - 60.0 * s, 28.0 * s);
        let joy_use = CircleDp::new(rx - 94.0 * s, by - 128.0 * s, 24.0 * s);
        let joy_swap = CircleDp::new(rx - 30.0 * s, by - 152.0 * s, 18.0 * s);
        let joy_dismount = CircleDp::new(rx - 156.0 * s, by - 104.0 * s, 18.0 * s);

        // Classic PE D-Pad right-side Jump / vertical Fly stack + Swap / Dismount.
        let dpad_jump = CircleDp::new(rx - 44.0 * s, by - 64.0 * s, 27.0 * s);
        let dpad_fly_up = RectDp::new(rx - 66.0 * s, by - 142.0 * s, 44.0 * s, 40.0 * s);
        let dpad_fly_center = RectDp::new(rx - 66.0 * s, by - 96.0 * s, 44.0 * s, 36.0 * s);
        let dpad_fly_down = RectDp::new(rx - 66.0 * s, by - 54.0 * s, 44.0 * s, 40.0 * s);
        let dpad_swap = CircleDp::new(rx - 44.0 * s, by - 168.0 * s, 18.0 * s);
        let dpad_dismount = CircleDp::new(rx - 108.0 * s, by - 64.0 * s, 18.0 * s);

        Self {
            dp_w,
            dp_h,
            density,
            gui_w,
            gui_h,
            gui_scale,
            top_chat,
            top_perspective,
            top_style,
            top_pause,
            hotbar_excl_dp,
            inv_btn_dp,
            stick_rest,
            sprint_pill,
            dpad_up,
            dpad_down,
            dpad_left,
            dpad_right,
            dpad_center,
            dpad_up_left,
            dpad_up_right,
            joy_fly_up,
            joy_fly_down,
            joy_jump,
            joy_sneak,
            joy_attack,
            joy_use,
            joy_swap,
            joy_dismount,
            dpad_jump,
            dpad_fly_up,
            dpad_fly_center,
            dpad_fly_down,
            dpad_swap,
            dpad_dismount,
            scale: s,
        }
    }

    fn px_to_dp(&self, pos: PhysicalPosition<f64>) -> [f32; 2] {
        [pos.x as f32 / self.density, pos.y as f32 / self.density]
    }

    fn px_to_gui(&self, pos: PhysicalPosition<f64>) -> [f32; 2] {
        [pos.x as f32 / self.gui_scale, pos.y as f32 / self.gui_scale]
    }

    /// Hit-test vanilla hotbar slots `0..9` in GUI pixels.
    fn hit_hotbar_slot(&self, gui: [f32; 2]) -> Option<usize> {
        let center = self.gui_w * 0.5;
        let left = center - HOTBAR_HALF_W_GUI;
        let right = center + HOTBAR_HALF_W_GUI;
        let top = self.gui_h - HOTBAR_HIT_H_GUI;
        if (left..=right).contains(&gui[0]) && (top..=self.gui_h).contains(&gui[1]) {
            let slot = ((gui[0] - left) / HOTBAR_SLOT_W_GUI)
                .floor()
                .clamp(0.0, 8.0) as usize;
            Some(slot)
        } else {
            None
        }
    }

    /// Hit-test the `[•••]` inventory button flush right of hotbar slot 9.
    fn hit_inventory_button(&self, gui: [f32; 2]) -> bool {
        let center = self.gui_w * 0.5;
        let left = center + INV_BTN_OFFSET_X_GUI;
        let right = left + INV_BTN_SIZE_GUI;
        let top = self.gui_h - HOTBAR_HIT_H_GUI;
        (left..=right).contains(&gui[0]) && (top..=self.gui_h).contains(&gui[1])
    }

    /// Hit-test the top bar pills.
    fn hit_top_bar(&self, dp: [f32; 2]) -> Option<TopAction> {
        if self.top_chat.contains(dp) {
            Some(TopAction::Chat)
        } else if self.top_perspective.contains(dp) {
            Some(TopAction::Perspective)
        } else if self.top_style.contains(dp) {
            Some(TopAction::Style)
        } else if self.top_pause.contains(dp) {
            Some(TopAction::Pause)
        } else {
            None
        }
    }

    /// Whether a dp point is inside the left floating-joystick movement zone.
    fn in_left_move_zone(&self, dp: [f32; 2]) -> bool {
        (0.0..=self.dp_w * LEFT_MOVE_ZONE_FRAC).contains(&dp[0])
            && dp[1] > TOP_BAR_BOTTOM_DP
            && !self.hotbar_excl_dp.contains(dp)
    }

    /// Clamp the floating joystick anchor so the ring stays comfortably on screen.
    fn clamp_stick_anchor(&self, dp: [f32; 2]) -> [f32; 2] {
        let half_r = self.stick_rest.r * 0.5;
        let min_x = SAFE_LEFT_DP + half_r;
        let max_x = (self.dp_w * LEFT_MOVE_ZONE_FRAC - half_r).max(min_x);
        let min_y = TOP_BAR_BOTTOM_DP + half_r;
        let max_y = (self.dp_h - SAFE_BOTTOM_DP - half_r).max(min_y);
        [dp[0].clamp(min_x, max_x), dp[1].clamp(min_y, max_y)]
    }

    /// Hit-test the classic PE D-pad cells; `diagonals` enables the `↖`/`↗` cells.
    fn hit_dpad(&self, dp: [f32; 2], diagonals: bool) -> Option<DpadCell> {
        if self.dpad_up.contains(dp) {
            Some(DpadCell::Forward)
        } else if self.dpad_down.contains(dp) {
            Some(DpadCell::Back)
        } else if self.dpad_left.contains(dp) {
            Some(DpadCell::Left)
        } else if self.dpad_right.contains(dp) {
            Some(DpadCell::Right)
        } else if self.dpad_center.contains(dp) {
            Some(DpadCell::Center)
        } else if diagonals && self.dpad_up_left.contains(dp) {
            Some(DpadCell::ForwardLeft)
        } else if diagonals && self.dpad_up_right.contains(dp) {
            Some(DpadCell::ForwardRight)
        } else {
            None
        }
    }

    /// Resolve a finger sliding between Fly Up and Fly Down in Joystick mode.
    fn joy_fly_slide(&self, dp: [f32; 2]) -> FlySlide {
        let min_x = self.joy_fly_up.cx - 44.0 * self.scale;
        let max_x = self.joy_fly_up.cx + 44.0 * self.scale;
        let min_y = self.joy_fly_up.cy - self.joy_fly_up.r - 12.0 * self.scale;
        let max_y = self.joy_fly_down.cy + self.joy_fly_down.r + 12.0 * self.scale;
        if !(min_x..=max_x).contains(&dp[0]) || !(min_y..=max_y).contains(&dp[1]) {
            return FlySlide::None;
        }
        let mid_y = (self.joy_fly_up.cy + self.joy_fly_down.cy) * 0.5;
        if dp[1] <= mid_y {
            FlySlide::Up
        } else {
            FlySlide::Down
        }
    }

    /// Resolve a finger sliding across the 3-button Fly Up / Center / Fly Down stack in D-pad mode.
    fn dpad_fly_slide(&self, dp: [f32; 2]) -> FlySlide {
        let min_x = self.dpad_fly_up.x - 14.0;
        let max_x = self.dpad_fly_up.x + self.dpad_fly_up.w + 14.0;
        let min_y = self.dpad_fly_up.y - 12.0;
        let max_y = self.dpad_fly_down.y + self.dpad_fly_down.h + 12.0;
        if !(min_x..=max_x).contains(&dp[0]) || !(min_y..=max_y).contains(&dp[1]) {
            return FlySlide::None;
        }
        let up_cut = self.dpad_fly_up.y + self.dpad_fly_up.h + 3.0;
        let down_cut = self.dpad_fly_down.y - 3.0;
        if dp[1] <= up_cut {
            FlySlide::Up
        } else if dp[1] >= down_cut {
            FlySlide::Down
        } else {
            FlySlide::Center
        }
    }
}

// ---- Internal touch state ----

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TopAction {
    Chat,
    Perspective,
    Style,
    Pause,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum DpadCell {
    Forward,
    Back,
    Left,
    Right,
    Center,
    ForwardLeft,
    ForwardRight,
}

impl DpadCell {
    fn is_forward_group(self) -> bool {
        matches!(
            self,
            DpadCell::Forward | DpadCell::ForwardLeft | DpadCell::ForwardRight
        )
    }

    fn stick_vector(self) -> [f32; 2] {
        match self {
            DpadCell::Forward => [0.0, 1.0],
            DpadCell::Back => [0.0, -1.0],
            DpadCell::Left => [-1.0, 0.0],
            DpadCell::Right => [1.0, 0.0],
            DpadCell::ForwardLeft => [-FRAC_1_SQRT_2, FRAC_1_SQRT_2],
            DpadCell::ForwardRight => [FRAC_1_SQRT_2, FRAC_1_SQRT_2],
            DpadCell::Center => [0.0, 0.0],
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum FlySlide {
    None,
    Up,
    Center,
    Down,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PulseKind {
    Button(Button),
    LeftTrigger,
    RightTrigger,
}

#[derive(Clone, Copy, Debug)]
struct ButtonPulse {
    kind: PulseKind,
    until: Instant,
}

/// Synthetic two-edge `Button::South` sequence for D-pad Fly Center double-tap toggle.
#[derive(Clone, Copy, Debug)]
struct DoubleJumpSeq {
    started_at: Instant,
}

impl DoubleJumpSeq {
    fn active(&self, now: Instant) -> Option<bool> {
        let elapsed = now.saturating_duration_since(self.started_at);
        if elapsed < DOUBLE_JUMP_STEP {
            Some(true)
        } else if elapsed < DOUBLE_JUMP_STEP * 2 {
            Some(false)
        } else if elapsed < DOUBLE_JUMP_STEP * 3 {
            Some(true)
        } else {
            None
        }
    }
}

#[derive(Clone, Copy, Debug)]
enum ViewportPhase {
    Pending {
        start_dp: [f32; 2],
        last_dp: [f32; 2],
        started_at: Instant,
        target: TouchTarget,
        can_hold_use_in_air: bool,
        spectator: bool,
    },
    FreeLook {
        last_dp: [f32; 2],
    },
    Holding {
        last_dp: [f32; 2],
        /// `true` holds `LeftTrigger` (use in air); `false` holds `RightTrigger` (mining + circle).
        use_action: bool,
    },
}

#[derive(Clone, Copy, Debug)]
enum FingerRole {
    TopButton(TopAction),
    HotbarSlot {
        slot: usize,
        start_dp: [f32; 2],
        started_at: Instant,
        dropped: bool,
        cancelled_hold: bool,
    },
    InventoryButton,
    SprintPill,
    Joystick {
        anchor_dp: [f32; 2],
        vector: [f32; 2],
        sprint_latched: bool,
    },
    Dpad {
        cell: Option<DpadCell>,
        forward_engaged: bool,
        started_on_center: bool,
        stayed_on_center: bool,
        triggered_double_tap: bool,
    },
    Jump,
    FlySlider {
        state: FlySlide,
        started_on_center: bool,
        stayed_on_center: bool,
        triggered_double_tap: bool,
    },
    SneakButton,
    AttackButton {
        last_dp: [f32; 2],
    },
    UseButton {
        last_dp: [f32; 2],
    },
    SwapOffhand,
    Dismount,
    Viewport(ViewportPhase),
}

#[derive(Clone, Copy, Debug)]
struct Finger {
    id: u64,
    role: FingerRole,
}

// ---- TouchControls ----

/// Multi-touch Pocket Edition gameplay controller and HUD overlay renderer.
#[derive(Clone, Debug)]
pub struct TouchControls {
    visible: bool,
    style: TouchStyle,
    settings: crate::extras::TouchSettings,
    fingers: Vec<Finger>,
    pulses: Vec<ButtonPulse>,
    fly_descend_active: bool,
    sprint_lock: bool,
    last_jump_tap: Option<Instant>,
    last_dpad_center_tap: Option<Instant>,
    last_fly_center_tap: Option<Instant>,
    double_jump_seq: Option<DoubleJumpSeq>,
    last_now: Instant,
}

impl Default for TouchControls {
    fn default() -> Self {
        Self::new(None)
    }
}

impl TouchControls {
    /// Create a new touch controller with an optional saved layout preference (`"joystick"` / `"dpad"`).
    pub fn new(saved_style: Option<&str>) -> Self {
        let visible =
            cfg!(target_os = "ios") || std::env::var_os("HORIZON_TOUCH").is_some_and(|v| v != "0");
        let style = saved_style.map(TouchStyle::parse).unwrap_or_default();
        let settings = crate::extras::TouchSettings {
            style: style.into(),
            ..Default::default()
        };
        Self {
            visible,
            style,
            settings,
            fingers: Vec::new(),
            pulses: Vec::new(),
            fly_descend_active: false,
            sprint_lock: false,
            last_jump_tap: None,
            last_dpad_center_tap: None,
            last_fly_center_tap: None,
            double_jump_seq: None,
            last_now: Instant::now(),
        }
    }

    pub fn visible(&self) -> bool {
        self.visible
    }

    pub fn set_visible(&mut self, visible: bool) {
        self.visible = visible;
    }

    pub fn style(&self) -> TouchStyle {
        self.style
    }

    pub fn set_style(&mut self, style: TouchStyle) {
        self.style = style;
        self.settings.style = style.into();
    }

    pub fn settings(&self) -> crate::extras::TouchSettings {
        self.settings
    }

    /// Apply persisted [`crate::extras::TouchSettings`] live (style, button scale, look
    /// sensitivity, overlay opacity, and jump/sneak swap).
    pub fn apply_settings(&mut self, settings: crate::extras::TouchSettings) {
        let clamped = settings.clamped();
        let next_style: TouchStyle = clamped.style.into();
        if next_style != self.style {
            self.fingers.retain(|f| {
                !matches!(
                    f.role,
                    FingerRole::Joystick { .. } | FingerRole::Dpad { .. }
                )
            });
            self.sprint_lock = false;
        }
        self.style = next_style;
        self.settings = clamped;
    }

    /// Active PE mining circle center in dp, if a viewport finger is currently mining.
    pub fn mining_circle_dp(&self) -> Option<[f32; 2]> {
        self.fingers.iter().find_map(|f| match f.role {
            FingerRole::Viewport(ViewportPhase::Holding {
                last_dp,
                use_action: false,
            }) => Some(last_dp),
            _ => None,
        })
    }

    /// Active hotbar hold-to-drop progress `(slot, 0.0..=1.0)`, if a hotbar slot is currently held.
    pub fn hotbar_drop_progress(&self, now: Instant) -> Option<(usize, f32)> {
        self.fingers.iter().find_map(|f| match f.role {
            FingerRole::HotbarSlot {
                slot,
                started_at,
                dropped: false,
                cancelled_hold: false,
                ..
            } => {
                let frac = now.saturating_duration_since(started_at).as_secs_f32()
                    / HOTBAR_DROP_HOLD.as_secs_f32();
                Some((slot, frac.clamp(0.0, 1.0)))
            }
            _ => None,
        })
    }

    fn push_pulse(&mut self, kind: PulseKind, now: Instant) {
        let until = now + PULSE_DURATION;
        if let Some(existing) = self.pulses.iter_mut().find(|p| p.kind == kind) {
            existing.until = existing.until.max(until);
        } else {
            self.pulses.push(ButtonPulse { kind, until });
        }
    }

    fn sync_fly_descend(&mut self, out: &mut Vec<TouchOutput>) {
        let now_active = self.fingers.iter().any(|f| {
            matches!(
                f.role,
                FingerRole::FlySlider {
                    state: FlySlide::Down,
                    ..
                }
            )
        });
        if now_active != self.fly_descend_active {
            self.fly_descend_active = now_active;
            out.push(TouchOutput::FlyDescend(now_active));
        }
    }

    fn has_joystick_finger(&self) -> bool {
        self.fingers
            .iter()
            .any(|f| matches!(f.role, FingerRole::Joystick { .. }))
    }

    fn dpad_diagonals_visible(&self) -> bool {
        self.fingers.iter().any(|f| {
            matches!(
                f.role,
                FingerRole::Dpad {
                    forward_engaged: true,
                    ..
                }
            )
        })
    }

    /// Process a single touch event in gameplay.
    pub fn on_touch(&mut self, touch: Touch, ctx: &TouchContext, now: Instant) -> Vec<TouchOutput> {
        self.last_now = now;
        let mut out = Vec::new();
        if !touch.location.x.is_finite() || !touch.location.y.is_finite() {
            return out;
        }
        let layout = Layout::from_context_with(ctx, &self.settings);
        let dp = layout.px_to_dp(touch.location);
        let gui = layout.px_to_gui(touch.location);

        match touch.phase {
            TouchPhase::Started => {
                self.visible = true;
                // Defensive cleanup if OS reused an id without a prior Ended.
                self.fingers.retain(|f| f.id != touch.id);
                let role = self.assign_finger(&layout, dp, gui, ctx, now, &mut out);
                self.fingers.push(Finger { id: touch.id, role });
                self.sync_fly_descend(&mut out);
            }
            TouchPhase::Moved => {
                self.handle_move(touch.id, &layout, dp, ctx, now, &mut out);
                self.sync_fly_descend(&mut out);
            }
            TouchPhase::Ended => {
                self.handle_end(touch.id, dp, now, false);
                self.sync_fly_descend(&mut out);
            }
            TouchPhase::Cancelled => {
                self.handle_end(touch.id, dp, now, true);
                self.sync_fly_descend(&mut out);
            }
        }
        out
    }

    fn assign_finger(
        &mut self,
        layout: &Layout,
        dp: [f32; 2],
        gui: [f32; 2],
        ctx: &TouchContext,
        now: Instant,
        out: &mut Vec<TouchOutput>,
    ) -> FingerRole {
        // 1. Top bar pills.
        if let Some(action) = layout.hit_top_bar(dp) {
            match action {
                TopAction::Chat => self.push_pulse(PulseKind::Button(Button::DPadUp), now),
                TopAction::Perspective => self.push_pulse(PulseKind::Button(Button::Select), now),
                TopAction::Style => {
                    self.style = self.style.toggle();
                    self.settings.style = self.style.into();
                    // Drop any active movement finger when switching between Joystick and D-pad.
                    self.fingers.retain(|f| {
                        !matches!(
                            f.role,
                            FingerRole::Joystick { .. } | FingerRole::Dpad { .. }
                        )
                    });
                    self.sprint_lock = false;
                    out.push(TouchOutput::SaveStyle(self.style));
                }
                TopAction::Pause => self.push_pulse(PulseKind::Button(Button::Start), now),
            }
            return FingerRole::TopButton(action);
        }

        // 2. Vanilla hotbar slots & [•••] inventory button (GUI space).
        if let Some(slot) = layout.hit_hotbar_slot(gui) {
            out.push(TouchOutput::SelectHotbar(slot));
            return FingerRole::HotbarSlot {
                slot,
                start_dp: dp,
                started_at: now,
                dropped: false,
                cancelled_hold: false,
            };
        }
        if layout.hit_inventory_button(gui) {
            self.push_pulse(PulseKind::Button(Button::North), now);
            return FingerRole::InventoryButton;
        }

        // 3. Right-side action controls.
        match self.style {
            TouchStyle::Joystick => {
                if ctx.flying {
                    if layout.joy_fly_up.contains(dp) {
                        self.record_jump_tap(ctx.may_fly, now);
                        return FingerRole::FlySlider {
                            state: FlySlide::Up,
                            started_on_center: false,
                            stayed_on_center: false,
                            triggered_double_tap: false,
                        };
                    }
                    if layout.joy_fly_down.contains(dp) {
                        return FingerRole::FlySlider {
                            state: FlySlide::Down,
                            started_on_center: false,
                            stayed_on_center: false,
                            triggered_double_tap: false,
                        };
                    }
                } else {
                    if layout.joy_jump.contains(dp) {
                        self.record_jump_tap(ctx.may_fly, now);
                        return FingerRole::Jump;
                    }
                    if layout.joy_sneak.contains(dp) {
                        self.push_pulse(PulseKind::Button(Button::RightStick), now);
                        return FingerRole::SneakButton;
                    }
                }

                if !ctx.spectator {
                    if layout.joy_attack.contains(dp) {
                        return FingerRole::AttackButton { last_dp: dp };
                    }
                    if layout.joy_use.contains(dp) {
                        return FingerRole::UseButton { last_dp: dp };
                    }
                    if ctx.has_offhand_or_main && layout.joy_swap.contains(dp) {
                        self.push_pulse(PulseKind::Button(Button::West), now);
                        return FingerRole::SwapOffhand;
                    }
                }
                if ctx.riding && layout.joy_dismount.contains(dp) {
                    self.push_pulse(PulseKind::Button(Button::RightStick), now);
                    return FingerRole::Dismount;
                }
            }
            TouchStyle::Dpad => {
                if ctx.flying {
                    if layout.dpad_fly_up.contains(dp) {
                        return FingerRole::FlySlider {
                            state: FlySlide::Up,
                            started_on_center: false,
                            stayed_on_center: false,
                            triggered_double_tap: false,
                        };
                    }
                    if layout.dpad_fly_center.contains(dp) {
                        let triggered_double_tap = self.last_fly_center_tap.is_some_and(|prev| {
                            now.saturating_duration_since(prev) <= DOUBLE_TAP_WINDOW
                        });
                        if triggered_double_tap {
                            self.last_fly_center_tap = None;
                            self.double_jump_seq = Some(DoubleJumpSeq { started_at: now });
                        }
                        return FingerRole::FlySlider {
                            state: FlySlide::Center,
                            started_on_center: true,
                            stayed_on_center: true,
                            triggered_double_tap,
                        };
                    }
                    if layout.dpad_fly_down.contains(dp) {
                        return FingerRole::FlySlider {
                            state: FlySlide::Down,
                            started_on_center: false,
                            stayed_on_center: false,
                            triggered_double_tap: false,
                        };
                    }
                } else if layout.dpad_jump.contains(dp) {
                    self.record_jump_tap(ctx.may_fly, now);
                    return FingerRole::Jump;
                }

                if !ctx.spectator && ctx.has_offhand_or_main && layout.dpad_swap.contains(dp) {
                    self.push_pulse(PulseKind::Button(Button::West), now);
                    return FingerRole::SwapOffhand;
                }
                if ctx.riding && layout.dpad_dismount.contains(dp) {
                    self.push_pulse(PulseKind::Button(Button::RightStick), now);
                    return FingerRole::Dismount;
                }
            }
        }

        // 4. Left-side movement controls.
        match self.style {
            TouchStyle::Joystick => {
                if layout.sprint_pill.contains(dp) {
                    self.sprint_lock = !self.sprint_lock;
                    if self.sprint_lock {
                        self.push_pulse(PulseKind::Button(Button::LeftStick), now);
                    }
                    return FingerRole::SprintPill;
                }
                if !self.has_joystick_finger() && layout.in_left_move_zone(dp) {
                    let anchor_dp = layout.clamp_stick_anchor(dp);
                    return FingerRole::Joystick {
                        anchor_dp,
                        vector: [0.0, 0.0],
                        sprint_latched: false,
                    };
                }
            }
            TouchStyle::Dpad => {
                let diag = self.dpad_diagonals_visible();
                if let Some(cell) = layout.hit_dpad(dp, diag) {
                    let started_on_center = cell == DpadCell::Center;
                    let triggered_double_tap = started_on_center
                        && self.last_dpad_center_tap.is_some_and(|prev| {
                            now.saturating_duration_since(prev) <= DOUBLE_TAP_WINDOW
                        });
                    if triggered_double_tap {
                        self.last_dpad_center_tap = None;
                        self.push_pulse(PulseKind::Button(Button::RightStick), now);
                    }
                    return FingerRole::Dpad {
                        cell: Some(cell),
                        forward_engaged: cell.is_forward_group(),
                        started_on_center,
                        stayed_on_center: started_on_center,
                        triggered_double_tap,
                    };
                }
            }
        }

        // 5. Open viewport gesture recognizer (free-look / quick tap / hold mine or use).
        FingerRole::Viewport(ViewportPhase::Pending {
            start_dp: dp,
            last_dp: dp,
            started_at: now,
            target: ctx.target,
            can_hold_use_in_air: ctx.can_hold_use_in_air,
            spectator: ctx.spectator,
        })
    }

    fn record_jump_tap(&mut self, may_fly: bool, now: Instant) {
        if !may_fly {
            self.last_jump_tap = None;
            return;
        }
        // Clear any synthetic sequence so direct Jump edges drive vanilla cleanly.
        self.double_jump_seq = None;
        if self
            .last_jump_tap
            .is_some_and(|prev| now.saturating_duration_since(prev) <= DOUBLE_TAP_WINDOW)
        {
            self.last_jump_tap = None;
        } else {
            self.last_jump_tap = Some(now);
        }
    }

    fn handle_move(
        &mut self,
        id: u64,
        layout: &Layout,
        dp: [f32; 2],
        ctx: &TouchContext,
        now: Instant,
        out: &mut Vec<TouchOutput>,
    ) {
        let Some(idx) = self.fingers.iter().position(|f| f.id == id) else {
            return;
        };
        let mut pulse_sprint = false;
        let style = self.style;
        let sens = self.settings.sensitivity;
        let stick_r = layout.stick_rest.r.max(1.0);
        match &mut self.fingers[idx].role {
            FingerRole::Joystick {
                anchor_dp,
                vector,
                sprint_latched,
            } => {
                let raw_x = (dp[0] - anchor_dp[0]) / stick_r;
                let raw_y = -(dp[1] - anchor_dp[1]) / stick_r;
                let len = raw_x.hypot(raw_y);
                *vector = if len > 1.0 {
                    [raw_x / len, raw_y / len]
                } else {
                    [raw_x, raw_y]
                };
                if vector[1] >= STICK_SPRINT_Y_THRESHOLD {
                    if !*sprint_latched {
                        *sprint_latched = true;
                        pulse_sprint = true;
                    }
                } else if vector[1] < STICK_SPRINT_RESET_Y {
                    *sprint_latched = false;
                }
            }
            FingerRole::Dpad {
                cell,
                forward_engaged,
                stayed_on_center,
                ..
            } => {
                let hit = layout.hit_dpad(dp, *forward_engaged);
                *cell = hit;
                if hit != Some(DpadCell::Center) {
                    *stayed_on_center = false;
                }
                *forward_engaged = hit.is_some_and(DpadCell::is_forward_group);
            }
            FingerRole::FlySlider {
                state,
                stayed_on_center,
                ..
            } => {
                if !ctx.flying {
                    *state = FlySlide::None;
                    *stayed_on_center = false;
                } else {
                    let next = match style {
                        TouchStyle::Joystick => layout.joy_fly_slide(dp),
                        TouchStyle::Dpad => layout.dpad_fly_slide(dp),
                    };
                    if next != FlySlide::Center {
                        *stayed_on_center = false;
                    }
                    *state = next;
                }
            }
            FingerRole::AttackButton { last_dp } | FingerRole::UseButton { last_dp } => {
                let dx_dp = dp[0] - last_dp[0];
                let dy_dp = dp[1] - last_dp[1];
                *last_dp = dp;
                if dx_dp != 0.0 || dy_dp != 0.0 {
                    out.push(TouchOutput::Look {
                        dx_dp: dx_dp * sens,
                        dy_dp: dy_dp * sens,
                    });
                }
            }
            FingerRole::HotbarSlot {
                start_dp,
                cancelled_hold,
                ..
            } => {
                if (dp[0] - start_dp[0]).hypot(dp[1] - start_dp[1]) > HOTBAR_HOLD_SLOP_DP {
                    *cancelled_hold = true;
                }
            }
            FingerRole::Viewport(phase) => {
                let transition = match phase {
                    ViewportPhase::Pending {
                        start_dp,
                        last_dp,
                        started_at,
                        target,
                        can_hold_use_in_air,
                        spectator,
                    } => {
                        let travel = (dp[0] - start_dp[0]).hypot(dp[1] - start_dp[1]);
                        if travel > LOOK_SLOP_DP {
                            let dx_dp = dp[0] - last_dp[0];
                            let dy_dp = dp[1] - last_dp[1];
                            if dx_dp != 0.0 || dy_dp != 0.0 {
                                out.push(TouchOutput::Look {
                                    dx_dp: dx_dp * sens,
                                    dy_dp: dy_dp * sens,
                                });
                            }
                            Some(ViewportPhase::FreeLook { last_dp: dp })
                        } else if now.saturating_duration_since(*started_at)
                            >= VIEWPORT_HOLD_THRESHOLD
                            && !ctx.spectator
                        {
                            Some(ViewportPhase::Holding {
                                last_dp: dp,
                                use_action: ctx.can_hold_use_in_air,
                            })
                        } else {
                            *last_dp = dp;
                            *target = ctx.target;
                            *can_hold_use_in_air = ctx.can_hold_use_in_air;
                            *spectator = ctx.spectator;
                            None
                        }
                    }
                    ViewportPhase::FreeLook { last_dp }
                    | ViewportPhase::Holding { last_dp, .. } => {
                        let dx_dp = dp[0] - last_dp[0];
                        let dy_dp = dp[1] - last_dp[1];
                        *last_dp = dp;
                        if dx_dp != 0.0 || dy_dp != 0.0 {
                            out.push(TouchOutput::Look {
                                dx_dp: dx_dp * sens,
                                dy_dp: dy_dp * sens,
                            });
                        }
                        None
                    }
                };
                if let Some(next) = transition {
                    *phase = next;
                }
            }
            FingerRole::TopButton(_)
            | FingerRole::InventoryButton
            | FingerRole::SprintPill
            | FingerRole::Jump
            | FingerRole::SneakButton
            | FingerRole::SwapOffhand
            | FingerRole::Dismount => {}
        }
        if pulse_sprint {
            self.push_pulse(PulseKind::Button(Button::LeftStick), now);
        }
    }

    fn handle_end(&mut self, id: u64, dp: [f32; 2], now: Instant, cancelled: bool) {
        let Some(idx) = self.fingers.iter().position(|f| f.id == id) else {
            return;
        };
        let finger = self.fingers.remove(idx);
        if cancelled {
            return;
        }
        match finger.role {
            FingerRole::Dpad {
                started_on_center: true,
                stayed_on_center: true,
                triggered_double_tap: false,
                ..
            } => {
                self.last_dpad_center_tap = Some(now);
            }
            FingerRole::FlySlider {
                started_on_center: true,
                stayed_on_center: true,
                triggered_double_tap: false,
                ..
            } => {
                self.last_fly_center_tap = Some(now);
            }
            FingerRole::Viewport(ViewportPhase::Pending {
                start_dp,
                started_at,
                target,
                ..
            }) => {
                let travel = (dp[0] - start_dp[0]).hypot(dp[1] - start_dp[1]);
                if travel <= LOOK_SLOP_DP
                    && now.saturating_duration_since(started_at) < VIEWPORT_QUICK_TAP_MAX
                {
                    let kind = match target {
                        TouchTarget::AttackEntity => PulseKind::RightTrigger,
                        TouchTarget::InteractEntity | TouchTarget::BlockOrAir => {
                            PulseKind::LeftTrigger
                        }
                    };
                    self.push_pulse(kind, now);
                }
            }
            _ => {}
        }
    }

    /// Advance hold timers (viewport 180 ms mine/use latch, hotbar 450 ms drop stack) and expire pulses.
    pub fn tick(&mut self, now: Instant) -> Vec<TouchOutput> {
        self.last_now = now;
        let mut out = Vec::new();
        self.pulses.retain(|p| now < p.until);
        if let Some(seq) = self.double_jump_seq
            && seq.active(now).is_none()
        {
            self.double_jump_seq = None;
        }

        for finger in &mut self.fingers {
            match &mut finger.role {
                FingerRole::Viewport(phase) => {
                    if let ViewportPhase::Pending {
                        last_dp,
                        started_at,
                        can_hold_use_in_air,
                        spectator,
                        ..
                    } = *phase
                        && !spectator
                        && now.saturating_duration_since(started_at) >= VIEWPORT_HOLD_THRESHOLD
                    {
                        *phase = ViewportPhase::Holding {
                            last_dp,
                            use_action: can_hold_use_in_air,
                        };
                    }
                }
                FingerRole::HotbarSlot {
                    started_at,
                    dropped,
                    cancelled_hold,
                    ..
                } if !*dropped
                    && !*cancelled_hold
                    && now.saturating_duration_since(*started_at) >= HOTBAR_DROP_HOLD =>
                {
                    *dropped = true;
                    out.push(TouchOutput::DropSelectedStack);
                }
                _ => {}
            }
        }
        out
    }

    /// Synchronize active flight controls with the player's current flight state.
    ///
    /// When the player lands (`!flying`) while holding Fly Down stationary, clear active
    /// flight-slider state and emit [`TouchOutput::FlyDescend(false)`] so landing never
    /// leaves sneak/descend stuck until the finger moves or lifts.
    pub fn sync_flying(&mut self, flying: bool) -> Vec<TouchOutput> {
        let mut out = Vec::new();
        if !flying {
            for finger in &mut self.fingers {
                if let FingerRole::FlySlider {
                    state,
                    stayed_on_center,
                    ..
                } = &mut finger.role
                {
                    *state = FlySlide::None;
                    *stayed_on_center = false;
                }
            }
            self.sync_fly_descend(&mut out);
        }
        out
    }

    /// Snapshot current touch inputs as a [`PadState`] merged into the game's controller pipeline.
    pub fn pad_state(&self, settings: &PadSettings) -> PadState {
        let mut state = PadState::default();

        // Active one-shot pulses.
        for pulse in &self.pulses {
            match pulse.kind {
                PulseKind::Button(b) => state.set(b, true),
                PulseKind::LeftTrigger => state.triggers[0] = 1.0,
                PulseKind::RightTrigger => state.triggers[1] = 1.0,
            }
        }

        // Synthetic double-jump sequence (D-pad Fly Center double-tap).
        if let Some(seq) = self.double_jump_seq
            && seq.active(self.last_now) == Some(true)
        {
            state.set(Button::South, true);
        }

        let mut stick = [0.0_f32; 2];
        let mut sprint_held = false;

        for finger in &self.fingers {
            match finger.role {
                FingerRole::Joystick {
                    vector,
                    sprint_latched,
                    ..
                } => {
                    stick = vector;
                    if (sprint_latched && vector[1] >= STICK_SPRINT_Y_THRESHOLD)
                        || (self.sprint_lock && vector[1] > 0.3)
                    {
                        sprint_held = true;
                    }
                }
                FingerRole::Dpad {
                    cell: Some(cell), ..
                } => {
                    stick = cell.stick_vector();
                }
                FingerRole::Jump
                | FingerRole::FlySlider {
                    state: FlySlide::Up,
                    ..
                } => {
                    state.set(Button::South, true);
                }
                FingerRole::AttackButton { .. } => {
                    state.triggers[1] = 1.0;
                }
                FingerRole::UseButton { .. } => {
                    state.triggers[0] = 1.0;
                }
                FingerRole::Viewport(ViewportPhase::Holding { use_action, .. }) => {
                    if use_action {
                        state.triggers[0] = 1.0;
                    } else {
                        state.triggers[1] = 1.0;
                    }
                }
                _ => {}
            }
        }

        if stick[0].hypot(stick[1]) > settings.move_deadzone {
            state.left = stick;
        }
        if sprint_held {
            state.set(Button::LeftStick, true);
        }

        state
    }

    /// Returns `true` if any virtual button, trigger, or movement stick input is currently active.
    pub fn has_pad_input(&self) -> bool {
        let state = self.pad_state(&PadSettings::default());
        state.buttons != 0
            || state.left != [0.0, 0.0]
            || state.right != [0.0, 0.0]
            || state.triggers != [0.0, 0.0]
    }

    /// Release all active touches and pulses (for example when opening a menu or losing focus).
    pub fn cancel(&mut self) -> Vec<TouchOutput> {
        self.fingers.clear();
        self.pulses.clear();
        self.double_jump_seq = None;
        let mut out = Vec::new();
        if self.fly_descend_active {
            self.fly_descend_active = false;
            out.push(TouchOutput::FlyDescend(false));
        }
        out
    }

    /// Render all gameplay touch overlays (top bar, movement controls, action cluster, hotbar
    /// `[•••]` button, hold-to-drop progress bar, and expanding PE mining circle).
    pub fn draw_gameplay(
        &self,
        atlas: &HudAtlas,
        batch: &mut HudBatch,
        ctx: &TouchContext,
        now: Instant,
    ) {
        if !self.visible {
            return;
        }
        let start_vertex = batch.vertices.len();
        {
            let mut ui = Ui::new(atlas, batch, (0.0, 0.0));
            let layout = Layout::from_ui_with(&ui, &self.settings);

            self.draw_top_bar(&mut ui, &layout);
            match self.style {
                TouchStyle::Joystick => {
                    self.draw_joystick(&mut ui, &layout, ctx);
                    self.draw_joystick_actions(&mut ui, &layout, ctx);
                }
                TouchStyle::Dpad => {
                    self.draw_dpad(&mut ui, &layout, ctx);
                    self.draw_dpad_actions(&mut ui, &layout, ctx);
                }
            }
            self.draw_hotbar_extras(&mut ui, &layout, now);
            self.draw_mining_circle(&mut ui, ctx);

            ui.finish();
        }
        let factor = (self.settings.opacity / 0.75).clamp(0.25, 1.4);
        if (factor - 1.0).abs() > 1e-4 {
            for v in &mut batch.vertices[start_vertex..] {
                let a = (((v.color >> 24) as f32) * factor)
                    .round()
                    .clamp(0.0, 255.0) as u32;
                v.color = (v.color & 0x00ff_ffff) | (a << 24);
            }
        }
    }

    fn is_top_pressed(&self, action: TopAction) -> bool {
        self.fingers
            .iter()
            .any(|f| matches!(f.role, FingerRole::TopButton(a) if a == action))
    }

    fn draw_top_bar(&self, ui: &mut Ui, layout: &Layout) {
        let pills = [
            (layout.top_chat, TopAction::Chat),
            (layout.top_perspective, TopAction::Perspective),
            (layout.top_style, TopAction::Style),
            (layout.top_pause, TopAction::Pause),
        ];
        for (rect, action) in pills {
            let pressed = self.is_top_pressed(action);
            let (plate, border, ink) = button_colors(pressed, false);
            draw_pill(ui, rect, 10.0, plate, border);
            let c = rect.center();
            match action {
                TopAction::Chat => draw_icon_chat(ui, c, ink),
                TopAction::Perspective => draw_icon_camera(ui, c, ink),
                TopAction::Style => draw_icon_style(ui, c, self.style, ink),
                TopAction::Pause => draw_icon_pause(ui, c, ink),
            }
        }
    }

    fn draw_joystick(&self, ui: &mut Ui, layout: &Layout, ctx: &TouchContext) {
        let s = layout.scale;
        // Compact Sprint toggle pill above the resting joystick.
        let sprint_pressed = self
            .fingers
            .iter()
            .any(|f| matches!(f.role, FingerRole::SprintPill));
        let sprint_on = ctx.sprinting || self.sprint_lock;
        let (sp_fill, sp_border, sp_ink) = button_colors(sprint_pressed, sprint_on);
        draw_pill(ui, layout.sprint_pill, 13.0 * s, sp_fill, sp_border);
        draw_icon_double_right(ui, layout.sprint_pill.center(), 5.5 * s, sp_ink);

        let active_stick = self.fingers.iter().find_map(|f| match f.role {
            FingerRole::Joystick {
                anchor_dp,
                vector,
                sprint_latched,
            } => Some((anchor_dp, vector, sprint_latched)),
            _ => None,
        });

        let (base_center, vector, sprint_ring) = match active_stick {
            Some((anchor, vec, sprint)) => (anchor, vec, sprint),
            None => (layout.stick_rest.center(), [0.0, 0.0], false),
        };
        let active = active_stick.is_some();
        let stick_r = layout.stick_rest.r;
        let knob_r = STICK_KNOB_RADIUS_DP * s;

        // Outer translucent ring.
        let base_circle = CircleDp::new(base_center[0], base_center[1], stick_r);
        let base_fill = if active { PLATE_IDLE } else { PLATE_SUBTLE };
        let base_border = if sprint_ring {
            color::ACCENT
        } else if active {
            BORDER_PRESSED
        } else {
            BORDER_IDLE
        };
        draw_circle(ui, base_circle, base_fill, base_border);

        // Four subtle cardinal notch ticks inside the ring.
        let notch_col = color::hex(0xFFFFFF, if active { 145 } else { 85 });
        let r_tick = stick_r - 8.0 * s;
        draw_chevron_up(
            ui,
            [base_center[0], base_center[1] - r_tick],
            4.5 * s,
            if sprint_ring {
                color::ACCENT
            } else {
                notch_col
            },
        );
        draw_chevron_down(
            ui,
            [base_center[0], base_center[1] + r_tick],
            4.5 * s,
            notch_col,
        );
        draw_chevron_left(
            ui,
            [base_center[0] - r_tick, base_center[1]],
            4.5 * s,
            notch_col,
        );
        draw_chevron_right(
            ui,
            [base_center[0] + r_tick, base_center[1]],
            4.5 * s,
            notch_col,
        );

        // Inner thumb knob displaced by unit-circle vector.
        let knob_cx = base_center[0] + vector[0] * (stick_r - knob_r * 0.5);
        let knob_cy = base_center[1] - vector[1] * (stick_r - knob_r * 0.5);
        let knob = CircleDp::new(knob_cx, knob_cy, knob_r);
        let (k_fill, k_border) = if sprint_ring {
            (color::with_alpha(color::ACCENT, 0.85), BORDER_PRESSED)
        } else if active {
            (color::hex(0xFFFFFF, 165), BORDER_PRESSED)
        } else {
            (color::hex(0xFFFFFF, 85), BORDER_IDLE)
        };
        draw_circle(ui, knob, k_fill, k_border);
    }

    fn draw_joystick_actions(&self, ui: &mut Ui, layout: &Layout, ctx: &TouchContext) {
        let s = layout.scale;
        let jump_pressed = self.fingers.iter().any(|f| {
            matches!(
                f.role,
                FingerRole::Jump
                    | FingerRole::FlySlider {
                        state: FlySlide::Up,
                        ..
                    }
            )
        });
        let fly_down_pressed = self.fingers.iter().any(|f| {
            matches!(
                f.role,
                FingerRole::FlySlider {
                    state: FlySlide::Down,
                    ..
                }
            )
        });
        let sneak_pressed = self
            .fingers
            .iter()
            .any(|f| matches!(f.role, FingerRole::SneakButton));
        let attack_pressed = self
            .fingers
            .iter()
            .any(|f| matches!(f.role, FingerRole::AttackButton { .. }));
        let use_pressed = self
            .fingers
            .iter()
            .any(|f| matches!(f.role, FingerRole::UseButton { .. }));
        let swap_pressed = self
            .fingers
            .iter()
            .any(|f| matches!(f.role, FingerRole::SwapOffhand));
        let dismount_pressed = self
            .fingers
            .iter()
            .any(|f| matches!(f.role, FingerRole::Dismount));

        // Jump / Fly Up and Sneak / Fly Down circles.
        if ctx.flying {
            let (jf, jb, ji) = button_colors(jump_pressed, false);
            draw_circle(ui, layout.joy_fly_up, jf, jb);
            draw_icon_double_up(ui, layout.joy_fly_up.center(), 8.5 * s, ji);

            let (df, db, di) = button_colors(fly_down_pressed, false);
            draw_circle(ui, layout.joy_fly_down, df, db);
            draw_icon_double_down(ui, layout.joy_fly_down.center(), 7.5 * s, di);
        } else {
            let (jf, jb, ji) = button_colors(jump_pressed, false);
            draw_circle(ui, layout.joy_jump, jf, jb);
            draw_icon_arrow_up(ui, layout.joy_jump.center(), 10.0 * s, ji);

            let (sf, sb, si) = button_colors(sneak_pressed, ctx.sneaking);
            draw_circle(ui, layout.joy_sneak, sf, sb);
            draw_icon_sneak(ui, layout.joy_sneak.center(), 8.5 * s, si);
        }

        if !ctx.spectator {
            // Attack / Mine primary circle (sword icon).
            let (af, ab, ai) = button_colors(attack_pressed, false);
            draw_circle(ui, layout.joy_attack, af, ab);
            draw_icon_sword(ui, layout.joy_attack.center(), 11.5 * s, ai);

            // Place / Use circle (isometric block icon).
            let (uf, ub, ui_col) = button_colors(use_pressed, false);
            draw_circle(ui, layout.joy_use, uf, ub);
            draw_icon_cube(ui, layout.joy_use.center(), 9.5 * s, ui_col);

            // Swap Offhand pill.
            if ctx.has_offhand_or_main {
                let (wf, wb, wi) = button_colors(swap_pressed, false);
                draw_circle(ui, layout.joy_swap, wf, wb);
                draw_icon_swap(ui, layout.joy_swap.center(), 7.5 * s, wi);
            }
        }

        // Dismount pill when riding.
        if ctx.riding {
            let (rf, rb, ri) = button_colors(dismount_pressed, false);
            draw_circle(ui, layout.joy_dismount, rf, rb);
            draw_icon_dismount(ui, layout.joy_dismount.center(), 7.0 * s, ri);
        }
    }

    fn draw_dpad(&self, ui: &mut Ui, layout: &Layout, ctx: &TouchContext) {
        let active_cell = self.fingers.iter().find_map(|f| match f.role {
            FingerRole::Dpad { cell, .. } => cell,
            _ => None,
        });
        let show_diag = self.dpad_diagonals_visible();

        let cells = [
            (layout.dpad_up, DpadCell::Forward),
            (layout.dpad_down, DpadCell::Back),
            (layout.dpad_left, DpadCell::Left),
            (layout.dpad_right, DpadCell::Right),
            (layout.dpad_center, DpadCell::Center),
        ];
        for (rect, kind) in cells {
            let pressed = active_cell == Some(kind);
            let accent = kind == DpadCell::Center && ctx.sneaking;
            let (fill, border, ink) = button_colors(pressed, accent);
            draw_pill(ui, rect, 8.0, fill, border);
            let c = rect.center();
            match kind {
                DpadCell::Forward => draw_tri_dir(ui, c, [0.0, -1.0], 8.5, ink),
                DpadCell::Back => draw_tri_dir(ui, c, [0.0, 1.0], 8.5, ink),
                DpadCell::Left => draw_tri_dir(ui, c, [-1.0, 0.0], 8.5, ink),
                DpadCell::Right => draw_tri_dir(ui, c, [1.0, 0.0], 8.5, ink),
                DpadCell::Center => draw_diamond(ui, c, 7.5, ink),
                DpadCell::ForwardLeft | DpadCell::ForwardRight => {}
            }
        }

        // Signature Pocket Edition dynamic diagonal cells while Forward is engaged.
        if show_diag {
            for (rect, kind, dir) in [
                (
                    layout.dpad_up_left,
                    DpadCell::ForwardLeft,
                    [-FRAC_1_SQRT_2, -FRAC_1_SQRT_2],
                ),
                (
                    layout.dpad_up_right,
                    DpadCell::ForwardRight,
                    [FRAC_1_SQRT_2, -FRAC_1_SQRT_2],
                ),
            ] {
                let pressed = active_cell == Some(kind);
                let (fill, border, ink) = button_colors(pressed, false);
                draw_pill(ui, rect, 8.0, fill, border);
                draw_tri_dir(ui, rect.center(), dir, 7.5, ink);
            }
        }
    }

    fn draw_dpad_actions(&self, ui: &mut Ui, layout: &Layout, ctx: &TouchContext) {
        let swap_pressed = self
            .fingers
            .iter()
            .any(|f| matches!(f.role, FingerRole::SwapOffhand));
        let dismount_pressed = self
            .fingers
            .iter()
            .any(|f| matches!(f.role, FingerRole::Dismount));

        if ctx.flying {
            let slide_state = self
                .fingers
                .iter()
                .find_map(|f| match f.role {
                    FingerRole::FlySlider { state, .. } => Some(state),
                    _ => None,
                })
                .unwrap_or(FlySlide::None);

            let (uf, ub, ui_col) = button_colors(slide_state == FlySlide::Up, false);
            draw_pill(ui, layout.dpad_fly_up, 8.0, uf, ub);
            draw_icon_double_up(ui, layout.dpad_fly_up.center(), 7.5, ui_col);

            let (cf, cb, ci) = button_colors(slide_state == FlySlide::Center, true);
            draw_pill(ui, layout.dpad_fly_center, 8.0, cf, cb);
            draw_diamond(ui, layout.dpad_fly_center.center(), 6.5, ci);

            let (df, db, di) = button_colors(slide_state == FlySlide::Down, false);
            draw_pill(ui, layout.dpad_fly_down, 8.0, df, db);
            draw_icon_double_down(ui, layout.dpad_fly_down.center(), 7.5, di);
        } else {
            let jump_pressed = self
                .fingers
                .iter()
                .any(|f| matches!(f.role, FingerRole::Jump));
            let (jf, jb, ji) = button_colors(jump_pressed, false);
            draw_circle(ui, layout.dpad_jump, jf, jb);
            draw_icon_arrow_up(ui, layout.dpad_jump.center(), 10.5, ji);
        }

        if !ctx.spectator && ctx.has_offhand_or_main {
            let (wf, wb, wi) = button_colors(swap_pressed, false);
            draw_circle(ui, layout.dpad_swap, wf, wb);
            draw_icon_swap(ui, layout.dpad_swap.center(), 7.5, wi);
        }
        if ctx.riding {
            let (rf, rb, ri) = button_colors(dismount_pressed, false);
            draw_circle(ui, layout.dpad_dismount, rf, rb);
            draw_icon_dismount(ui, layout.dpad_dismount.center(), 7.0, ri);
        }
    }

    fn draw_hotbar_extras(&self, ui: &mut Ui, layout: &Layout, now: Instant) {
        // Hold-to-drop emerald progress bar over the held hotbar slot.
        if let Some((slot, progress)) = self.hotbar_drop_progress(now)
            && progress > 0.02
        {
            let center_gui = layout.gui_w * 0.5;
            let slot_x = center_gui - HOTBAR_HALF_W_GUI + 1.0 + slot as f32 * HOTBAR_SLOT_W_GUI;
            let slot_y = layout.gui_h - HOTBAR_DRAW_H_GUI + 1.0;
            let slot_w = HOTBAR_SLOT_W_GUI - 2.0;
            let slot_h = HOTBAR_DRAW_H_GUI - 2.0;
            let fill_w = slot_w * progress;
            ui.batch
                .fill(ui.atlas, slot_x, slot_y, fill_w, slot_h, DROP_GREEN_FILL);
            // Crisp progress bar accent strip along the bottom edge of the slot.
            ui.batch.fill(
                ui.atlas,
                slot_x,
                slot_y + slot_h - 2.0,
                fill_w,
                2.0,
                DROP_GREEN_EDGE,
            );
        }

        // [•••] 10th inventory button flush right of slot 9.
        let inv_pressed = self
            .fingers
            .iter()
            .any(|f| matches!(f.role, FingerRole::InventoryButton));
        let (fill, border, ink) = button_colors(inv_pressed, false);
        draw_pill(ui, layout.inv_btn_dp, 5.0, fill, border);
        let c = layout.inv_btn_dp.center();
        let dot_r = (layout.inv_btn_dp.w * 0.09).clamp(1.6, 3.0);
        let spacing = (layout.inv_btn_dp.w * 0.25).clamp(4.0, 7.5);
        for offset in [-spacing, 0.0, spacing] {
            ui.rounded(
                c[0] + offset - dot_r,
                c[1] - dot_r,
                dot_r * 2.0,
                dot_r * 2.0,
                dot_r,
                ink,
            );
        }
    }

    fn draw_mining_circle(&self, ui: &mut Ui, ctx: &TouchContext) {
        let Some(center) = self.mining_circle_dp() else {
            return;
        };
        let progress = ctx.mining_progress.clamp(0.0, 1.0);
        const OUTER_R: f32 = 34.0;
        const MIN_INNER_R: f32 = 10.0;
        let inner_r = MIN_INNER_R + (OUTER_R - MIN_INNER_R - 2.0) * progress;

        // Smooth 32-segment rings via HudBatch::fill_quad (zero atlas cache pressure).
        draw_ring_dp(ui, center, 0.0, inner_r, MINING_FILL_COL);
        draw_ring_dp(
            ui,
            center,
            (inner_r - 1.5).max(0.0),
            inner_r,
            MINING_RING_COL,
        );
        draw_ring_dp(ui, center, OUTER_R - 2.5, OUTER_R, MINING_RING_COL);
    }
}

// ---- MenuTouch ----

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum NormalScrollLock {
    Undecided,
    Horizontal,
    Vertical,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum OverlayButton {
    Close,
    QuickMove,
    ChatSlash,
    ChatTab,
    ChatUp,
    ChatDown,
    ChatEnter,
}

#[derive(Clone, Copy, Debug)]
enum MenuFingerKind {
    OverlayButton {
        button: OverlayButton,
        inside: bool,
    },
    Normal {
        start_dp: [f32; 2],
        prev_px: PhysicalPosition<f64>,
        scroll_lock: NormalScrollLock,
    },
    ContainerDrag,
    ContainerPending {
        start_dp: [f32; 2],
        prev_px: PhysicalPosition<f64>,
        started_at: Instant,
    },
    ContainerScroll {
        prev_px: PhysicalPosition<f64>,
    },
    Consumed,
}

#[derive(Clone, Copy, Debug)]
struct MenuFinger {
    id: u64,
    kind: MenuFingerKind,
}

/// Touch-to-mouse/scroll/close adapter for non-gameplay menus, containers, and chat.
#[derive(Clone, Debug, Default)]
pub struct MenuTouch {
    active: Option<MenuFinger>,
    quick_move: bool,
}

const MENU_QUICK_MOVE_GAP_DP: f32 = 8.0;
const MENU_CHAT_BAR_GAP_DP: f32 = 6.0;

impl MenuTouch {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn is_active(&self) -> bool {
        self.active.is_some()
    }

    pub fn quick_move(&self) -> bool {
        self.quick_move
    }

    pub fn set_quick_move(&mut self, on: bool) {
        self.quick_move = on;
    }

    fn close_rect(dp_w: f32) -> RectDp {
        RectDp::new(
            dp_w - MENU_CLOSE_MARGIN_RIGHT_DP,
            MENU_CLOSE_TOP_DP,
            MENU_CLOSE_SIZE_DP,
            MENU_CLOSE_SIZE_DP,
        )
    }

    fn quick_move_rect(dp_w: f32) -> RectDp {
        let close = Self::close_rect(dp_w);
        RectDp::new(
            close.x - MENU_QUICK_MOVE_GAP_DP - MENU_CLOSE_SIZE_DP,
            MENU_CLOSE_TOP_DP,
            MENU_CLOSE_SIZE_DP,
            MENU_CLOSE_SIZE_DP,
        )
    }

    fn button_rect(dp_w: f32, button: OverlayButton) -> RectDp {
        let close = Self::close_rect(dp_w);
        let chat_step = MENU_CLOSE_SIZE_DP + MENU_CHAT_BAR_GAP_DP;
        match button {
            OverlayButton::Close => close,
            OverlayButton::QuickMove => Self::quick_move_rect(dp_w),
            // Immediately left of [✕]: [/] [⇥] [▲] [▼] [↵]
            OverlayButton::ChatEnter => RectDp::new(close.x - chat_step, close.y, close.w, close.h),
            OverlayButton::ChatDown => {
                RectDp::new(close.x - 2.0 * chat_step, close.y, close.w, close.h)
            }
            OverlayButton::ChatUp => {
                RectDp::new(close.x - 3.0 * chat_step, close.y, close.w, close.h)
            }
            OverlayButton::ChatTab => {
                RectDp::new(close.x - 4.0 * chat_step, close.y, close.w, close.h)
            }
            OverlayButton::ChatSlash => {
                RectDp::new(close.x - 5.0 * chat_step, close.y, close.w, close.h)
            }
        }
    }

    fn buttons_for(mode: MenuOverlayMode) -> &'static [OverlayButton] {
        match mode {
            MenuOverlayMode::None => &[],
            MenuOverlayMode::CloseOnly => &[OverlayButton::Close],
            MenuOverlayMode::Container => &[OverlayButton::QuickMove, OverlayButton::Close],
            MenuOverlayMode::Chat => &[
                OverlayButton::ChatSlash,
                OverlayButton::ChatTab,
                OverlayButton::ChatUp,
                OverlayButton::ChatDown,
                OverlayButton::ChatEnter,
                OverlayButton::Close,
            ],
        }
    }

    fn hit_overlay_button(dp_w: f32, mode: MenuOverlayMode, dp: [f32; 2]) -> Option<OverlayButton> {
        Self::buttons_for(mode)
            .iter()
            .copied()
            .find(|&button| Self::button_rect(dp_w, button).contains(dp))
    }

    /// Translate a touch event while a menu, container, or chat screen is open.
    pub fn on_touch(
        &mut self,
        touch: Touch,
        screen_px: [u32; 2],
        mode: MenuOverlayMode,
        carrying_item: bool,
        now: Instant,
    ) -> Vec<MenuTouchOutput> {
        let mut out = Vec::new();
        if !mode.is_container() {
            self.quick_move = false;
        }
        if !touch.location.x.is_finite() || !touch.location.y.is_finite() {
            return out;
        }
        let (dp_w, _dp_h, density) = dp_metrics(screen_px);
        let dp = [
            touch.location.x as f32 / density,
            touch.location.y as f32 / density,
        ];

        match touch.phase {
            TouchPhase::Started => {
                // Track one primary pointer finger at a time in menus.
                if let Some(existing) = self.active
                    && existing.id != touch.id
                {
                    return out;
                }
                if let Some(button) = Self::hit_overlay_button(dp_w, mode, dp) {
                    self.active = Some(MenuFinger {
                        id: touch.id,
                        kind: MenuFingerKind::OverlayButton {
                            button,
                            inside: true,
                        },
                    });
                    return out;
                }

                if !mode.is_container() {
                    self.active = Some(MenuFinger {
                        id: touch.id,
                        kind: MenuFingerKind::Normal {
                            start_dp: dp,
                            prev_px: touch.location,
                            scroll_lock: NormalScrollLock::Undecided,
                        },
                    });
                    out.push(MenuTouchOutput::CursorMoved(touch.location));
                    out.push(MenuTouchOutput::MouseInput {
                        button: MouseButton::Left,
                        state: ElementState::Pressed,
                    });
                } else if carrying_item {
                    self.active = Some(MenuFinger {
                        id: touch.id,
                        kind: MenuFingerKind::ContainerDrag,
                    });
                    out.push(MenuTouchOutput::CursorMoved(touch.location));
                    out.push(MenuTouchOutput::MouseInput {
                        button: MouseButton::Left,
                        state: ElementState::Pressed,
                    });
                } else {
                    self.active = Some(MenuFinger {
                        id: touch.id,
                        kind: MenuFingerKind::ContainerPending {
                            start_dp: dp,
                            prev_px: touch.location,
                            started_at: now,
                        },
                    });
                    out.push(MenuTouchOutput::CursorMoved(touch.location));
                }
            }
            TouchPhase::Moved => {
                let Some(finger) = self.active.as_mut() else {
                    return out;
                };
                if finger.id != touch.id {
                    return out;
                }
                let mut next_kind = None;
                match &mut finger.kind {
                    MenuFingerKind::OverlayButton { button, inside } => {
                        *inside = Self::button_rect(dp_w, *button).contains_padded(dp, 6.0);
                    }
                    MenuFingerKind::Normal {
                        start_dp,
                        prev_px,
                        scroll_lock,
                    } => {
                        out.push(MenuTouchOutput::CursorMoved(touch.location));
                        let dy_px = touch.location.y - prev_px.y;
                        *prev_px = touch.location;
                        let total_dx = (dp[0] - start_dp[0]).abs();
                        let total_dy = (dp[1] - start_dp[1]).abs();
                        match *scroll_lock {
                            NormalScrollLock::Undecided => {
                                if total_dy > MENU_SCROLL_DEADZONE_DP && total_dy > total_dx * 1.25
                                {
                                    *scroll_lock = NormalScrollLock::Vertical;
                                    if dy_px != 0.0 {
                                        out.push(MenuTouchOutput::ScrollPixels {
                                            dx: 0.0,
                                            dy: dy_px,
                                        });
                                    }
                                } else if total_dx > MENU_SCROLL_DEADZONE_DP {
                                    *scroll_lock = NormalScrollLock::Horizontal;
                                }
                            }
                            NormalScrollLock::Vertical => {
                                if dy_px != 0.0 {
                                    out.push(MenuTouchOutput::ScrollPixels { dx: 0.0, dy: dy_px });
                                }
                            }
                            NormalScrollLock::Horizontal => {}
                        }
                    }
                    MenuFingerKind::ContainerDrag => {
                        out.push(MenuTouchOutput::CursorMoved(touch.location));
                    }
                    MenuFingerKind::ContainerPending {
                        start_dp, prev_px, ..
                    } => {
                        let travel = (dp[0] - start_dp[0]).hypot(dp[1] - start_dp[1]);
                        if travel > MENU_SCROLL_DEADZONE_DP {
                            let dx = touch.location.x - prev_px.x;
                            let dy = touch.location.y - prev_px.y;
                            next_kind = Some(MenuFingerKind::ContainerScroll {
                                prev_px: touch.location,
                            });
                            if dx != 0.0 || dy != 0.0 {
                                out.push(MenuTouchOutput::ScrollPixels { dx, dy });
                            }
                        }
                    }
                    MenuFingerKind::ContainerScroll { prev_px } => {
                        let dx = touch.location.x - prev_px.x;
                        let dy = touch.location.y - prev_px.y;
                        *prev_px = touch.location;
                        if dx != 0.0 || dy != 0.0 {
                            out.push(MenuTouchOutput::ScrollPixels { dx, dy });
                        }
                    }
                    MenuFingerKind::Consumed => {}
                }
                if let Some(kind) = next_kind {
                    finger.kind = kind;
                }
            }
            TouchPhase::Ended | TouchPhase::Cancelled => {
                let Some(finger) = self.active else {
                    return out;
                };
                if finger.id != touch.id {
                    return out;
                }
                self.active = None;
                let cancelled = touch.phase == TouchPhase::Cancelled;
                match finger.kind {
                    MenuFingerKind::OverlayButton { button, inside } => {
                        if !cancelled
                            && (inside || Self::button_rect(dp_w, button).contains_padded(dp, 6.0))
                        {
                            match button {
                                OverlayButton::Close => out.push(MenuTouchOutput::Escape),
                                OverlayButton::QuickMove => {
                                    if mode.is_container() {
                                        self.quick_move = !self.quick_move;
                                    }
                                }
                                OverlayButton::ChatSlash => out.push(MenuTouchOutput::ChatSlash),
                                OverlayButton::ChatTab => {
                                    out.push(MenuTouchOutput::ChatKey(KeyCode::Tab))
                                }
                                OverlayButton::ChatUp => {
                                    out.push(MenuTouchOutput::ChatKey(KeyCode::ArrowUp))
                                }
                                OverlayButton::ChatDown => {
                                    out.push(MenuTouchOutput::ChatKey(KeyCode::ArrowDown))
                                }
                                OverlayButton::ChatEnter => {
                                    out.push(MenuTouchOutput::ChatKey(KeyCode::Enter))
                                }
                            }
                        }
                    }
                    MenuFingerKind::Normal { .. } => {
                        out.push(MenuTouchOutput::CursorMoved(touch.location));
                        out.push(MenuTouchOutput::MouseInput {
                            button: MouseButton::Left,
                            state: ElementState::Released,
                        });
                    }
                    MenuFingerKind::ContainerDrag => {
                        out.push(MenuTouchOutput::MouseInput {
                            button: MouseButton::Left,
                            state: ElementState::Released,
                        });
                    }
                    MenuFingerKind::ContainerPending { started_at, .. } => {
                        if !cancelled {
                            let button = if now.saturating_duration_since(started_at)
                                >= CONTAINER_SPLIT_HOLD
                            {
                                MouseButton::Right
                            } else {
                                MouseButton::Left
                            };
                            out.push(MenuTouchOutput::MouseInput {
                                button,
                                state: ElementState::Pressed,
                            });
                            out.push(MenuTouchOutput::MouseInput {
                                button,
                                state: ElementState::Released,
                            });
                        }
                    }
                    MenuFingerKind::ContainerScroll { .. } | MenuFingerKind::Consumed => {}
                }
            }
        }
        out
    }

    /// Advance container long-press timer for Pocket Edition half-stack splitting.
    pub fn tick(&mut self, now: Instant) -> Vec<MenuTouchOutput> {
        let mut out = Vec::new();
        if let Some(finger) = self.active.as_mut()
            && let MenuFingerKind::ContainerPending { started_at, .. } = finger.kind
            && now.saturating_duration_since(started_at) >= CONTAINER_SPLIT_HOLD
        {
            finger.kind = MenuFingerKind::Consumed;
            out.push(MenuTouchOutput::MouseInput {
                button: MouseButton::Right,
                state: ElementState::Pressed,
            });
            out.push(MenuTouchOutput::MouseInput {
                button: MouseButton::Right,
                state: ElementState::Released,
            });
        }
        out
    }

    /// Cancel any in-progress menu touch, clearing Quick-Move and emitting a Left release if held.
    pub fn cancel(&mut self) -> Vec<MenuTouchOutput> {
        self.quick_move = false;
        let mut out = Vec::new();
        if let Some(finger) = self.active.take()
            && matches!(
                finger.kind,
                MenuFingerKind::Normal { .. } | MenuFingerKind::ContainerDrag
            )
        {
            out.push(MenuTouchOutput::MouseInput {
                button: MouseButton::Left,
                state: ElementState::Released,
            });
        }
        out
    }

    /// Draw the top-right touch overlay pills for `mode` (pure vector icons, zero English text).
    pub fn draw_overlay(&self, atlas: &HudAtlas, batch: &mut HudBatch, mode: MenuOverlayMode) {
        let buttons = Self::buttons_for(mode);
        if buttons.is_empty() {
            return;
        }
        let mut ui = Ui::new(atlas, batch, (0.0, 0.0));
        for &button in buttons {
            let rect = Self::button_rect(ui.w, button);
            let pressed = matches!(
                self.active,
                Some(MenuFinger {
                    kind: MenuFingerKind::OverlayButton {
                        button: active,
                        inside: true,
                    },
                    ..
                }) if active == button
            );
            let accent = button == OverlayButton::QuickMove && self.quick_move;
            let (fill, border, ink) = button_colors(pressed, accent);
            draw_pill(&mut ui, rect, 10.0, fill, border);
            let c = rect.center();
            match button {
                OverlayButton::Close => draw_icon_close(&mut ui, c, 7.5, ink),
                OverlayButton::QuickMove => draw_icon_quick_move(&mut ui, c, 8.5, ink),
                OverlayButton::ChatSlash => draw_icon_slash(&mut ui, c, 8.0, ink),
                OverlayButton::ChatTab => draw_icon_tab(&mut ui, c, 8.0, ink),
                OverlayButton::ChatUp => draw_chevron_up(&mut ui, c, 7.0, ink),
                OverlayButton::ChatDown => draw_chevron_down(&mut ui, c, 7.0, ink),
                OverlayButton::ChatEnter => draw_icon_return(&mut ui, c, 8.0, ink),
            }
        }
        ui.finish();
    }
}

// ---- Geometric vector drawing helpers (pure shapes, zero hardcoded strings) ----

fn button_colors(pressed: bool, accent: bool) -> (u32, u32, u32) {
    if accent {
        let fill = color::with_alpha(color::ACCENT, if pressed { 0.92 } else { 0.78 });
        (fill, BORDER_PRESSED, color::ON_ACCENT)
    } else if pressed {
        (PLATE_PRESSED, BORDER_PRESSED, GLYPH_ACTIVE)
    } else {
        (PLATE_IDLE, BORDER_IDLE, GLYPH_IDLE)
    }
}

fn draw_circle(ui: &mut Ui, c: CircleDp, fill: u32, border: u32) {
    let d = c.r * 2.0;
    ui.rounded(c.cx - c.r, c.cy - c.r, d, d, c.r, fill);
    ui.border(c.cx - c.r, c.cy - c.r, d, d, c.r, border);
}

fn draw_pill(ui: &mut Ui, r: RectDp, radius: f32, fill: u32, border: u32) {
    ui.rounded(r.x, r.y, r.w, r.h, radius, fill);
    ui.border(r.x, r.y, r.w, r.h, radius, border);
}

fn fill_quad_dp(ui: &mut Ui, pts: [[f32; 2]; 4], col: u32) {
    let k = ui.density / ui.batch.scale.max(1.0);
    let corners = pts.map(|[x, y]| [x * k, y * k]);
    ui.batch.fill_quad(ui.atlas, corners, col);
}

fn fill_tri_dp(ui: &mut Ui, a: [f32; 2], b: [f32; 2], c: [f32; 2], col: u32) {
    fill_quad_dp(ui, [a, b, c, c], col);
}

fn stroke_line_dp(ui: &mut Ui, a: [f32; 2], b: [f32; 2], thickness: f32, col: u32) {
    let dx = b[0] - a[0];
    let dy = b[1] - a[1];
    let len = dx.hypot(dy);
    if len < 0.001 {
        return;
    }
    let half = thickness * 0.5;
    let nx = dy / len * half;
    let ny = -dx / len * half;
    fill_quad_dp(
        ui,
        [
            [a[0] + nx, a[1] + ny],
            [b[0] + nx, b[1] + ny],
            [b[0] - nx, b[1] - ny],
            [a[0] - nx, a[1] - ny],
        ],
        col,
    );
}

fn draw_ring_dp(ui: &mut Ui, center: [f32; 2], r_inner: f32, r_outer: f32, col: u32) {
    const SEGMENTS: usize = 32;
    if r_outer <= r_inner || r_outer <= 0.0 {
        return;
    }
    let step = TAU / SEGMENTS as f32;
    for i in 0..SEGMENTS {
        let a0 = i as f32 * step;
        let a1 = (i + 1) as f32 * step;
        let (s0, c0) = a0.sin_cos();
        let (s1, c1) = a1.sin_cos();
        fill_quad_dp(
            ui,
            [
                [center[0] + c0 * r_outer, center[1] + s0 * r_outer],
                [center[0] + c1 * r_outer, center[1] + s1 * r_outer],
                [center[0] + c1 * r_inner, center[1] + s1 * r_inner],
                [center[0] + c0 * r_inner, center[1] + s0 * r_inner],
            ],
            col,
        );
    }
}

fn draw_tri_dir(ui: &mut Ui, center: [f32; 2], dir: [f32; 2], size: f32, col: u32) {
    let perp = [-dir[1], dir[0]];
    let tip = [center[0] + dir[0] * size, center[1] + dir[1] * size];
    let back = [
        center[0] - dir[0] * (size * 0.65),
        center[1] - dir[1] * (size * 0.65),
    ];
    let left = [
        back[0] + perp[0] * (size * 0.85),
        back[1] + perp[1] * (size * 0.85),
    ];
    let right = [
        back[0] - perp[0] * (size * 0.85),
        back[1] - perp[1] * (size * 0.85),
    ];
    fill_tri_dp(ui, tip, right, left, col);
}

fn draw_diamond(ui: &mut Ui, c: [f32; 2], r: f32, col: u32) {
    fill_quad_dp(
        ui,
        [
            [c[0], c[1] - r],
            [c[0] + r, c[1]],
            [c[0], c[1] + r],
            [c[0] - r, c[1]],
        ],
        col,
    );
}

fn draw_chevron_up(ui: &mut Ui, c: [f32; 2], size: f32, col: u32) {
    stroke_line_dp(
        ui,
        [c[0] - size, c[1] + size * 0.45],
        [c[0], c[1] - size * 0.45],
        2.2,
        col,
    );
    stroke_line_dp(
        ui,
        [c[0], c[1] - size * 0.45],
        [c[0] + size, c[1] + size * 0.45],
        2.2,
        col,
    );
}

fn draw_chevron_down(ui: &mut Ui, c: [f32; 2], size: f32, col: u32) {
    stroke_line_dp(
        ui,
        [c[0] - size, c[1] - size * 0.45],
        [c[0], c[1] + size * 0.45],
        2.2,
        col,
    );
    stroke_line_dp(
        ui,
        [c[0], c[1] + size * 0.45],
        [c[0] + size, c[1] - size * 0.45],
        2.2,
        col,
    );
}

fn draw_chevron_left(ui: &mut Ui, c: [f32; 2], size: f32, col: u32) {
    stroke_line_dp(
        ui,
        [c[0] + size * 0.45, c[1] - size],
        [c[0] - size * 0.45, c[1]],
        2.2,
        col,
    );
    stroke_line_dp(
        ui,
        [c[0] - size * 0.45, c[1]],
        [c[0] + size * 0.45, c[1] + size],
        2.2,
        col,
    );
}

fn draw_chevron_right(ui: &mut Ui, c: [f32; 2], size: f32, col: u32) {
    stroke_line_dp(
        ui,
        [c[0] - size * 0.45, c[1] - size],
        [c[0] + size * 0.45, c[1]],
        2.2,
        col,
    );
    stroke_line_dp(
        ui,
        [c[0] + size * 0.45, c[1]],
        [c[0] - size * 0.45, c[1] + size],
        2.2,
        col,
    );
}

fn draw_icon_arrow_up(ui: &mut Ui, c: [f32; 2], size: f32, col: u32) {
    draw_tri_dir(ui, [c[0], c[1] - size * 0.2], [0.0, -1.0], size * 0.72, col);
    stroke_line_dp(
        ui,
        [c[0], c[1] + size * 0.1],
        [c[0], c[1] + size * 0.85],
        3.2,
        col,
    );
}

fn draw_icon_double_up(ui: &mut Ui, c: [f32; 2], size: f32, col: u32) {
    draw_chevron_up(ui, [c[0], c[1] - size * 0.45], size * 0.85, col);
    draw_chevron_up(ui, [c[0], c[1] + size * 0.45], size * 0.85, col);
}

fn draw_icon_double_down(ui: &mut Ui, c: [f32; 2], size: f32, col: u32) {
    draw_chevron_down(ui, [c[0], c[1] - size * 0.45], size * 0.85, col);
    draw_chevron_down(ui, [c[0], c[1] + size * 0.45], size * 0.85, col);
}

fn draw_icon_double_right(ui: &mut Ui, c: [f32; 2], size: f32, col: u32) {
    draw_chevron_right(ui, [c[0] - size * 0.65, c[1]], size, col);
    draw_chevron_right(ui, [c[0] + size * 0.65, c[1]], size, col);
}

fn draw_icon_sneak(ui: &mut Ui, c: [f32; 2], size: f32, col: u32) {
    // Downward chevron above a compact crouch diamond.
    draw_chevron_down(ui, [c[0], c[1] - size * 0.45], size * 0.75, col);
    draw_diamond(ui, [c[0], c[1] + size * 0.42], size * 0.45, col);
}

fn draw_icon_sword(ui: &mut Ui, c: [f32; 2], size: f32, col: u32) {
    // Diagonal blade + crossguard + hilt.
    let tip = [c[0] + size * 0.85, c[1] - size * 0.85];
    let guard = [c[0] - size * 0.30, c[1] + size * 0.30];
    let pommel = [c[0] - size * 0.80, c[1] + size * 0.80];
    stroke_line_dp(ui, tip, guard, 3.8, col);
    stroke_line_dp(
        ui,
        [guard[0] - size * 0.42, guard[1] - size * 0.42],
        [guard[0] + size * 0.42, guard[1] + size * 0.42],
        3.0,
        col,
    );
    stroke_line_dp(ui, guard, pommel, 2.8, col);
}

fn draw_icon_cube(ui: &mut Ui, c: [f32; 2], r: f32, col: u32) {
    // Isometric Minecraft block cube (top, left, right faces).
    let dx = r * 0.866;
    let dy = r * 0.5;
    let top = [c[0], c[1] - r];
    let upper_l = [c[0] - dx, c[1] - dy];
    let upper_r = [c[0] + dx, c[1] - dy];
    let lower_l = [c[0] - dx, c[1] + dy];
    let lower_r = [c[0] + dx, c[1] + dy];
    let bottom = [c[0], c[1] + r];
    fill_quad_dp(ui, [top, upper_r, c, upper_l], col);
    fill_quad_dp(
        ui,
        [upper_l, c, bottom, lower_l],
        color::with_alpha(col, 0.72),
    );
    fill_quad_dp(
        ui,
        [c, upper_r, lower_r, bottom],
        color::with_alpha(col, 0.50),
    );
}

fn draw_icon_swap(ui: &mut Ui, c: [f32; 2], size: f32, col: u32) {
    // Upper arrow pointing right, lower arrow pointing left.
    let y_top = c[1] - size * 0.45;
    let y_bot = c[1] + size * 0.45;
    stroke_line_dp(
        ui,
        [c[0] - size * 0.75, y_top],
        [c[0] + size * 0.45, y_top],
        2.2,
        col,
    );
    draw_tri_dir(
        ui,
        [c[0] + size * 0.55, y_top],
        [1.0, 0.0],
        size * 0.42,
        col,
    );
    stroke_line_dp(
        ui,
        [c[0] + size * 0.75, y_bot],
        [c[0] - size * 0.45, y_bot],
        2.2,
        col,
    );
    draw_tri_dir(
        ui,
        [c[0] - size * 0.55, y_bot],
        [-1.0, 0.0],
        size * 0.42,
        col,
    );
}

fn draw_icon_dismount(ui: &mut Ui, c: [f32; 2], size: f32, col: u32) {
    draw_tri_dir(ui, [c[0], c[1] - size * 0.25], [0.0, 1.0], size * 0.72, col);
    stroke_line_dp(
        ui,
        [c[0] - size * 0.85, c[1] + size * 0.72],
        [c[0] + size * 0.85, c[1] + size * 0.72],
        2.6,
        col,
    );
}

fn draw_icon_chat(ui: &mut Ui, c: [f32; 2], col: u32) {
    ui.rounded(c[0] - 8.5, c[1] - 6.5, 17.0, 11.0, 3.0, col);
    fill_tri_dp(
        ui,
        [c[0] - 5.0, c[1] + 4.0],
        [c[0] - 1.0, c[1] + 4.0],
        [c[0] - 6.5, c[1] + 8.0],
        col,
    );
}

fn draw_icon_camera(ui: &mut Ui, c: [f32; 2], col: u32) {
    ui.rounded(c[0] - 8.5, c[1] - 4.5, 17.0, 11.0, 2.5, col);
    ui.rounded(c[0] - 4.0, c[1] - 7.5, 8.0, 4.0, 1.5, col);
    draw_ring_dp(ui, [c[0], c[1] + 1.0], 0.0, 3.2, PLATE_PRESSED);
    draw_ring_dp(ui, [c[0], c[1] + 1.0], 0.0, 1.5, col);
}

fn draw_icon_style(ui: &mut Ui, c: [f32; 2], style: TouchStyle, col: u32) {
    match style {
        TouchStyle::Joystick => {
            draw_ring_dp(ui, c, 6.2, 8.0, col);
            draw_ring_dp(ui, c, 0.0, 3.4, col);
        }
        TouchStyle::Dpad => {
            ui.rounded(c[0] - 2.4, c[1] - 7.5, 4.8, 15.0, 1.5, col);
            ui.rounded(c[0] - 7.5, c[1] - 2.4, 15.0, 4.8, 1.5, col);
        }
    }
}

fn draw_icon_pause(ui: &mut Ui, c: [f32; 2], col: u32) {
    ui.rounded(c[0] - 5.5, c[1] - 6.5, 3.8, 13.0, 1.5, col);
    ui.rounded(c[0] + 1.7, c[1] - 6.5, 3.8, 13.0, 1.5, col);
}

fn draw_icon_close(ui: &mut Ui, c: [f32; 2], size: f32, col: u32) {
    stroke_line_dp(
        ui,
        [c[0] - size, c[1] - size],
        [c[0] + size, c[1] + size],
        2.6,
        col,
    );
    stroke_line_dp(
        ui,
        [c[0] + size, c[1] - size],
        [c[0] - size, c[1] + size],
        2.6,
        col,
    );
}

/// Shift / Quick-Move upward arrow (`⇧`) drawn with pure geometry.
fn draw_icon_quick_move(ui: &mut Ui, c: [f32; 2], size: f32, col: u32) {
    // Broad upward triangle head.
    fill_tri_dp(
        ui,
        [c[0], c[1] - size],
        [c[0] + size * 0.92, c[1] + size * 0.05],
        [c[0] - size * 0.92, c[1] + size * 0.05],
        col,
    );
    // Solid shift stem below head.
    let stem_w = size * 0.72;
    let stem_h = size * 0.85;
    ui.rounded(c[0] - stem_w * 0.5, c[1], stem_w, stem_h, 1.2, col);
}

/// Command prefix slash (`/`) drawn as a crisp tilted stroke.
fn draw_icon_slash(ui: &mut Ui, c: [f32; 2], size: f32, col: u32) {
    stroke_line_dp(
        ui,
        [c[0] - size * 0.45, c[1] + size * 0.85],
        [c[0] + size * 0.45, c[1] - size * 0.85],
        2.6,
        col,
    );
}

/// Tab-complete icon (`⇥`): horizontal arrow pointing into a vertical stop bar.
fn draw_icon_tab(ui: &mut Ui, c: [f32; 2], size: f32, col: u32) {
    let stop_x = c[0] + size * 0.72;
    let arrow_tip_x = stop_x - 3.0;
    stroke_line_dp(
        ui,
        [c[0] - size * 0.85, c[1]],
        [arrow_tip_x - size * 0.35, c[1]],
        2.4,
        col,
    );
    draw_tri_dir(
        ui,
        [arrow_tip_x - size * 0.35, c[1]],
        [1.0, 0.0],
        size * 0.52,
        col,
    );
    stroke_line_dp(
        ui,
        [stop_x, c[1] - size * 0.75],
        [stop_x, c[1] + size * 0.75],
        2.4,
        col,
    );
}

/// Send / Return arrow (`↵`): vertical drop on the right bending left into an arrowhead.
fn draw_icon_return(ui: &mut Ui, c: [f32; 2], size: f32, col: u32) {
    let right_x = c[0] + size * 0.68;
    let top_y = c[1] - size * 0.65;
    let mid_y = c[1] + size * 0.22;
    stroke_line_dp(ui, [right_x, top_y], [right_x, mid_y], 2.4, col);
    stroke_line_dp(
        ui,
        [right_x + 1.0, mid_y],
        [c[0] - size * 0.35, mid_y],
        2.4,
        col,
    );
    draw_tri_dir(
        ui,
        [c[0] - size * 0.35, mid_y],
        [-1.0, 0.0],
        size * 0.52,
        col,
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use winit::event::DeviceId;

    fn test_ctx() -> TouchContext {
        TouchContext {
            screen_px: [1280, 720],
            gui_size: (640.0, 360.0),
            gui_scale: 2.0,
            ..TouchContext::default()
        }
    }

    fn mk_touch(id: u64, phase: TouchPhase, px: [f64; 2]) -> Touch {
        Touch {
            device_id: DeviceId::dummy(),
            phase,
            location: PhysicalPosition::new(px[0], px[1]),
            force: None,
            id,
        }
    }

    fn dp_to_px(ctx: &TouchContext, dp: [f32; 2]) -> [f64; 2] {
        let (_, _, density) = dp_metrics(ctx.screen_px);
        [f64::from(dp[0] * density), f64::from(dp[1] * density)]
    }

    fn gui_to_px(ctx: &TouchContext, gui: [f32; 2]) -> [f64; 2] {
        [
            f64::from(gui[0] * ctx.gui_scale),
            f64::from(gui[1] * ctx.gui_scale),
        ]
    }

    #[test]
    fn style_roundtrip_and_toggle() {
        assert_eq!(TouchStyle::default(), TouchStyle::Joystick);
        assert_eq!(TouchStyle::parse("dpad"), TouchStyle::Dpad);
        assert_eq!(TouchStyle::parse("DPAD"), TouchStyle::Dpad);
        assert_eq!(TouchStyle::parse("joystick"), TouchStyle::Joystick);
        assert_eq!(TouchStyle::parse("unknown"), TouchStyle::Joystick);
        assert_eq!(TouchStyle::Joystick.name(), "joystick");
        assert_eq!(TouchStyle::Dpad.name(), "dpad");
        assert_eq!(TouchStyle::Joystick.toggle(), TouchStyle::Dpad);
        assert_eq!(TouchStyle::Dpad.toggle(), TouchStyle::Joystick);
    }

    #[test]
    fn simultaneous_multitouch_joystick_sprint_camera_and_jump() {
        let ctx = test_ctx();
        let layout = Layout::from_context(&ctx);
        let settings = PadSettings::default();
        let mut tc = TouchControls::new(Some("joystick"));
        let t0 = Instant::now();

        // Finger 1: touch down at resting joystick center and push full forward (>= 0.90) -> sprint pulse.
        let stick_start = layout.stick_rest.center();
        let stick_fwd = [stick_start[0], stick_start[1] - STICK_RADIUS_DP];
        tc.on_touch(
            mk_touch(1, TouchPhase::Started, dp_to_px(&ctx, stick_start)),
            &ctx,
            t0,
        );
        tc.on_touch(
            mk_touch(1, TouchPhase::Moved, dp_to_px(&ctx, stick_fwd)),
            &ctx,
            t0 + Duration::from_millis(16),
        );

        // Finger 2: open viewport camera drag (> 9 dp before 180 ms).
        let cam_start = [layout.dp_w * 0.55, layout.dp_h * 0.45];
        let cam_moved = [cam_start[0] + 24.0, cam_start[1] - 12.0];
        tc.on_touch(
            mk_touch(2, TouchPhase::Started, dp_to_px(&ctx, cam_start)),
            &ctx,
            t0 + Duration::from_millis(20),
        );
        let cam_out = tc.on_touch(
            mk_touch(2, TouchPhase::Moved, dp_to_px(&ctx, cam_moved)),
            &ctx,
            t0 + Duration::from_millis(32),
        );
        assert!(cam_out.iter().any(|o| matches!(
            o,
            TouchOutput::Look { dx_dp, dy_dp } if (*dx_dp - 24.0).abs() < 0.05 && (*dy_dp + 12.0).abs() < 0.05
        )));

        // Finger 3: hold Jump simultaneously.
        tc.on_touch(
            mk_touch(
                3,
                TouchPhase::Started,
                dp_to_px(&ctx, layout.joy_jump.center()),
            ),
            &ctx,
            t0 + Duration::from_millis(36),
        );

        let pad = tc.pad_state(&settings);
        assert!(tc.has_pad_input());
        assert!(pad.left[0].abs() < 0.01);
        assert!((pad.left[1] - 1.0).abs() < 0.01);
        assert!(
            pad.held(Button::LeftStick),
            "pushing >= 0.90 forward engages sprint"
        );
        assert!(pad.held(Button::South), "Jump holds South");

        // Double-tap Jump within 320 ms while may_fly produces two distinct Jump edges.
        let mut fly_ctx = ctx;
        fly_ctx.may_fly = true;
        tc.on_touch(
            mk_touch(
                3,
                TouchPhase::Ended,
                dp_to_px(&fly_ctx, layout.joy_jump.center()),
            ),
            &fly_ctx,
            t0 + Duration::from_millis(80),
        );
        assert!(
            !tc.pad_state(&settings).held(Button::South),
            "Jump releases cleanly between double-tap edges"
        );
        tc.on_touch(
            mk_touch(
                4,
                TouchPhase::Started,
                dp_to_px(&fly_ctx, layout.joy_jump.center()),
            ),
            &fly_ctx,
            t0 + Duration::from_millis(160),
        );
        assert!(
            tc.pad_state(&settings).held(Button::South),
            "second Jump tap produces distinct rising edge"
        );

        // Attack button holds RightTrigger and dragging aims the camera simultaneously.
        let atk_c = layout.joy_attack.center();
        tc.on_touch(
            mk_touch(5, TouchPhase::Started, dp_to_px(&ctx, atk_c)),
            &ctx,
            t0 + Duration::from_millis(170),
        );
        let atk_drag = tc.on_touch(
            mk_touch(
                5,
                TouchPhase::Moved,
                dp_to_px(&ctx, [atk_c[0] + 15.0, atk_c[1] + 5.0]),
            ),
            &ctx,
            t0 + Duration::from_millis(186),
        );
        assert_eq!(tc.pad_state(&settings).triggers[1], 1.0);
        assert!(atk_drag.iter().any(|o| matches!(
            o,
            TouchOutput::Look { dx_dp, dy_dp } if (*dx_dp - 15.0).abs() < 0.05 && (*dy_dp - 5.0).abs() < 0.05
        )));
    }

    #[test]
    fn classic_dpad_diagonal_slide_and_double_tap_center_sneak() {
        let ctx = test_ctx();
        let layout = Layout::from_context(&ctx);
        let settings = PadSettings::default();
        let mut tc = TouchControls::new(Some("dpad"));
        let t0 = Instant::now();

        // Touching upper-left before Forward is held does NOT engage diagonal (falls through to viewport).
        tc.on_touch(
            mk_touch(
                1,
                TouchPhase::Started,
                dp_to_px(&ctx, layout.dpad_up_left.center()),
            ),
            &ctx,
            t0,
        );
        assert_eq!(tc.pad_state(&settings).left, [0.0, 0.0]);
        tc.on_touch(
            mk_touch(
                1,
                TouchPhase::Cancelled,
                dp_to_px(&ctx, layout.dpad_up_left.center()),
            ),
            &ctx,
            t0 + Duration::from_millis(10),
        );

        // Hold Forward -> diagonal cells appear; slide thumb to ↖ then ↗.
        tc.on_touch(
            mk_touch(
                2,
                TouchPhase::Started,
                dp_to_px(&ctx, layout.dpad_up.center()),
            ),
            &ctx,
            t0 + Duration::from_millis(20),
        );
        assert_eq!(tc.pad_state(&settings).left, [0.0, 1.0]);

        tc.on_touch(
            mk_touch(
                2,
                TouchPhase::Moved,
                dp_to_px(&ctx, layout.dpad_up_left.center()),
            ),
            &ctx,
            t0 + Duration::from_millis(40),
        );
        let left_diag = tc.pad_state(&settings).left;
        assert!((left_diag[0] + FRAC_1_SQRT_2).abs() < 1e-4);
        assert!((left_diag[1] - FRAC_1_SQRT_2).abs() < 1e-4);

        tc.on_touch(
            mk_touch(
                2,
                TouchPhase::Moved,
                dp_to_px(&ctx, layout.dpad_up_right.center()),
            ),
            &ctx,
            t0 + Duration::from_millis(60),
        );
        let right_diag = tc.pad_state(&settings).left;
        assert!((right_diag[0] - FRAC_1_SQRT_2).abs() < 1e-4);
        assert!((right_diag[1] - FRAC_1_SQRT_2).abs() < 1e-4);

        tc.on_touch(
            mk_touch(
                2,
                TouchPhase::Ended,
                dp_to_px(&ctx, layout.dpad_up_right.center()),
            ),
            &ctx,
            t0 + Duration::from_millis(80),
        );
        assert_eq!(tc.pad_state(&settings).left, [0.0, 0.0]);

        // Double-tap D-pad center within 320 ms pulses RightStick (toggle sneak).
        let center_px = dp_to_px(&ctx, layout.dpad_center.center());
        tc.on_touch(
            mk_touch(3, TouchPhase::Started, center_px),
            &ctx,
            t0 + Duration::from_millis(100),
        );
        tc.on_touch(
            mk_touch(3, TouchPhase::Ended, center_px),
            &ctx,
            t0 + Duration::from_millis(140),
        );
        assert!(
            !tc.pad_state(&settings).held(Button::RightStick),
            "single center tap must not toggle sneak"
        );
        tc.on_touch(
            mk_touch(4, TouchPhase::Started, center_px),
            &ctx,
            t0 + Duration::from_millis(220),
        );
        assert!(
            tc.pad_state(&settings).held(Button::RightStick),
            "double-tap center toggles sneak"
        );
        tc.on_touch(
            mk_touch(4, TouchPhase::Ended, center_px),
            &ctx,
            t0 + Duration::from_millis(240),
        );
        tc.tick(t0 + Duration::from_millis(320));
        assert!(!tc.pad_state(&settings).held(Button::RightStick));
    }

    #[test]
    fn viewport_quick_tap_targets_and_hold_mining_with_pan_circle() {
        let mut ctx = test_ctx();
        let layout = Layout::from_context(&ctx);
        let settings = PadSettings::default();
        let mut tc = TouchControls::new(Some("joystick"));
        let t0 = Instant::now();
        let mid = [layout.dp_w * 0.55, layout.dp_h * 0.4];
        let mid_px = dp_to_px(&ctx, mid);

        // 1. Quick tap on BlockOrAir -> LeftTrigger pulse (place/use).
        ctx.target = TouchTarget::BlockOrAir;
        tc.on_touch(mk_touch(1, TouchPhase::Started, mid_px), &ctx, t0);
        tc.on_touch(
            mk_touch(1, TouchPhase::Ended, mid_px),
            &ctx,
            t0 + Duration::from_millis(80),
        );
        assert_eq!(tc.pad_state(&settings).triggers[0], 1.0);
        assert_eq!(tc.pad_state(&settings).triggers[1], 0.0);
        tc.tick(t0 + Duration::from_millis(200));
        assert_eq!(tc.pad_state(&settings).triggers[0], 0.0);

        // 2. Quick tap on AttackEntity -> RightTrigger pulse (attack).
        let t1 = t0 + Duration::from_millis(250);
        ctx.target = TouchTarget::AttackEntity;
        tc.on_touch(mk_touch(2, TouchPhase::Started, mid_px), &ctx, t1);
        tc.on_touch(
            mk_touch(2, TouchPhase::Ended, mid_px),
            &ctx,
            t1 + Duration::from_millis(60),
        );
        assert_eq!(tc.pad_state(&settings).triggers[1], 1.0);
        assert_eq!(tc.pad_state(&settings).triggers[0], 0.0);
        tc.tick(t1 + Duration::from_millis(180));

        // 3. Quick tap on InteractEntity -> LeftTrigger pulse (interact).
        let t2 = t1 + Duration::from_millis(220);
        ctx.target = TouchTarget::InteractEntity;
        tc.on_touch(mk_touch(3, TouchPhase::Started, mid_px), &ctx, t2);
        tc.on_touch(
            mk_touch(3, TouchPhase::Ended, mid_px),
            &ctx,
            t2 + Duration::from_millis(60),
        );
        assert_eq!(tc.pad_state(&settings).triggers[0], 1.0);
        tc.tick(t2 + Duration::from_millis(180));

        // 4. Stationary hold >= 180 ms -> mining latched + PE expanding circle + pan-while-mining.
        let t3 = t2 + Duration::from_millis(220);
        ctx.target = TouchTarget::BlockOrAir;
        ctx.can_hold_use_in_air = false;
        tc.on_touch(mk_touch(4, TouchPhase::Started, mid_px), &ctx, t3);
        tc.tick(t3 + Duration::from_millis(120));
        assert_eq!(tc.pad_state(&settings).triggers[1], 0.0);
        assert!(tc.mining_circle_dp().is_none());

        tc.tick(t3 + Duration::from_millis(185));
        assert_eq!(tc.pad_state(&settings).triggers[1], 1.0);
        assert!(tc.mining_circle_dp().is_some());

        // Panning while mining keeps RightTrigger held, emits Look, and moves circle with finger.
        let panned = [mid[0] + 30.0, mid[1] + 10.0];
        let out = tc.on_touch(
            mk_touch(4, TouchPhase::Moved, dp_to_px(&ctx, panned)),
            &ctx,
            t3 + Duration::from_millis(210),
        );
        assert_eq!(tc.pad_state(&settings).triggers[1], 1.0);
        assert!(out.iter().any(|o| matches!(
            o,
            TouchOutput::Look { dx_dp, dy_dp } if (*dx_dp - 30.0).abs() < 0.05 && (*dy_dp - 10.0).abs() < 0.05
        )));
        let circle = tc.mining_circle_dp().unwrap();
        assert!((circle[0] - panned[0]).abs() < 0.05 && (circle[1] - panned[1]).abs() < 0.05);

        tc.on_touch(
            mk_touch(4, TouchPhase::Ended, dp_to_px(&ctx, panned)),
            &ctx,
            t3 + Duration::from_millis(240),
        );
        assert_eq!(tc.pad_state(&settings).triggers[1], 0.0);
        assert!(tc.mining_circle_dp().is_none());

        // 5. Stationary hold >= 180 ms when can_hold_use_in_air -> LeftTrigger held (bow/eat/shield).
        let t4 = t3 + Duration::from_millis(300);
        ctx.can_hold_use_in_air = true;
        tc.on_touch(mk_touch(5, TouchPhase::Started, mid_px), &ctx, t4);
        tc.tick(t4 + Duration::from_millis(190));
        assert_eq!(tc.pad_state(&settings).triggers[0], 1.0);
        assert!(tc.mining_circle_dp().is_none());
    }

    #[test]
    fn hotbar_tap_inventory_button_and_hold_to_drop_stack() {
        let ctx = test_ctx();
        let settings = PadSettings::default();
        let mut tc = TouchControls::new(Some("joystick"));
        let t0 = Instant::now();

        // Tap hotbar slot 3 (0-indexed: center - 91 + 3*20 + 10 = 320 - 91 + 70 = 299).
        let slot3_px = gui_to_px(&ctx, [320.0 - 91.0 + 3.0 * 20.0 + 10.0, 360.0 - 11.0]);
        let out = tc.on_touch(mk_touch(1, TouchPhase::Started, slot3_px), &ctx, t0);
        assert_eq!(out, vec![TouchOutput::SelectHotbar(3)]);

        // Mid-hold progress reports ~0.5 before 450 ms and does not drop yet.
        let mid_out = tc.tick(t0 + Duration::from_millis(225));
        assert!(mid_out.is_empty());
        let (held_slot, frac) = tc
            .hotbar_drop_progress(t0 + Duration::from_millis(225))
            .unwrap();
        assert_eq!(held_slot, 3);
        assert!((frac - 0.5).abs() < 0.05);

        // Reaching >= 450 ms emits DropSelectedStack exactly once per hold.
        let drop_out = tc.tick(t0 + Duration::from_millis(455));
        assert_eq!(drop_out, vec![TouchOutput::DropSelectedStack]);
        assert!(
            tc.hotbar_drop_progress(t0 + Duration::from_millis(455))
                .is_none()
        );
        let second_tick = tc.tick(t0 + Duration::from_millis(600));
        assert!(
            second_tick.is_empty(),
            "DropSelectedStack fires only once per hold"
        );
        tc.on_touch(
            mk_touch(1, TouchPhase::Ended, slot3_px),
            &ctx,
            t0 + Duration::from_millis(620),
        );

        // Tap [•••] inventory button flush right of slot 9 (center + 93 + 11 = 424).
        let inv_px = gui_to_px(&ctx, [320.0 + 93.0 + 11.0, 360.0 - 11.0]);
        tc.on_touch(
            mk_touch(2, TouchPhase::Started, inv_px),
            &ctx,
            t0 + Duration::from_millis(700),
        );
        assert!(tc.pad_state(&settings).held(Button::North));
        tc.on_touch(
            mk_touch(2, TouchPhase::Ended, inv_px),
            &ctx,
            t0 + Duration::from_millis(720),
        );
        tc.tick(t0 + Duration::from_millis(800));
        assert!(!tc.pad_state(&settings).held(Button::North));
    }

    #[test]
    fn flying_up_down_slide_and_cancel_clears_all_state() {
        let mut ctx = test_ctx();
        ctx.flying = true;
        ctx.may_fly = true;
        let layout = Layout::from_context(&ctx);
        let settings = PadSettings::default();
        let mut tc = TouchControls::new(Some("joystick"));
        let t0 = Instant::now();

        // Start on Fly Up -> holds South, no FlyDescend.
        let up_px = dp_to_px(&ctx, layout.joy_jump.center());
        let down_px = dp_to_px(&ctx, layout.joy_sneak.center());
        let out_up = tc.on_touch(mk_touch(1, TouchPhase::Started, up_px), &ctx, t0);
        assert!(out_up.is_empty());
        assert!(tc.pad_state(&settings).held(Button::South));
        assert!(!tc.pad_state(&settings).held(Button::RightStick));

        // Slide thumb straight down onto Fly Down -> releases South, emits FlyDescend(true), never sneaks.
        let out_slide = tc.on_touch(
            mk_touch(1, TouchPhase::Moved, down_px),
            &ctx,
            t0 + Duration::from_millis(30),
        );
        assert_eq!(out_slide, vec![TouchOutput::FlyDescend(true)]);
        assert!(!tc.pad_state(&settings).held(Button::South));
        assert!(!tc.pad_state(&settings).held(Button::RightStick));

        // cancel() clears everything and emits FlyDescend(false).
        let cancel_out = tc.cancel();
        assert_eq!(cancel_out, vec![TouchOutput::FlyDescend(false)]);
        assert!(!tc.has_pad_input());
        assert!(
            tc.cancel().is_empty(),
            "cancel after clean state emits nothing"
        );

        // Top bar Style Switcher toggles style and emits SaveStyle.
        let style_px = dp_to_px(&ctx, layout.top_style.center());
        let out_style = tc.on_touch(
            mk_touch(2, TouchPhase::Started, style_px),
            &ctx,
            t0 + Duration::from_millis(50),
        );
        assert_eq!(out_style, vec![TouchOutput::SaveStyle(TouchStyle::Dpad)]);
        assert_eq!(tc.style(), TouchStyle::Dpad);
    }

    #[test]
    fn menu_touch_close_normal_click_and_container_split_vs_tap() {
        let screen = [1280, 720];
        let (dp_w, _, density) = dp_metrics(screen);
        let mut mt = MenuTouch::new();
        let t0 = Instant::now();

        // 1. Top-right [✕] close pill emits Escape and never clicks behind it.
        let close_c = MenuTouch::close_rect(dp_w).center();
        let close_px = [
            f64::from(close_c[0] * density),
            f64::from(close_c[1] * density),
        ];
        let s = mt.on_touch(
            mk_touch(1, TouchPhase::Started, close_px),
            screen,
            MenuOverlayMode::CloseOnly,
            false,
            t0,
        );
        assert!(s.is_empty(), "close button press does not click behind it");
        let e = mt.on_touch(
            mk_touch(1, TouchPhase::Ended, close_px),
            screen,
            MenuOverlayMode::CloseOnly,
            false,
            t0 + Duration::from_millis(40),
        );
        assert_eq!(e, vec![MenuTouchOutput::Escape]);

        // 2. Normal menu click & horizontal slider drag.
        let p0 = [400.0, 300.0];
        let p1 = [480.0, 302.0];
        let out_start = mt.on_touch(
            mk_touch(2, TouchPhase::Started, p0),
            screen,
            MenuOverlayMode::CloseOnly,
            false,
            t0,
        );
        assert_eq!(
            out_start,
            vec![
                MenuTouchOutput::CursorMoved(PhysicalPosition::new(400.0, 300.0)),
                MenuTouchOutput::MouseInput {
                    button: MouseButton::Left,
                    state: ElementState::Pressed,
                },
            ]
        );
        let out_move = mt.on_touch(
            mk_touch(2, TouchPhase::Moved, p1),
            screen,
            MenuOverlayMode::CloseOnly,
            false,
            t0 + Duration::from_millis(20),
        );
        assert_eq!(
            out_move,
            vec![MenuTouchOutput::CursorMoved(PhysicalPosition::new(
                480.0, 302.0
            ))],
            "horizontal slider drag does not emit scroll"
        );
        let out_end = mt.on_touch(
            mk_touch(2, TouchPhase::Ended, p1),
            screen,
            MenuOverlayMode::CloseOnly,
            false,
            t0 + Duration::from_millis(40),
        );
        assert_eq!(
            out_end,
            vec![
                MenuTouchOutput::CursorMoved(PhysicalPosition::new(480.0, 302.0)),
                MenuTouchOutput::MouseInput {
                    button: MouseButton::Left,
                    state: ElementState::Released,
                },
            ]
        );

        // 3. Container quick tap (< 350 ms) when not carrying an item -> Left click.
        let slot_px = [500.0, 420.0];
        let c_start = mt.on_touch(
            mk_touch(3, TouchPhase::Started, slot_px),
            screen,
            MenuOverlayMode::Container,
            false,
            t0 + Duration::from_millis(100),
        );
        assert_eq!(
            c_start,
            vec![MenuTouchOutput::CursorMoved(PhysicalPosition::new(
                500.0, 420.0
            ))]
        );
        let c_tap = mt.on_touch(
            mk_touch(3, TouchPhase::Ended, slot_px),
            screen,
            MenuOverlayMode::Container,
            false,
            t0 + Duration::from_millis(200),
        );
        assert_eq!(
            c_tap,
            vec![
                MenuTouchOutput::MouseInput {
                    button: MouseButton::Left,
                    state: ElementState::Pressed,
                },
                MenuTouchOutput::MouseInput {
                    button: MouseButton::Left,
                    state: ElementState::Released,
                },
            ]
        );

        // 4. Container stationary hold >= 350 ms -> Right-click half-stack split and consumes touch.
        let t_hold = t0 + Duration::from_millis(300);
        mt.on_touch(
            mk_touch(4, TouchPhase::Started, slot_px),
            screen,
            MenuOverlayMode::Container,
            false,
            t_hold,
        );
        assert!(mt.tick(t_hold + Duration::from_millis(200)).is_empty());
        let split = mt.tick(t_hold + Duration::from_millis(360));
        assert_eq!(
            split,
            vec![
                MenuTouchOutput::MouseInput {
                    button: MouseButton::Right,
                    state: ElementState::Pressed,
                },
                MenuTouchOutput::MouseInput {
                    button: MouseButton::Right,
                    state: ElementState::Released,
                },
            ]
        );
        assert!(
            mt.on_touch(
                mk_touch(4, TouchPhase::Ended, slot_px),
                screen,
                MenuOverlayMode::Container,
                false,
                t_hold + Duration::from_millis(400),
            )
            .is_empty(),
            "release after half-stack split is consumed"
        );

        // 5. Container swipe > 8 dp before 350 ms -> enters scroll mode.
        let t_scroll = t0 + Duration::from_millis(800);
        mt.on_touch(
            mk_touch(5, TouchPhase::Started, [500.0, 400.0]),
            screen,
            MenuOverlayMode::Container,
            false,
            t_scroll,
        );
        let scrolled = mt.on_touch(
            mk_touch(5, TouchPhase::Moved, [500.0, 440.0]),
            screen,
            MenuOverlayMode::Container,
            false,
            t_scroll + Duration::from_millis(40),
        );
        assert_eq!(
            scrolled,
            vec![MenuTouchOutput::ScrollPixels { dx: 0.0, dy: 40.0 }]
        );
    }

    #[test]
    fn draw_gameplay_and_menu_overlay_emit_geometry() {
        let atlas = HudAtlas::boot();
        let ctx = TouchContext {
            screen_px: [1280, 720],
            gui_size: (427.0, 240.0),
            gui_scale: 3.0,
            has_offhand_or_main: true,
            riding: true,
            mining_progress: 0.65,
            ..TouchContext::default()
        };
        let t0 = Instant::now();

        for style in ["joystick", "dpad"] {
            let mut tc = TouchControls::new(Some(style));
            tc.set_visible(true);
            let mut batch = HudBatch::new(ctx.screen_px);
            tc.draw_gameplay(&atlas, &mut batch, &ctx, t0);
            assert!(
                !batch.vertices.is_empty(),
                "draw_gameplay ({style}) should emit overlay geometry"
            );
        }

        let mt = MenuTouch::new();
        for mode in [
            MenuOverlayMode::CloseOnly,
            MenuOverlayMode::Container,
            MenuOverlayMode::Chat,
        ] {
            let mut batch = HudBatch::new(ctx.screen_px);
            mt.draw_overlay(&atlas, &mut batch, mode);
            assert!(
                !batch.vertices.is_empty(),
                "menu overlay ({mode:?}) should emit geometry"
            );
        }
    }

    #[test]
    fn dpad_flying_stack_slide_and_center_double_tap_toggle() {
        let mut ctx = test_ctx();
        ctx.flying = true;
        ctx.may_fly = true;
        let layout = Layout::from_context(&ctx);
        let settings = PadSettings::default();
        let mut tc = TouchControls::new(Some("dpad"));
        let t0 = Instant::now();

        let up_px = dp_to_px(&ctx, layout.dpad_fly_up.center());
        let center_px = dp_to_px(&ctx, layout.dpad_fly_center.center());
        let down_px = dp_to_px(&ctx, layout.dpad_fly_down.center());

        // Start on Fly Up -> South held.
        tc.on_touch(mk_touch(1, TouchPhase::Started, up_px), &ctx, t0);
        assert!(tc.pad_state(&settings).held(Button::South));

        // Slide onto Fly Center -> neutral hover (neither South nor FlyDescend).
        let mid_out = tc.on_touch(
            mk_touch(1, TouchPhase::Moved, center_px),
            &ctx,
            t0 + Duration::from_millis(20),
        );
        assert!(mid_out.is_empty());
        assert!(!tc.pad_state(&settings).held(Button::South));

        // Slide onto Fly Down -> FlyDescend(true).
        let down_out = tc.on_touch(
            mk_touch(1, TouchPhase::Moved, down_px),
            &ctx,
            t0 + Duration::from_millis(40),
        );
        assert_eq!(down_out, vec![TouchOutput::FlyDescend(true)]);

        // Lift finger -> FlyDescend(false).
        let end_out = tc.on_touch(
            mk_touch(1, TouchPhase::Ended, down_px),
            &ctx,
            t0 + Duration::from_millis(60),
        );
        assert_eq!(end_out, vec![TouchOutput::FlyDescend(false)]);

        // Double-tap Fly Center within 320 ms emits two distinct South edges via tick().
        let t1 = t0 + Duration::from_millis(120);
        tc.on_touch(mk_touch(2, TouchPhase::Started, center_px), &ctx, t1);
        assert!(!tc.pad_state(&settings).held(Button::South));
        tc.on_touch(
            mk_touch(2, TouchPhase::Ended, center_px),
            &ctx,
            t1 + Duration::from_millis(40),
        );
        let t2 = t1 + Duration::from_millis(120);
        tc.on_touch(mk_touch(3, TouchPhase::Started, center_px), &ctx, t2);
        assert!(tc.pad_state(&settings).held(Button::South), "edge 1 high");
        tc.tick(t2 + DOUBLE_JUMP_STEP + Duration::from_millis(5));
        assert!(!tc.pad_state(&settings).held(Button::South), "gap low");
        tc.tick(t2 + DOUBLE_JUMP_STEP * 2 + Duration::from_millis(5));
        assert!(tc.pad_state(&settings).held(Button::South), "edge 2 high");
        tc.tick(t2 + DOUBLE_JUMP_STEP * 3 + Duration::from_millis(5));
        assert!(
            !tc.pad_state(&settings).held(Button::South),
            "sequence done"
        );
    }

    #[test]
    fn top_bar_contextual_buttons_and_menu_carrying_cancel() {
        let mut ctx = test_ctx();
        ctx.has_offhand_or_main = true;
        ctx.riding = true;
        let layout = Layout::from_context(&ctx);
        let settings = PadSettings::default();
        let mut tc = TouchControls::new(Some("joystick"));
        let mut t = Instant::now();

        for (pt, expected) in [
            (layout.top_chat.center(), Button::DPadUp),
            (layout.top_perspective.center(), Button::Select),
            (layout.top_pause.center(), Button::Start),
            (layout.joy_swap.center(), Button::West),
            (layout.joy_dismount.center(), Button::RightStick),
            (layout.sprint_pill.center(), Button::LeftStick),
        ] {
            let px = dp_to_px(&ctx, pt);
            tc.on_touch(mk_touch(10, TouchPhase::Started, px), &ctx, t);
            assert!(
                tc.pad_state(&settings).held(expected),
                "expected {expected:?} pulse"
            );
            tc.on_touch(
                mk_touch(10, TouchPhase::Ended, px),
                &ctx,
                t + Duration::from_millis(10),
            );
            t += Duration::from_millis(120);
            tc.tick(t);
            assert!(!tc.pad_state(&settings).held(expected));
        }

        // MenuTouch carrying_item drag + cancel releases Left button cleanly.
        let screen = [1280, 720];
        let mut mt = MenuTouch::new();
        let start = mt.on_touch(
            mk_touch(1, TouchPhase::Started, [300.0, 200.0]),
            screen,
            MenuOverlayMode::Container,
            true,
            t,
        );
        assert_eq!(
            start,
            vec![
                MenuTouchOutput::CursorMoved(PhysicalPosition::new(300.0, 200.0)),
                MenuTouchOutput::MouseInput {
                    button: MouseButton::Left,
                    state: ElementState::Pressed,
                },
            ]
        );
        assert!(mt.is_active());
        assert_eq!(
            mt.cancel(),
            vec![MenuTouchOutput::MouseInput {
                button: MouseButton::Left,
                state: ElementState::Released,
            }]
        );
        assert!(!mt.is_active());

        // Normal screen vertical swipe emits ScrollPixels after > 8 dp vertical travel.
        mt.on_touch(
            mk_touch(2, TouchPhase::Started, [400.0, 300.0]),
            screen,
            MenuOverlayMode::None,
            false,
            t,
        );
        let vert = mt.on_touch(
            mk_touch(2, TouchPhase::Moved, [401.0, 340.0]),
            screen,
            MenuOverlayMode::None,
            false,
            t + Duration::from_millis(20),
        );
        assert!(vert.contains(&MenuTouchOutput::ScrollPixels { dx: 0.0, dy: 40.0 }));
    }

    #[test]
    fn sync_flying_clears_stationary_fly_descend_on_landing() {
        let mut ctx = test_ctx();
        ctx.flying = true;
        ctx.may_fly = true;
        let layout = Layout::from_context(&ctx);
        let settings = PadSettings::default();
        let t0 = Instant::now();

        for (style, down_pt) in [
            ("joystick", layout.joy_sneak.center()),
            ("dpad", layout.dpad_fly_down.center()),
        ] {
            let mut tc = TouchControls::new(Some(style));
            let down_px = dp_to_px(&ctx, down_pt);

            let out = tc.on_touch(mk_touch(1, TouchPhase::Started, down_px), &ctx, t0);
            assert_eq!(out, vec![TouchOutput::FlyDescend(true)], "{style}");
            assert!(tc.sync_flying(true).is_empty(), "still flying ({style})");

            // Player touches ground while finger remains stationary on Fly Down.
            let landed = tc.sync_flying(false);
            assert_eq!(landed, vec![TouchOutput::FlyDescend(false)], "{style}");
            assert!(tc.sync_flying(false).is_empty(), "idempotent ({style})");
            assert!(!tc.pad_state(&settings).held(Button::South), "{style}");

            // Lifting the stationary finger afterwards must not emit a duplicate release.
            ctx.flying = false;
            let ended = tc.on_touch(
                mk_touch(1, TouchPhase::Ended, down_px),
                &ctx,
                t0 + Duration::from_millis(80),
            );
            assert!(ended.is_empty(), "no duplicate release ({style})");
            ctx.flying = true;
        }
    }

    #[test]
    fn touch_settings_apply_scale_sensitivity_opacity_and_swap_jump_sneak() {
        use crate::extras::{TouchLayoutStyle, TouchSettings};

        let ctx = test_ctx();
        let pad_settings = PadSettings::default();
        let t0 = Instant::now();

        // 1. button_scale scales joystick, D-pad, and action button radii proportionally.
        let small = Layout::from_context_with(
            &ctx,
            &TouchSettings {
                button_scale: 0.75,
                ..Default::default()
            },
        );
        let large = Layout::from_context_with(
            &ctx,
            &TouchSettings {
                button_scale: 1.50,
                ..Default::default()
            },
        );
        assert!(
            (large.stick_rest.r / small.stick_rest.r - 2.0).abs() < 1e-4,
            "stick radius scales 2x from 0.75 to 1.50"
        );
        assert!(
            (large.joy_attack.r / small.joy_attack.r - 2.0).abs() < 1e-4,
            "action radius scales 2x from 0.75 to 1.50"
        );
        assert!(
            (large.dpad_up.w / small.dpad_up.w - 2.0).abs() < 1e-4,
            "dpad cell scales 2x from 0.75 to 1.50"
        );

        // 2. sensitivity multiplies emitted Look deltas.
        let mut tc = TouchControls::new(None);
        tc.apply_settings(TouchSettings {
            sensitivity: 1.75,
            ..Default::default()
        });
        let start = dp_to_px(&ctx, [700.0, 200.0]);
        let moved = dp_to_px(&ctx, [720.0, 210.0]);
        tc.on_touch(mk_touch(1, TouchPhase::Started, start), &ctx, t0);
        let out = tc.on_touch(
            mk_touch(1, TouchPhase::Moved, moved),
            &ctx,
            t0 + Duration::from_millis(16),
        );
        assert!(
            out.iter().any(|o| matches!(
                o,
                TouchOutput::Look { dx_dp, dy_dp }
                    if (*dx_dp - 35.0).abs() < 0.05 && (*dy_dp - 17.5).abs() < 0.05
            )),
            "expected Look scaled by 1.75x, got {out:?}"
        );

        // 3. swap_jump_sneak swaps ground Jump & Sneak slots, while flying keeps Fly Up above Fly Down.
        let swapped_cfg = TouchSettings {
            style: TouchLayoutStyle::Joystick,
            swap_jump_sneak: true,
            ..Default::default()
        };
        let swapped_layout = Layout::from_context_with(&ctx, &swapped_cfg);
        assert!(
            swapped_layout.joy_jump.cy > swapped_layout.joy_sneak.cy,
            "swapped Jump sits below Sneak on ground"
        );
        assert!(
            swapped_layout.joy_fly_up.cy < swapped_layout.joy_fly_down.cy,
            "Fly Up stays above Fly Down when flying"
        );

        let mut tc = TouchControls::new(None);
        tc.apply_settings(swapped_cfg);
        // Pressing the lower slot on ground triggers Jump (Button::South).
        let lower_px = dp_to_px(&ctx, swapped_layout.joy_fly_down.center());
        tc.on_touch(mk_touch(10, TouchPhase::Started, lower_px), &ctx, t0);
        assert!(tc.pad_state(&pad_settings).held(Button::South));
        assert!(!tc.pad_state(&pad_settings).held(Button::RightStick));
        tc.on_touch(
            mk_touch(10, TouchPhase::Ended, lower_px),
            &ctx,
            t0 + Duration::from_millis(20),
        );
        // Pressing the upper slot on ground triggers Sneak pulse (Button::RightStick).
        let upper_px = dp_to_px(&ctx, swapped_layout.joy_fly_up.center());
        tc.on_touch(
            mk_touch(11, TouchPhase::Started, upper_px),
            &ctx,
            t0 + Duration::from_millis(40),
        );
        assert!(tc.pad_state(&pad_settings).held(Button::RightStick));
        tc.on_touch(
            mk_touch(11, TouchPhase::Ended, upper_px),
            &ctx,
            t0 + Duration::from_millis(60),
        );
        // While flying, the lower slot still descends (FlyDescend(true)).
        let mut fly_ctx = ctx;
        fly_ctx.flying = true;
        fly_ctx.may_fly = true;
        let fly_out = tc.on_touch(
            mk_touch(12, TouchPhase::Started, lower_px),
            &fly_ctx,
            t0 + Duration::from_millis(80),
        );
        assert_eq!(fly_out, vec![TouchOutput::FlyDescend(true)]);

        // 4. opacity scales emitted HUD vertex alphas.
        let atlas = HudAtlas::boot();
        let mut tc_dim = TouchControls::new(None);
        tc_dim.set_visible(true);
        tc_dim.apply_settings(TouchSettings {
            opacity: 0.25,
            ..Default::default()
        });
        let mut batch_dim = HudBatch::new(ctx.screen_px);
        tc_dim.draw_gameplay(&atlas, &mut batch_dim, &ctx, t0);

        let mut tc_full = TouchControls::new(None);
        tc_full.set_visible(true);
        tc_full.apply_settings(TouchSettings {
            opacity: 1.0,
            ..Default::default()
        });
        let mut batch_full = HudBatch::new(ctx.screen_px);
        tc_full.draw_gameplay(&atlas, &mut batch_full, &ctx, t0);

        assert!(!batch_dim.vertices.is_empty());
        assert_eq!(batch_dim.vertices.len(), batch_full.vertices.len());
        let avg_alpha = |batch: &HudBatch| -> f64 {
            batch
                .vertices
                .iter()
                .map(|v| f64::from((v.color >> 24) & 0xff))
                .sum::<f64>()
                / batch.vertices.len() as f64
        };
        assert!(
            avg_alpha(&batch_dim) < avg_alpha(&batch_full) * 0.5,
            "dim alpha {} should be noticeably lower than full alpha {}",
            avg_alpha(&batch_dim),
            avg_alpha(&batch_full)
        );
    }

    #[test]
    fn container_quick_move_toggles_without_leaking_clicks_and_resets_cleanly() {
        let screen = [1280, 720];
        let (dp_w, _, density) = dp_metrics(screen);
        let qm_c = MenuTouch::quick_move_rect(dp_w).center();
        let qm_px = [f64::from(qm_c[0] * density), f64::from(qm_c[1] * density)];
        let mut mt = MenuTouch::new();
        let t0 = Instant::now();

        assert!(!mt.quick_move());

        // Tap [⇧] -> toggles ON with zero synthetic mouse events.
        assert!(
            mt.on_touch(
                mk_touch(1, TouchPhase::Started, qm_px),
                screen,
                MenuOverlayMode::Container,
                false,
                t0,
            )
            .is_empty()
        );
        assert!(
            mt.on_touch(
                mk_touch(1, TouchPhase::Ended, qm_px),
                screen,
                MenuOverlayMode::Container,
                false,
                t0 + Duration::from_millis(40),
            )
            .is_empty()
        );
        assert!(mt.quick_move());

        // Dragging finger off [⇧] before release leaves quick_move unchanged.
        assert!(
            mt.on_touch(
                mk_touch(2, TouchPhase::Started, qm_px),
                screen,
                MenuOverlayMode::Container,
                false,
                t0 + Duration::from_millis(80),
            )
            .is_empty()
        );
        assert!(
            mt.on_touch(
                mk_touch(2, TouchPhase::Moved, [100.0, 200.0]),
                screen,
                MenuOverlayMode::Container,
                false,
                t0 + Duration::from_millis(100),
            )
            .is_empty()
        );
        assert!(
            mt.on_touch(
                mk_touch(2, TouchPhase::Ended, [100.0, 200.0]),
                screen,
                MenuOverlayMode::Container,
                false,
                t0 + Duration::from_millis(120),
            )
            .is_empty()
        );
        assert!(mt.quick_move(), "slide-off must not toggle quick_move");

        // Second clean tap toggles OFF.
        assert!(
            mt.on_touch(
                mk_touch(3, TouchPhase::Started, qm_px),
                screen,
                MenuOverlayMode::Container,
                false,
                t0 + Duration::from_millis(160),
            )
            .is_empty()
        );
        assert!(
            mt.on_touch(
                mk_touch(3, TouchPhase::Ended, qm_px),
                screen,
                MenuOverlayMode::Container,
                false,
                t0 + Duration::from_millis(200),
            )
            .is_empty()
        );
        assert!(!mt.quick_move());

        // cancel() automatically clears quick_move.
        mt.set_quick_move(true);
        assert!(mt.quick_move());
        let _ = mt.cancel();
        assert!(!mt.quick_move());

        // Switching mode away from Container clears quick_move.
        mt.set_quick_move(true);
        let _ = mt.on_touch(
            mk_touch(4, TouchPhase::Started, [300.0, 300.0]),
            screen,
            MenuOverlayMode::CloseOnly,
            false,
            t0 + Duration::from_millis(250),
        );
        assert!(!mt.quick_move());
    }

    #[test]
    fn chat_helper_bar_emits_slash_keys_and_escape_without_click_leakage() {
        let t0 = Instant::now();
        for screen in [[1334, 750], [2532, 1170], [1280, 720]] {
            let (dp_w, _, density) = dp_metrics(screen);
            let mut mt = MenuTouch::new();
            let cases = [
                (OverlayButton::ChatSlash, MenuTouchOutput::ChatSlash),
                (
                    OverlayButton::ChatTab,
                    MenuTouchOutput::ChatKey(KeyCode::Tab),
                ),
                (
                    OverlayButton::ChatUp,
                    MenuTouchOutput::ChatKey(KeyCode::ArrowUp),
                ),
                (
                    OverlayButton::ChatDown,
                    MenuTouchOutput::ChatKey(KeyCode::ArrowDown),
                ),
                (
                    OverlayButton::ChatEnter,
                    MenuTouchOutput::ChatKey(KeyCode::Enter),
                ),
                (OverlayButton::Close, MenuTouchOutput::Escape),
            ];
            let mut prev_right = f32::NEG_INFINITY;
            for (idx, (button, expected)) in cases.into_iter().enumerate() {
                let rect = MenuTouch::button_rect(dp_w, button);
                assert!(
                    rect.x >= 0.0 && rect.x + rect.w <= dp_w,
                    "{screen:?} {button:?} out of bounds"
                );
                assert!(
                    rect.x > prev_right,
                    "{screen:?} {button:?} overlaps previous pill"
                );
                prev_right = rect.x + rect.w;

                let c = rect.center();
                let px = [f64::from(c[0] * density), f64::from(c[1] * density)];
                let id = (idx + 1) as u64;
                let down = mt.on_touch(
                    mk_touch(id, TouchPhase::Started, px),
                    screen,
                    MenuOverlayMode::Chat,
                    false,
                    t0,
                );
                assert!(
                    down.is_empty(),
                    "{button:?} press must not leak mouse click"
                );
                let up = mt.on_touch(
                    mk_touch(id, TouchPhase::Ended, px),
                    screen,
                    MenuOverlayMode::Chat,
                    false,
                    t0 + Duration::from_millis(30),
                );
                assert_eq!(up, vec![expected], "{screen:?} {button:?}");
            }
        }
    }
}
