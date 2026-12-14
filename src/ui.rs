use crate::platform;
use crate::settings::*;
use eframe::egui::{self, Align2, Color32, CornerRadius, FontId, Rect, RichText, Stroke, Vec2, pos2, vec2};

const ACCENT: Color32 = Color32::from_rgb(112, 104, 240);
/// First build line with the native movable / small taskbar (24H2 and later).
const MOVABLE_BUILD: u32 = 26100;

#[derive(Clone, Copy, PartialEq)]
enum Page {
    Home,
    Appearance,
    Layout,
    Dock,
    Windows,
    Behavior,
    Profiles,
    About,
}

pub struct Studio {
    cfg: Config,
    page: Page,
    status: String,
    build: u32,
    new_name: String,
    new_app: String,
    saved: Vec<Profile>,
}

impl Studio {
    pub fn new(ctx: &egui::Context) -> Self {
        let mut cfg = Config::load();
        if cfg.profiles.is_empty() {
            // Start from what the user actually has, so Apply changes nothing by surprise.
            cfg.profiles.push(Profile { name: "My taskbar".into(), native: platform::read_native(), ..Profile::default() });
        }
        let page = match std::env::var("TS_PAGE").as_deref() {
            Ok("appearance") => Page::Appearance,
            Ok("layout") => Page::Layout,
            Ok("dock") => Page::Dock,
            Ok("windows") => Page::Windows,
            _ => Page::Home,
        };
        let now = platform::read_native();
        for p in &mut cfg.profiles {
            if !p.native.mode_set {
                (p.native.light_apps, p.native.light_system) = (now.light_apps, now.light_system);
            }
        }
        theme(ctx, cfg.light);
        Self { cfg, page, status: String::new(), build: platform::build_number(), new_name: String::new(), new_app: String::new(), saved: Vec::new() }
    }

    fn profile(&mut self) -> &mut Profile {
        let i = self.cfg.active;
        &mut self.cfg.profiles[i]
    }

    fn persist(&mut self) {
        if let Err(e) = self.cfg.save() {
            self.status = format!("Could not save settings: {e}");
        }
    }

    fn apply(&mut self) {
        let p = self.profile().clone();
        self.cfg.applied = Some(p.effects);
        self.cfg.applied_dock = Some(p.dock.clone());
        self.cfg.applied_theme = Some(p.theme.clone());
        if let Err(e) = self.cfg.save() {
            self.status = format!("Not applied, settings could not be saved: {e}");
            return;
        }
        let helper = p.effects.active() || p.dock.enabled || p.theme.active();
        self.status = platform::apply(&p.native, &p.effects, self.cfg.autostart, helper, p.dock.enabled && p.dock.taskbar != TaskbarMode::Keep).message("Applied.");
    }

    fn restore(&mut self) {
        let report = platform::restore();
        self.cfg.applied = None;
        self.cfg.applied_dock = None;
        self.cfg.applied_theme = None;
        self.cfg.autostart = false;
        self.persist();
        self.status = report.message("Restored the taskbar you had before. Your profiles are kept.");
    }

