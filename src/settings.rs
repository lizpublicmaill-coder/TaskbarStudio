//! Plain data: what can be customised, how it is validated and stored.

use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

/// Settings that Windows itself owns (registry / shell). They persist without this app running.
#[derive(Clone, Copy, PartialEq, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Native {
    /// 0 left, 1 top, 2 right, 3 bottom (needs the 26H2-era movable taskbar).
    pub position: u32,
    /// 0 always small, 1 default, 2 small when full.
    pub button_size: u32,
    /// 0 left, 1 centre.
    pub alignment: u32,
    /// 0 always combine, 1 when full, 2 never.
    pub combine: u32,
    /// 0 hidden, 1 icon, 2 box, 3 icon and label.
    pub search: u32,
    pub task_view: bool,
    pub seconds: bool,
    pub all_displays: bool,
    pub accent_on_bar: bool,
    pub auto_hide: bool,
    /// Windows colour mode: true = light, false = dark.
    pub light_apps: bool,
    pub light_system: bool,
    /// The user picked a mode; until then Windows' current mode is left alone.
    pub mode_set: bool,
}

impl Default for Native {
    fn default() -> Self {
        Self {
            position: 3,
            button_size: 1,
            alignment: 1,
            combine: 0,
            search: 3,
            task_view: true,
            seconds: false,
            all_displays: true,
            accent_on_bar: false,
            auto_hide: false,
            light_apps: true,
            light_system: true,
            mode_set: false,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default, Serialize, Deserialize)]
pub enum Material {
    #[default]
    Windows,
    Clear,
    Tinted,
    Solid,
    Blur,
    Acrylic,
}

impl Material {
    pub const ALL: [Material; 6] =
        [Self::Windows, Self::Clear, Self::Tinted, Self::Solid, Self::Blur, Self::Acrylic];
}

/// Visual effects applied to the taskbar window. The background helper keeps them in place.
#[derive(Clone, Copy, PartialEq, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Effects {
    pub material: Material,
    pub color: [u8; 3],
    /// Strength of the colour, percent.
    pub tint: u8,
    /// Whole-taskbar opacity (icons too), percent.
    pub opacity: u8,
    pub radius: u8,
    pub margin_x: u8,
    pub margin_y: u8,
}

/// Never let the taskbar become hard to find or click.
pub const MIN_OPACITY: u8 = 40;
pub const MAX_RADIUS: u8 = 24;
pub const MAX_MARGIN_X: u8 = 24;
pub const MAX_MARGIN_Y: u8 = 8;

impl Default for Effects {
    fn default() -> Self {
        Self {
            material: Material::Windows,
            color: [32, 34, 52],
            tint: 60,
            opacity: 100,
            radius: 0,
            margin_x: 0,
            margin_y: 0,
        }
    }
}

impl Effects {
    pub fn clamped(mut self) -> Self {
        self.tint = self.tint.min(100);
        self.opacity = self.opacity.clamp(MIN_OPACITY, 100);
        self.radius = self.radius.min(MAX_RADIUS);
        self.margin_x = self.margin_x.min(MAX_MARGIN_X);
        self.margin_y = self.margin_y.min(MAX_MARGIN_Y);
        self
    }

    pub fn shaped(&self) -> bool {
        self.radius > 0 || self.margin_x > 0 || self.margin_y > 0
    }

    /// True when something has to be kept applied by the background helper.
    pub fn active(&self) -> bool {
        self.material != Material::Windows || self.opacity < 100 || self.shaped()
    }

    /// Colour in the 0xAABBGGRR layout the composition API expects.
    pub fn abgr(&self) -> u32 {
        let alpha = match self.material {
            Material::Windows | Material::Clear => 0,
            Material::Solid => 255,
            // Acrylic with alpha 0 renders as nothing at all, so keep at least 1.
            _ => ((self.tint as u32 * 255) / 100).max(1),
        };
        let [r, g, b] = self.color.map(u32::from);
        (alpha << 24) | (b << 16) | (g << 8) | r
    }

    /// Region rectangle (left, top, right, bottom, corner diameter) relative to the window.
    pub fn region(&self, width: i32, height: i32, dpi: u32) -> (i32, i32, i32, i32, i32) {
        let px = |v: u8| (v as i32 * dpi.max(96) as i32) / 96;
        let (mx, my) = (px(self.margin_x), px(self.margin_y));
        (mx, my, width - mx, height - my, px(self.radius) * 2)
    }
}

