//! Reign Hub: the launcher for Reign Engine projects.
//!
//! Lists the projects you've made or added (most recently opened first),
//! makes new ones, adds existing folders, and opens a project in the
//! `reign-engine` editor, which it finds next to its own executable (or at
//! `$REIGN_EDITOR`). The list lives in `hub.ron` in the platform's config
//! folder.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

mod download;
mod intro;
mod launch;
mod signing;
mod snapshot;
mod theme;
mod update;
mod versions;

use eframe::egui::{
    self, Align, Color32, CornerRadius, Id, Layout, Margin, Pos2, Rect, Sense, Stroke, Vec2,
};
use reign_setup::no_console;
use serde::{Deserialize, Serialize};

use intro::Intro;
use theme::{
    BG, FAINT, Face, GOOD, HAIRLINE, INK, MUTED, RED, RED_DEEP, RED_HOT, SURFACE, SURFACE_2, TEXT,
    eyebrow, text,
};

const VERSION: &str = env!("CARGO_PKG_VERSION");
/// The file that marks a folder as a Reign project. The editor writes it too.
const PROJECT_FILE: &str = "ReignProject.ron";

#[derive(Clone, Debug, Serialize, Deserialize)]
struct Entry {
    path: PathBuf,
    /// Seconds since the Unix epoch; 0 if never opened from the hub.
    last_opened: u64,
}

/// Which engine Reign uses.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Channel {
    /// The official release.
    Stable,
    /// The beta release, built from every change to `main`.
    Beta,
    /// A copy of the engine on this computer.
    Local,
}

impl Channel {
    const ALL: [Channel; 3] = [Channel::Stable, Channel::Beta, Channel::Local];

    fn label(self) -> &'static str {
        match self {
            Channel::Stable => "Official release (main)",
            Channel::Beta => "Beta release",
            Channel::Local => "Local version",
        }
    }
}

#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(default)]
struct Settings {
    projects: Vec<Entry>,
    /// Where New Project puts projects unless told otherwise.
    default_location: Option<PathBuf>,
    /// Skip the launch intro.
    skip_intro: bool,
    /// Wait for a click on the update arrow instead of installing updates
    /// as soon as they're out.
    manual_updates: bool,
    /// Take beta releases, built from every change to `main`.
    beta_updates: bool,
    /// Use the engine in `local_engine` (a checkout on this computer, with
    /// whatever branch is checked out) instead of a downloaded release.
    use_local_engine: bool,
    /// The engine checkout to use when `use_local_engine` is on.
    local_engine: Option<PathBuf>,
}

/// What `ReignProject.ron` holds.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
struct ProjectFile {
    name: String,
    engine_version: String,
}

use reign_build::ide::{config_dir, home};
use reign_build::{ide, project};

fn settings_path() -> PathBuf {
    config_dir().join("hub.ron")
}

impl Settings {
    fn load() -> Settings {
        std::fs::read_to_string(settings_path())
            .ok()
            .and_then(|text| ron::from_str(&text).ok())
            .unwrap_or_default()
    }

    fn save(&self) {
        let text = match ron::ser::to_string_pretty(self, ron::ser::PrettyConfig::default()) {
            Ok(text) => text,
            Err(e) => return log::error!("can't write the project list: {e}"),
        };
        let path = settings_path();
        let result =
            std::fs::create_dir_all(config_dir()).and_then(|_| std::fs::write(&path, text));
        if let Err(e) = result {
            log::error!("{}: {e}", path.display());
        }
    }

    /// The engine folder to use instead of a release: only when it's switched
    /// on and still looks like an engine checkout.
    fn local_engine_dir(&self) -> Option<PathBuf> {
        let dir = self.local_engine.as_ref().filter(|_| self.use_local_engine)?;
        project::is_engine_checkout(dir).then(|| dir.clone())
    }

    /// Tells the build tools which engine checkout "local" means.
    fn apply_local_engine(&self) {
        project::set_engine_root(self.local_engine_dir());
    }

    fn channel(&self) -> Channel {
        if self.use_local_engine {
            Channel::Local
        } else if self.beta_updates {
            Channel::Beta
        } else {
            Channel::Stable
        }
    }

    fn set_channel(&mut self, channel: Channel) {
        self.use_local_engine = channel == Channel::Local;
        // Choosing Local leaves the Stable/Beta choice as it was.
        match channel {
            Channel::Stable => self.beta_updates = false,
            Channel::Beta => self.beta_updates = true,
            Channel::Local => {}
        }
    }

    fn location(&self) -> PathBuf {
        self.default_location.clone().unwrap_or_else(|| home().join("ReignProjects"))
    }
}

fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

fn read_project(path: &Path) -> Option<ProjectFile> {
    let text = std::fs::read_to_string(path.join(PROJECT_FILE)).ok()?;
    ron::from_str(&text).ok()
}

fn is_project(path: &Path) -> bool {
    path.join(PROJECT_FILE).is_file() || path.join("assets").is_dir()
}

fn project_name(path: &Path) -> String {
    read_project(path)
        .map(|p| p.name)
        .filter(|n| !n.is_empty())
        .or_else(|| path.file_name().map(|n| n.to_string_lossy().into_owned()))
        .unwrap_or_else(|| path.display().to_string())
}

/// Makes the folder, its `assets/scenes/` and its project file. The editor
/// fills in the first scene when it opens the project.
fn create_project(path: &Path, name: &str) -> Result<(), String> {
    if path.exists() && std::fs::read_dir(path).map_or(true, |mut d| d.next().is_some()) {
        return Err(format!("{} already exists and isn't empty", path.display()));
    }
    std::fs::create_dir_all(path.join("assets/scenes")).map_err(|e| e.to_string())?;
    let file = ProjectFile { name: name.to_owned(), engine_version: VERSION.to_owned() };
    let text = ron::ser::to_string_pretty(&file, ron::ser::PrettyConfig::default())
        .map_err(|e| e.to_string())?;
    std::fs::write(path.join(PROJECT_FILE), text).map_err(|e| e.to_string())
}

fn ago(secs: u64) -> String {
    if secs == 0 {
        return "never".into();
    }
    let d = now().saturating_sub(secs);
    match d {
        0..60 => "just now".into(),
        60..3600 => plural(d / 60, "minute"),
        3600..86_400 => plural(d / 3600, "hour"),
        86_400..2_592_000 => plural(d / 86_400, "day"),
        _ => plural(d / 2_592_000, "month"),
    }
}

fn plural(n: u64, unit: &str) -> String {
    if n == 1 { format!("1 {unit} ago") } else { format!("{n} {unit}s ago") }
}

/// The editor executable: `$REIGN_EDITOR`, or `reign-engine` beside the hub.
fn editor_path() -> Option<PathBuf> {
    if let Some(path) = std::env::var_os("REIGN_EDITOR") {
        return Some(PathBuf::from(path));
    }
    let exe = std::env::current_exe().ok()?;
    let beside = exe.parent()?.join(editor_name());
    beside.is_file().then_some(beside)
}

fn editor_name() -> &'static str {
    if cfg!(windows) { "reign-engine.exe" } else { "reign-engine" }
}

/// "engine 0.2.0", or "the local engine source" for a checkout.
fn engine_label(version: &Option<String>) -> String {
    match version {
        Some(v) => format!("engine {v}"),
        None => "the local engine source".to_owned(),
    }
}

/// Records the engine version a project uses in its `ReignProject.ron`.
fn set_project_version(path: &Path, version: &str) -> Result<(), String> {
    let mut file = read_project(path)
        .unwrap_or_else(|| ProjectFile { name: project_name(path), engine_version: String::new() });
    file.engine_version = version.to_owned();
    let text = ron::ser::to_string_pretty(&file, ron::ser::PrettyConfig::default())
        .map_err(|e| e.to_string())?;
    std::fs::write(path.join(PROJECT_FILE), text).map_err(|e| e.to_string())
}

/// The engine version a project uses: for a project with code, what its
/// Cargo.toml builds against (`None`: a local checkout); otherwise what its
/// project file records (the hub's version if it records none).
fn project_version(path: &Path) -> Option<String> {
    if project::has_code(path) {
        return match project::project_engine(path) {
            Some(project::EngineSource::Local(_)) => None,
            Some(source) => source.version().map(str::to_owned),
            None => Some(VERSION.to_owned()),
        };
    }
    let recorded = read_project(path).map(|p| p.engine_version).unwrap_or_default();
    Some(if recorded.is_empty() { VERSION.to_owned() } else { recorded })
}

fn reveal(path: &Path) {
    let result = if cfg!(target_os = "macos") {
        Command::new("open").arg(path).spawn()
    } else if cfg!(windows) {
        Command::new("explorer").arg(path).spawn()
    } else {
        Command::new("xdg-open").arg(path).spawn()
    };
    if let Err(e) = result {
        log::error!("can't show {}: {e}", path.display());
    }
}

/// Space either side of the page content.
const GUTTER: f32 = 40.0;
const HERO_HEIGHT: f32 = 236.0;
const ROW_HEIGHT: f32 = 68.0;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Page {
    Projects,
    About,
}

struct NewProject {
    name: String,
    location: String,
    /// Set the project up as a Rust crate for its own components.
    scripts: bool,
    error: Option<String>,
}

/// A project's editor being built before it opens.
struct HubBuild {
    rx: std::sync::mpsc::Receiver<BuildEvent>,
    started: std::time::Instant,
    first_error: Option<String>,
    /// The cargo process, so the build can be cancelled.
    pid: u32,
    /// Cancel was pressed: the build is being stopped, not failing.
    cancelled: bool,
    /// How far cargo says it has got; `None` until it says.
    progress: Option<reign_build::progress::BuildProgress>,
    /// The editor to open when it's done, if it isn't the project's own
    /// (a project without code, opened in an editor built from the engine).
    exe: Option<PathBuf>,
}

