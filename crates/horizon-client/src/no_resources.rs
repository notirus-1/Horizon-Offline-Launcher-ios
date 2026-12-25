//! The screen of a game started without its prepared files: the game build
//! run by hand (the release's game zip) instead of through the launcher. It
//! says where to get the launcher, and quits. Drawn in Horizon's design
//! language with the bundled fonts: none of Minecraft's files are there.
use crate::ui_theme::{self, Face, Ui, color};

/// The launcher's download page.
pub const DOWNLOAD_URL: &str = "https://playhorizon.dev";

const DESKTOP_TITLE: &str = "Start Horizon from the launcher";
const DESKTOP_PARAGRAPHS: [&str; 3] = [
    "This is the game the Horizon launcher installs and starts. On its own it has none of \
     Minecraft's files, so it can't start.",
    "Horizon needs your own copy of Minecraft: Java Edition. The launcher signs you in and \
     prepares the game files from it.",
    "Download the launcher at playhorizon.dev, then press Play there.",
];
// iOS: no launcher and no Java to prepare the files with; they are prepared on a computer and
// copied into the app's folder (as a folder or .zip archive), which the Files app shows (docs/ios.md).
const IOS_TITLE: &str = "Horizon needs your game files";
const IOS_PARAGRAPHS: [&str; 3] = [
    "Horizon has none of Minecraft's files, so it can't start yet. It needs your own copy of \
     Minecraft: Java Edition, prepared on a computer.",
    "On a computer, prepare the game with the Horizon launcher, then copy either the \
     horizon-client/26.3 folder or a .zip archive of it into Files > On My iPhone > Horizon.",
    "Return to Horizon or tap Check again to start. The path below is where it looked.",
];
const COLUMN: f32 = 560.0;
const BUTTON_GAP: f32 = 12.0;

/// What a click on the screen does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    /// Open the launcher's download page.
    Download,
    Quit,
    /// Re-check for prepared resources (extracting any `.zip` archive dropped in `Documents/`).
    Retry,
}

pub struct NoResources {
    /// Where the prepared files were looked for, for whoever starts the game by hand on purpose.
    looked_in: String,
    /// Optional status feedback after a retry / `.zip` import attempt on iOS.
    status: Option<String>,
}

impl NoResources {
    pub fn new(looked_in: &std::path::Path) -> Self {
        let shown = std::path::absolute(looked_in).unwrap_or_else(|_| looked_in.to_path_buf());
        Self {
            looked_in: format!("No prepared game files in {}", shown.display()),
            status: None,
        }
    }

    pub fn set_status(&mut self, status: Option<String>) {
        self.status = status;
    }

    pub fn status(&self) -> Option<&str> {
        self.status.as_deref()
    }