/// Built-in looks. They change effects only, never Windows settings.
#[cfg(test)]
pub fn styles() -> [(&'static str, Effects); 6] {
    let base = Effects::default();
    [
        ("Windows", base),
        ("Glass", Effects { material: Material::Acrylic, color: [60, 66, 110], tint: 40, radius: 12, margin_x: 6, margin_y: 3, ..base }),
        ("Blurred", Effects { material: Material::Blur, tint: 35, ..base }),
        ("Solid", Effects { material: Material::Solid, color: [24, 25, 36], ..base }),
        ("Floating", Effects { material: Material::Tinted, tint: 75, radius: 18, margin_x: 10, margin_y: 4, ..base }),
        ("Minimal", Effects { material: Material::Clear, ..base }),
    ]
}


// ---------------------------------------------------------------- dock

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default, Serialize, Deserialize)]
pub enum Edge {
    Top,
    #[default]
    Bottom,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default, Serialize, Deserialize)]
pub enum DockSize {
    Small,
    #[default]
    Medium,
    Large,
}

/// Shape of the buttons and cards at the right end of the dock.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default, Serialize, Deserialize)]
pub enum ButtonShape {
    /// Square tiles with small corners.
    #[default]
    Square,
    Soft,
    Round,
}

impl ButtonShape {
    /// Corner radius for a tile of the given height (pixels).
    pub fn radius(self, h: f32, s: f32) -> f32 {
        match self {
            Self::Square => 4.0 * s,
            Self::Soft => 12.0 * s,
            Self::Round => h / 2.0,
        }
    }
}

impl DockSize {
    pub fn icon(self) -> i32 {
        match self {
            Self::Small => 24,
            Self::Medium => 32,
            Self::Large => 40,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default, Serialize, Deserialize)]
pub enum TaskbarMode {
    #[default]
    AutoHide,
    Hide,
    /// Leave the Windows taskbar alone; the dock floats above it.
    Keep,
}

#[derive(Clone, Copy, PartialEq, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Widgets {
    pub clock: bool,
    pub date: bool,
    pub cpu: bool,
    pub memory: bool,
    pub battery: bool,
    pub seconds: bool,
    pub clock24: bool,
    /// Previous / play-pause / next buttons (media keys).
    pub music: bool,
    /// A spot to drop files for quick access.
    pub shelf: bool,
    /// The "^" button that opens Windows' quick settings.
    pub tray: bool,
    /// Show the open windows of an app when the mouse rests on its icon.
    pub previews: bool,
    /// Show-desktop button (Win+D).
    pub desktop: bool,
    /// Task-view button (Win+Tab).
    pub taskview: bool,
    /// Task Manager button next to Start.
    pub taskmgr: bool,
}

impl Default for Widgets {
    fn default() -> Self {
        Self { clock: true, date: true, cpu: true, memory: true, battery: false, seconds: false, clock24: true, music: true, shelf: true, tray: true, previews: true, desktop: true, taskview: false, taskmgr: true }
    }
}

pub const ACCENTS: [[u8; 3]; 9] = [
    [124, 108, 255], [64, 156, 255], [48, 209, 200], [52, 199, 89], [255, 204, 0],
    [255, 149, 0], [255, 69, 58], [255, 99, 180], [200, 200, 210],
];
pub const MAX_PINNED: usize = 40;

/// A floating dock that replaces the Windows taskbar while it runs.
#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Dock {
    pub enabled: bool,
    pub edge: Edge,
    pub size: DockSize,
    pub material: Material,
    pub color: [u8; 3],
    pub tint: u8,
    pub accent: [u8; 3],
    pub radius: u8,
    pub taskbar: TaskbarMode,
    /// Keep maximised windows from covering the dock.
    pub reserve: bool,
    pub widgets: Widgets,
    /// Full paths of pinned programs (added after the ones taken from the Windows taskbar).
    pub pinned: Vec<String>,
    /// Show the apps pinned on the Windows taskbar, in the same order.
    pub follow_taskbar: bool,
    /// Largest icon size under the mouse, in percent (100 = no magnification).
    pub magnify: u8,
    /// Icons hop while an app is starting.
    pub bounce: bool,
    /// Name tag above the icon under the mouse.
    pub labels: bool,
    /// Optional .ico or program whose icon replaces the Start tile.
    pub start_icon: String,
    /// A photo or GIF shown in the dock (png, jpg or gif).
    pub picture: String,
    /// Shape of the right-side buttons and cards.
    #[serde(default)]
    pub shape: ButtonShape,
}

impl Default for Dock {
    fn default() -> Self {
        Self {
            enabled: false,
            edge: Edge::Bottom,
            size: DockSize::Medium,
            material: Material::Blur,
            color: [120, 130, 170],
            tint: 22,
            accent: ACCENTS[0],
            radius: 22,
            taskbar: TaskbarMode::AutoHide,
            reserve: true,
            widgets: Widgets::default(),
            pinned: Vec::new(),
            follow_taskbar: true,
            magnify: 150,
            bounce: true,
            labels: true,
            start_icon: String::new(),
            picture: String::new(),
            shape: ButtonShape::Square,
        }
    }
}