enum BuildEvent {
    Line(String),
    Progress(reign_build::progress::BuildProgress),
    Done(bool),
}

struct Hub {
    settings: Settings,
    page: Page,
    search: String,
    new_project: Option<NewProject>,
    /// Editors the hub started, by project path.
    running: HashMap<PathBuf, launch::Launched>,
    /// Projects whose editor is being built.
    building: HashMap<PathBuf, HubBuild>,
    /// Projects whose last build failed, with the first error.
    failed: HashMap<PathBuf, String>,
    /// Rust is installed.
    cargo: bool,
    /// A message for the bottom bar, and whether it's an error.
    status: Option<(String, bool)>,
    intro: Intro,
    grain: egui::TextureHandle,
    snapshots: Option<snapshot::Snapshots>,
    updater: update::Updater,
    versions: versions::Versions,
    /// The Engine version dialog, for one project.
    version_dialog: Option<VersionDialog>,
    /// A project made with an engine version that isn't here: how to open it.
    open_choice: Option<OpenChoice>,
    /// A project to open once its engine version has downloaded.
    open_after_download: Option<(PathBuf, String)>,
    /// Download windows the user closed; each stays hidden until its
    /// download ends (the download carries on).
    closed_downloads: Vec<DownloadKind>,
    /// An update has finished installing: its window offers a restart.
    update_done: bool,
}

/// Which download a progress window is for.
#[derive(Clone, Copy, PartialEq, Eq)]
enum DownloadKind {
    /// The hub updating itself.
    Update,
    /// An engine version for a project.
    Engine,
}

/// What the user did in a download window.
#[derive(Clone, Copy, PartialEq, Eq)]
enum DownloadAction {
    /// Closed the window; the download carries on.
    Close,
    Cancel,
    Restart,
}

struct VersionDialog {
    path: PathBuf,
    code: bool,
    /// What it uses now; `None` is a local engine checkout.
    current: Option<String>,
    /// What's picked; `None` is a local engine checkout.
    choice: Option<String>,
    error: Option<String>,
}

struct OpenChoice {
    path: PathBuf,
    version: String,
}

impl Hub {
    fn new(cc: &eframe::CreationContext) -> Self {
        theme::install(&cc.egui_ctx);
        let settings = Settings::load();
        settings.apply_local_engine();
        let intro = if settings.skip_intro { Intro::finished() } else { Intro::new() };
        let updater = update::Updater::new(!settings.manual_updates, settings.beta_updates);
        Hub {
            settings,
            page: Page::Projects,
            search: String::new(),
            new_project: None,
            running: HashMap::new(),
            building: HashMap::new(),
            failed: HashMap::new(),
            cargo: project::cargo_available(),
            status: None,
            intro,
            grain: theme::grain_texture(&cc.egui_ctx),
            snapshots: snapshot::Snapshots::from_env(),
            updater,
            versions: versions::Versions::new(),
            version_dialog: None,
            open_choice: None,
            open_after_download: None,
            closed_downloads: Vec::new(),
            update_done: false,
        }
    }

    fn info(&mut self, msg: impl Into<String>) {
        self.status = Some((msg.into(), false));
    }

    fn error(&mut self, msg: impl Into<String>) {
        let msg = msg.into();
        log::error!("{msg}");
        self.status = Some((msg, true));
    }

    fn remember(&mut self, path: &Path, opened: bool) {
        match self.settings.projects.iter_mut().find(|e| e.path == path) {
            Some(e) => {
                if opened {
                    e.last_opened = now();
                }
            }
            None => self
                .settings
                .projects
                .push(Entry { path: path.to_owned(), last_opened: if opened { now() } else { 0 } }),
        }
        self.settings.save();
    }

    fn open(&mut self, path: &Path) {
        if self.running.contains_key(path) {
            return self.info(format!("{} is already open", project_name(path)));
        }
        if !path.is_dir() {
            return self.error(format!("{} is missing", path.display()));
        }
        // Cargo decides whether anything changed (the project's code or the
        // engine it builds against); with nothing to do it's quick.
        if project::has_code(path) {
            return self.build(path);
        }
        // With "use my own engine folder" on, the editor is built from that
        // folder, not the installed release.
        if let Some(engine) = self.settings.local_engine_dir() {
            return self.build_local_editor(path, &engine);
        }
        let mut command = if let Some(version) = project_version(path).filter(|v| v != VERSION) {
            if self.versions.installing.as_deref() == Some(version.as_str()) {
                return self.info(format!("Engine {version} is still downloading…"));
            }
            match versions::editor_for(&version) {
                Some(editor) => no_console(Command::new(editor)),
                None => {
                    self.open_choice = Some(OpenChoice { path: path.to_owned(), version });
                    return;
                }
            }
        } else if let Some(editor) = editor_path() {
            no_console(Command::new(editor))
        } else {
            return self.error(
                "Can't find the reign-engine editor next to the hub (set REIGN_EDITOR to its path)",
            );
        };
        command.arg(path);
        match launch::Launched::spawn(command) {
            Ok(child) => {
                self.running.insert(path.to_owned(), child);
                self.remember(path, true);
                self.info(format!("Opened {}", project_name(path)));
            }
            Err(e) => self.error(format!("Can't start the editor: {e}")),
        }
    }

    /// Builds the editor from the engine checkout `engine`, then opens the
    /// project (which has no code of its own) in it.
    fn build_local_editor(&mut self, path: &Path, engine: &Path) {
        if self.building.contains_key(path) {
            return;
        }
        if !self.cargo {
            return self.error(
                "Using your own engine folder needs Rust to build it: get it from rustup.rs",
            );
        }
        let command = project::engine_editor_command(engine);
        self.start_build(path, command, Some(project::engine_editor_path(engine)));
    }

    /// Builds a project's own editor, then opens it (see [`Self::poll_builds`]).
    fn build(&mut self, path: &Path) {
        if self.building.contains_key(path) {
            return;
        }
        if !self.cargo {
            return self
                .error("This project has code, and Rust isn't installed: get it from rustup.rs");
        }
        let Some(name) = project::read_crate_name(path) else {
            return self.error(format!("{}/Cargo.toml has no package name", path.display()));
        };
        // With "use my own engine folder" on, the project builds against
        // that folder: point its Cargo.toml there if it doesn't already.
        if let Some(engine) = self.settings.local_engine_dir()
            && !project::project_uses_checkout(path, &engine)
        {
            let source = project::EngineSource::Local(engine);
            if let Err(e) = project::set_project_engine(path, &source) {
                return self.error(format!("Can't point {} at your engine folder: {e}", name));
            }
        }
        let command = project::build_command(path, &name);
        self.start_build(path, command, None);
    }

    /// Runs `command` to build for the project at `path`, then opens it with
    /// `exe` (the project's own editor when `None`).
    fn start_build(&mut self, path: &Path, mut command: Command, exe: Option<PathBuf>) {
        command.stdout(std::process::Stdio::null()).stderr(std::process::Stdio::piped());
        launch::own_process_group(&mut command);
        let (tx, rx) = std::sync::mpsc::channel();
        match command.spawn() {
            Ok(mut child) => {
                let stderr = child.stderr.take();
                let pid = child.id();
                std::thread::spawn(move || {
                    use reign_build::progress::{Output, read_output};
                    if let Some(stderr) = stderr {
                        read_output(stderr, |output| {
                            let _ = tx.send(match output {
                                Output::Line(line) => BuildEvent::Line(line),
                                Output::Progress(progress) => BuildEvent::Progress(progress),
                            });
                        });
                    }
                    let ok = child.wait().is_ok_and(|s| s.success());
                    let _ = tx.send(BuildEvent::Done(ok));
                });
                self.failed.remove(path);
                self.building.insert(
                    path.to_owned(),
                    HubBuild {
                        rx,
                        started: std::time::Instant::now(),
                        first_error: None,
                        pid,
                        cancelled: false,
                        progress: None,
                        exe,
                    },
                );
                self.info(format!("Compiling {}…", project_name(path)));
            }
            Err(e) => self.error(format!("Can't run cargo: {e}")),
        }
    }

    /// Opens editors whose builds finished.
    fn poll_builds(&mut self) {
        let mut finished = Vec::new();
        for (path, build) in &mut self.building {
            while let Ok(event) = build.rx.try_recv() {
                match event {
                    BuildEvent::Line(line) => {
                        log::info!("{line}");
                        if build.first_error.is_none()
                            && line.contains("error")
                            && !line.starts_with("warning")
                        {
                            build.first_error = Some(line.trim().to_owned());
                        }
                    }
                    BuildEvent::Progress(progress) => build.progress = Some(progress),
                    BuildEvent::Done(ok) => finished.push((path.clone(), ok)),
                }
            }
        }
        for (path, ok) in finished {
            let build = self.building.remove(&path).expect("listed");
            if build.cancelled {
                // Stopped on purpose: not a failure, and no editor opens.
                self.failed.remove(&path);
                self.info(format!("Build of {} cancelled", project_name(&path)));
                continue;
            }
            let exe = match build.exe.clone() {
                Some(exe) => exe,
                None => {
                    let Some(name) = project::read_crate_name(&path) else { continue };
                    project::editor_path(&path, &name)
                }
            };
            let failure =
                (!ok).then(|| build.first_error.unwrap_or_else(|| "cargo build failed".to_owned()));
            if let Some(first) = &failure {
                self.failed.insert(path.clone(), first.clone());
                if !exe.is_file() {
                    self.error(format!("{} didn't build: {first}", project_name(&path)));
                    continue;
                }
            }
            let mut command = no_console(Command::new(&exe));
            command.arg(&path);
            match launch::Launched::spawn(command) {
                Ok(child) => {
                    self.running.insert(path.clone(), child);
                    self.remember(&path, true);
                    match failure {
                        // The last editor that built still opens, so the
                        // project can be worked on while its code is fixed.
                        Some(first) => self.error(format!(
                            "{} didn't build, so its last build opened: {first}",
                            project_name(&path)
                        )),
                        None => self.info(format!("Opened {}", project_name(&path))),
                    }
                }
                Err(e) => self.error(format!("Can't start {}: {e}", exe.display())),
            }
        }
    }