    fn preview(&mut self, ui: &mut egui::Ui) {
        let p = self.profile().clone();
        let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 170.0), egui::Sense::hover());
        let painter = ui.painter_at(rect);
        painter.rect_filled(rect, 14.0, Color32::from_rgb(74, 82, 140));
        // Simple wallpaper so transparency is visible.
        for (x, h, c) in [(0.2, 95.0, 0x2c3566), (0.55, 125.0, 0x39427a), (0.85, 85.0, 0x232a52)] {
            let cx = rect.left() + rect.width() * x;
            let color = Color32::from_rgb((c >> 16) as u8, (c >> 8) as u8, c as u8);
            painter.add(egui::Shape::convex_polygon(
                vec![pos2(cx - 220.0, rect.bottom()), pos2(cx, rect.bottom() - h), pos2(cx + 220.0, rect.bottom())],
                color,
                Stroke::NONE,
            ));
        }

        let ctx = ui.ctx().clone();
        let anim = |id: &str, v: f32| ctx.animate_value_with_time(egui::Id::unique(id), v, 0.2);
        let e = p.effects;
        let n = p.native;
        let thick = anim("thick", if n.button_size == 0 { 32.0 } else { 46.0 });
        let (mx, my) = (anim("mx", e.margin_x as f32), anim("my", e.margin_y as f32));
        let vertical = n.position == 0 || n.position == 2;
        let mut bar = rect;
        match n.position {
            0 => bar.max.x = rect.left() + thick,
            1 => bar.max.y = rect.top() + thick,
            2 => bar.min.x = rect.right() - thick,
            _ => bar.min.y = rect.bottom() - thick,
        }
        let bar = bar.shrink2(vec2(mx, my));
        let fade = anim("opacity", e.opacity as f32 / 100.0) * if matches!(self.page, Page::Dock | Page::Windows) { 0.0 } else { 1.0 };
        let [r, g, b] = e.color;
        let fill = match e.material {
            Material::Windows => Color32::from_rgba_unmultiplied(32, 32, 36, 230),
            Material::Clear => Color32::TRANSPARENT,
            Material::Solid => Color32::from_rgb(r, g, b),
            _ => Color32::from_rgba_unmultiplied(r, g, b, (e.tint as f32 * 2.55) as u8),
        };
        let radius = CornerRadius::same(anim("radius", e.radius as f32) as u8);
        painter.rect_filled(bar, radius, fill.gamma_multiply(fade));

        let icon = if n.button_size == 0 { 16.0 } else { 24.0 };
        let step = icon + 14.0;
        let mut colors = vec![0x2f9df4u32];
        if n.search != 0 {
            colors.push(0xd8dcec);
        }
        if n.task_view {
            colors.push(0x9aa0c0);
        }
        colors.extend([0xf2c14e, 0x34a853, 0x5865f2]);
        let length = step * colors.len() as f32;
        let (along_min, along_max) = if vertical { (bar.top(), bar.bottom()) } else { (bar.left(), bar.right()) };
        let target = if n.alignment == 0 { along_min + 8.0 } else { (along_min + along_max - length) / 2.0 };
        // Animate the offset within the bar, not the screen coordinate.
        let start = along_min + anim("align", target - along_min);
        for (i, c) in colors.iter().enumerate() {
            let along = start + step * (i as f32 + 0.5);
            let centre = if vertical { pos2(bar.center().x, along) } else { pos2(along, bar.center().y) };
            if bar.contains(centre) {
                let color = Color32::from_rgb((c >> 16) as u8, (c >> 8) as u8, *c as u8);
                painter.rect_filled(Rect::from_center_size(centre, Vec2::splat(icon)), 5.0, color.gamma_multiply(fade));
            }
        }
        if !vertical {
            let clock = if n.seconds { "12:34:56" } else { "12:34" };
            painter.text(pos2(bar.right() - 12.0, bar.center().y), Align2::RIGHT_CENTER, clock, FontId::proportional(13.0), Color32::WHITE.gamma_multiply(fade));
        }
        match self.page {
            Page::Dock => draw_dock_preview(&painter, rect, &p.dock),
            Page::Windows => draw_window_preview(&painter, rect, &p.theme),
            _ => {}
        }
        painter.text(rect.left_top() + vec2(14.0, if n.position == 1 { 56.0 } else { 12.0 }), Align2::LEFT_TOP, "Preview (approximate)", FontId::proportional(13.0), Color32::WHITE);
        if n.auto_hide {
            painter.text(rect.center(), Align2::CENTER_CENTER, "Auto-hide on: the bar slides away until you point at it", FontId::proportional(12.0), Color32::WHITE);
        }
    }

    fn styles_card(&mut self, ui: &mut egui::Ui) {
        card(ui, "Style", "One-click looks. They change appearance only.", |ui| {
            ui.horizontal_wrapped(|ui| {
                for (name, e) in styles() {
                    if ui.selectable_label(self.profile().effects == e, name).clicked() {
                        self.profile().effects = e;
                    }
                }
            });
        });
    }

    fn layout(&mut self, ui: &mut egui::Ui) {
        let movable = self.build >= MOVABLE_BUILD;
        let n = &mut self.profile().native;
        card(ui, "Position", "Needs the Windows 11 movable-taskbar update (late 2026).", |ui| {
            ui.add_enabled_ui(movable, |ui| choice(ui, &mut n.position, 3, &[(3, "Bottom"), (1, "Top"), (0, "Left"), (2, "Right")]));
            hint(ui, if movable { "If nothing moves after Apply, install the latest Windows updates." } else { "Not available on this Windows build." });
        });
        card(ui, "Button and taskbar size", "Windows offers two sizes. Free pixel sizes are not possible.", |ui| {
            ui.add_enabled_ui(movable, |ui| choice(ui, &mut n.button_size, 1, &[(1, "Default"), (0, "Small"), (2, "Small when full")]));
        });
        card(ui, "Alignment", "Windows 11 has no right alignment.", |ui| {
            choice(ui, &mut n.alignment, 1, &[(0, "Left"), (1, "Center")]);
        });
        card(ui, "Combine buttons", "Never combining shows labels, which also changes spacing.", |ui| {
            choice(ui, &mut n.combine, 0, &[(0, "Always"), (1, "When full"), (2, "Never")]);
        });
    }

    fn appearance(&mut self, ui: &mut egui::Ui) {
        self.styles_card(ui);
        let d = Effects::default();
        let e = &mut self.profile().effects;
        card(ui, "Background", "Experimental: uses an undocumented Windows call. Results vary by build.", |ui| {
            ui.horizontal_wrapped(|ui| {
                for m in Material::ALL {
                    ui.selectable_value(&mut e.material, m, format!("{m:?}"));
                }
            });
            ui.horizontal(|ui| {
                ui.label("Color");
                ui.color_edit_button_srgb(&mut e.color);
                if ui.small_button("Reset").clicked() {
                    (e.material, e.color, e.tint) = (d.material, d.color, d.tint);
                }
            });
            slider(ui, "Color strength", &mut e.tint, 0..=100, d.tint, "%");
            hint(ui, "Blur and Acrylic can look flat or opaque on newer builds. Try Clear, Tinted or Solid.");
        });
        card(ui, "Opacity", "Fades the whole taskbar, icons included.", |ui| {
            slider(ui, "Opacity", &mut e.opacity, MIN_OPACITY..=100, d.opacity, "%");
        });
        card(ui, "Shape", "Trims the taskbar window. Wide side gaps can cut off Start or the clock.", |ui| {
            slider(ui, "Corner radius", &mut e.radius, 0..=MAX_RADIUS, d.radius, " px");
            slider(ui, "Side gap", &mut e.margin_x, 0..=MAX_MARGIN_X, d.margin_x, " px");
            slider(ui, "Top and bottom gap", &mut e.margin_y, 0..=MAX_MARGIN_Y, d.margin_y, " px");
        });
    }

    fn dock_page(&mut self, ui: &mut egui::Ui) {
        let mut new_app = std::mem::take(&mut self.new_app);
        let d = &mut self.profile().dock;
        card(ui, "Dock", "A floating dock with your apps and live widgets. It replaces the Windows taskbar while it runs.", |ui| {
            ui.checkbox(&mut d.enabled, "Use the dock");
            hint(ui, "Runs in the small background helper. Right-click a dock icon to pin it, or right-click empty space for settings and Exit.");
        });
        card(ui, "Style", "", |ui| {
            ui.horizontal_wrapped(|ui| {
                for (i, (name, ..)) in dock_styles().iter().enumerate() {
                    if ui.button(*name).clicked() {
                        d.apply_style(i);
                    }
                }
            });
            ui.horizontal_wrapped(|ui| {
                for m in Material::ALL {
                    ui.selectable_value(&mut d.material, m, format!("{m:?}"));
                }
            });
            ui.horizontal(|ui| {
                ui.label("Color");
                ui.color_edit_button_srgb(&mut d.color);
            });
            slider(ui, "Color strength", &mut d.tint, 0..=100, 22, "%");
            slider(ui, "Corner radius", &mut d.radius, 0..=30, 22, " px");
            hint(ui, "Blur and Acrylic need Windows to honor them; if the dock looks flat or black, use Solid or Clear.");
        });
        card(ui, "Accent and size", "", |ui| {
            ui.horizontal(|ui| {
                for c in ACCENTS {
                    let (r, resp) = ui.allocate_exact_size(vec2(24.0, 24.0), egui::Sense::click());
                    ui.painter().circle_filled(r.center(), 9.0, Color32::from_rgb(c[0], c[1], c[2]));
                    if d.accent == c {
                        ui.painter().circle_stroke(r.center(), 11.5, Stroke::new(2.0, ui.visuals().text_color()));
                    }
                    if resp.clicked() {
                        d.accent = c;
                    }
                }
            });
            ui.horizontal(|ui| {
                ui.selectable_value(&mut d.size, DockSize::Small, "Small");
                ui.selectable_value(&mut d.size, DockSize::Medium, "Medium");
                ui.selectable_value(&mut d.size, DockSize::Large, "Large");
            });
            ui.horizontal(|ui| {
                ui.selectable_value(&mut d.edge, Edge::Bottom, "Bottom edge");
                ui.selectable_value(&mut d.edge, Edge::Top, "Top edge");
            });
            ui.checkbox(&mut d.reserve, "Keep maximized windows from covering the dock");
        });
        card(ui, "Windows taskbar", "Hidden or kept; it is always restored when you exit.", |ui| {
            ui.selectable_value(&mut d.taskbar, TaskbarMode::Keep, "Keep it visible (the dock floats above it)");
            ui.selectable_value(&mut d.taskbar, TaskbarMode::AutoHide, "Auto-hide (safe)");
            ui.selectable_value(&mut d.taskbar, TaskbarMode::Hide, "Hide completely (also hides the system tray)");
            hint(ui, "Keep: both bars show, like Lucent Obsidian, and the dock sits above the Windows taskbar. Auto-hide: pointing at the screen edge can bring the taskbar over the dock; choose Hide completely or move the dock to the other edge.");
        });
        let w = &mut d.widgets;
        card(ui, "Widgets", "Built-in, no accounts or internet needed.", |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.checkbox(&mut w.clock, "Clock");
                ui.checkbox(&mut w.date, "Date");
                ui.checkbox(&mut w.cpu, "CPU");
                ui.checkbox(&mut w.memory, "Memory");
                ui.checkbox(&mut w.battery, "Battery");
            });
            ui.horizontal(|ui| {
                ui.checkbox(&mut w.clock24, "24-hour clock");
                ui.checkbox(&mut w.seconds, "Seconds");
            });
            ui.horizontal(|ui| {
                ui.checkbox(&mut w.music, "Music buttons");
                ui.checkbox(&mut w.shelf, "File Shelf");
            });
            ui.horizontal(|ui| {
                ui.checkbox(&mut w.tray, "Quick settings button (^)");
                ui.checkbox(&mut w.previews, "Hover previews");
            });
            hint(ui, "Hover previews show live thumbnails of an app's windows; click one to switch, middle-click or the x to close it. The ^ button opens Windows quick settings, the clock opens the calendar. Music buttons send the media keys. Drop files on the shelf, click it to open them, right-click to remove. Scroll over a running app's icon to change only that app's volume.");
        });
        card(ui, "Pinned apps", "Pinned apps stay on the dock when closed.", |ui| {
            let mut remove = None;
            for (i, path) in d.pinned.iter().enumerate() {
                ui.horizontal(|ui| {
                    if ui.small_button("Remove").clicked() {
                        remove = Some(i);
                    }
                    ui.label(path.rsplit(['\\', '/']).next().unwrap_or(path)).on_hover_text(path);
                });
            }
            if let Some(i) = remove {
                d.pinned.remove(i);
            }
            ui.horizontal(|ui| {
                ui.add(egui::TextEdit::singleline(&mut new_app).hint_text(r"C:\Windows\explorer.exe").desired_width(380.0));
                if ui.add_enabled(!new_app.trim().is_empty() && d.pinned.len() < MAX_PINNED, egui::Button::new("Add")).clicked() {
                    d.pinned.push(new_app.trim().trim_matches('"').to_string());
                    new_app.clear();
                }
            });
        });
        self.new_app = new_app;
    }

    fn windows_page(&mut self, ui: &mut egui::Ui) {
        let p = self.profile();
        let (n, t) = (&mut p.native, &mut p.theme);
        card(ui, "Windows theme", "Styles the frames of other apps: File Explorer, Settings, Notepad and more.", |ui| {
            ui.checkbox(&mut t.enabled, "Theme my windows");
            if ui.button("Lucent Obsidian preset").on_hover_text("Dark glass frames with an Acrylic backdrop").clicked() {
                let exclude = std::mem::take(&mut t.exclude);
                *t = WinTheme { exclude, ..WinTheme::lucent_obsidian() };
                (n.light_apps, n.light_system, n.mode_set) = (false, false, true);
            }
            hint(ui, "Runs in the background helper. Apps with their own custom title bar (many browsers and chat apps) are not affected. Windows running as administrator cannot be changed.");
        });
        card(ui, "Color mode", "The same switch as Settings > Personalization > Colors. File Explorer and most apps follow it.", |ui| {
            let mut dark = !n.light_apps && !n.light_system;
            if ui.checkbox(&mut dark, "Dark mode for Windows and apps").changed() {
                (n.light_apps, n.light_system, n.mode_set) = (!dark, !dark, true);
            }
        });
        card(ui, "Title bars", "Force dark or light title bars, even in apps that ignore the system mode.", |ui| {
            ui.horizontal(|ui| {
                ui.selectable_value(&mut t.titlebar, TitleBar::Leave, "Leave");
                ui.selectable_value(&mut t.titlebar, TitleBar::Dark, "Dark");
                ui.selectable_value(&mut t.titlebar, TitleBar::Light, "Light");
            });
            ui.checkbox(&mut t.tint_titles, "Use a custom title bar color");
            ui.add_enabled_ui(t.tint_titles, |ui| {
                ui.horizontal(|ui| {
                    ui.label("Color");
                    ui.color_edit_button_srgb(&mut t.color);
                });
            });
            hint(ui, "Custom colors need Windows 11 (build 22000 or later).");
        });
        card(ui, "Backdrop", "Mica or Acrylic behind title bars and toolbars. Needs Windows 11 build 22621 or later.", |ui| {
            ui.horizontal(|ui| {
                ui.selectable_value(&mut t.backdrop, Backdrop::Leave, "Leave");
                ui.selectable_value(&mut t.backdrop, Backdrop::Mica, "Mica");
                ui.selectable_value(&mut t.backdrop, Backdrop::Acrylic, "Acrylic");
                ui.selectable_value(&mut t.backdrop, Backdrop::Tabbed, "Mica Alt");
            });
            hint(ui, "It only shows where an app leaves its title bar or toolbar transparent, as File Explorer, Settings and Terminal do.");
        });
        card(ui, "Corners", "", |ui| {
            ui.horizontal(|ui| {
                ui.selectable_value(&mut t.corners, Corners::Leave, "Leave");
                ui.selectable_value(&mut t.corners, Corners::Round, "Rounded");
                ui.selectable_value(&mut t.corners, Corners::Small, "Slightly rounded");
                ui.selectable_value(&mut t.corners, Corners::Square, "Square");
            });
        });
        card(ui, "Exclude programs", "Comma-separated, for example: game.exe, obs64.exe", |ui| {
            ui.add(egui::TextEdit::singleline(&mut t.exclude).desired_width(420.0));
        });
    }

    fn behavior(&mut self, ui: &mut egui::Ui) {
        let d = Native::default();
        let n = &mut self.profile().native;
        card(ui, "Behavior", "Standard per-user Windows settings.", |ui| {
            toggle(ui, "Auto-hide the taskbar", &mut n.auto_hide, d.auto_hide);
            toggle(ui, "Task View button", &mut n.task_view, d.task_view);
            toggle(ui, "Seconds in the clock", &mut n.seconds, d.seconds);
            toggle(ui, "Taskbar on all displays", &mut n.all_displays, d.all_displays);
        });
        card(ui, "Search", "", |ui| {
            choice(ui, &mut n.search, 3, &[(0, "Hidden"), (1, "Icon"), (3, "Icon and label"), (2, "Box")]);
        });
        card(ui, "Accent color", "Show your Windows accent color on Start and the taskbar (Dark mode only).", |ui| {
            toggle(ui, "Use accent color", &mut n.accent_on_bar, d.accent_on_bar);
            if ui.button("Pick the accent color in Windows Settings").clicked() {
                platform::open("ms-settings:colors");
            }
        });
        let before = self.cfg.autostart;
        card(ui, "Startup", "Adds a per-user startup entry for the small background helper.", |ui| {
            ui.checkbox(&mut self.cfg.autostart, "Apply my look when I sign in");
        });
        if before != self.cfg.autostart {
            match platform::set_autostart(self.cfg.autostart) {
                Ok(()) => self.persist(),
                Err(e) => {
                    self.cfg.autostart = before;
                    self.status = e;
                }
            }
        }
    }

    fn profiles(&mut self, ui: &mut egui::Ui) {
        card(ui, "Profiles", "Select one, then press Apply.", |ui| {
            for i in 0..self.cfg.profiles.len() {
                let name = self.cfg.profiles[i].name.clone();
                if ui.selectable_label(i == self.cfg.active, name).clicked() {
                    self.cfg.active = i;
                    self.persist();
                }
            }
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                ui.label("Name");
                ui.text_edit_singleline(&mut self.new_name);
            });
            let name = self.new_name.trim().to_string();
            ui.horizontal(|ui| {
                if ui.add_enabled(!name.is_empty(), egui::Button::new("Save as new")).clicked() {
                    let mut p = self.profile().clone();
                    p.name = name.clone();
                    self.cfg.profiles.push(p);
                    self.cfg.active = self.cfg.profiles.len() - 1;
                    self.persist();
                }
                if ui.add_enabled(!name.is_empty(), egui::Button::new("Rename")).clicked() {
                    self.profile().name = name.clone();
                    self.persist();
                }
                if ui.add_enabled(self.cfg.profiles.len() > 1, egui::Button::new("Delete selected")).clicked() {
                    self.cfg.profiles.remove(self.cfg.active);
                    self.cfg.active = 0;
                    self.persist();
                }
            });
        });
        card(ui, "Preset files", "Share a look as a small JSON file.", |ui| {
            ui.horizontal(|ui| {
                if ui.button("Export selected").clicked() {
                    let p = self.profile().clone();
                    self.status = match write_json(&preset_file(&p.name), &p) {
                        Ok(()) => format!("Saved {}", preset_file(&p.name).display()),
                        Err(e) => format!("Export failed: {e}"),
                    };
                }
                if ui.button("Open preset folder").clicked() {
                    let _ = std::fs::create_dir_all(preset_dir());
                    platform::open(&preset_dir().to_string_lossy());
                }
            });
            for file in list_presets() {
                let label = file.file_stem().unwrap_or_default().to_string_lossy().into_owned();
                if ui.button(format!("Import {label}")).clicked() {
                    match read_json::<Profile>(&file) {
                        Some(p) => {
                            self.cfg.profiles.push(p);
                            self.cfg.active = self.cfg.profiles.len() - 1;
                            self.cfg.sanitize();
                            self.persist();
                        }
                        None => self.status = "That file is not a valid preset.".into(),
                    }
                }
            }
        });
    }

    fn about(&mut self, ui: &mut egui::Ui) {
        card(ui, "About", "", |ui| {
            ui.label(format!("Taskbar Studio {}", env!("CARGO_PKG_VERSION")));
            ui.label(if self.build == 0 { "Windows build: unknown".to_string() } else { format!("Windows build: {}", self.build) });
            ui.label("No administrator rights needed. No system files are modified and nothing is injected into Explorer.");
        });
        card(ui, "Not possible without modifying Explorer", "So there are no controls for these.", |ui| {
            ui.label("Right alignment, custom pixel height or icon size, and custom icon spacing.");
        });
        card(ui, "If something looks wrong", "", |ui| {
            ui.label("Press Restore, or run: taskbar-studio.exe --restore");
        });
    }
}