impl Dock {
    pub fn look(&self) -> Effects {
        Effects { material: self.material, color: self.color, tint: self.tint, ..Effects::default() }
    }

    /// White text on dark looks, dark text on light looks.
    pub fn light_text(&self) -> bool {
        let [r, g, b] = self.color.map(f32::from);
        let dark = 0.299 * r + 0.587 * g + 0.114 * b < 150.0;
        match self.material {
            Material::Solid => dark,
            Material::Tinted | Material::Acrylic | Material::Blur if self.tint >= 60 => dark,
            _ => true,
        }
    }

    pub fn clamped(mut self) -> Self {
        self.tint = self.tint.min(100);
        self.radius = self.radius.min(30);
        self.magnify = self.magnify.clamp(100, 180);
        self.pinned.retain(|p| !p.trim().is_empty());
        self.pinned.truncate(MAX_PINNED);
        self
    }

    pub fn apply_style(&mut self, i: usize) {
        let (_, material, color, tint) = dock_styles()[i];
        (self.material, self.color, self.tint) = (material, color, tint);
    }
}

pub fn dock_styles() -> [(&'static str, Material, [u8; 3], u8); 13] {
    [
        ("Lucent Obsidian", Material::Blur, [6, 7, 12], 62),
        ("Liquid Glass", Material::Blur, [120, 130, 170], 22),
        ("iOS Glass", Material::Blur, [40, 42, 60], 38),
        ("Midnight", Material::Blur, [14, 16, 36], 78),
        ("Black", Material::Solid, [12, 12, 14], 100),
        ("White", Material::Solid, [244, 245, 250], 100),
        ("Clear", Material::Clear, [0, 0, 0], 0),
        ("Graphite", Material::Blur, [40, 42, 48], 70),
        ("Stone", Material::Solid, [58, 56, 52], 100),
        ("Sand", Material::Solid, [226, 214, 190], 100),
        ("Ocean", Material::Blur, [20, 60, 90], 60),
        ("Forest", Material::Blur, [18, 50, 36], 62),
        ("Rose", Material::Blur, [90, 30, 56], 55),
    ]
}

// ------------------------------------------------------- window theme

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default, Serialize, Deserialize)]
pub enum Backdrop {
    #[default]
    Leave,
    Mica,
    Acrylic,
    Tabbed,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default, Serialize, Deserialize)]
pub enum TitleBar {
    #[default]
    Leave,
    Dark,
    Light,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default, Serialize, Deserialize)]
pub enum Corners {
    #[default]
    Leave,
    Round,
    Small,
    Square,
}

/// Look applied to the frames of other apps' windows (File Explorer, Settings, Notepad ...).
#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct WinTheme {
    pub enabled: bool,
    pub backdrop: Backdrop,
    pub titlebar: TitleBar,
    pub corners: Corners,
    pub tint_titles: bool,
    pub color: [u8; 3],
    /// Comma separated program names that are left alone, e.g. "game.exe, obs64.exe".
    pub exclude: String,
}

impl Default for WinTheme {
    fn default() -> Self {
        Self {
            enabled: false,
            backdrop: Backdrop::Leave,
            titlebar: TitleBar::Leave,
            corners: Corners::Leave,
            tint_titles: false,
            color: [32, 34, 52],
            exclude: String::new(),
        }
    }
}

impl WinTheme {
    /// Dark glass: dark title bars, near-black frames, Acrylic backdrop, rounded corners.
    pub fn lucent_obsidian() -> Self {
        Self {
            enabled: true,
            backdrop: Backdrop::Acrylic,
            titlebar: TitleBar::Dark,
            corners: Corners::Round,
            tint_titles: true,
            color: [10, 11, 16],
            exclude: String::new(),
        }
    }


    pub fn active(&self) -> bool {
        self.enabled
            && (self.backdrop != Backdrop::Leave
                || self.titlebar != TitleBar::Leave
                || self.corners != Corners::Leave
                || self.tint_titles)
    }

    pub fn excluded(&self, exe: &str) -> bool {
        let name = exe.rsplit(['\\', '/']).next().unwrap_or(exe).to_lowercase();
        self.exclude.split([',', ';', '\n']).map(|s| s.trim().to_lowercase()).any(|s| !s.is_empty() && s == name)
    }
}

#[derive(Clone, PartialEq, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Profile {
    pub name: String,
    pub native: Native,
    pub effects: Effects,
    pub dock: Dock,
    pub theme: WinTheme,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    pub profiles: Vec<Profile>,
    pub active: usize,
    pub light: bool,
    pub autostart: bool,
    /// Effects currently applied to the real taskbar; read by the background helper.
    pub applied: Option<Effects>,
    pub applied_dock: Option<Dock>,
    pub applied_theme: Option<WinTheme>,
}