    fn open_code(&mut self, path: &Path) {
        match ide::open_project(path, None) {
            Ok(name) => self.info(format!("Opened {} in {name}", project_name(path))),
            Err(e) => self.error(e),
        }
    }

    fn add_existing(&mut self) {
        let Some(path) = rfd::FileDialog::new()
            .set_title("Add a Reign project")
            .set_directory(self.settings.location())
            .pick_folder()
        else {
            return;
        };
        if !is_project(&path) {
            return self.error(format!(
                "{} isn't a Reign project (no {PROJECT_FILE} or assets folder)",
                path.display()
            ));
        }
        self.remember(&path, false);
        self.info(format!("Added {}", project_name(&path)));
    }

    fn start_new_project(&mut self) {
        let location = self.settings.location().display().to_string();
        self.new_project = Some(NewProject {
            name: "My Project".into(),
            location,
            scripts: self.cargo,
            error: None,
        });
    }

    /// Forgets editors that have quit, and says why when one quit with an
    /// error (it has no console to say so itself).
    fn reap(&mut self) {
        let mut exits = Vec::new();
        self.running.retain(|path, editor| match editor.poll() {
            None => true,
            Some(exit) => {
                exits.push((path.clone(), exit));
                false
            }
        });
        for (path, exit) in exits {
            if let Some(message) = exit.message(&project_name(&path)) {
                for line in &exit.tail {
                    log::warn!("{}: {line}", project_name(&path));
                }
                self.error(message);
            }
        }
    }

    fn top_bar(&mut self, ui: &mut egui::Ui) {
        let rect = ui.max_rect();
        let painter = ui.painter();
        painter.rect_filled(rect, 0.0, BG);
        painter.hline(rect.x_range(), rect.bottom() - 0.5, Stroke::new(1.0, HAIRLINE));

        let mut mark = text("REIGN", Face::Display, 30.0, TEXT, 0.6);
        mark.append(
            "HUB",
            8.0,
            egui::TextFormat {
                font_id: Face::Display.id(30.0),
                color: RED,
                extra_letter_spacing: 0.6,
                ..Default::default()
            },
        );
        let galley = painter.layout_job(mark);
        let pos = Pos2::new(rect.left() + GUTTER, rect.center().y - galley.size().y / 2.0 + 2.0);
        painter.galley(pos, galley, TEXT);

        let items = [(Page::Projects, "Projects"), (Page::About, "About")];
        let galleys: Vec<_> =
            items.iter().map(|(_, l)| painter.layout_job(eyebrow(l, TEXT))).collect();
        let gap = 44.0;
        let total: f32 =
            galleys.iter().map(|g| g.size().x).sum::<f32>() + gap * (items.len() - 1) as f32;
        let mut x = rect.center().x - total / 2.0;
        for ((page, label), galley) in items.iter().zip(galleys) {
            let size = galley.size();
            let hit = Rect::from_min_size(
                Pos2::new(x - 10.0, rect.top()),
                Vec2::new(size.x + 20.0, rect.height()),
            );
            let response = ui.interact(hit, Id::new(("nav", *label)), Sense::click());
            let active = self.page == *page;
            let color = if active || response.hovered() { TEXT } else { MUTED };
            let at = Pos2::new(x, rect.center().y - size.y / 2.0);
            ui.painter().galley_with_override_text_color(at, galley, color);
            if active {
                let y = rect.bottom() - 1.5;
                ui.painter().hline(x..=x + size.x, y, Stroke::new(2.0, RED));
            }
            if response.clicked() {
                self.page = *page;
            }
            x += size.x + gap;
        }

        let v = ui.painter().layout_job(text(
            format!("ENGINE {VERSION}"),
            Face::Display,
            20.0,
            FAINT,
            0.6,
        ));
        let at =
            Pos2::new(rect.right() - GUTTER - v.size().x, rect.center().y - v.size().y / 2.0 + 2.0);
        ui.painter().galley(at, v, FAINT);

        // A green arrow beside the version when a newer release is out.
        let (version, busy, installed, tip) = match self.updater.state.clone() {
            update::State::Available(v) => (v.clone(), false, false, format!("Update to {v}")),
            update::State::Installing(v) => {
                let percent = self
                    .updater
                    .progress()
                    .and_then(|p| p.snapshot().fraction())
                    .map_or(String::new(), |f| format!(" {:.0}%", f * 100.0));
                (v.clone(), true, false, format!("Installing {v}…{percent} (click for details)"))
            }
            update::State::Installed(v) => {
                (v.clone(), false, true, format!("{v} is installed: click to restart the hub"))
            }
            _ => return,
        };
        let center = Pos2::new(at.x - 28.0, rect.center().y);
        let hit = Rect::from_center_size(center, Vec2::splat(30.0));
        let response = ui
            .interact(hit, Id::new("update"), Sense::click())
            .on_hover_text(tip)
            .on_hover_cursor(egui::CursorIcon::PointingHand);
        let fill = if busy {
            GOOD.gamma_multiply(0.45)
        } else if response.hovered() {
            Color32::from_rgb(150, 232, 176)
        } else {
            GOOD
        };
        let painter = ui.painter();
        painter.circle_filled(center, 13.0, fill);
        let stroke = Stroke::new(2.2, BG);
        let tip_of_arrow = center + Vec2::new(0.0, 5.5);
        painter.line_segment([center + Vec2::new(0.0, -6.0), center + Vec2::new(0.0, 5.0)], stroke);
        painter.line_segment([center + Vec2::new(-5.0, 0.5), tip_of_arrow], stroke);
        painter.line_segment([center + Vec2::new(5.0, 0.5), tip_of_arrow], stroke);

        if !response.clicked() {
            return;
        }
        if busy {
            // Bring the progress window back if it was closed.
            self.closed_downloads.retain(|k| *k != DownloadKind::Update);
        } else if !installed {
            self.info(format!("Updating to {version}…"));
            self.closed_downloads.retain(|k| *k != DownloadKind::Update);
            self.updater.install(ui.ctx());
        } else {
            self.restart_hub(ui.ctx());
        }
    }

    /// Stops a project's build (and everything cargo started for it); the
    /// build's thread then reports it finished, and `poll_builds` says it was
    /// cancelled.
    fn cancel_build(&mut self, path: &Path) {
        let Some(build) = self.building.get_mut(path) else { return };
        build.cancelled = true;
        launch::kill_tree(build.pid);
        self.info(format!("Cancelling the build of {}…", project_name(path)));
    }

    /// Starts the updated hub and closes this one, once no editor is open.
    fn restart_hub(&mut self, ctx: &egui::Context) {
        if !self.running.is_empty() {
            self.info("Close open editors, then click the arrow to restart");
            return;
        }
        match self.updater.restart() {
            Ok(()) => ctx.send_viewport_cmd(egui::ViewportCommand::Close),
            Err(e) => self.error(e),
        }
    }

    /// The grainy red band at the top of a page, with a huge title cropped
    /// by its bottom edge and a few lines of facts on the right.
    fn hero(&self, ui: &mut egui::Ui, label: &str, title: &str, facts: &[String]) {
        let (rect, _) =
            ui.allocate_exact_size(Vec2::new(ui.available_width(), HERO_HEIGHT), Sense::hover());
        let painter = ui.painter_at(rect);
        theme::gradient(
            &painter,
            rect,
            [
                INK,
                Color32::from_rgb(34, 10, 13),
                Color32::from_rgb(120, 20, 28),
                Color32::from_rgb(46, 11, 15),
            ],
        );
        // A hotter glow low on the right.
        let glow = Rect::from_min_max(Pos2::new(rect.center().x, rect.center().y), rect.max);
        theme::gradient(
            &painter,
            glow,
            [
                Color32::TRANSPARENT,
                RED_DEEP.gamma_multiply(0.0),
                RED.gamma_multiply(0.35),
                Color32::TRANSPARENT,
            ],
        );
        theme::grain(&painter, rect, &self.grain, 0.7);

        let inner = rect.shrink2(Vec2::new(GUTTER, 0.0));
        painter.galley(
            Pos2::new(inner.left(), rect.top() + 26.0),
            painter.layout_job(eyebrow(&format!("↳ {label}"), Color32::from_white_alpha(170))),
            TEXT,
        );

        let size = 150.0;
        let big = painter.layout_job(text(title, Face::Display, size, TEXT, 1.0));
        let at = Pos2::new(inner.left() - 4.0, rect.bottom() - big.size().y + size * 0.30);
        painter.galley_with_override_text_color(
            at,
            big,
            Color32::from_rgba_unmultiplied(248, 240, 240, 240),
        );

        let mut y = rect.bottom() - 26.0 - facts.len() as f32 * 20.0;
        for fact in facts {
            let g = painter.layout_job(text(fact, Face::Medium, 13.5, TEXT, -0.2));
            painter.galley(Pos2::new(inner.right() - g.size().x, y), g, TEXT);
            y += 20.0;
        }
        painter.hline(rect.x_range(), rect.bottom() - 0.5, Stroke::new(1.0, HAIRLINE));
    }