impl eframe::App for Studio {
    fn ui(&mut self, ui: &mut egui::Ui, _: &mut eframe::Frame) {
        let panel = ui.visuals().panel_fill;
        let pad = |x| egui::Frame::new().fill(panel).inner_margin(x);
        egui::Panel::left("nav").exact_size(190.0).resizable(false).frame(pad(14)).show(ui, |ui| {
            ui.label(RichText::new("Taskbar Studio").size(19.0).strong());
            ui.add_space(16.0);
            for (page, name) in [
                (Page::Home, "Home"),
                (Page::Appearance, "Appearance"),
                (Page::Layout, "Size and position"),
                (Page::Dock, "Dock"),
                (Page::Windows, "Windows theme"),
                (Page::Behavior, "Behavior"),
                (Page::Profiles, "Profiles"),
                (Page::About, "About"),
            ] {
                let button = egui::Button::selectable(self.page == page, name).min_size(vec2(ui.available_width(), 36.0));
                if ui.add(button).clicked() {
                    self.page = page;
                }
            }
            ui.with_layout(egui::Layout::bottom_up(egui::Align::Min), |ui| {
                let label = if self.cfg.light { "Switch to dark" } else { "Switch to light" };
                if ui.button(label).clicked() {
                    self.cfg.light = !self.cfg.light;
                    theme(ui.ctx(), self.cfg.light);
                    self.persist();
                }
            });
        });
        egui::Panel::bottom("actions").frame(pad(12)).show(ui, |ui| {
            ui.horizontal(|ui| {
                let apply = egui::Button::new(RichText::new("Apply changes").color(Color32::WHITE).strong()).fill(ACCENT).min_size(vec2(150.0, 36.0));
                if ui.add(apply).clicked() {
                    self.apply();
                    self.persist();
                }
                if ui.add(egui::Button::new("Restore").min_size(vec2(90.0, 36.0))).on_hover_text("Put back the taskbar you had before using this app").clicked() {
                    self.restore();
                }
                ui.add(egui::Label::new(&self.status).wrap());
            });
        });
        egui::CentralPanel::default().frame(pad(16)).show(ui, |ui| {
            self.preview(ui);
            ui.add_space(10.0);
            egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| match self.page {
                Page::Home => {
                    self.styles_card(ui);
                    self.layout(ui);
                }
                Page::Appearance => self.appearance(ui),
                Page::Dock => self.dock_page(ui),
                Page::Windows => self.windows_page(ui),
                Page::Layout => self.layout(ui),
                Page::Behavior => self.behavior(ui),
                Page::Profiles => self.profiles(ui),
                Page::About => self.about(ui),
            });
        });
        // Keep edits across restarts; wait for the mouse so dragging does not hammer the disk.
        if self.saved != self.cfg.profiles && !ui.input(|i| i.pointer.any_down()) {
            self.saved = self.cfg.profiles.clone();
            self.persist();
        }
    }
}

