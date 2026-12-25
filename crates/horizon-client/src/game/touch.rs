//! Gameplay and menu integration for Pocket Edition touch controls (`horizon_client::touch`).
use super::event_loop::EventLoopCtl;
use super::{Game, Screen, input_trace};
use horizon_client::{
    actions::Action,
    gameplay_guide::{Target, Verb},
    held::Source,
    hud::HudBatch,
    keymapping::SNEAK,
    touch::{MenuOverlayMode, MenuTouchOutput, TouchContext, TouchOutput, TouchTarget},
};
use std::path::Path;
use std::time::Instant;
use winit::dpi::PhysicalPosition;
use winit::event::{DeviceId, MouseScrollDelta, Touch, TouchPhase, WindowEvent};
use winit::keyboard::KeyCode;
use winit::window::WindowId;

const HOTBAR_ACTIONS: [&str; 9] = [
    "key.hotbar.1",
    "key.hotbar.2",
    "key.hotbar.3",
    "key.hotbar.4",
    "key.hotbar.5",
    "key.hotbar.6",
    "key.hotbar.7",
    "key.hotbar.8",
    "key.hotbar.9",
];

/// Base `Entity.turn` units per dp of touch drag at default sensitivity (0.5 => ~0.52 deg/dp).
const TOUCH_LOOK_UNITS_PER_DP: f64 = 3.5;