    fn projects_page(&mut self, ui: &mut egui::Ui) {
        let open_now = self.running.len();
        let last = self.settings.projects.iter().map(|e| e.last_opened).max().unwrap_or(0);
        let n = self.settings.projects.len();
        let facts = vec![
            format!("{n} project{}", if n == 1 { "" } else { "s" }),
            format!("{open_now} open now"),
            format!("Last opened {}", ago(last)),
        ];
        self.hero(ui, "Your workspace", "PROJECTS", &facts);

        egui::Frame::NONE.inner_margin(Margin::symmetric(GUTTER as i8, 22)).show(ui, |ui| {
            ui.horizontal(|ui| {
                search_field(ui, &mut self.search);
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if ui.add(theme::primary("New project  +")).clicked() {
                        self.start_new_project();
                    }
                    if ui.add(theme::secondary("Add existing")).clicked() {
                        self.add_existing();
                    }
                });
            });
            ui.add_space(22.0);
            self.project_list(ui);
        });
    }

    fn project_list(&mut self, ui: &mut egui::Ui) {
        let mut projects = self.settings.projects.clone();
        projects.sort_by_key(|e| std::cmp::Reverse(e.last_opened));
        let needle = self.search.to_lowercase();
        let rows: Vec<(Entry, String)> = projects
            .into_iter()
            .map(|e| {
                let name = project_name(&e.path);
                (e, name)
            })
            .filter(|(e, name)| {
                needle.is_empty()
                    || name.to_lowercase().contains(&needle)
                    || e.path.to_string_lossy().to_lowercase().contains(&needle)
            })
            .collect();

        ui.horizontal(|ui| {
            ui.label(eyebrow("— Recent", MUTED));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.label(text(format!("{:02}", rows.len()), Face::Display, 18.0, FAINT, 0.5));
            });
        });
        let (line, _) =
            ui.allocate_exact_size(Vec2::new(ui.available_width(), 1.0), Sense::hover());
        ui.painter().hline(line.x_range(), line.center().y, Stroke::new(1.0, HAIRLINE));

        if rows.is_empty() {
            ui.add_space(48.0);
            ui.vertical_centered(|ui| {
                let (title, body) = if self.settings.projects.is_empty() {
                    ("NOTHING HERE YET", "Make a project, or add a folder you already have.")
                } else {
                    ("NO MATCHES", "Nothing in your list matches that search.")
                };
                ui.label(text(title, Face::Display, 64.0, SURFACE_2, 1.0));
                ui.label(text(body, Face::Regular, 14.0, MUTED, -0.1));
                ui.add_space(14.0);
                if self.settings.projects.is_empty()
                    && ui.add(theme::primary("Create your first project")).clicked()
                {
                    self.start_new_project();
                }
            });
            return;
        }

        let mut open = None;
        let mut code = None;
        let mut version = None;
        let mut remove = None;
        egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
            for (i, (entry, name)) in rows.iter().enumerate() {
                if let Some(action) = self.project_row(ui, i, entry, name) {
                    match action {
                        RowAction::Open => open = Some(entry.path.clone()),
                        RowAction::Code => code = Some(entry.path.clone()),
                        RowAction::Version => version = Some(entry.path.clone()),
                        RowAction::Remove => remove = Some(entry.path.clone()),
                    }
                }
            }
        });
        if let Some(path) = open {
            self.open(&path);
        }
        if let Some(path) = code {
            self.open_code(&path);
        }
        if let Some(path) = version {
            self.start_version_dialog(path);
        }
        if let Some(path) = remove {
            self.settings.projects.retain(|e| e.path != path);
            self.settings.save();
            self.info(format!(
                "Removed {} from the list. Its files are untouched.",
                project_name(&path)
            ));
        }
    }

    fn project_row(
        &self,
        ui: &mut egui::Ui,
        i: usize,
        entry: &Entry,
        name: &str,
    ) -> Option<RowAction> {
        let missing = !entry.path.is_dir();
        let running = self.running.contains_key(&entry.path);
        let building = self.building.get(&entry.path);
        let failed = self.failed.get(&entry.path);
        let openable = !missing && !running && building.is_none();
        let (rect, response) =
            ui.allocate_exact_size(Vec2::new(ui.available_width(), ROW_HEIGHT), Sense::click());
        let hovered = ui.rect_contains_pointer(rect);
        let painter = ui.painter_at(rect.expand(1.0));
        if hovered {
            painter.rect_filled(rect, 0.0, SURFACE);
            painter.rect_filled(
                Rect::from_min_size(rect.min, Vec2::new(3.0, rect.height())),
                0.0,
                RED,
            );
        }
        painter.hline(rect.x_range(), rect.bottom() - 0.5, Stroke::new(1.0, HAIRLINE));

        let index =
            painter.layout_job(text(format!("{:02}", i + 1), Face::Display, 24.0, TEXT, 0.5));
        let index_color = if hovered { RED } else { FAINT };
        painter.galley_with_override_text_color(
            Pos2::new(rect.left() + 18.0, rect.center().y - index.size().y / 2.0 + 2.0),
            index,
            index_color,
        );
        let left = rect.left() + 64.0;
        let right_block = 360.0;
        let max_text = (rect.width() - 64.0 - right_block).max(120.0);

        let mut title = text(name, Face::SemiBold, 17.0, TEXT, -0.4);
        title.wrap.max_width = max_text;
        title.wrap.max_rows = 1;
        title.wrap.break_anywhere = true;
        title.wrap.overflow_character = Some('…');
        let title = painter.layout_job(title);
        let title_w = title.size().x;
        let title_y = rect.center().y - 20.0;
        painter.galley(Pos2::new(left, title_y), title, TEXT);

        // Cargo's own count of build steps when it has given one, else seconds.
        let compiling = building.map(|b| match b.progress.as_ref().filter(|p| p.total > 0) {
            Some(p) => format!("Compiling {} / {}", p.done, p.total),
            None => format!("Compiling {}s", b.started.elapsed().as_secs()),
        });
        let badge = if running {
            Some(("● Open", GOOD))
        } else if let Some(label) = &compiling {
            Some((label.as_str(), RED_HOT))
        } else if failed.is_some() {
            Some(("Build failed", RED_HOT))
        } else if missing {
            Some(("Missing", RED_HOT))
        } else {
            None
        };
        if let Some((label, color)) = badge {
            let g = painter.layout_job(eyebrow(label, color));
            painter.galley(Pos2::new(left + title_w + 12.0, title_y + 5.0), g, color);
        }

        let mut path = text(entry.path.display().to_string(), Face::Regular, 12.0, MUTED, -0.1);
        path.wrap.max_width = max_text;
        path.wrap.max_rows = 1;
        path.wrap.break_anywhere = true;
        path.wrap.overflow_character = Some('…');
        painter.galley(Pos2::new(left, rect.center().y + 4.0), painter.layout_job(path), MUTED);

        let mut action = None;
        let controls = Rect::from_min_max(
            Pos2::new(rect.right() - right_block, rect.top()),
            Pos2::new(rect.right() - 12.0, rect.bottom()),
        );
        let mut child = ui.new_child(
            egui::UiBuilder::new()
                .max_rect(controls)
                .layout(Layout::right_to_left(Align::Center))
                .id_salt(("row", &entry.path)),
        );
        child.menu_button(text("•••", Face::Bold, 12.0, MUTED, 1.0), |ui| {
            let ide_name = ide::preferred().map_or("code editor", |i| i.name);
            if ui.add_enabled(!missing, egui::Button::new(format!("Open in {ide_name}"))).clicked()
            {
                action = Some(RowAction::Code);
                ui.close();
            }
            if ui.add_enabled(!missing, egui::Button::new("Engine version…")).clicked() {
                action = Some(RowAction::Version);
                ui.close();
            }
            if ui.add_enabled(!missing, egui::Button::new("Show in folder")).clicked() {
                reveal(&entry.path);
                ui.close();
            }
            if ui.button("Remove from list").clicked() {
                action = Some(RowAction::Remove);
                ui.close();
            }
        });
        let open_button = if hovered && openable {
            theme::primary("Open  ↗")
        } else {
            theme::secondary("Open  ↗")
        };
        if child.add_enabled(openable, open_button).clicked() {
            action = Some(RowAction::Open);
        }
        child.add_space(16.0);
        child.label(text(ago(entry.last_opened), Face::Medium, 12.5, MUTED, -0.1));
        if let Some(v) =
            read_project(&entry.path).map(|p| p.engine_version).filter(|v| !v.is_empty())
        {
            child.add_space(10.0);
            child.label(eyebrow(&format!("v{v}"), FAINT));
        }

        if let Some(error) = failed {
            response
                .on_hover_text(format!("{error}\n\nFix it in your code editor, then Open again."));
        } else if response.double_clicked() && openable {
            action = Some(RowAction::Open);
        }
        action
    }

    /// Which engine Reign uses: the official release, the beta release (both
    /// kept up to date from GitHub, automatically if asked) or a local copy
    /// of the engine (any branch) on this computer, which projects open with
    /// after it's built from that folder.
    fn engine_setting(&mut self, ui: &mut egui::Ui) {
        let before = self.settings.channel();
        let mut channel = before;
        ui.horizontal(|ui| {
            ui.label(text("Engine", Face::Medium, 14.0, TEXT, -0.2));
            egui::ComboBox::from_id_salt("engine channel").selected_text(channel.label()).show_ui(
                ui,
                |ui| {
                    for option in Channel::ALL {
                        ui.selectable_value(&mut channel, option, option.label());
                    }
                },
            );
        });
        if channel != before {
            self.settings.set_channel(channel);
            self.updater.set_beta(self.settings.beta_updates);
            self.settings.apply_local_engine();
            self.settings.save();
        }
        ui.add_space(4.0);
        if channel == Channel::Local {
            self.local_engine_path(ui);
            return;
        }
        ui.label(text(
            match channel {
                Channel::Beta => "Newest features, built from every change to main. Less tested.",
                _ => "The official release.",
            },
            Face::Regular,
            12.5,
            MUTED,
            -0.1,
        ));
        ui.add_space(4.0);
        let mut automatic = !self.settings.manual_updates;
        let label = text("Install updates automatically", Face::Medium, 14.0, TEXT, -0.2);
        if ui.checkbox(&mut automatic, label).changed() {
            self.settings.manual_updates = !automatic;
            self.updater.automatic = automatic;
            self.settings.save();
        }
    }

    /// The Local engine's folder: typed or pasted, or picked in the file
    /// explorer.
    fn local_engine_path(&mut self, ui: &mut egui::Ui) {
        let mut changed = false;
        ui.horizontal(|ui| {
            let mut shown = self
                .settings
                .local_engine
                .as_ref()
                .map(|p| p.display().to_string())
                .unwrap_or_default();
            let edit = egui::TextEdit::singleline(&mut shown)
                .hint_text("Paste the engine folder's path")
                .desired_width(420.0);
            if ui.add(edit).changed() {
                let typed = shown.trim().trim_matches('"');
                self.settings.local_engine = (!typed.is_empty()).then(|| PathBuf::from(typed));
                changed = true;
            }
            if ui.add(theme::secondary("Browse…")).clicked() {
                let mut dialog = rfd::FileDialog::new().set_title("Your Reign engine folder");
                if let Some(dir) = &self.settings.local_engine {
                    dialog = dialog.set_directory(dir);
                }
                if let Some(dir) = dialog.pick_folder() {
                    self.settings.local_engine = Some(dir);
                    changed = true;
                }
            }
        });
        let (note, color) = match &self.settings.local_engine {
            None => ("Pick or paste the folder you cloned the engine into.", RED_HOT),
            Some(dir) if !project::is_engine_checkout(dir) => {
                ("That folder isn't a Reign engine checkout.", RED_HOT)
            }
            Some(_) => (
                "Projects open with the editor built from this folder, rebuilt when it changes. \
                 Needs Rust. Updates don't apply.",
                MUTED,
            ),
        };
        ui.label(text(note, Face::Regular, 12.5, color, -0.1));
        if changed {
            self.settings.apply_local_engine();
            self.settings.save();
        }
    }

    fn about_page(&mut self, ui: &mut egui::Ui) {
        let facts = vec![
            "Deterministic 2D simulation".to_owned(),
            "Scene editor with hot reload".to_owned(),
            "Rollback netcode".to_owned(),
        ];
        self.hero(ui, "About", "REIGN ENGINE", &facts);

        // Inside the page margin, so the scrollbar shows (as on Projects)
        // when the settings are taller than the window.
        egui::Frame::NONE.inner_margin(Margin::symmetric(GUTTER as i8, 28)).show(ui, |ui| {
            egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
                let stats = [
                    ("13", "Engine crates", "One facade crate re-exports them all."),
                    ("640×360", "Render target", "Pixel art, scaled up by whole numbers."),
                    ("120 Hz", "Fixed tick", "The simulation steps at a fixed rate."),
                ];
                ui.columns(stats.len(), |cols| {
                    for (col, (number, label, body)) in cols.iter_mut().zip(stats) {
                        col.label(text(number, Face::Bold, 52.0, TEXT, -2.2));
                        col.add_space(6.0);
                        let (line, _) = col.allocate_exact_size(
                            Vec2::new(col.available_width() - 24.0, 1.0),
                            Sense::hover(),
                        );
                        col.painter().hline(
                            line.x_range(),
                            line.center().y,
                            Stroke::new(1.0, HAIRLINE),
                        );
                        col.add_space(8.0);
                        col.label(text(label, Face::SemiBold, 15.0, TEXT, -0.3));
                        col.label(text(body, Face::Regular, 12.5, MUTED, -0.1));
                    }
                });

                ui.add_space(36.0);
                ui.label(eyebrow("— Settings", MUTED));
                ui.add_space(6.0);
                let mut play = !self.settings.skip_intro;
                if ui
                    .checkbox(
                        &mut play,
                        text("Play the intro on launch", Face::Medium, 14.0, TEXT, -0.2),
                    )
                    .changed()
                {
                    self.settings.skip_intro = !play;
                    self.settings.save();
                }
                ui.add_space(4.0);
                if ui.add(theme::secondary("Replay intro")).clicked() {
                    self.intro = Intro::new();
                }
                ui.add_space(10.0);
                self.engine_setting(ui);
                ui.add_space(14.0);
                ui.horizontal(|ui| {
                    ui.label(text("Code editor", Face::Medium, 14.0, TEXT, -0.2));
                    let installed = ide::installed();
                    let current = ide::preferred().map(|i| i.name);
                    egui::ComboBox::from_id_salt("ide")
                        .selected_text(current.unwrap_or("None found"))
                        .show_ui(ui, |ui| {
                            for choice in installed {
                                if ui
                                    .selectable_label(current == Some(choice.name), choice.name)
                                    .clicked()
                                {
                                    let prefs =
                                        ide::Preferences { ide: Some(choice.name.to_owned()) };
                                    if let Err(e) = prefs.save() {
                                        log::error!("can't save the code editor choice: {e}");
                                    }
                                }
                            }
                        });
                });
                let rust = if self.cargo {
                    "Rust is installed"
                } else {
                    "Rust isn't installed: get it from rustup.rs to write components"
                };
                ui.label(text(
                    rust,
                    Face::Regular,
                    12.5,
                    if self.cargo { MUTED } else { RED_HOT },
                    -0.1,
                ));

                ui.add_space(28.0);
                ui.label(eyebrow("— Paths", MUTED));
                ui.add_space(4.0);
                let editor = editor_path()
                    .map(|p| p.display().to_string())
                    .unwrap_or_else(|| "not found".into());
                for (k, v) in
                    [("Editor", editor), ("Project list", settings_path().display().to_string())]
                {
                    ui.horizontal(|ui| {
                        ui.add_sized(
                            [110.0, 18.0],
                            egui::Label::new(text(k, Face::Medium, 12.5, MUTED, -0.1)),
                        );
                        ui.label(text(v, Face::Regular, 12.5, FAINT, -0.1));
                    });
                }
            });
        });
    }

    fn start_version_dialog(&mut self, path: PathBuf) {
        let current = project_version(&path);
        self.version_dialog = Some(VersionDialog {
            code: project::has_code(&path),
            choice: current.clone(),
            current,
            path,
            error: None,
        });
    }

    fn poll_versions(&mut self) {
        let Some((version, result)) = self.versions.poll() else { return };
        match result {
            Ok(()) => {
                self.info(format!("Engine {version} is ready"));
                let waiting = self.open_after_download.take().filter(|(_, v)| *v == version);
                if let Some((path, _)) = waiting {
                    self.open(&path);
                }
            }
            Err(e) if e == download::CANCELLED => {
                self.open_after_download = None;
                self.info(format!("Download of engine {version} cancelled"));
            }
            Err(e) => {
                self.open_after_download = None;
                self.error(format!("Couldn't get engine {version}: {e}"));
            }
        }
    }

    /// The windows for downloads in progress (the hub updating itself, an
    /// engine version for a project) and for a finished update: a bar, what
    /// has arrived of the whole, and the speed. Closing one hides it; the
    /// download carries on and the update arrow brings it back.
    fn download_windows(&mut self, ctx: &egui::Context) {
        let update = self.updater.progress();
        let engine = self.versions.progress.clone();
        // A closed window stays closed only for its own download.
        if update.is_none() {
            self.closed_downloads.retain(|k| *k != DownloadKind::Update);
        }
        if engine.is_none() {
            self.closed_downloads.retain(|k| *k != DownloadKind::Engine);
        }
        if update.is_some() || engine.is_some() {
            ctx.request_repaint_after(Duration::from_millis(100));
        }
        let mut actions = Vec::new();
        for (kind, progress) in [(DownloadKind::Update, update), (DownloadKind::Engine, engine)] {
            let Some(progress) = progress else { continue };
            if self.closed_downloads.contains(&kind) {
                continue;
            }
            let snapshot = progress.snapshot();
            let title = match kind {
                DownloadKind::Update => format!("Updating to {}", snapshot.label),
                DownloadKind::Engine => format!("Downloading {}", snapshot.label),
            };
            let action =
                download_window(ctx, ("download", kind as u8), &title, Some(&snapshot), None);
            actions.push((Some(kind), action));
        }
        // The "installed" window has no download of its own: `None`.
        if self.update_done
            && let update::State::Installed(version) = self.updater.state.clone()
        {
            let done = format!("Reign {version} is installed");
            let action = download_window(ctx, ("download", 2), &done, None, Some(&version));
            actions.push((None, action));
        }
        for (kind, action) in actions {
            match (kind, action) {
                (_, None) => {}
                (Some(DownloadKind::Update), Some(DownloadAction::Cancel)) => self.updater.cancel(),
                (Some(DownloadKind::Engine), Some(DownloadAction::Cancel)) => {
                    self.versions.cancel()
                }
                (None, Some(DownloadAction::Cancel)) => {}
                (None, Some(DownloadAction::Close)) => self.update_done = false,
                (Some(kind), Some(DownloadAction::Close)) => self.closed_downloads.push(kind),
                (_, Some(DownloadAction::Restart)) => {
                    self.update_done = false;
                    self.restart_hub(ctx);
                }
            }
        }
    }

    /// The hub's dialog: a dark card over a dimmed window.
    fn modal(id: &str) -> egui::Modal {
        egui::Modal::new(Id::new(id))
            .frame(
                egui::Frame::new()
                    .fill(SURFACE)
                    .stroke(Stroke::new(1.0, HAIRLINE))
                    .corner_radius(CornerRadius::same(18))
                    .inner_margin(Margin::same(28)),
            )
            .backdrop_color(Color32::from_black_alpha(170))
    }

    /// Picks the engine version one project uses.
    fn version_dialog(&mut self, ctx: &egui::Context) {
        if self.version_dialog.is_none() {
            return;
        }
        self.versions.fetch(ctx);
        let (releases, status) = match &self.versions.releases {
            Some(Ok(r)) => (r.clone(), None),
            None => (Vec::new(), Some(("Looking up releases on GitHub…".to_owned(), MUTED))),
            Some(Err(e)) => (
                Vec::new(),
                Some((format!("Couldn't reach GitHub ({e}). Showing what's here."), RED_HOT)),
            ),
        };
        let installed = versions::installed();
        let all = self.versions.all();
        let Some(dialog) = &mut self.version_dialog else { return };

        // What can be picked: a local checkout (projects with code, on a
        // machine that has one) and versions.
        let mut options: Vec<Option<String>> = Vec::new();
        if dialog.code {
            if project::EngineSource::local().is_some() {
                options.push(None);
            }
            let mut list = releases.clone();
            list.extend(dialog.current.clone());
            update::sort_newest_first(&mut list);
            options.extend(list.into_iter().map(Some));
        } else {
            options.extend(all.into_iter().map(Some));
        }

        let mut apply = false;
        let mut cancel = false;
        let modal = Self::modal("engine version").show(ctx, |ui| {
            ui.set_width(480.0);
            ui.label(eyebrow("↳ Engine version", RED_HOT));
            ui.label(text("ENGINE VERSION", Face::Display, 48.0, TEXT, 0.8));
            ui.add_space(4.0);
            ui.label(text(
                format!("{} uses {}.", project_name(&dialog.path), engine_label(&dialog.current)),
                Face::Medium,
                14.0,
                TEXT,
                -0.2,
            ));
            ui.add_space(10.0);
            if let Some((words, color)) = &status {
                ui.label(text(words, Face::Regular, 12.5, *color, -0.1));
            }
            egui::ScrollArea::vertical().max_height(220.0).show(ui, |ui| {
                for option in &options {
                    let in_use = *option == dialog.current;
                    let (note, available) = match option {
                        None => ("your engine checkout", true),
                        Some(v) if dialog.code && releases.contains(v) => ("GitHub release", true),
                        Some(_) if dialog.code => ("no release on GitHub", in_use),
                        Some(v) if v == VERSION => ("this hub's editor", true),
                        Some(v) if installed.contains(v) => ("downloaded", true),
                        Some(v) if versions::can_download() && releases.contains(v) => {
                            ("downloads when picked", true)
                        }
                        Some(_) => ("not available here", false),
                    };
                    let in_use = if in_use { "in use · " } else { "" };
                    let name = option
                        .as_ref()
                        .map_or("Local engine source".into(), |v| format!("Engine {v}"));
                    let label = format!("{name}    {in_use}{note}");
                    let picked = dialog.choice == *option;
                    let clicked = ui
                        .add_enabled_ui(available, |ui| ui.selectable_label(picked, label))
                        .inner
                        .clicked();
                    if clicked {
                        dialog.choice = option.clone();
                    }
                }
            });
            ui.add_space(10.0);
            let mut note = String::from(
                "Going back to an older engine can fail to load scenes saved by a newer \
                     one. Back up the project (or commit it to git) before switching.",
            );
            if dialog.code {
                note.push_str(
                    " The project's editor rebuilds with the new engine the next time you \
                         open it; a version's first build takes a few minutes.",
                );
            }
            let mut note = text(note, Face::Regular, 12.0, FAINT, -0.1);
            note.wrap.max_width = ui.available_width();
            ui.label(note);
            if let Some(e) = &dialog.error {
                ui.add_space(4.0);
                ui.label(text(e, Face::Medium, 12.5, RED_HOT, -0.1));
            }
            ui.add_space(18.0);
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let changed = dialog.choice != dialog.current;
                if ui.add_enabled(changed, theme::primary("Use this version")).clicked() {
                    apply = true;
                }
                if ui.add(theme::secondary("Cancel")).clicked() {
                    cancel = true;
                }
            });
        });
        if modal.should_close() {
            cancel = true;
        }
        if apply {
            self.apply_version(ctx);
        } else if cancel {
            self.version_dialog = None;
        }
    }

    /// Switches the dialog's project to the picked version.
    fn apply_version(&mut self, ctx: &egui::Context) {
        let Some(dialog) = &mut self.version_dialog else { return };
        let path = dialog.path.clone();
        let name = project_name(&path);
        if self.running.contains_key(&path) {
            dialog.error = Some(format!("Close {name}'s editor first."));
            return;
        }
        let version = dialog.choice.clone().unwrap_or_else(|| VERSION.to_owned());
        let result = if dialog.code {
            let source = match &dialog.choice {
                Some(v) => Some(project::EngineSource::release(v)),
                None => project::EngineSource::local(),
            };
            match source {
                None => Err("there's no engine checkout on this computer".to_owned()),
                Some(source) => project::set_project_engine(&path, &source)
                    .map_err(|e| e.to_string())
                    .and_then(|()| set_project_version(&path, &version)),
            }
        } else {
            set_project_version(&path, &version)
        };
        if let Err(e) = result {
            dialog.error = Some(e);
            return;
        }
        let code = dialog.code;
        let label = engine_label(&dialog.choice);
        self.version_dialog = None;
        if code {
            // The old editor was built with the old engine: build a new one.
            if let Some(crate_name) = project::read_crate_name(&path) {
                let _ = std::fs::remove_file(project::editor_path(&path, &crate_name));
            }
            self.failed.remove(&path);
            self.info(format!("{name} now uses {label}. Its editor rebuilds when you open it."));
        } else if versions::editor_for(&version).is_none() {
            self.versions.install(ctx, &version);
            self.info(format!("{name} now uses {label}. Downloading it…"));
        } else {
            self.info(format!("{name} now uses {label}."));
        }
    }

    /// A project set to an engine version that isn't on this computer.
    fn open_choice_dialog(&mut self, ctx: &egui::Context) {
        let Some(choice) = &self.open_choice else { return };
        let (path, version) = (choice.path.clone(), choice.version.clone());
        let name = project_name(&path);
        let newer = update::is_newer(&version, VERSION);
        let can_download = versions::can_download();
        let mut upgrade = false;
        let mut download = false;
        let mut cancel = false;
        let modal = Self::modal("open with").show(ctx, |ui| {
            ui.set_width(480.0);
            ui.label(eyebrow("↳ Engine version", RED_HOT));
            ui.label(text("WHICH ENGINE?", Face::Display, 48.0, TEXT, 0.8));
            ui.add_space(4.0);
            let body = if newer {
                format!(
                    "{name} uses engine {version}, which is newer than this hub \
                         ({VERSION}). Update the hub with the green arrow at the top, or \
                         download {version} just for this project."
                )
            } else {
                format!(
                    "{name} uses engine {version}, which isn't on this computer. Open it \
                         with this hub's engine to move it up to {VERSION}, or download \
                         {version} to keep it as it is."
                )
            };
            let mut body = text(body, Face::Regular, 13.5, MUTED, -0.1);
            body.wrap.max_width = ui.available_width();
            ui.label(body);
            ui.add_space(18.0);
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ui.add(theme::primary(&format!("Open with {VERSION}"))).clicked() {
                    upgrade = true;
                }
                if can_download
                    && ui.add(theme::secondary(&format!("Download {version}"))).clicked()
                {
                    download = true;
                }
                if ui.add(theme::secondary("Cancel")).clicked() {
                    cancel = true;
                }
            });
        });
        if modal.should_close() {
            cancel = true;
        }
        if upgrade {
            self.open_choice = None;
            match set_project_version(&path, VERSION) {
                Ok(()) => self.open(&path),
                Err(e) => self.error(format!("Can't update {name}'s project file: {e}")),
            }
        } else if download {
            self.open_choice = None;
            self.open_after_download = Some((path, version.clone()));
            self.versions.install(ctx, &version);
            self.info(format!("Downloading engine {version}… {name} opens when it's ready."));
        } else if cancel {
            self.open_choice = None;
        }
    }

    fn new_project_dialog(&mut self, ctx: &egui::Context) {
        let Some(np) = &mut self.new_project else { return };
        let mut create = false;
        let mut cancel = false;
        let modal = Self::modal("new project").show(ctx, |ui| {
            ui.set_width(500.0);
            ui.label(eyebrow("↳ Create", RED_HOT));
            ui.label(text("NEW PROJECT", Face::Display, 56.0, TEXT, 0.8));
            ui.add_space(10.0);

            egui::Frame::new()
                .fill(SURFACE_2)
                .stroke(Stroke::new(1.5, RED))
                .corner_radius(CornerRadius::same(12))
                .inner_margin(Margin::symmetric(16, 12))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.horizontal(|ui| {
                        ui.vertical(|ui| {
                            ui.label(text("EMPTY 2D", Face::Display, 24.0, TEXT, 0.6));
                            ui.label(text(
                                "A scene with a camera. Drag art in from the Project panel.",
                                Face::Regular,
                                12.5,
                                MUTED,
                                -0.1,
                            ));
                        });
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            ui.label(text("●", Face::Bold, 14.0, RED, 0.0));
                        });
                    });
                });

            ui.add_space(10.0);
            ui.add_enabled_ui(self.cargo, |ui| {
                ui.checkbox(
                    &mut np.scripts,
                    text("Rust scripts: write your own components", Face::Medium, 13.5, TEXT, -0.2),
                )
                .on_hover_text(
                    "Makes the project a Rust crate. Its first build takes a few minutes.",
                );
            });
            if !self.cargo {
                ui.label(text(
                    "Install Rust (rustup.rs) to write components.",
                    Face::Regular,
                    12.0,
                    FAINT,
                    -0.1,
                ));
            }
            ui.add_space(12.0);
            ui.label(eyebrow("Project name", MUTED));
            let name = text_field(ui, &mut np.name, "My Project", f32::INFINITY);
            if name.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                create = true;
            }
            ui.add_space(10.0);
            ui.label(eyebrow("Location", MUTED));
            ui.horizontal(|ui| {
                let browse = ui.add(theme::secondary("Browse…"));
                text_field(ui, &mut np.location, "", f32::INFINITY);
                if browse.clicked()
                    && let Some(dir) =
                        rfd::FileDialog::new().set_directory(&np.location).pick_folder()
                {
                    np.location = dir.display().to_string();
                }
            });
            let target = PathBuf::from(&np.location).join(np.name.trim());
            ui.add_space(2.0);
            let mut preview =
                text(format!("→ {}", target.display()), Face::Regular, 12.0, FAINT, -0.1);
            preview.wrap.max_width = ui.available_width();
            preview.wrap.max_rows = 1;
            preview.wrap.break_anywhere = true;
            preview.wrap.overflow_character = Some('…');
            ui.label(preview);
            if let Some(e) = &np.error {
                ui.add_space(4.0);
                ui.label(text(e, Face::Medium, 12.5, RED_HOT, -0.1));
            }
            ui.add_space(20.0);
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ui
                    .add_enabled(!np.name.trim().is_empty(), theme::primary("Create project"))
                    .clicked()
                {
                    create = true;
                }
                if ui.add(theme::secondary("Cancel")).clicked() {
                    cancel = true;
                }
            });
        });
        if modal.should_close() {
            cancel = true;
        }
        if create {
            let name = np.name.trim().to_owned();
            let location = PathBuf::from(np.location.trim());
            let path = location.join(&name);
            let scripts = np.scripts;
            let made = create_project(&path, &name).and_then(|()| {
                if scripts {
                    project::init(&path, &name).map(drop).map_err(|e| e.to_string())
                } else {
                    Ok(())
                }
            });
            match made {
                Ok(()) => {
                    self.settings.default_location = Some(location);
                    self.new_project = None;
                    self.remember(&path, false);
                    self.open(&path);
                }
                Err(e) => np.error = Some(e),
            }
        } else if cancel {
            self.new_project = None;
        }
    }
}