fn theme(ctx: &egui::Context, light: bool) {
    ctx.set_theme(if light { egui::Theme::Light } else { egui::Theme::Dark });
    ctx.all_styles_mut(|s| {
        let dark = s.visuals.dark_mode;
        let v = &mut s.visuals;
        v.panel_fill = if dark { Color32::from_rgb(27, 28, 40) } else { Color32::from_rgb(242, 243, 248) };
        v.faint_bg_color = if dark { Color32::from_rgb(37, 39, 54) } else { Color32::WHITE };
        v.selection.bg_fill = ACCENT;
        v.selection.stroke = Stroke::new(1.0, Color32::WHITE);
        v.slider_trailing_fill = true;
        for w in [&mut v.widgets.inactive, &mut v.widgets.hovered, &mut v.widgets.active, &mut v.widgets.noninteractive] {
            w.corner_radius = CornerRadius::same(9);
        }
        s.spacing.item_spacing = vec2(8.0, 8.0);
        s.spacing.button_padding = vec2(12.0, 6.0);
        s.spacing.slider_width = 280.0;
    });
}

fn card(ui: &mut egui::Ui, title: &str, subtitle: &str, body: impl FnOnce(&mut egui::Ui)) {
    egui::Frame::new().fill(ui.visuals().faint_bg_color).corner_radius(12).inner_margin(14).show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.label(RichText::new(title).size(15.0).strong());
        if !subtitle.is_empty() {
            hint(ui, subtitle);
        }
        body(ui);
    });
}

