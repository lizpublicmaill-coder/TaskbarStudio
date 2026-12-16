use crate::platform;
use crate::settings::*;
use eframe::egui::{self, Align, Align2, Color32, CornerRadius, FontId, Layout, Rect, RichText, Stroke, StrokeKind, Vec2, pos2, vec2};

const ACCENT: Color32 = Color32::from_rgb(104, 96, 240);

#[derive(Clone, Copy, PartialEq)]
enum Page {
    Dock,
    Widgets,
    Windows,
    Profiles,
    General,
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
            cfg.profiles.push(Profile { name: "My dock".into(), native: platform::read_native(), ..Profile::default() });
        }
        let page = match std::env::var("TS_PAGE").as_deref() {
            Ok("widgets") => Page::Widgets,
            Ok("windows") => Page::Windows,
            Ok("profiles") => Page::Profiles,
            Ok("general") => Page::General,
            _ => Page::Dock,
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
        // The Windows taskbar's own settings are not touched: only the dock, the window theme and
        // the colour mode are applied. Anything an older version applied is cleared.
        self.cfg.applied = None;
        self.cfg.applied_dock = Some(p.dock.clone());
        self.cfg.applied_theme = Some(p.theme.clone());
        if let Err(e) = self.cfg.save() {
            self.status = format!("Not applied, settings could not be saved: {e}");
            return;
        }
        let helper = p.dock.enabled || p.theme.active();
        let mut native = platform::read_native();
        (native.light_apps, native.light_system, native.mode_set) = (p.native.light_apps, p.native.light_system, p.native.mode_set);
        self.status = platform::apply(&native, &Effects::default(), self.cfg.autostart, helper, false).message("Applied.");
    }

    fn restore(&mut self) {
        let report = platform::restore();
        self.cfg.applied = None;
        self.cfg.applied_dock = None;
        self.cfg.applied_theme = None;
        self.cfg.autostart = false;
        self.persist();
        self.status = report.message("Everything is back the way it was. Your profiles are kept.");
    }

    fn preview(&mut self, ui: &mut egui::Ui) {
        let p = self.profile().clone();
        let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 168.0), egui::Sense::hover());
        let painter = ui.painter_at(rect);
        painter.rect_filled(rect, 16.0, Color32::from_rgb(64, 72, 138));
        // A simple wallpaper so transparency is visible.
        for (x, h, c) in [(0.18, 100.0, 0x3a4482), (0.52, 135.0, 0x4a549a), (0.86, 92.0, 0x2c3466)] {
            let cx = rect.left() + rect.width() * x;
            let color = Color32::from_rgb((c >> 16) as u8, (c >> 8) as u8, c as u8);
            painter.add(egui::Shape::convex_polygon(vec![pos2(cx - 240.0, rect.bottom()), pos2(cx, rect.bottom() - h), pos2(cx + 240.0, rect.bottom())], color, Stroke::NONE));
        }
        painter.circle_filled(rect.right_top() + vec2(-70.0, 44.0), 22.0, Color32::from_rgba_unmultiplied(255, 240, 200, 200));
        match self.page {
            Page::Windows => draw_window_preview(&painter, rect, &p.theme),
            _ => draw_dock_preview(&painter, rect, &p.dock),
        }
        painter.text(rect.left_top() + vec2(16.0, 14.0), Align2::LEFT_TOP, "Preview", FontId::proportional(12.0), Color32::from_white_alpha(190));
    }

    fn dock_page(&mut self, ui: &mut egui::Ui) {
        let mut new_app = std::mem::take(&mut self.new_app);
        let d = &mut self.profile().dock;
        card(ui, "Dock", "A floating dock with your apps. The Windows taskbar can stay, hide or auto-hide.", |ui| {
            row(ui, "Use the dock", "Runs in a small background helper. Right-click the dock for settings and Exit.", |ui| {
                switch(ui, &mut d.enabled);
            });
        });
        card(ui, "Apps", "", |ui| {
            row(ui, "Follow my Windows taskbar", "Shows the apps you pinned to the taskbar, in the same order. Pins are only read, never changed.", |ui| {
                switch(ui, &mut d.follow_taskbar);
            });
            ui.add_space(4.0);
            hint(ui, "Extra apps (shown after the taskbar's). Right-click a running app on the dock to pin it here.");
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
                ui.add(egui::TextEdit::singleline(&mut new_app).hint_text(r"C:\Program Files\App\app.exe").desired_width(360.0));
                if ui.add_enabled(!new_app.trim().is_empty() && d.pinned.len() < MAX_PINNED, egui::Button::new("Add")).clicked() {
                    d.pinned.push(new_app.trim().trim_matches('"').to_string());
                    new_app.clear();
                }
            });
        });
        card(ui, "Start button", "Use your own picture: an .ico file, or any program or shortcut whose icon you like. Empty keeps the four squares.", |ui| {
            ui.add(egui::TextEdit::singleline(&mut d.start_icon).hint_text(r"C:\Pictures\start.ico").desired_width(380.0));
        });
        card(ui, "Photo or GIF", "Shows a picture in the dock, after the Start button. PNG, JPG or GIF (GIFs move). Empty hides it.", |ui| {
            ui.add(egui::TextEdit::singleline(&mut d.picture).hint_text(r"C:\Pictures\me.gif").desired_width(380.0));
        });
        card(ui, "Look", "", |ui| {
            ui.horizontal_wrapped(|ui| {
                for (i, (name, _, color, _)) in dock_styles().iter().enumerate() {
                    let selected = d.color == *color && dock_styles()[i].1 == d.material && d.tint == dock_styles()[i].3;
                    if chip(ui, name, Color32::from_rgb(color[0], color[1], color[2]), selected).clicked() {
                        d.apply_style(i);
                    }
                }
            });
            ui.add_space(6.0);
            row(ui, "Background", "Blur needs Windows 10 or 11; Solid and Clear always work.", |ui| {
                ui.horizontal_wrapped(|ui| {
                    for m in Material::ALL {
                        ui.selectable_value(&mut d.material, m, format!("{m:?}"));
                    }
                });
            });
            row(ui, "Color", "", |ui| {
                ui.color_edit_button_srgb(&mut d.color);
            });
            slider(ui, "Color strength", &mut d.tint, 0..=100, 22, "%");
            slider(ui, "Corner radius", &mut d.radius, 0..=30, 22, " px");
            row(ui, "Accent", "Start button, active app and selections.", |ui| {
                ui.horizontal(|ui| {
                    for c in ACCENTS {
                        let (r, resp) = ui.allocate_exact_size(vec2(22.0, 22.0), egui::Sense::click());
                        ui.painter().circle_filled(r.center(), 8.5, Color32::from_rgb(c[0], c[1], c[2]));
                        if d.accent == c {
                            ui.painter().circle_stroke(r.center(), 11.0, Stroke::new(2.0, ui.visuals().text_color()));
                        }
                        if resp.clicked() {
                            d.accent = c;
                        }
                    }
                });
            });
        });
        card(ui, "Size and place", "", |ui| {
            row(ui, "Icon size", "", |ui| segmented(ui, &mut d.size, &[(DockSize::Small, "Small"), (DockSize::Medium, "Medium"), (DockSize::Large, "Large")]));
            row(ui, "Right-side buttons", "Shape of the clock, stats and quick buttons", |ui| segmented(ui, &mut d.shape, &[(ButtonShape::Square, "Square"), (ButtonShape::Soft, "Rounded"), (ButtonShape::Round, "Round")]));
            row(ui, "Screen edge", "", |ui| segmented(ui, &mut d.edge, &[(Edge::Bottom, "Bottom"), (Edge::Top, "Top")]));
            row(ui, "Keep windows clear of the dock", "Maximised windows stop above it.", |ui| {
                switch(ui, &mut d.reserve);
            });
        });
        card(ui, "Motion", "", |ui| {
            let mut m = d.magnify as f32;
            row(ui, "Magnify on hover", "How big the icon under the mouse gets. 100% turns it off.", |ui| {
                if ui.add(egui::Slider::new(&mut m, 100.0..=180.0).suffix("%").step_by(5.0)).changed() {
                    d.magnify = m as u8;
                }
            });
            row(ui, "Hop while an app starts", "The icon bounces until the app opens its window.", |ui| {
                switch(ui, &mut d.bounce);
            });
            row(ui, "Name tags", "Shows the app name above the icon.", |ui| {
                switch(ui, &mut d.labels);
            });
            row(ui, "Window previews", "Live pictures of an app's windows. Click to switch, middle-click to close.", |ui| {
                switch(ui, &mut d.widgets.previews);
            });
        });
        card(ui, "Windows taskbar", "It is always restored when you exit.", |ui| {
            segmented(ui, &mut d.taskbar, &[(TaskbarMode::Keep, "Keep visible"), (TaskbarMode::AutoHide, "Auto-hide"), (TaskbarMode::Hide, "Hide completely")]);
            hint(ui, "Keep: both bars show and the dock floats above the taskbar. Auto-hide: pointing at the screen edge can bring the taskbar over the dock. Hide completely also hides the Windows system tray.");
        });
        self.new_app = new_app;
    }

    fn widgets_page(&mut self, ui: &mut egui::Ui) {
        let w = &mut self.profile().dock.widgets;
        card(ui, "Clock and system", "Built in. No accounts or internet needed.", |ui| {
            row(ui, "Clock", "Opens the Windows calendar when clicked.", |ui| {
                switch(ui, &mut w.clock);
            });
            row(ui, "Date", "", |ui| {
                switch(ui, &mut w.date);
            });
            row(ui, "24-hour clock", "", |ui| {
                switch(ui, &mut w.clock24);
            });
            row(ui, "Seconds", "", |ui| {
                switch(ui, &mut w.seconds);
            });
            row(ui, "CPU load", "", |ui| {
                switch(ui, &mut w.cpu);
            });
            row(ui, "Memory use", "", |ui| {
                switch(ui, &mut w.memory);
            });
            row(ui, "Battery", "Laptops only.", |ui| {
                switch(ui, &mut w.battery);
            });
        });
        card(ui, "Buttons", "", |ui| {
            row(ui, "Music controls", "Previous, play/pause and next, for whatever is playing.", |ui| {
                switch(ui, &mut w.music);
            });
            row(ui, "File Shelf", "Drop files on it; click to open them, right-click to remove.", |ui| {
                switch(ui, &mut w.shelf);
            });
            row(ui, "Quick settings (^)", "Wi-Fi, volume and brightness (Win+A).", |ui| {
                switch(ui, &mut w.tray);
            });
            row(ui, "Task Manager", "Next to Start, on the left.", |ui| {
                switch(ui, &mut w.taskmgr);
            });
            row(ui, "Show desktop", "Win+D.", |ui| {
                switch(ui, &mut w.desktop);
            });
            row(ui, "Task view", "Win+Tab.", |ui| {
                switch(ui, &mut w.taskview);
            });
        });
        card(ui, "Per-app volume", "", |ui| {
            hint(ui, "Scroll the mouse wheel over a running app's icon to change only that app's volume.");
        });
    }

    fn windows_page(&mut self, ui: &mut egui::Ui) {
        let p = self.profile();
        let (n, t) = (&mut p.native, &mut p.theme);
        card(ui, "Windows theme", "Styles the frames of other apps: File Explorer, Settings, Notepad and more.", |ui| {
            row(ui, "Theme my windows", "Runs in the background helper. Apps with their own title bar (many browsers and chat apps) are not affected.", |ui| {
                switch(ui, &mut t.enabled);
            });
            if ui.button("Lucent Obsidian preset").on_hover_text("Dark glass frames with an Acrylic backdrop").clicked() {
                let exclude = std::mem::take(&mut t.exclude);
                *t = WinTheme { exclude, ..WinTheme::lucent_obsidian() };
                (n.light_apps, n.light_system, n.mode_set) = (false, false, true);
            }
        });
        card(ui, "Color mode", "The same switch as Settings > Personalization > Colors.", |ui| {
            let mut dark = !n.light_apps && !n.light_system;
            row(ui, "Dark mode for Windows and apps", "", |ui| {
                if switch(ui, &mut dark).changed() {
                    (n.light_apps, n.light_system, n.mode_set) = (!dark, !dark, true);
                }
            });
        });
        card(ui, "Title bars", "Force dark or light title bars, even in apps that ignore the system mode.", |ui| {
            segmented(ui, &mut t.titlebar, &[(TitleBar::Leave, "Leave"), (TitleBar::Dark, "Dark"), (TitleBar::Light, "Light")]);
            row(ui, "Custom title bar color", "Needs Windows 11 (build 22000 or later).", |ui| {
                switch(ui, &mut t.tint_titles);
            });
            ui.add_enabled_ui(t.tint_titles, |ui| {
                row(ui, "Color", "", |ui| {
                    ui.color_edit_button_srgb(&mut t.color);
                });
            });
        });
        card(ui, "Backdrop", "Mica or Acrylic behind title bars and toolbars. Needs Windows 11 build 22621 or later.", |ui| {
            segmented(ui, &mut t.backdrop, &[(Backdrop::Leave, "Leave"), (Backdrop::Mica, "Mica"), (Backdrop::Acrylic, "Acrylic"), (Backdrop::Tabbed, "Mica Alt")]);
            hint(ui, "It only shows where an app leaves its title bar or toolbar transparent, as File Explorer, Settings and Terminal do.");
        });
        card(ui, "Corners", "", |ui| {
            segmented(ui, &mut t.corners, &[(Corners::Leave, "Leave"), (Corners::Round, "Rounded"), (Corners::Small, "Slightly rounded"), (Corners::Square, "Square")]);
        });
        card(ui, "Exclude programs", "Comma-separated, for example: game.exe, obs64.exe", |ui| {
            ui.add(egui::TextEdit::singleline(&mut t.exclude).desired_width(420.0));
        });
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

    fn general(&mut self, ui: &mut egui::Ui) {
        let before = self.cfg.autostart;
        card(ui, "Startup", "Adds a per-user startup entry for the small background helper.", |ui| {
            row(ui, "Start with Windows", "Brings the dock and window theme back when you sign in.", |ui| {
                switch(ui, &mut self.cfg.autostart);
            });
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
        card(ui, "If something looks wrong", "", |ui| {
            ui.label("Press Restore at the bottom, or run: taskbar-studio.exe --restore");
        });
        card(ui, "About", "", |ui| {
            ui.label(format!("Taskbar Studio {}", env!("CARGO_PKG_VERSION")));
            ui.label(if self.build == 0 { "Windows build: unknown".to_string() } else { format!("Windows build: {}", self.build) });
            hint(ui, "No administrator rights needed. No system files are modified and nothing is injected into Explorer.");
        });
    }
}

impl eframe::App for Studio {
    fn ui(&mut self, ui: &mut egui::Ui, _: &mut eframe::Frame) {
        let panel = ui.visuals().panel_fill;
        let pad = |x| egui::Frame::new().fill(panel).inner_margin(x);
        egui::Panel::left("nav").exact_size(206.0).resizable(false).frame(pad(16)).show(ui, |ui| {
            ui.horizontal(|ui| {
                let (r, _) = ui.allocate_exact_size(vec2(30.0, 30.0), egui::Sense::hover());
                ui.painter().rect_filled(r, 9.0, ACCENT);
                ui.painter().rect_filled(Rect::from_center_size(r.center(), vec2(18.0, 6.0)), 3.0, Color32::from_white_alpha(235));
                ui.label(RichText::new("Taskbar Studio").size(16.0).strong());
            });
            ui.add_space(18.0);
            for (page, name) in [(Page::Dock, "Dock"), (Page::Widgets, "Widgets"), (Page::Windows, "Windows theme"), (Page::Profiles, "Profiles"), (Page::General, "General")] {
                let button = egui::Button::selectable(self.page == page, name).min_size(vec2(ui.available_width(), 38.0));
                if ui.add(button).clicked() {
                    self.page = page;
                }
            }
            ui.with_layout(Layout::bottom_up(Align::Min), |ui| {
                let label = if self.cfg.light { "Dark appearance" } else { "Light appearance" };
                if ui.button(label).clicked() {
                    self.cfg.light = !self.cfg.light;
                    theme(ui.ctx(), self.cfg.light);
                    self.persist();
                }
            });
        });
        egui::Panel::bottom("actions").frame(pad(14)).show(ui, |ui| {
            ui.horizontal(|ui| {
                let apply = egui::Button::new(RichText::new("Apply").color(Color32::WHITE).strong()).fill(ACCENT).corner_radius(10).min_size(vec2(140.0, 38.0));
                if ui.add(apply).clicked() {
                    self.apply();
                    self.persist();
                }
                if ui.add(egui::Button::new("Restore").corner_radius(10).min_size(vec2(96.0, 38.0))).on_hover_text("Put everything back the way it was").clicked() {
                    self.restore();
                }
                ui.add(egui::Label::new(RichText::new(&self.status).weak()).wrap());
            });
        });
        egui::CentralPanel::default().frame(pad(18)).show(ui, |ui| {
            if matches!(self.page, Page::Dock | Page::Widgets | Page::Windows) {
                self.preview(ui);
                ui.add_space(12.0);
            }
            egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| match self.page {
                Page::Dock => self.dock_page(ui),
                Page::Widgets => self.widgets_page(ui),
                Page::Windows => self.windows_page(ui),
                Page::Profiles => self.profiles(ui),
                Page::General => self.general(ui),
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
        v.panel_fill = if dark { Color32::from_rgb(22, 23, 33) } else { Color32::from_rgb(243, 244, 249) };
        v.faint_bg_color = if dark { Color32::from_rgb(32, 34, 48) } else { Color32::WHITE };
        v.extreme_bg_color = if dark { Color32::from_rgb(16, 17, 25) } else { Color32::from_rgb(232, 234, 242) };
        v.selection.bg_fill = ACCENT;
        v.selection.stroke = Stroke::new(1.0, Color32::WHITE);
        v.slider_trailing_fill = true;
        for w in [&mut v.widgets.inactive, &mut v.widgets.hovered, &mut v.widgets.active, &mut v.widgets.noninteractive] {
            w.corner_radius = CornerRadius::same(10);
        }
        s.spacing.item_spacing = vec2(10.0, 11.0);
        s.spacing.button_padding = vec2(14.0, 7.0);
        s.spacing.slider_width = 220.0;
    });
}

fn card(ui: &mut egui::Ui, title: &str, subtitle: &str, body: impl FnOnce(&mut egui::Ui)) {
    let stroke = Stroke::new(1.0, ui.visuals().widgets.noninteractive.bg_stroke.color.gamma_multiply(0.7));
    egui::Frame::new().fill(ui.visuals().faint_bg_color).stroke(stroke).corner_radius(16).inner_margin(egui::Margin::symmetric(18, 16)).show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.label(RichText::new(title).size(16.0).strong());
        if !subtitle.is_empty() {
            hint(ui, subtitle);
        }
        ui.add_space(4.0);
        body(ui);
    });
    ui.add_space(10.0);
}

fn hint(ui: &mut egui::Ui, text: &str) {
    let c = ui.visuals().text_color().gamma_multiply(0.62);
    ui.label(RichText::new(text).size(12.0).color(c));
}

/// A setting: name and explanation on the left, the control on the right.
fn row(ui: &mut egui::Ui, title: &str, desc: &str, control: impl FnOnce(&mut egui::Ui)) {
    ui.add_space(2.0);
    ui.horizontal(|ui| {
        ui.vertical(|ui| {
            ui.set_max_width((ui.available_width() - 250.0).max(180.0));
            ui.label(title);
            if !desc.is_empty() {
                hint(ui, desc);
            }
        });
        ui.with_layout(Layout::right_to_left(Align::Center), control);
    });
}

/// An on/off switch that slides.
fn switch(ui: &mut egui::Ui, on: &mut bool) -> egui::Response {
    let (rect, mut resp) = ui.allocate_exact_size(vec2(40.0, 24.0), egui::Sense::click());
    if resp.clicked() {
        *on = !*on;
        resp.mark_changed();
    }
    let t = ui.ctx().animate_bool_with_time(resp.id, *on, 0.14);
    let off = ui.visuals().widgets.inactive.bg_fill;
    let track = Color32::from_rgb(
        (off.r() as f32 + (ACCENT.r() as f32 - off.r() as f32) * t) as u8,
        (off.g() as f32 + (ACCENT.g() as f32 - off.g() as f32) * t) as u8,
        (off.b() as f32 + (ACCENT.b() as f32 - off.b() as f32) * t) as u8,
    );
    ui.painter().rect_filled(rect, 12.0, track);
    let x = rect.left() + 12.0 + (rect.width() - 24.0) * t;
    ui.painter().circle_filled(pos2(x, rect.center().y), 9.5, Color32::WHITE);
    resp
}

/// A row of mutually exclusive choices in one rounded track.
fn segmented<T: PartialEq + Copy>(ui: &mut egui::Ui, value: &mut T, options: &[(T, &str)]) {
    egui::Frame::new().fill(ui.visuals().extreme_bg_color).corner_radius(11).inner_margin(3).show(ui, |ui| {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 3.0;
            for (v, name) in options {
                let selected = *value == *v;
                let text = RichText::new(*name).color(if selected { Color32::WHITE } else { ui.visuals().text_color() });
                let button = egui::Button::new(text).fill(if selected { ACCENT } else { Color32::TRANSPARENT }).stroke(Stroke::NONE).corner_radius(8);
                if ui.add(button).clicked() {
                    *value = *v;
                }
            }
        });
    });
}