enum RowAction {
    Open,
    Code,
    Version,
    Remove,
}

/// A dark rounded text box.
fn text_field(ui: &mut egui::Ui, value: &mut String, hint: &str, width: f32) -> egui::Response {
    egui::Frame::new()
        .fill(INK)
        .stroke(Stroke::new(1.0, HAIRLINE))
        .corner_radius(CornerRadius::same(10))
        .inner_margin(Margin::symmetric(12, 8))
        .show(ui, |ui| {
            ui.add(
                egui::TextEdit::singleline(value)
                    .frame(egui::Frame::NONE)
                    .hint_text(text(hint, Face::Regular, 14.0, FAINT, -0.1))
                    .font(Face::Regular.id(14.0))
                    .text_color(TEXT)
                    .desired_width(width),
            )
        })
        .inner
}

/// The pill-shaped search box.
fn search_field(ui: &mut egui::Ui, value: &mut String) {
    egui::Frame::new()
        .fill(SURFACE)
        .stroke(Stroke::new(1.0, HAIRLINE))
        .corner_radius(CornerRadius::same(200))
        .inner_margin(Margin::symmetric(16, 8))
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                let (r, _) = ui.allocate_exact_size(Vec2::splat(16.0), Sense::hover());
                let c = r.center() - Vec2::splat(1.5);
                ui.painter().circle_stroke(c, 5.0, Stroke::new(1.6, MUTED));
                ui.painter().line_segment(
                    [c + Vec2::splat(3.6), c + Vec2::splat(7.5)],
                    Stroke::new(1.8, MUTED),
                );
                ui.add(
                    egui::TextEdit::singleline(value)
                        .frame(egui::Frame::NONE)
                        .hint_text(text("Search projects", Face::Regular, 14.0, FAINT, -0.1))
                        .font(Face::Regular.id(14.0))
                        .text_color(TEXT)
                        .desired_width(260.0),
                );
            });
        });
}

