//! A game started without its prepared files (the game build run by hand, not
//! through the launcher, or first launch on iOS before copying prepared files):
//! a window that explains how to provide them, and on iOS automatically imports
//! dropped `.zip` archives and transitions straight into loading on the same
//! `EventLoop`, `Window`, and `Renderer`.
use super::*;
use horizon_client::no_resources::{Action, DOWNLOAD_URL, NoResources};
use winit::event::{MouseButton, TouchPhase};

pub(super) struct Missing {
    window: Option<Arc<Window>>,
    renderer: Option<Renderer>,
    boot: HudAtlas,
    screen: NoResources,
    /// The pointer in physical pixels.
    pointer: (f64, f64),
    options: Option<Options>,
    settings: Settings,
    vanilla_root: PathBuf,
    started: Instant,
    pub(super) suspended: bool,
    pub(super) ready_to_load: bool,
    pub(super) error: Option<Box<dyn std::error::Error>>,
}

impl Missing {
    pub(super) fn new(
        options: Options,
        settings: Settings,
        vanilla_root: PathBuf,
        started: Instant,
    ) -> Self {
        horizon_client::hud::GUI_SCALE.store(settings.gui_scale, Ordering::Relaxed);
        let screen = NoResources::new(&vanilla_root);
        Self {
            window: None,
            renderer: None,
            boot: HudAtlas::boot(),
            screen,
            pointer: (0.0, 0.0),
            options: Some(options),
            settings,
            vanilla_root,
            started,
            suspended: false,
            ready_to_load: false,
            error: None,
        }
    }

    fn size(&self) -> [u32; 2] {
        self.renderer
            .as_ref()
            .map_or([1280, 720], |r| [r.config.width, r.config.height])
    }

    /// `f` over a Ui of the window's size, the cursor where the pointer is.
    fn with_ui<R>(
        &self,
        batch: &mut HudBatch,
        f: impl FnOnce(&mut horizon_client::ui_theme::Ui) -> R,
    ) -> R {
        let cursor = (
            self.pointer.0 as f32 / batch.scale,
            self.pointer.1 as f32 / batch.scale,
        );
        let mut ui = horizon_client::ui_theme::Ui::new(&self.boot, batch, cursor);
        let result = f(&mut ui);
        ui.finish();
        result
    }

    fn draw(&mut self) {
        if self.suspended {
            return;
        }
        let mut batch = HudBatch::new(self.size());
        self.with_ui(&mut batch, |ui| self.screen.draw(ui));
        let Some(renderer) = &mut self.renderer else {
            return;
        };
        match renderer.render(&loading_frame(&batch)) {
            Ok(true) => return,
            Ok(false) => {}
            Err(e) => log::warn!("Horizon: frame failed: {e}"),
        }
        // The frame was not shown (the first one often isn't): the glyphs it
        // rasterized never reached the atlas, so draw them again next frame.
        horizon_client::ui_theme::reset_atlas();
        if let Some(window) = &self.window {
            window.request_redraw();
        }
    }

    fn click(&mut self, event_loop: &ActiveEventLoop) {
        let mut batch = HudBatch::new(self.size());
        match self.with_ui(&mut batch, |ui| self.screen.click(ui)) {
            Some(Action::Download) => packs::open_uri(DOWNLOAD_URL),
            Some(Action::Quit) => event_loop.exit(),
            Some(Action::Retry) => self.try_find_resources(true),
            None => {}
        }
    }

    /// Extract any `.zip` archive dropped in the game folder and re-check for prepared resources.
    pub(super) fn try_find_resources(&mut self, from_user_action: bool) {
        let game_dir = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
        self.try_find_resources_in(&game_dir, from_user_action);
    }