fn hint(ui: &mut egui::Ui, text: &str) {
    ui.label(RichText::new(text).size(12.0).weak());
}

fn choice(ui: &mut egui::Ui, value: &mut u32, default: u32, options: &[(u32, &str)]) {
    ui.horizontal_wrapped(|ui| {
        for &(v, name) in options {
            ui.selectable_value(value, v, name);
        }
        if *value != default && ui.small_button("Reset").clicked() {
            *value = default;
        }
    });
}

fn toggle(ui: &mut egui::Ui, label: &str, value: &mut bool, default: bool) {
    ui.horizontal(|ui| {
        ui.checkbox(value, label);
        if *value != default && ui.small_button("Reset").clicked() {
            *value = default;
        }
    });
}

fn slider(ui: &mut egui::Ui, label: &str, value: &mut u8, range: std::ops::RangeInclusive<u8>, default: u8, unit: &str) {
    ui.horizontal(|ui| {
        ui.add_sized([130.0, 18.0], egui::Label::new(label));
        ui.add(egui::Slider::new(value, range).suffix(unit));
        if *value != default && ui.small_button("Reset").clicked() {
            *value = default;
        }
    });
}

fn draw_dock_preview(painter: &egui::Painter, rect: Rect, d: &Dock) {
    let (w, h) = (rect.width().min(500.0), 50.0);
    let top = d.edge == Edge::Top;
    let y = if top { rect.top() + 36.0 } else { rect.bottom() - h - 10.0 };
    let pill = Rect::from_min_size(pos2(rect.center().x - w / 2.0, y), vec2(w, h));
    let [r, g, b] = d.color;
    let alpha = match d.material {
        Material::Solid => 255,
        Material::Clear => 0,
        _ => (d.tint as f32 * 2.55).max(40.0) as u8,
    };
    painter.rect_filled(pill, CornerRadius::same((d.radius as f32).min(h / 2.0) as u8), Color32::from_rgba_unmultiplied(r, g, b, alpha));
    let ink = if d.light_text() { Color32::WHITE } else { Color32::from_rgb(22, 24, 34) };
    let accent = Color32::from_rgb(d.accent[0], d.accent[1], d.accent[2]);
    let mut x = pill.left() + 16.0;
    painter.rect_filled(Rect::from_min_size(pos2(x, y + 15.0), Vec2::splat(20.0)), 4.0, accent);
    for c in [0x2f9df4u32, 0xf2c14e, 0x34a853, 0x5865f2] {
        x += 38.0;
        painter.rect_filled(Rect::from_min_size(pos2(x, y + 15.0), Vec2::splat(20.0)), 5.0, Color32::from_rgb((c >> 16) as u8, (c >> 8) as u8, c as u8));
    }
    painter.rect_filled(Rect::from_min_size(pos2(x + 6.0, y + 40.0), vec2(8.0, 3.0)), 1.5, accent);
    // Right side, like the real dock: "^" button, then the clock card.
    let mut x = pill.right() - 10.0;
    let card = |x: f32, w: f32| Rect::from_min_size(pos2(x - w, y + 5.0), vec2(w, h - 10.0));
    let mut cards: Vec<(&str, &str, f32)> = Vec::new();
    if d.widgets.clock || d.widgets.date {
        cards.push((if d.widgets.clock { "12:34" } else { "12/15/2026" }, if d.widgets.clock && d.widgets.date { "12/15/2026" } else { "" }, 78.0));
    }
    if d.widgets.memory {
        cards.push(("34%", "RAM", 46.0));
    }
    if d.widgets.cpu {
        cards.push(("12%", "CPU", 46.0));
    }
    for (value, label, cw) in cards {
        let r = card(x, cw);
        painter.rect_filled(r, 9.0, ink.gamma_multiply(0.06));
        painter.rect_stroke(r, 9.0, Stroke::new(1.0, ink.gamma_multiply(0.14)), egui::StrokeKind::Inside);
        let cx = r.center().x;
        if label.is_empty() {
            painter.text(pos2(cx, r.center().y), Align2::CENTER_CENTER, value, FontId::proportional(13.0), ink);
        } else {
            painter.text(pos2(cx, r.center().y - 7.0), Align2::CENTER_CENTER, value, FontId::proportional(13.0), ink);
            painter.text(pos2(cx, r.center().y + 8.0), Align2::CENTER_CENTER, label, FontId::proportional(9.0), ink.gamma_multiply(0.6));
        }
        x -= cw + 6.0;
    }
    if d.widgets.tray {
        let r = card(x, h - 10.0);
        painter.rect_filled(r, 9.0, ink.gamma_multiply(0.06));
        painter.rect_stroke(r, 9.0, Stroke::new(1.0, ink.gamma_multiply(0.14)), egui::StrokeKind::Inside);
        let c = r.center() + vec2(0.0, 1.0);
        let st = Stroke::new(1.6, ink.gamma_multiply(0.9));
        painter.line_segment([c + vec2(-5.0, 2.5), c + vec2(0.0, -2.5)], st);
        painter.line_segment([c + vec2(0.0, -2.5), c + vec2(5.0, 2.5)], st);
    }
    if !d.enabled {
        painter.text(rect.center_top() + vec2(0.0, 12.0), Align2::CENTER_TOP, "Dock is off", FontId::proportional(12.0), Color32::WHITE);
    }
}

fn draw_window_preview(painter: &egui::Painter, rect: Rect, t: &WinTheme) {
    let win = Rect::from_center_size(rect.center() + vec2(0.0, 6.0), vec2(300.0, 110.0));
    painter.rect_filled(win, 8.0, Color32::from_rgb(36, 38, 52));
    let title = Rect::from_min_size(win.min, vec2(win.width(), 28.0));
    let [r, g, b] = if t.tint_titles { t.color } else { [48, 50, 66] };
    painter.rect_filled(title, CornerRadius { nw: 8, ne: 8, sw: 0, se: 0 }, Color32::from_rgb(r, g, b));
    let ink = if 0.299 * r as f32 + 0.587 * g as f32 + 0.114 * b as f32 > 150.0 { Color32::BLACK } else { Color32::WHITE };
    painter.text(title.left_center() + vec2(12.0, 0.0), Align2::LEFT_CENTER, "File Explorer", FontId::proportional(12.0), ink);
    painter.text(win.center() + vec2(0.0, 14.0), Align2::CENTER_CENTER, "Approximate: real windows follow Windows' own rendering", FontId::proportional(10.0), Color32::from_gray(150));
}