impl eframe::App for Hub {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        self.reap();
        self.poll_builds();
        let ctx = ui.ctx().clone();
        if (self.snapshots.is_none() || std::env::var_os("REIGN_UPDATE_FAKE").is_some())
            && !self.settings.use_local_engine
        {
            self.updater.check(&ctx);
        }
        match self.updater.poll(&ctx) {
            Some(Ok(news)) => {
                self.update_done = matches!(self.updater.state, update::State::Installed(_));
                self.info(news);
            }
            Some(Err(error)) => self.error(error),
            None => {}
        }
        self.poll_versions();
        self.download_windows(&ctx);
        if !self.building.is_empty() {
            ctx.request_repaint_after(Duration::from_millis(250));
        }
        if let Some(step) = self.snapshots.as_mut().and_then(|s| s.poll(&ctx)) {
            use snapshot::Step;
            match step {
                Step::Shot(_) => {}
                Step::About => self.page = Page::About,
                Step::Projects => self.page = Page::Projects,
                Step::NewProject => self.start_new_project(),
                Step::CloseDialogs => {
                    self.new_project = None;
                    self.version_dialog = None;
                    self.open_choice = None;
                }
                Step::EngineVersion => {
                    if let Some(path) = self.settings.projects.first().map(|e| e.path.clone()) {
                        self.start_version_dialog(path);
                    }
                }
                Step::OpenChoice => {
                    if let Some(path) = self.settings.projects.first().map(|e| e.path.clone()) {
                        self.open_choice = Some(OpenChoice { path, version: "0.0.9".into() });
                    }
                }
                Step::Quit => ctx.send_viewport_cmd(egui::ViewportCommand::Close),
            }
        }
        // Notice editors closing even when nothing else happens.
        if !self.running.is_empty() {
            ctx.request_repaint_after(Duration::from_secs(1));
        }