    /// The buttons' labels, actions and rectangles in dp, and the paragraphs' wrapped
    /// lines: one layout for drawing and clicks.
    fn layout_for(&self, ui: &Ui, ios: bool) -> Layout {
        let width = COLUMN.min(ui.w - 64.0).max(160.0);
        let x = ((ui.w - width) / 2.0).round();
        let paragraphs = if ios {
            &IOS_PARAGRAPHS
        } else {
            &DESKTOP_PARAGRAPHS
        };
        let lines: Vec<Vec<String>> = paragraphs
            .iter()
            .map(|p| wrap(ui, Face::Regular, BODY, p, width))
            .collect();
        let text_h = lines.iter().map(|l| l.len() as f32 * LINE).sum::<f32>()
            + (lines.len() - 1) as f32 * PARAGRAPH_GAP;
        // iOS has no launcher download and ActiveEventLoop::exit() is a no-op under UIApplicationMain;
        // offer a single "Check again" CTA that imports any dropped .zip and transitions to loading.
        let choices: &[(&'static str, Action)] = if ios {
            &[("Check again", Action::Retry)]
        } else {
            &[
                ("Download the launcher", Action::Download),
                ("Quit", Action::Quit),
            ]
        };
        let buttons_gap = if ios { 20.0 } else { 28.0 };
        let buttons_h = if choices.is_empty() {
            0.0
        } else {
            buttons_gap + CONTROL
        };
        let status_lines = self
            .status
            .as_deref()
            .map(|s| wrap(ui, Face::Regular, ui_theme::SMALL, s, width))
            .unwrap_or_default();
        let looked_in_lines = wrap(ui, Face::Regular, ui_theme::SMALL, &self.looked_in, width);
        let status_h = if status_lines.is_empty() {
            0.0
        } else {
            status_lines.len() as f32 * SMALL_LINE + 6.0
        };
        let small_gap = if ios { 14.0 } else { 20.0 };
        let height = TITLE_LINE
            + 16.0
            + text_h
            + buttons_h
            + small_gap
            + status_h
            + looked_in_lines.len() as f32 * SMALL_LINE;
        let y = ((ui.h - height) / 2.0).max(16.0).round();
        let buttons_y = y + TITLE_LINE + 16.0 + text_h + buttons_gap;
        let mut buttons = Vec::new();
        let mut bx = x;
        for &(label, action) in choices {
            let w = (ui.measure(Face::Medium, BUTTON_TEXT, label) + 40.0).round();
            buttons.push(Button {
                label,
                action,
                x: bx,
                y: buttons_y,
                w,
            });
            bx += w + BUTTON_GAP;
        }
        Layout {
            x,
            y,
            #[cfg(test)]
            width,
            lines,
            buttons,
            status_lines,
            looked_in_lines,
            small_gap,
        }
    }

    pub fn draw(&self, ui: &mut Ui) {
        self.draw_for(ui, cfg!(target_os = "ios"));
    }

    fn draw_for(&self, ui: &mut Ui, ios: bool) {
        let layout = self.layout_for(ui, ios);
        let title = if ios { IOS_TITLE } else { DESKTOP_TITLE };
        ui.rounded(0.0, 0.0, ui.w, ui.h, 0.0, color::BG);
        let mut y = layout.y;
        ui.text_line(
            Face::Medium,
            TITLE_SIZE,
            TITLE_LINE,
            layout.x,
            y,
            color::TEXT,
            title,
        );
        y += TITLE_LINE + 16.0;
        for paragraph in &layout.lines {
            for line in paragraph {
                ui.text_line(Face::Regular, BODY, LINE, layout.x, y, color::TEXT, line);
                y += LINE;
            }
            y += PARAGRAPH_GAP;
        }
        for button in &layout.buttons {
            let hovered = button.contains(ui.cursor);
            let (plate, ink) = match (button.action, hovered) {
                (Action::Download | Action::Retry, false) => (color::ACCENT, color::ON_ACCENT),
                (Action::Download | Action::Retry, true) => {
                    (color::with_alpha(color::ACCENT, 0.85), color::ON_ACCENT)
                }
                (Action::Quit, false) => (color::RAISED, color::TEXT),
                (Action::Quit, true) => (color::HOVER, color::TEXT),
            };
            let h = CONTROL;
            ui.rounded(button.x, button.y, button.w, h, h / 2.0, plate);
            let lw = ui.measure(Face::Medium, BUTTON_TEXT, button.label);
            let lx = button.x + ((button.w - lw) / 2.0).round();
            ui.text_line(
                Face::Medium,
                BUTTON_TEXT,
                h,
                lx,
                button.y,
                ink,
                button.label,
            );
        }
        let mut small_y = match layout.buttons.first() {
            Some(b) => b.y + CONTROL + layout.small_gap,
            None => y + 12.0,
        };
        if !layout.status_lines.is_empty() {
            for line in &layout.status_lines {
                ui.text_line(
                    Face::Regular,
                    ui_theme::SMALL,
                    SMALL_LINE,
                    layout.x,
                    small_y,
                    color::TEXT,
                    line,
                );
                small_y += SMALL_LINE;
            }
            small_y += 6.0;
        }
        for line in &layout.looked_in_lines {
            ui.text_line(
                Face::Regular,
                ui_theme::SMALL,
                SMALL_LINE,
                layout.x,
                small_y,
                color::MUTED,
                line,
            );
            small_y += SMALL_LINE;
        }
    }

    /// The button under the cursor (`ui.cursor`, in dp), if any.
    pub fn click(&self, ui: &Ui) -> Option<Action> {
        self.click_for(ui, cfg!(target_os = "ios"))
    }

    fn click_for(&self, ui: &Ui, ios: bool) -> Option<Action> {
        self.layout_for(ui, ios)
            .buttons
            .iter()
            .find(|b| b.contains(ui.cursor))
            .map(|b| b.action)
    }
}

const TITLE_SIZE: f32 = horizon_theme::TITLE.px;
const TITLE_LINE: f32 = 40.0;
const BODY: f32 = horizon_theme::BODY.px;
const LINE: f32 = 24.0;
const PARAGRAPH_GAP: f32 = 10.0;
const BUTTON_TEXT: f32 = horizon_theme::UI.px;
const SMALL_LINE: f32 = 18.0;
const CONTROL: f32 = horizon_theme::CONTROL_LARGE;

struct Layout {
    x: f32,
    y: f32,
    #[cfg(test)]
    width: f32,
    lines: Vec<Vec<String>>,
    buttons: Vec<Button>,
    status_lines: Vec<String>,
    looked_in_lines: Vec<String>,
    small_gap: f32,
}

struct Button {
    label: &'static str,
    action: Action,
    x: f32,
    y: f32,
    w: f32,
}

impl Button {
    fn contains(&self, (cx, cy): (f32, f32)) -> bool {
        cx >= self.x && cx < self.x + self.w && cy >= self.y && cy < self.y + CONTROL
    }
}

/// `text` broken at spaces into lines no wider than `width` dp (a longer word,
/// such as a path, gets a line of its own).
fn wrap(ui: &Ui, face: Face, size: f32, text: &str, width: f32) -> Vec<String> {
    let mut lines = Vec::new();
    let mut line = String::new();
    for word in text.split(' ') {
        let candidate = if line.is_empty() {
            word.to_owned()
        } else {
            format!("{line} {word}")
        };
        if !line.is_empty() && ui.measure(face, size, &candidate) > width {
            lines.push(std::mem::replace(&mut line, word.to_owned()));
        } else {
            line = candidate;
        }
    }
    if !line.is_empty() {
        lines.push(line);
    }
    lines
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hud::{HudAtlas, HudBatch};

    /// A Ui over a `size` window at GUI scale 1, the cursor at `cursor` pixels.
    fn with_ui<R>(size: [u32; 2], cursor: (f32, f32), f: impl FnOnce(&mut Ui) -> R) -> R {
        let atlas =
            HudAtlas::build(std::path::Path::new("/nonexistent/horizon-test-assets")).unwrap();
        let mut batch = HudBatch::new(size);
        let cursor = (cursor.0 / batch.scale, cursor.1 / batch.scale);
        let mut ui = Ui::new(&atlas, &mut batch, cursor);
        f(&mut ui)
    }

    #[test]
    fn the_buttons_are_where_they_are_drawn() {
        let screen = NoResources::new(std::path::Path::new(".local/horizon-client/26.3"));
        for size in [[1280, 720], [800, 600], [2560, 1440]] {
            let (download, quit, density) = with_ui(size, (0.0, 0.0), |ui| {
                let layout = screen.layout_for(ui, false);
                assert_eq!(layout.buttons.len(), 2);
                let center = |b: &Button| (b.x + b.w / 2.0, b.y + CONTROL / 2.0);
                (
                    center(&layout.buttons[0]),
                    center(&layout.buttons[1]),
                    ui.density,
                )
            });
            let at = |p: (f32, f32)| (p.0 * density, p.1 * density);
            assert_eq!(
                with_ui(size, at(download), |ui| screen.click_for(ui, false)),
                Some(Action::Download),
                "{size:?}"
            );
            assert_eq!(
                with_ui(size, at(quit), |ui| screen.click_for(ui, false)),
                Some(Action::Quit)
            );
            assert_eq!(
                with_ui(size, (1.0, 1.0), |ui| screen.click_for(ui, false)),
                None
            );
            // Everything fits in the window.
            with_ui(size, (0.0, 0.0), |ui| {
                let layout = screen.layout_for(ui, false);
                let last = layout.buttons.last().unwrap();
                assert!(
                    last.x + last.w <= ui.w && last.y + CONTROL <= ui.h,
                    "{size:?}"
                );
            });
        }
    }

    #[test]
    fn ios_layout_has_retry_button_only_and_fits() {
        let mut screen = NoResources::new(std::path::Path::new("horizon-client/26.3"));
        for status in [
            None,
            Some("Still no game files found. Copy horizon-client/26.3 or a .zip.".to_owned()),
        ] {
            screen.set_status(status.clone());
            assert_eq!(screen.status(), status.as_deref());
            for size in [[2532, 1170], [1334, 750]] {
                let (retry_center, density) = with_ui(size, (0.0, 0.0), |ui| {
                    let layout = screen.layout_for(ui, true);
                    assert_eq!(layout.buttons.len(), 1, "{size:?}");
                    let btn = &layout.buttons[0];
                    assert_eq!(btn.action, Action::Retry, "{size:?}");
                    assert!(
                        layout.x >= 0.0 && layout.x + layout.width <= ui.w,
                        "{size:?}"
                    );
                    assert!(btn.x + btn.w <= ui.w && btn.y + CONTROL <= ui.h, "{size:?}");
                    let status_h = if layout.status_lines.is_empty() {
                        0.0
                    } else {
                        layout.status_lines.len() as f32 * SMALL_LINE + 6.0
                    };
                    let bottom = btn.y
                        + CONTROL
                        + layout.small_gap
                        + status_h
                        + layout.looked_in_lines.len() as f32 * SMALL_LINE;
                    assert!(
                        layout.y >= 0.0 && bottom <= ui.h,
                        "{size:?}: bottom={bottom}, h={}",
                        ui.h
                    );
                    screen.draw_for(ui, true);
                    ((btn.x + btn.w / 2.0, btn.y + CONTROL / 2.0), ui.density)
                });
                let px = (retry_center.0 * density, retry_center.1 * density);
                assert_eq!(
                    with_ui(size, px, |ui| screen.click_for(ui, true)),
                    Some(Action::Retry),
                    "{size:?}"
                );
                assert_eq!(
                    with_ui(size, (1.0, 1.0), |ui| screen.click_for(ui, true)),
                    None,
                    "{size:?}"
                );
            }
        }
    }

    #[test]
    fn text_wraps_within_the_column_and_keeps_every_word() {
        with_ui([1280, 720], (0.0, 0.0), |ui| {
            for paragraph in DESKTOP_PARAGRAPHS.into_iter().chain(IOS_PARAGRAPHS) {
                let lines = wrap(ui, Face::Regular, BODY, paragraph, 300.0);
                assert!(lines.len() > 1, "{paragraph}");
                for line in &lines {
                    assert!(ui.measure(Face::Regular, BODY, line) <= 300.0, "{line}");
                }
                assert_eq!(lines.join(" "), paragraph);
            }
        });
    }
}