    fn try_find_resources_in(&mut self, game_dir: &std::path::Path, from_user_action: bool) {
        let target = if self.vanilla_root.is_absolute() {
            self.vanilla_root.clone()
        } else {
            game_dir.join(&self.vanilla_root)
        };
        let zip_err = match horizon_client::ios::extract_resources_zip_in(game_dir, &target) {
            Ok(true) => {
                log::info!(
                    "Horizon: extracted prepared resources archive into {}",
                    target.display()
                );
                None
            }
            Ok(false) => None,
            Err(e) => {
                log::warn!("Horizon: could not extract resources archive: {e}");
                Some(e)
            }
        };
        if missing_resources(&target).is_none() {
            self.screen.set_status(None);
            self.ready_to_load = true;
        } else if let Some(err) = zip_err {
            self.screen
                .set_status(Some(format!("Could not import zip: {err}")));
        } else if from_user_action {
            let msg = match damaged_prepared(&target) {
                Some(problem) => format!("Prepared files look incomplete: {problem}"),
                None => "Still no game files found. Copy horizon-client/26.3 or a .zip into Files > On My iPhone > Horizon.".to_owned(),
            };
            self.screen.set_status(Some(msg));
        }
        if let Some(window) = &self.window
            && !self.suspended
        {
            window.request_redraw();
        }
    }

    /// Hand the existing `Window`, `Renderer`, and `HudAtlas` into `Loading` on the same `EventLoop`.
    pub(super) fn take_loading(&mut self) -> Result<Loading> {
        let options = self
            .options
            .take()
            .ok_or("missing-resources screen already transitioned")?;
        let vanilla_root = self.vanilla_root.clone();
        let settings = prepare_client_launch(&options, &vanilla_root)?;
        horizon_client::hud::GUI_SCALE.store(settings.gui_scale, Ordering::Relaxed);
        horizon_client::ui_theme::reset_atlas();
        let started = self.started;
        let progress = Progress::new();
        let (receiver, loader) =
            startup_menu::spawn_loader(&options, &settings, &vanilla_root, started, &progress)?;
        let menu = startup_menu::StartupMenu::new(&options, None)?;
        let window = self.window.take();
        let renderer = self.renderer.take();
        let boot = std::mem::replace(&mut self.boot, HudAtlas::boot());
        let fullscreen = horizon_client::window::FullscreenState::new(
            window.as_ref().is_some_and(|w| w.fullscreen().is_some()),
        );
        if let Some(w) = &window
            && !self.suspended
        {
            w.request_redraw();
        }
        Ok(Loading {
            window,
            renderer,
            boot,
            gui: None,
            settings,
            fullscreen,
            video_modes: Default::default(),
            options: Some(options),
            vanilla_root,
            pack_error: None,
            started,
            panorama_rotation: Default::default(),
            progress,
            receiver,
            loaded: None,
            delivered: false,
            handle: Some(loader),
            shown: false,
            ui_at: None,
            title_drawn: false,
            menu,
            suspended: self.suspended,
            error: None,
        })
    }