        egui::Panel::top("nav")
            .exact_size(64.0)
            .frame(egui::Frame::NONE)
            .show(ui, |ui| self.top_bar(ui));
        let mut cancel_build: Option<PathBuf> = None;
        egui::Panel::bottom("status")
            .frame(
                egui::Frame::new()
                    .fill(BG)
                    .inner_margin(Margin::symmetric(GUTTER as i8, 8))
                    .stroke(Stroke::new(1.0, HAIRLINE)),
            )
            .show(ui, |ui| {
                let (msg, color) = match &self.status {
                    Some((msg, true)) => (msg.clone(), RED_HOT),
                    Some((msg, false)) => (msg.clone(), MUTED),
                    None => ("Ready".to_owned(), FAINT),
                };
                // A project building: how many of cargo's steps are done, and
                // a way to stop it.
                let building = self
                    .building
                    .iter()
                    .next()
                    .map(|(path, build)| (path.clone(), build.progress.clone()));
                ui.horizontal(|ui| {
                    ui.label(text("●", Face::Bold, 9.0, color, 0.0));
                    ui.label(text(msg, Face::Medium, 12.0, color, -0.1));
                    let Some((path, progress)) = &building else { return };
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if ui
                            .add(
                                egui::Button::new(text("Cancel", Face::Medium, 12.0, MUTED, -0.1))
                                    .small(),
                            )
                            .on_hover_text("Stop building this project")
                            .clicked()
                        {
                            cancel_build = Some(path.clone());
                        }
                        let Some(progress) = progress.as_ref().filter(|p| p.total > 0) else {
                            return;
                        };
                        // A fixed slot for the count, so the bar doesn't
                        // shift when it gains a digit.
                        ui.allocate_ui_with_layout(
                            Vec2::new(88.0, 16.0),
                            Layout::right_to_left(Align::Center),
                            |ui| {
                                // The slot shrinks to its text unless told not to.
                                ui.set_min_size(Vec2::new(88.0, 16.0));
                                ui.label(text(
                                    format!("{} / {}", progress.done, progress.total),
                                    Face::Medium,
                                    12.0,
                                    MUTED,
                                    -0.1,
                                ))
                                .on_hover_text(
                                    if progress.building.is_empty() {
                                        "Cargo's build steps: the engine, its libraries and \
                                     your scripts."
                                            .to_owned()
                                    } else {
                                        format!("Building: {}", progress.building)
                                    },
                                );
                            },
                        );
                        // The track is the window's own colour unless told.
                        ui.scope(|ui| {
                            ui.visuals_mut().extreme_bg_color = HAIRLINE;
                            ui.add(
                                egui::ProgressBar::new(progress.fraction())
                                    .desired_width(240.0)
                                    .desired_height(10.0)
                                    .fill(GOOD),
                            );
                        });
                    });
                });
            });
        if let Some(path) = cancel_build {
            self.cancel_build(&path);
        }
        egui::CentralPanel::default().frame(egui::Frame::NONE.fill(BG)).show(ui, |ui| {
            match self.page {
                Page::Projects => self.projects_page(ui),
                Page::About => self.about_page(ui),
            }
        });
        self.new_project_dialog(&ctx);
        self.version_dialog(&ctx);
        self.open_choice_dialog(&ctx);
        self.intro.show(&ctx, &self.grain, VERSION);
    }
}