pub fn data_dir() -> PathBuf {
    let base = std::env::var_os("APPDATA")
        .or_else(|| std::env::var_os("HOME"))
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    base.join("TaskbarStudio")
}

pub fn write_json<T: Serialize>(path: &Path, value: &T) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    // Write then rename so the helper never reads a half-written file.
    let tmp = path.with_extension("tmp");
    std::fs::write(&tmp, serde_json::to_vec_pretty(value)?)?;
    std::fs::rename(tmp, path)
}

pub fn read_json<T: for<'a> Deserialize<'a>>(path: &Path) -> Option<T> {
    serde_json::from_slice(&std::fs::read(path).ok()?).ok()
}

impl Config {
    pub fn path() -> PathBuf {
        data_dir().join("config.json")
    }

    pub fn load() -> Self {
        let path = Self::path();
        let mut cfg: Config = match read_json(&path) {
            Some(c) => c,
            None => {
                // Keep a damaged file for the user instead of silently overwriting it.
                if path.exists() {
                    let _ = std::fs::copy(&path, path.with_extension("bad.json"));
                }
                Config::default()
            }
        };
        cfg.sanitize();
        cfg
    }

    pub fn sanitize(&mut self) {
        for p in &mut self.profiles {
            p.effects = p.effects.clamped();
            p.dock = p.dock.clone().clamped();
        }
        self.applied_dock = self.applied_dock.take().map(Dock::clamped);
        self.applied = self.applied.map(Effects::clamped);
        self.active = self.active.min(self.profiles.len().saturating_sub(1));
    }

    pub fn save(&self) -> std::io::Result<()> {
        write_json(&Self::path(), self)
    }
}

pub fn preset_dir() -> PathBuf {
    data_dir().join("presets")
}

pub fn preset_file(name: &str) -> PathBuf {
    let safe: String =
        name.chars().map(|c| if c.is_alphanumeric() || " -_".contains(c) { c } else { '_' }).collect();
    // The prefix avoids reserved device names such as CON or NUL.
    preset_dir().join(format!("preset-{}.json", safe.trim()))
}

pub fn list_presets() -> Vec<PathBuf> {
    let mut files: Vec<_> = std::fs::read_dir(preset_dir())
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|x| x == "json"))
        .collect();
    files.sort();
    files
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hostile_values_are_clamped() {
        let mut cfg: Config = serde_json::from_str(
            r#"{"active":9,"applied":{"opacity":0,"radius":255},"profiles":[{"effects":{"margin_x":200}}]}"#,
        )
        .unwrap();
        cfg.sanitize();
        let a = cfg.applied.unwrap();
        assert_eq!((a.opacity, a.radius), (MIN_OPACITY, MAX_RADIUS));
        assert_eq!(cfg.profiles[0].effects.margin_x, MAX_MARGIN_X);
        assert_eq!(cfg.active, 0);
    }

    #[test]
    fn dock_and_theme_rules() {
        assert!(Dock::default().light_text());
        let mut o = Dock::default();
        o.apply_style(0);
        assert!(o.light_text() && WinTheme::lucent_obsidian().active());
        let mut d = Dock::default();
        d.apply_style(5);
        assert!(!d.light_text());
        let t = WinTheme { enabled: true, exclude: "Game.exe; obs64.EXE".into(), tint_titles: true, ..Default::default() };
        assert!(t.active() && t.excluded(r"C:\x\game.exe") && t.excluded("OBS64.exe") && !t.excluded("explorer.exe"));
        assert!(!WinTheme { enabled: true, ..Default::default() }.active());
        let many = Dock { pinned: vec!["a".into(); 99], ..Default::default() }.clamped();
        assert_eq!(many.pinned.len(), MAX_PINNED);
    }

    #[test]
    fn colour_is_abgr() {
        let e = Effects { material: Material::Solid, color: [0x11, 0x22, 0x33], ..Default::default() };
        assert_eq!(e.abgr(), 0xFF332211);
    }

    #[test]
    fn region_scales_with_dpi() {
        let e = Effects { radius: 10, margin_x: 8, margin_y: 4, ..Default::default() };
        assert_eq!(e.region(1920, 72, 144), (12, 6, 1908, 66, 30));
    }

    #[test]
    fn default_style_needs_no_helper() {
        assert!(!styles()[0].1.active());
        assert!(styles()[1..].iter().all(|(_, e)| e.active() && *e == e.clamped()));
    }

    #[test]
    fn preset_names_cannot_escape_the_folder() {
        assert_eq!(preset_file("..\\..\\x").parent(), Some(preset_dir().as_path()));
    }
}