impl Game<'_> {
    fn touch_window_id(&self) -> WindowId {
        self.window
            .as_ref()
            .map_or_else(WindowId::dummy, |w| w.id())
    }

    fn touch_screen_px(&self) -> [u32; 2] {
        if let Some(r) = &self.renderer {
            [r.config.width, r.config.height]
        } else if let Some(w) = &self.window {
            let size = w.inner_size();
            [size.width, size.height]
        } else {
            [1280, 720]
        }
    }

    /// Whether touch events should currently drive `MenuTouch` instead of gameplay `TouchControls`.
    pub(super) fn touch_in_menu(&self) -> bool {
        self.title.is_some() || self.screen != Screen::Playing || self.screen_over_playing()
    }

    /// Whether the top-right `[✕]` close pill should be shown on top of the current screen.
    pub(super) fn touch_show_close(&self) -> bool {
        self.touch_in_menu()
            && self.title.is_none()
            && !matches!(self.screen, Screen::Paused | Screen::Dead | Screen::Win)
    }

    /// Whether the active screen is an inventory/container grid (enabling 350 ms half-stack split
    /// and the `[⇧]` Quick-Move toggle).
    pub(super) fn touch_is_container(&self) -> bool {
        matches!(self.screen, Screen::Inventory | Screen::Creative) && !self.prompt_open()
    }

    /// Active top-right touch overlay mode for the current screen.
    pub(super) fn touch_menu_mode(&self) -> MenuOverlayMode {
        if !self.touch_show_close() {
            MenuOverlayMode::None
        } else if self.screen == Screen::Chat && !self.prompt_open() {
            MenuOverlayMode::Chat
        } else if self.touch_is_container() {
            MenuOverlayMode::Container
        } else {
            MenuOverlayMode::CloseOnly
        }
    }

    fn touch_stack_holds_use_in_air(&self, stack: &horizon_client::items::ItemStack) -> bool {
        let Some(info) = self.items().get(&stack.item) else {
            return false;
        };
        let id = info.id.trim_start_matches("minecraft:");
        match id {
            "bow" => self.creative || self.projectile_slot("minecraft:bow").is_some(),
            "crossbow" => {
                stack.data().is_none_or(|d| d.charged.is_empty())
                    && (self.creative || self.projectile_slot("minecraft:crossbow").is_some())
            }
            "trident" | "spyglass" | "brush" | "goat_horn" => true,
            _ if info.blocks_attacks.is_some() => true,
            _ if info.consumable.is_some() => {
                info.food.is_none() || self.can_eat(stack, info.can_always_eat)
            }
            _ => false,
        }
    }

    fn touch_can_hold_use_in_air(&self, looking_at_block: bool) -> bool {
        if self.using.is_some() {
            return true;
        }
        if looking_at_block {
            return false;
        }
        self.stack_in(self.selected)
            .is_some_and(|s| self.touch_stack_holds_use_in_air(s))
            || self
                .offhand
                .as_ref()
                .is_some_and(|s| self.touch_stack_holds_use_in_air(s))
    }

    fn touch_context(&mut self) -> TouchContext {
        let screen_px = self.touch_screen_px();
        let batch = HudBatch::new(screen_px);
        let spectator = self.spectator();
        let (guide_target, block_hit, _) = if self.player.is_some() {
            self.pad_guide_target(spectator)
        } else {
            (Target::None, None, false)
        };
        let target = match guide_target {
            Target::Entity { attackable, takes } => {
                let prefer_interact = matches!(
                    takes,
                    Some(Verb::Trade | Verb::Ride | Verb::Open | Verb::Feed)
                );
                if prefer_interact || (!attackable && takes.is_some()) {
                    TouchTarget::InteractEntity
                } else if attackable {
                    TouchTarget::AttackEntity
                } else {
                    TouchTarget::BlockOrAir
                }
            }
            Target::Block { .. } | Target::None => TouchTarget::BlockOrAir,
        };
        let (flying, may_fly, sprinting) =
            self.player.as_ref().map_or((false, false, false), |p| {
                (p.flying, p.may_fly, p.sprinting)
            });
        let sneaking = self.keys.held(Action::Sneak) && !self.touch_fly_descend;
        let has_offhand_or_main = self.stack_in(self.selected).is_some() || self.offhand.is_some();
        let can_hold_use_in_air = !spectator && self.touch_can_hold_use_in_air(block_hit.is_some());
        let mining_progress = self
            .mining
            .as_ref()
            .map_or(0.0, |m| m.progress.clamp(0.0, 1.0));

        TouchContext {
            screen_px,
            gui_size: (batch.width, batch.height),
            gui_scale: batch.scale,
            flying,
            may_fly,
            sneaking,
            sprinting,
            riding: self.riding.is_some(),
            spectator,
            has_offhand_or_main,
            target,
            can_hold_use_in_air,
            mining_progress,
        }
    }

    /// Dispatch an incoming `WindowEvent::Touch` to either `MenuTouch` or gameplay `TouchControls`.
    pub(super) fn handle_touch_event(&mut self, event_loop: &dyn EventLoopCtl, touch: Touch) {
        self.touch.set_visible(true);
        if !self.touch_is_container() {
            self.menu_touch.set_quick_move(false);
        }
        let now = Instant::now();
        if self.touch_in_menu() {
            let cancelled = self.touch.cancel();
            self.apply_touch_outputs(cancelled);
            self.pad.in_use = false;
            let mode = self.touch_menu_mode();
            let outputs = self.menu_touch.on_touch(
                touch,
                self.touch_screen_px(),
                mode,
                self.carried.is_some(),
                now,
            );
            self.apply_menu_touch_outputs(event_loop, outputs);
        } else {
            let cancelled_menu = self.menu_touch.cancel();
            self.apply_menu_touch_outputs(event_loop, cancelled_menu);
            if !self.captured && self.focused {
                self.capture(true);
            }
            let ctx = self.touch_context();
            let outputs = self.touch.on_touch(touch, &ctx, now);
            self.apply_touch_outputs(outputs);
        }
        self.sync_ime();
    }

    /// Advance hold timers for both gameplay touch controls and container menu long-presses.
    pub(super) fn tick_touch(&mut self, event_loop: &dyn EventLoopCtl) {
        let now = Instant::now();
        if !self.touch_is_container() {
            self.menu_touch.set_quick_move(false);
        }
        if self.touch_in_menu() {
            let cancelled = self.touch.cancel();
            self.apply_touch_outputs(cancelled);
            let menu_outputs = self.menu_touch.tick(now);
            self.apply_menu_touch_outputs(event_loop, menu_outputs);
        } else {
            let flying = self.player.as_ref().is_some_and(|p| p.flying);
            let fly_outputs = self.touch.sync_flying(flying);
            self.apply_touch_outputs(fly_outputs);
            let touch_outputs = self.touch.tick(now);
            self.apply_touch_outputs(touch_outputs);
        }
    }

    /// Cancel all active gameplay and menu touches (e.g. on iOS suspend or focus loss).
    pub(super) fn cancel_touch(&mut self, event_loop: &dyn EventLoopCtl) {
        let touch_out = self.touch.cancel();
        self.apply_touch_outputs(touch_out);
        let menu_out = self.menu_touch.cancel();
        self.apply_menu_touch_outputs(event_loop, menu_out);
    }

    pub(super) fn apply_touch_outputs(&mut self, outputs: Vec<TouchOutput>) {
        for out in outputs {
            match out {
                TouchOutput::Look { dx_dp, dy_dp } => {
                    if self.player.is_some() && !self.touch_in_menu() {
                        let f = f64::from(self.settings.sensitivity) * 0.6 + 0.2;
                        let sens = f * f * f * 8.0 * if self.scoping() { 0.25 } else { 1.0 };
                        let sx = if self.settings.invert_x { -1.0 } else { 1.0 };
                        let sy = if self.settings.invert_y { -1.0 } else { 1.0 };
                        self.look_turn(
                            f64::from(dx_dp) * TOUCH_LOOK_UNITS_PER_DP * sens * sx,
                            f64::from(dy_dp) * TOUCH_LOOK_UNITS_PER_DP * sens * sy,
                        );
                    }
                }
                TouchOutput::SelectHotbar(slot) => {
                    if let Some(&action) = HOTBAR_ACTIONS.get(slot) {
                        if let Err(e) = self.pad_action(action, true) {
                            log::warn!("Horizon: touch hotbar {slot}: {e}");
                        }
                        let _ = self.pad_action(action, false);
                    }
                }
                TouchOutput::DropSelectedStack => {
                    if self.touch_in_menu() || self.spectator() {
                        continue;
                    }
                    self.pad.drop_stack = true;
                    if let Err(e) =
                        self.mapped_key(KeyCode::KeyQ, true, false, KeyCode::KeyQ, Source::Pad)
                    {
                        log::warn!("Horizon: touch drop stack: {e}");
                    }
                    let _ =
                        self.mapped_key(KeyCode::KeyQ, false, false, KeyCode::KeyQ, Source::Pad);
                    if !self
                        .remote
                        .as_ref()
                        .is_some_and(|r| r.pending_keys.contains(&KeyCode::KeyQ))
                    {
                        self.pad.drop_stack = false;
                    }
                }
                TouchOutput::FlyDescend(down) => {
                    if down != self.touch_fly_descend {
                        self.touch_fly_descend = down;
                        if down {
                            self.keys.press(KeyCode::ShiftLeft, Source::Pad);
                        } else {
                            self.keys.release(&KeyCode::ShiftLeft, Source::Pad);
                            self.sync_toggle(SNEAK);
                        }
                    }
                }
                TouchOutput::SaveStyle(style) => {
                    self.settings.extras.touch.style = style.into();
                    self.settings.save(&Self::options_path());
                    horizon_client::touch::save_style(Path::new("."), style);
                }
            }
        }
    }

    pub(super) fn apply_menu_touch_outputs(
        &mut self,
        event_loop: &dyn EventLoopCtl,
        outputs: Vec<MenuTouchOutput>,
    ) {
        if outputs.is_empty() {
            return;
        }
        let id = self.touch_window_id();
        for out in outputs {
            match out {
                MenuTouchOutput::CursorMoved(position) => {
                    self.handle_window_event(
                        event_loop,
                        id,
                        WindowEvent::CursorMoved {
                            device_id: DeviceId::dummy(),
                            position,
                        },
                        input_trace::InputOrigin::User,
                    );
                }
                MenuTouchOutput::MouseInput { button, state } => {
                    self.handle_window_event(
                        event_loop,
                        id,
                        WindowEvent::MouseInput {
                            device_id: DeviceId::dummy(),
                            state,
                            button,
                        },
                        input_trace::InputOrigin::User,
                    );
                }
                MenuTouchOutput::ScrollPixels { dx, dy } => {
                    self.handle_window_event(
                        event_loop,
                        id,
                        WindowEvent::MouseWheel {
                            device_id: DeviceId::dummy(),
                            delta: MouseScrollDelta::PixelDelta(PhysicalPosition::new(dx, dy)),
                            phase: TouchPhase::Moved,
                        },
                        input_trace::InputOrigin::User,
                    );
                }
                MenuTouchOutput::Escape => {
                    if let Err(e) = self.pad_back() {
                        log::warn!("Horizon: touch escape: {e}");
                    }
                }
                MenuTouchOutput::ChatSlash => {
                    if self.screen == Screen::Chat {
                        self.chat_type("/");
                    }
                }
                MenuTouchOutput::ChatKey(key) => {
                    if self.screen == Screen::Chat {
                        self.chat_key_code(key, None);
                    }
                }
            }
        }
        self.sync_ime();
    }

    pub(super) fn draw_touch_gameplay_hud(&mut self, batch: &mut HudBatch) {
        if !self.touch.visible() || self.touch_in_menu() {
            return;
        }
        let ctx = self.touch_context();
        self.touch
            .draw_gameplay(&self.gui.atlas, batch, &ctx, Instant::now());
    }

    pub(super) fn draw_touch_menu_overlay(&self, batch: &mut HudBatch) {
        let mode = self.touch_menu_mode();
        if self.touch.visible() && mode.shows_close() {
            self.menu_touch.draw_overlay(&self.gui.atlas, batch, mode);
        }
    }
}