/// One download's window: a bar, `12.3 MB of 48.1 MB · 3.2 MB/s · about 11 s
/// left`, and Cancel. With no `snapshot` and a version, the finished update:
/// Restart now or Later. Returns what the user did this frame.
fn download_window(
    ctx: &egui::Context,
    id: (&str, u8),
    title: &str,
    snapshot: Option<&download::Snapshot>,
    installed: Option<&str>,
) -> Option<DownloadAction> {
    let mut action = None;
    let height = if installed.is_some() { 170.0 } else { 200.0 };
    ctx.show_viewport_immediate(
        egui::ViewportId::from_hash_of(id),
        egui::ViewportBuilder::default()
            .with_title(format!("{title} - Reign Hub"))
            .with_inner_size([480.0, height])
            .with_resizable(false),
        |ui, _| {
            if ui.input(|i| i.viewport().close_requested()) {
                action = Some(DownloadAction::Close);
            }
            egui::CentralPanel::default()
                .frame(
                    egui::Frame::new().fill(BG).inner_margin(Margin::symmetric(GUTTER as i8, 22)),
                )
                .show(ui, |ui| {
                    ui.label(text(title, Face::Bold, 20.0, TEXT, 0.0));
                    ui.add_space(14.0);
                    if let Some(version) = installed {
                        let mut note = text(
                            format!(
                                "Restart the hub to switch to Reign {version}. Open editors \
                                 need to be closed first."
                            ),
                            Face::Regular,
                            13.5,
                            MUTED,
                            -0.1,
                        );
                        note.wrap.max_width = ui.available_width();
                        ui.label(note);
                        ui.add_space(16.0);
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if ui.add(theme::primary("Restart now")).clicked() {
                                action = Some(DownloadAction::Restart);
                            }
                            if ui.add(theme::secondary("Later")).clicked() {
                                action = Some(DownloadAction::Close);
                            }
                        });
                        return;
                    }
                    let Some(snapshot) = snapshot else { return };
                    let downloading = matches!(
                        snapshot.phase,
                        download::Phase::Starting | download::Phase::Downloading
                    );
                    // Full once the download is over: what is left is quick.
                    let fraction = if downloading { snapshot.fraction() } else { Some(1.0) };
                    match fraction {
                        Some(f) => {
                            let fill = if downloading { GOOD } else { GOOD.gamma_multiply(0.45) };
                            // The bar's empty track is the "extreme" background,
                            // which is nearly the window's own colour here.
                            ui.scope(|ui| {
                                ui.visuals_mut().extreme_bg_color = HAIRLINE;
                                ui.add(
                                    egui::ProgressBar::new(f)
                                        .desired_width(ui.available_width())
                                        .desired_height(14.0)
                                        .fill(fill),
                                );
                            });
                        }
                        None => {
                            ui.add(egui::Spinner::new());
                        }
                    }
                    ui.add_space(8.0);
                    let percent = fraction
                        .filter(|_| downloading)
                        .map_or(String::new(), |f| format!("{:.0}%   ", f * 100.0));
                    let line = if downloading && snapshot.received > 0 {
                        format!("{percent}{}", snapshot.detail())
                    } else {
                        snapshot.phase_text().to_owned()
                    };
                    ui.label(text(line, Face::Medium, 13.5, TEXT, -0.1));
                    ui.add_space(4.0);
                    ui.label(text(
                        "Closing this window doesn't stop it.",
                        Face::Regular,
                        12.0,
                        FAINT,
                        -0.1,
                    ));
                    ui.add_space(12.0);
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if ui.add_enabled(downloading, theme::secondary("Cancel")).clicked() {
                            action = Some(DownloadAction::Cancel);
                        }
                    });
                });
        },
    );
    action
}

/// `silent`: no questions (Settings → Apps' QuietUninstallString).
fn uninstall(silent: bool) {
    use rfd::{MessageButtons, MessageDialog, MessageDialogResult, MessageLevel};
    let dir = reign_setup::install_dir();
    let sure = silent
        || MessageDialog::new()
            .set_title("Uninstall Reign Engine")
            .set_description(format!(
                "Remove Reign Engine from this computer?\n\n\
             This deletes {} and the Reign Hub shortcuts. \
             Your projects are kept.",
                dir.display()
            ))
            .set_buttons(MessageButtons::YesNo)
            .show()
            == MessageDialogResult::Yes;
    if !sure {
        return;
    }
    if let Err(e) = reign_setup::uninstall(&dir) {
        if silent {
            eprintln!("{e}");
            return;
        }
        MessageDialog::new()
            .set_title("Uninstall Reign Engine")
            .set_level(MessageLevel::Error)
            .set_description(format!("Reign Engine couldn't be fully removed:\n\n{e}"))
            .set_buttons(MessageButtons::Ok)
            .show();
    }
}

/// The window and taskbar icon (the same artwork as the .exe's icon).
fn window_icon() -> egui::IconData {
    let decoder =
        png::Decoder::new(std::io::Cursor::new(include_bytes!("../../assets/icon/reign-256.png")));
    let decoded = decoder.read_info().and_then(|mut reader| {
        let mut rgba = vec![0; reader.output_buffer_size().unwrap_or(0)];
        let info = reader.next_frame(&mut rgba)?;
        rgba.truncate(info.buffer_size());
        Ok((rgba, info.width, info.height))
    });
    match decoded {
        Ok((rgba, width, height)) => egui::IconData { rgba, width, height },
        Err(_) => egui::IconData::default(),
    }
}

/// A string as JSON, quoted and escaped.
fn json_string(s: &str) -> String {
    let mut out = String::from('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// `reign-hub new PATH [--name NAME] [--code]`: makes a project as New
/// Project does (with `--code`, ready for components), adds it to the
/// hub's list, and prints JSON. Returns the exit code.
fn new_from_command_line(args: &[String]) -> i32 {
    const USAGE: &str = "usage: reign-hub new PATH [--name NAME] [--code]";
    let (mut path, mut name, mut code) = (None, None, false);
    let mut args = args.iter();
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--code" => code = true,
            "--name" => name = args.next().cloned(),
            "-h" | "--help" => {
                println!("{USAGE}");
                return 0;
            }
            a if a.starts_with('-') => {
                eprintln!("unknown flag {a}\n{USAGE}");
                return 2;
            }
            a => path = Some(PathBuf::from(a)),
        }
    }
    let Some(path) = path else {
        eprintln!("{USAGE}");
        return 2;
    };
    let path = std::path::absolute(&path).unwrap_or(path);
    let name = name
        .or_else(|| path.file_name().map(|n| n.to_string_lossy().into_owned()))
        .unwrap_or_default();
    let made = if name.trim().is_empty() {
        Err("the project needs a name".to_owned())
    } else {
        create_project(&path, name.trim()).and_then(|()| {
            if code {
                project::init(&path, name.trim()).map(drop).map_err(|e| e.to_string())
            } else {
                Ok(())
            }
        })
    };
    match made {
        Ok(()) => {
            let mut settings = Settings::load();
            if !settings.projects.iter().any(|e| e.path == path) {
                settings.projects.push(Entry { path: path.clone(), last_opened: 0 });
                settings.save();
            }
            println!(
                "{{\n  \"ok\": true,\n  \"path\": {},\n  \"name\": {},\n  \"code\": {code}\n}}",
                json_string(&path.to_string_lossy()),
                json_string(name.trim())
            );
            0
        }
        Err(e) => {
            println!("{{\n  \"ok\": false,\n  \"error\": {}\n}}", json_string(&e));
            1
        }
    }
}

fn main() -> eframe::Result {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.first().map(String::as_str) == Some("new") {
        std::process::exit(new_from_command_line(&args[1..]));
    }
    // Settings → Apps → Uninstall runs `reign-hub.exe --uninstall`.
    if std::env::args().any(|a| a == "--uninstall") {
        uninstall(std::env::args().any(|a| a == "--silent"));
        return Ok(());
    }
    if let Some(dir) = std::env::current_exe().ok().as_deref().and_then(Path::parent) {
        reign_setup::clean_old_files(dir);
    }
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info")).init();
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("Reign Hub")
            .with_icon(window_icon())
            .with_inner_size([1080.0, 680.0])
            .with_min_inner_size([820.0, 520.0]),
        renderer: eframe::Renderer::Wgpu,
        ..Default::default()
    };
    eframe::run_native("Reign Hub", options, Box::new(|cc| Ok(Box::new(Hub::new(cc)))))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn json_strings_are_escaped() {
        assert_eq!(json_string("C:\\My \"Game\"\n"), "\"C:\\\\My \\\"Game\\\"\\n\"");
    }

    #[test]
    fn the_engine_choice_follows_the_old_settings_files() {
        // A file from before the dropdown: no new fields.
        let old: Settings = ron::from_str("(beta_updates: true)").unwrap();
        assert_eq!(old.channel(), Channel::Beta);
        let older: Settings = ron::from_str("()").unwrap();
        assert_eq!(older.channel(), Channel::Stable);
    }

    #[test]
    fn local_remembers_whether_stable_or_beta_was_picked() {
        let mut s = Settings::default();
        s.set_channel(Channel::Beta);
        s.set_channel(Channel::Local);
        assert_eq!(s.channel(), Channel::Local);
        s.set_channel(Channel::Beta);
        assert_eq!(s.channel(), Channel::Beta);
        s.set_channel(Channel::Stable);
        assert_eq!(s.channel(), Channel::Stable);
    }

    #[test]
    fn local_only_applies_to_a_real_engine_folder() {
        let mut s = Settings::default();
        s.set_channel(Channel::Local);
        assert_eq!(s.local_engine_dir(), None, "no folder chosen");
        s.local_engine = Some(std::env::temp_dir());
        assert_eq!(s.local_engine_dir(), None, "not an engine checkout");
        s.local_engine = Some(project::engine_root());
        assert!(s.local_engine_dir().is_some());
        s.set_channel(Channel::Stable);
        assert_eq!(s.local_engine_dir(), None, "switched off");
    }
}