/// A style swatch: a colour dot with the style's name.
fn chip(ui: &mut egui::Ui, name: &str, color: Color32, selected: bool) -> egui::Response {
    let font = FontId::proportional(13.0);
    let galley = ui.painter().layout_no_wrap(name.to_string(), font, ui.visuals().text_color());
    let size = vec2(galley.size().x + 44.0, 32.0);
    let (rect, resp) = ui.allocate_exact_size(size, egui::Sense::click());
    let bg = if selected { ACCENT.gamma_multiply(0.28) } else if resp.hovered() { ui.visuals().widgets.hovered.bg_fill } else { ui.visuals().widgets.inactive.bg_fill };
    ui.painter().rect_filled(rect, 16.0, bg);
    if selected {
        ui.painter().rect_stroke(rect, 16.0, Stroke::new(1.5, ACCENT), StrokeKind::Inside);
    }
    let dot = pos2(rect.left() + 17.0, rect.center().y);
    ui.painter().circle_filled(dot, 7.0, color);
    ui.painter().circle_stroke(dot, 7.0, Stroke::new(1.0, Color32::from_white_alpha(60)));
    ui.painter().galley(pos2(rect.left() + 31.0, rect.center().y - galley.size().y / 2.0), galley, ui.visuals().text_color());
    resp
}