    pub(super) fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if self.window.is_some() {
            if self.suspended {
                self.suspended = false;
                self.try_find_resources(false);
            }
            return;
        }
        let attributes = horizon_client::ios::configure_window(
            horizon_client::window::with_horizon_icon(
                Window::default_attributes().with_title("Horizon"),
            )
            .with_inner_size(winit::dpi::LogicalSize::new(1040.0, 700.0)),
        );
        let made = event_loop
            .create_window(attributes)
            .map_err(Into::into)
            .and_then(|window| {
                let window = Arc::new(window);
                let renderer = loading_renderer(
                    window.clone(),
                    false,
                    Some(&self.boot),
                    None,
                    None,
                    self.settings.horizon.api,
                )?;
                Ok((window, renderer))
            });
        match made {
            Ok((window, renderer)) => {
                window.request_redraw();
                self.window = Some(window);
                self.renderer = Some(renderer);
            }
            Err(e) => {
                self.error = Some(e);
                event_loop.exit();
            }
        }
    }

    pub(super) fn suspended(&mut self, event_loop: &ActiveEventLoop) {
        self.suspended = true;
        event_loop.set_control_flow(ControlFlow::Wait);
    }

    pub(super) fn memory_warning(&mut self, _event_loop: &ActiveEventLoop) {
        log::warn!("Horizon: received memory warning");
        horizon_threads::release_free_memory();
    }

    pub(super) fn window_event(
        &mut self,
        event_loop: &ActiveEventLoop,
        id: WindowId,
        event: WindowEvent,
    ) {
        let Some(window) = self.window.clone().filter(|w| w.id() == id) else {
            return;
        };
        match event {
            WindowEvent::CloseRequested => event_loop.exit(),
            WindowEvent::Focused(true) if cfg!(target_os = "ios") && !self.ready_to_load => {
                self.try_find_resources(false);
            }
            WindowEvent::Resized(size) => {
                if let Some(r) = &mut self.renderer {
                    r.resize(size.width, size.height);
                }
                if !self.suspended {
                    window.request_redraw();
                }
            }
            WindowEvent::RedrawRequested => self.draw(),
            WindowEvent::CursorMoved { position, .. } => {
                self.pointer = (position.x, position.y);
                if !self.suspended {
                    window.request_redraw();
                }
            }
            WindowEvent::MouseInput {
                state: ElementState::Released,
                button: MouseButton::Left,
                ..
            } => self.click(event_loop),
            WindowEvent::Touch(touch) => match touch.phase {
                TouchPhase::Started | TouchPhase::Moved => {
                    self.pointer = (touch.location.x, touch.location.y);
                    if !self.suspended {
                        window.request_redraw();
                    }
                }
                TouchPhase::Ended => {
                    self.pointer = (touch.location.x, touch.location.y);
                    self.click(event_loop);
                }
                TouchPhase::Cancelled => {}
            },
            WindowEvent::KeyboardInput { event, .. } if event.state == ElementState::Pressed => {
                match event.physical_key {
                    PhysicalKey::Code(KeyCode::Escape) if !cfg!(target_os = "ios") => {
                        event_loop.exit();
                    }
                    PhysicalKey::Code(KeyCode::Enter | KeyCode::NumpadEnter | KeyCode::Space)
                        if cfg!(target_os = "ios") =>
                    {
                        self.try_find_resources(true);
                    }
                    _ => {}
                }
            }
            _ => {}
        }
    }

    pub(super) fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        if horizon_threads::stop_requests() > 0 {
            event_loop.exit();
            return;
        }
        if self.suspended {
            event_loop.set_control_flow(ControlFlow::Wait);
            return;
        }
        if self.ready_to_load {
            event_loop.set_control_flow(ControlFlow::Poll);
            return;
        }
        // Wake now and then for Ctrl+C in the console; redraws come with events.
        event_loop.set_control_flow(ControlFlow::WaitUntil(
            Instant::now() + Duration::from_millis(250),
        ));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    #[test]
    fn missing_retry_reports_status_then_extracts_zip_and_marks_ready() {
        let dir =
            std::env::temp_dir().join(format!("horizon-missing-retry-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        let target_rel = horizon_client::ios::default_resources();
        let options = Options::parse(std::iter::empty::<String>())
            .unwrap()
            .unwrap();
        let mut missing = Missing::new(
            options,
            Settings::default(),
            target_rel.clone(),
            Instant::now(),
        );

        // Background resume check without user action stays quiet when nothing was copied yet.
        missing.try_find_resources_in(&dir, false);
        assert!(!missing.ready_to_load);
        assert!(missing.screen.status().is_none());

        // Tapping "Check again" without files sets a clear non-panicking status message.
        missing.try_find_resources_in(&dir, true);
        assert!(!missing.ready_to_load);
        assert!(missing.screen.status().is_some());

        // Dropping a prepared resources zip and re-checking extracts it, removes the zip, and marks ready.
        let zip_path = dir.join("prepared.zip");
        {
            let file = std::fs::File::create(&zip_path).unwrap();
            let mut writer = zip::ZipWriter::new(file);
            let opts = zip::write::SimpleFileOptions::default();
            writer
                .start_file(
                    format!("{}/horizon-resources.json", horizon_core::VANILLA_VERSION),
                    opts,
                )
                .unwrap();
            writer.write_all(br#"{"version":"26.3"}"#).unwrap();
            writer.finish().unwrap();
        }
        missing.try_find_resources_in(&dir, false);
        assert!(missing.ready_to_load);
        assert!(missing.screen.status().is_none());
        assert!(
            dir.join(&target_rel)
                .join("horizon-resources.json")
                .is_file()
        );
        assert!(!zip_path.exists());

        let _ = std::fs::remove_dir_all(&dir);
    }
}