fn slider(ui: &mut egui::Ui, label: &str, value: &mut u8, range: std::ops::RangeInclusive<u8>, default: u8, unit: &str) {
    row(ui, label, "", |ui| {
        if *value != default && ui.small_button("Reset").clicked() {
            *value = default;
        }
        ui.add(egui::Slider::new(value, range).suffix(unit));
    });
}

fn draw_dock_preview(painter: &egui::Painter, rect: Rect, d: &Dock) {
    let (w, h) = (rect.width().min(560.0), 54.0);
    let top = d.edge == Edge::Top;
    let y = if top { rect.top() + 40.0 } else { rect.bottom() - h - 14.0 };
    let pill = Rect::from_min_size(pos2(rect.center().x - w / 2.0, y), vec2(w, h));
    let [r, g, b] = d.color;
    let alpha = match d.material {
        Material::Solid => 255,
        Material::Clear => 0,
        Material::Acrylic => (d.tint as f32 * 1.6).max(36.0) as u8,
        _ => (d.tint as f32 * 2.55).max(40.0) as u8,
    };
    let radius = (d.radius as f32).min(h / 2.0);
    painter.rect_filled(pill, CornerRadius::same(radius as u8), Color32::from_rgba_unmultiplied(r, g, b, alpha));
    let light = d.light_text();
    let ink = if light { Color32::WHITE } else { Color32::from_rgb(22, 24, 34) };
    painter.rect_stroke(pill, CornerRadius::same(radius as u8), Stroke::new(1.0, ink.gamma_multiply(0.16)), StrokeKind::Inside);
    let accent = Color32::from_rgb(d.accent[0], d.accent[1], d.accent[2]);
    // Apps, with the one under the "mouse" magnified.
    let mut x = pill.left() + 18.0;
    painter.rect_filled(Rect::from_min_size(pos2(x, pill.top() + 17.0), Vec2::splat(20.0)), 4.0, accent);
    x += 40.0;
    let bottom = pill.top() + 37.0;
    let max = d.magnify as f32 / 100.0;
    for (i, c) in [0x2f9df4u32, 0xf2c14e, 0x34a853, 0x5865f2, 0xe8484f].into_iter().enumerate() {
        let near = [0.55, 0.85, 1.0, 0.85, 0.55][i];
        let sc = 1.0 + (max - 1.0) * near * near;
        let size = 22.0 * sc;
        let color = Color32::from_rgb((c >> 16) as u8, (c >> 8) as u8, c as u8);
        painter.rect_filled(Rect::from_min_max(pos2(x + 11.0 - size / 2.0, bottom - size), pos2(x + 11.0 + size / 2.0, bottom)), size * 0.24, color);
        painter.rect_filled(Rect::from_center_size(pos2(x + 11.0, pill.bottom() - 8.0), vec2(if i == 2 { 12.0 } else { 4.0 }, 3.0)), 1.5, if i == 2 { accent } else { ink.gamma_multiply(0.6) });
        x += 34.0 + (size - 22.0) * 0.6;
    }
    // Right side: buttons, then fixed-width cards.
    let mut rx = pill.right() - 12.0;
    let cr = d.shape.radius(h - 12.0, 1.0) as u8;
    let card = |rx: f32, w: f32| Rect::from_min_size(pos2(rx - w, pill.top() + 6.0), vec2(w, h - 12.0));
    let mut cards: Vec<(&str, &str, f32)> = Vec::new();
    if d.widgets.clock || d.widgets.date {
        cards.push((if d.widgets.clock { "12:34" } else { "12/15/2026" }, if d.widgets.clock && d.widgets.date { "12/15/2026" } else { "" }, 74.0));
    }
    if d.widgets.memory {
        cards.push(("34%", "RAM", 44.0));
    }
    if d.widgets.cpu {
        cards.push(("12%", "CPU", 44.0));
    }
    for (value, label, cw) in cards {
        let r = card(rx, cw);
        painter.rect_filled(r, cr, ink.gamma_multiply(0.07));
        painter.rect_stroke(r, cr, Stroke::new(1.0, ink.gamma_multiply(0.14)), StrokeKind::Inside);
        if label.is_empty() {
            painter.text(r.center(), Align2::CENTER_CENTER, value, FontId::proportional(12.0), ink);
        } else {
            painter.text(pos2(r.center().x, r.center().y - 6.0), Align2::CENTER_CENTER, value, FontId::proportional(12.0), ink);
            painter.text(pos2(r.center().x, r.center().y + 8.0), Align2::CENTER_CENTER, label, FontId::proportional(8.5), ink.gamma_multiply(0.6));
        }
        rx -= cw + 6.0;
    }
    if d.widgets.tray {
        let r = card(rx, h - 12.0);
        painter.rect_filled(r, cr, ink.gamma_multiply(0.07));
        painter.rect_stroke(r, cr, Stroke::new(1.0, ink.gamma_multiply(0.14)), StrokeKind::Inside);
        let c = r.center() + vec2(0.0, 1.0);
        let st = Stroke::new(1.5, ink.gamma_multiply(0.9));
        painter.line_segment([c + vec2(-5.0, 2.5), c + vec2(0.0, -2.5)], st);
        painter.line_segment([c + vec2(0.0, -2.5), c + vec2(5.0, 2.5)], st);
        rx -= h - 12.0 + 8.0;
    }
    for on in [d.widgets.desktop, d.widgets.taskview] {
        if on {
            let r = card(rx, h - 12.0);
            painter.rect_filled(r, cr, ink.gamma_multiply(0.07));
            painter.rect_stroke(r, cr, Stroke::new(1.0, ink.gamma_multiply(0.14)), StrokeKind::Inside);
            painter.rect_stroke(Rect::from_center_size(r.center(), vec2(15.0, 10.0)), 2.5, Stroke::new(1.4, ink.gamma_multiply(0.85)), StrokeKind::Inside);
            rx -= h - 12.0 + 6.0;
        }
    }
    if !d.enabled {
        painter.text(rect.center_top() + vec2(0.0, 14.0), Align2::CENTER_TOP, "The dock is off", FontId::proportional(12.0), Color32::from_white_alpha(220));
    }
}

fn draw_window_preview(painter: &egui::Painter, rect: Rect, t: &WinTheme) {
    let win = Rect::from_center_size(rect.center() + vec2(0.0, 8.0), vec2(340.0, 112.0));
    painter.rect_filled(win, 10.0, Color32::from_rgb(34, 36, 50));
    let title = Rect::from_min_size(win.min, vec2(win.width(), 30.0));
    let [r, g, b] = if t.tint_titles { t.color } else { [48, 50, 66] };
    painter.rect_filled(title, CornerRadius { nw: 10, ne: 10, sw: 0, se: 0 }, Color32::from_rgb(r, g, b));
    let ink = if 0.299 * r as f32 + 0.587 * g as f32 + 0.114 * b as f32 > 150.0 { Color32::BLACK } else { Color32::WHITE };
    painter.text(title.left_center() + vec2(14.0, 0.0), Align2::LEFT_CENTER, "File Explorer", FontId::proportional(12.0), ink);
    painter.text(win.center() + vec2(0.0, 16.0), Align2::CENTER_CENTER, "Approximate: real windows follow Windows' own drawing", FontId::proportional(10.0), Color32::from_gray(150));
}
