//! The project without a window, for tools and AI agents: each command
//! prints one JSON document on stdout (logs go to stderr) and sets the exit
//! code.
//!
//! ```text
//! <editor> PROJECT_DIR --check
//! <editor> PROJECT_DIR --describe
//! <editor> PROJECT_DIR --simulate TICKS [--scene PATH] [--input SPEC]
//!                      [--every TICKS] [--watch NAMES]
//!                      [--screenshot FILE] [--size WIDTHxHEIGHT]
//! <editor> PROJECT_DIR --check-code
//! <editor> PROJECT_DIR [--scene PATH] (--spawn NAME | --set TARGET=VALUE
//!                      | --remove TARGET)... [--dry-run]
//! ```
//!
//! - `--check` loads every scene and prefab as the game would, checks
//!   Project Settings, and lists what's wrong. Exit code 1 if there are
//!   errors.
//! - `--describe` lists what the project is made of: the Transform's and
//!   each component's fields, defaults and ranges, Behaviours, input
//!   actions, scenes, assets and Project Settings.
//! - `--simulate` plays a scene (the start scene unless `--scene` names
//!   another) for a number of ticks (120 a second) with scripted input, and
//!   prints where every object ended up (and its world rotation and scale,
//!   when it's turned or stretched). With `--screenshot` it also draws
//!   the last tick's frame, as the game's window would show it, into a PNG
//!   (alone, `--screenshot` draws the scene as it starts).
//!
//! - `--check-code` compiles the project's code (`cargo check`, so no
//!   executable is written) and lists each error and warning with its file,
//!   line and column. Exit code 1 if it doesn't compile.
//! - `--spawn`, `--set` and `--remove` edit a scene (the start scene unless
//!   `--scene` names another) in the order given, through the Inspector's
//!   reflection (see [`crate::scene_edit`]), and save it as the editor
//!   would. Nothing is saved if any edit fails, or with `--dry-run`.
//!
//! Run them with the project's own editor (`cargo run --bin <crate>-editor
//! -- . --check`) so its components are known; `reign-engine` only knows the
//! built-in ones.

use std::collections::hash_map::DefaultHasher;
use std::fmt::Write as _;
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};

use reign::assets::{AssetDb, AssetKind, Handle, PrefabInstance, Prefabs, SceneAsset, prefab};
use reign::behaviour::Game;
use reign::core::{Button, Fx, FxVec2, InputFrame};
use reign::scene::{ComponentRegistry, FieldHint, Mut, ObjectId, Reflect, Scene, Transform};

use crate::input::{INPUT_FILE, InputMap};
use crate::player;
use crate::runtime::{self, Event, Scripts, TICKS_PER_SECOND, World, schedule};
use crate::settings::Settings;

/// A JSON value, written by hand: the engine has no JSON dependency.
#[derive(Clone, Debug, PartialEq)]
pub enum Json {
    Null,
    Bool(bool),
    Int(i128),
    /// A number already in its decimal form (fixed-point values).
    Number(String),
    Str(String),
    List(Vec<Json>),
    Map(Vec<(&'static str, Json)>),
}

impl Json {
    fn str(s: impl Into<String>) -> Json {
        Json::Str(s.into())
    }

    /// The document, indented two spaces a level. Lists of plain values stay
    /// on one line.
    pub fn pretty(&self) -> String {
        let mut out = String::new();
        self.write(&mut out, 0);
        out
    }

    fn is_plain(&self) -> bool {
        !matches!(self, Json::List(_) | Json::Map(_))
    }

    fn write(&self, out: &mut String, depth: usize) {
        let pad = |out: &mut String, d: usize| out.push_str(&"  ".repeat(d));
        match self {
            Json::Null => out.push_str("null"),
            Json::Bool(b) => {
                let _ = write!(out, "{b}");
            }
            Json::Int(i) => {
                let _ = write!(out, "{i}");
            }
            Json::Number(n) => out.push_str(n),
            Json::Str(s) => {
                out.push('"');
                for c in s.chars() {
                    match c {
                        '"' => out.push_str("\\\""),
                        '\\' => out.push_str("\\\\"),
                        '\n' => out.push_str("\\n"),
                        '\r' => out.push_str("\\r"),
                        '\t' => out.push_str("\\t"),
                        c if (c as u32) < 0x20 => {
                            let _ = write!(out, "\\u{:04x}", c as u32);
                        }
                        c => out.push(c),
                    }
                }
                out.push('"');
            }
            Json::List(items) if items.iter().all(Json::is_plain) => {
                out.push('[');
                for (i, item) in items.iter().enumerate() {
                    if i > 0 {
                        out.push_str(", ");
                    }
                    item.write(out, depth);
                }
                out.push(']');
            }
            Json::List(items) => {
                out.push_str("[\n");
                for (i, item) in items.iter().enumerate() {
                    pad(out, depth + 1);
                    item.write(out, depth + 1);
                    out.push_str(if i + 1 < items.len() { ",\n" } else { "\n" });
                }
                pad(out, depth);
                out.push(']');
            }
            Json::Map(fields) if fields.is_empty() => out.push_str("{}"),
            Json::Map(fields) => {
                out.push_str("{\n");
                for (i, (key, value)) in fields.iter().enumerate() {
                    pad(out, depth + 1);
                    let _ = write!(out, "\"{key}\": ");
                    value.write(out, depth + 1);
                    out.push_str(if i + 1 < fields.len() { ",\n" } else { "\n" });
                }
                pad(out, depth);
                out.push('}');
            }
        }
    }
}

/// What kind of value a reflected field is, as `--describe` names it.
fn kind(value: &mut dyn Reflect) -> &'static str {
    match value.reflect_mut() {
        Mut::Bool(_) => "bool",
        Mut::Int(_) => "int",
        Mut::Fx(_) => "fx",
        Mut::FxVec2(_) => "fxvec2",
        Mut::Color(_) => "color",
        Mut::String(_) => "string",
        Mut::Object(_) => "object",
        Mut::Asset(_) => "asset",
        Mut::Enum(_) => "enum",
        Mut::Option(_) => "option",
        Mut::List(_) => "list",
        Mut::Struct(_) => "struct",
    }
}

/// A reflected value as JSON. Fixed-point numbers are decimal strings, as in
/// scene files; an object id is `[index, generation]`; an asset is its GUID.
pub fn value(v: &mut dyn Reflect) -> Json {
    match v.reflect_mut() {
        Mut::Bool(b) => Json::Bool(*b),
        Mut::Int(i) => Json::Int(i.get()),
        Mut::Fx(f) => Json::str(f.to_string()),
        Mut::FxVec2(p) => {
            Json::Map(vec![("x", Json::str(p.x.to_string())), ("y", Json::str(p.y.to_string()))])
        }
        Mut::Color(c) => Json::Map(vec![
            ("r", Json::Int(c.r.into())),
            ("g", Json::Int(c.g.into())),
            ("b", Json::Int(c.b.into())),
            ("a", Json::Int(c.a.into())),
        ]),
        Mut::String(s) => Json::str(s.as_str()),
        Mut::Object(id) => id_json(*id),
        Mut::Asset(a) => match a.guid() {
            0 => Json::Null,
            guid => Json::str(format!("{guid:032x}")),
        },
        Mut::Enum(e) => Json::str(e.variants().get(e.variant_index()).copied().unwrap_or("")),
        Mut::Option(o) => o.get_mut().map_or(Json::Null, value),
        Mut::List(list) => {
            Json::List((0..list.len()).filter_map(|i| list.get_mut(i).map(value)).collect())
        }
        Mut::Struct(s) => {
            let fields = s.fields();
            Json::Map(
                (0..fields.len())
                    .filter_map(|i| Some((fields[i].name, value(s.field_mut(i)?))))
                    .collect(),
            )
        }
    }
}

fn id_json(id: ObjectId) -> Json {
    Json::List(vec![Json::Int(id.index.into()), Json::Int(id.generation.into())])
}

/// One component type for `--describe`: its fields with their kinds,
/// defaults and editor hints.
fn describe_component(registry: &ComponentRegistry, name: &'static str) -> Json {
    let mut scene = Scene::new();
    let id = scene.spawn("probe");
    registry.insert_default(&mut scene, id, name);
    let fields = scene.component_mut(id, name).map_or(Json::List(Vec::new()), describe_fields);
    Json::Map(vec![("name", Json::str(name)), ("fields", fields)])
}

/// A struct's fields for `--describe`, from its value as it is.
fn describe_fields(of: &mut dyn Reflect) -> Json {
    let mut fields = Vec::new();
    if let Mut::Struct(s) = of.reflect_mut() {
        let infos = s.fields();
        for (i, info) in infos.iter().enumerate() {
            let Some(field) = s.field_mut(i) else { continue };
            let mut entry = vec![
                ("name", Json::str(info.name)),
                ("type", Json::str(info.type_name)),
                ("kind", Json::str(kind(field))),
            ];
            match field.reflect_mut() {
                Mut::Enum(e) => {
                    let variants = e.variants().iter().map(|v| Json::str(*v)).collect();
                    entry.push(("variants", Json::List(variants)));
                }
                Mut::Asset(a) => entry.push(("asset_kind", Json::str(a.asset_kind()))),
                _ => {}
            }
            entry.push(("default", value(field)));
            if info.read_only {
                entry.push(("read_only", Json::Bool(true)));
            }
            if let Some((min, max)) = info.range {
                let number = |v: f64| Json::Number(format!("{v}"));
                entry.push(("range", Json::List(vec![number(min), number(max)])));
            }
            match info.hint {
                FieldHint::Layer => entry.push(("hint", Json::str("layer"))),
                FieldHint::LayerMask => entry.push(("hint", Json::str("layer_mask"))),
                FieldHint::None => {}
            }
            if let Some(tip) = info.tooltip {
                entry.push(("doc", Json::str(tip.trim())));
            }
            fields.push(Json::Map(entry));
        }
    }
    Json::List(fields)
}

/// `--describe`: what the project is made of.
pub fn describe(db: &AssetDb, scripts: &Scripts, title: &str, settings: &Settings) -> Json {
    let registry = player::registry(scripts);
    let behaviours = player::behaviours(scripts);
    let components = registry.names().map(|n| describe_component(&registry, n)).collect();
    let input = input_map(db).unwrap_or_default();
    let actions = input
        .actions
        .iter()
        .map(|a| {
            let names = |v: &[String]| Json::List(v.iter().map(Json::str).collect());
            Json::Map(vec![
                ("name", Json::str(a.name.as_str())),
                ("keys", names(&a.keys)),
                ("mouse", names(&a.mouse)),
                ("pad", names(&a.pad)),
            ])
        })
        .collect();
    let assets = db
        .assets()
        .into_iter()
        .map(|a| {
            Json::Map(vec![
                ("path", Json::str(a.path)),
                ("kind", Json::str(a.kind.name())),
                ("guid", Json::str(a.guid.to_string())),
            ])
        })
        .collect();
    Json::Map(vec![
        ("engine_version", Json::str(env!("CARGO_PKG_VERSION"))),
        ("project", Json::str(title)),
        ("crate", scripts.project.map_or(Json::Null, Json::str)),
        ("ticks_per_second", Json::Int(TICKS_PER_SECOND.into())),
        ("transform", describe_fields(&mut Transform::default())),
        ("components", Json::List(components)),
        ("behaviours", Json::List(behaviours.names().into_iter().map(Json::str).collect())),
        ("input_actions", Json::List(actions)),
        ("scenes", Json::List(player::scene_paths(db).into_iter().map(Json::str).collect())),
        ("tags", Json::List(tags_in(db, &registry).into_iter().map(Json::str).collect())),
        ("assets", Json::List(assets)),
        ("settings", settings_json(settings)),
    ])
}

/// Every tag the project's scenes and prefabs use, sorted.
fn tags_in(db: &AssetDb, registry: &ComponentRegistry) -> Vec<String> {
    let all: std::collections::BTreeSet<String> =
        tags_by_file(db, registry).into_iter().flat_map(|(_, tags)| tags).collect();
    all.into_iter().collect()
}

/// The tags each scene and prefab uses, by asset path. Files that don't
/// load are skipped (`--check` reports them).
fn tags_by_file(
    db: &AssetDb,
    registry: &ComponentRegistry,
) -> Vec<(String, std::collections::BTreeSet<String>)> {
    let prefabs = Prefabs::new(registry.clone());
    let mut out = Vec::new();
    for asset in db.assets() {
        let mut scene = Scene::new();
        match asset.kind {
            AssetKind::Scene => match player::load_scene(db, registry, &asset.path) {
                Ok(loaded) => scene = loaded,
                Err(_) => continue,
            },
            AssetKind::Prefab => {
                let id = scene.spawn("probe");
                scene.insert(id, PrefabInstance::new(Handle::new(asset.guid)));
                prefab::expand_all(&mut scene, &prefabs.with(db));
            }
            _ => continue,
        }
        let tags: std::collections::BTreeSet<String> = scene
            .walk()
            .into_iter()
            .filter_map(|id| scene.object(id).map(|o| o.tag.clone()))
            .filter(|t| !t.is_empty())
            .collect();
        if !tags.is_empty() {
            out.push((asset.path, tags));
        }
    }
    out
}

/// Warns about tags objects use that aren't in the project's list: often
/// a typo, which would make `ctx.find_with_tag` find nothing.
pub fn check_tags(settings: &Settings, db: &AssetDb, scripts: &Scripts, report: &mut Report) {
    let known = settings.tag_names();
    for (path, tags) in tags_by_file(db, &player::registry(scripts)) {
        for tag in tags.iter().filter(|t| !known.contains(t)) {
            let message = format!(
                "tag {tag:?} isn't in the project's tags ({}): a typo, or add it in \
                 Project Settings",
                crate::settings::FILE
            );
            report.warnings.push(Problem::new(&path, message));
        }
    }
}

/// Project Settings, as `--describe` prints them (the file is
/// `ProjectSettings.ron`; the name is `project` above).
fn settings_json(settings: &Settings) -> Json {
    Json::Map(vec![
        ("file", Json::str(crate::settings::FILE)),
        ("start_scene", Json::str(settings.start_scene.as_str())),
        (
            "window",
            Json::Map(vec![
                ("width", Json::Int(settings.window.width.into())),
                ("height", Json::Int(settings.window.height.into())),
                ("fullscreen", Json::Bool(settings.window.fullscreen)),
            ]),
        ),
        ("version", Json::str(settings.version.as_str())),
        ("author", Json::str(settings.author.as_str())),
        (
            "background",
            Json::List(settings.background.iter().map(|&c| Json::Int(c.into())).collect()),
        ),
        (
            "layers",
            Json::List(
                settings
                    .layers
                    .iter()
                    .map(|(&layer, name)| {
                        Json::Map(vec![
                            ("layer", Json::Int(layer.into())),
                            ("name", Json::str(name.trim())),
                        ])
                    })
                    .collect(),
            ),
        ),
        ("tags", Json::List(settings.tag_names().into_iter().map(Json::str).collect())),
    ])
}

/// What `--check` says about Project Settings: a file that can't be read or
/// has values that can't be used, and a start scene that isn't there.
pub fn check_settings(settings: Result<Settings, String>, db: &AssetDb, report: &mut Report) {
    let file = crate::settings::FILE;
    let settings = match settings {
        Ok(s) => s,
        Err(e) => return report.errors.push(Problem::new(file, e)),
    };
    for problem in settings.problems() {
        report.errors.push(Problem::new(file, problem));
    }
    let start = &settings.start_scene;
    if !start.is_empty() && !player::scene_paths(db).contains(start) {
        let message = format!("the start scene {start:?} isn't a scene in the project");
        report.errors.push(Problem::new(file, message));
    }
}

/// The project's `input.ron`: `None` if it has none, an error if it's wrong.
fn input_map(db: &AssetDb) -> Result<InputMap, String> {
    match db.bytes_at(INPUT_FILE) {
        Ok(bytes) => InputMap::parse(&String::from_utf8_lossy(&bytes)),
        Err(_) => Ok(InputMap::default()),
    }
}

/// Something `--check` found, and the asset it's in.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Problem {
    pub file: String,
    pub message: String,
}

impl Problem {
    fn new(file: impl Into<String>, message: impl Into<String>) -> Self {
        Problem { file: file.into(), message: message.into() }
    }

    fn json(&self) -> Json {
        Json::Map(vec![
            ("file", Json::str(self.file.as_str())),
            ("message", Json::str(self.message.as_str())),
        ])
    }
}

/// What `--check` found: errors stop the game from loading something;
/// warnings are probably mistakes.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Report {
    pub errors: Vec<Problem>,
    pub warnings: Vec<Problem>,
}

impl Report {
    pub fn json(&self) -> Json {
        Json::Map(vec![
            ("ok", Json::Bool(self.errors.is_empty())),
            ("errors", Json::List(self.errors.iter().map(Problem::json).collect())),
            ("warnings", Json::List(self.warnings.iter().map(Problem::json).collect())),
        ])
    }
}

/// `--check`: loads every scene and prefab as the game would, and looks for
/// references to assets that don't exist.
pub fn check(db: &AssetDb, scripts: &Scripts) -> Report {
    let mut report = Report::default();
    let registry = player::registry(scripts);
    let prefabs = Prefabs::new(registry.clone());

    match input_map(db) {
        Ok(map) => {
            for name in map.unknown_bindings() {
                let message = format!("unknown key, mouse or gamepad button {name:?}");
                report.warnings.push(Problem::new(INPUT_FILE, message));
            }
        }
        Err(e) => report.errors.push(Problem::new(INPUT_FILE, e)),
    }

    let mut scenes = 0;
    for asset in db.assets() {
        match asset.kind {
            AssetKind::Scene => {
                scenes += 1;
                let text = match db.load_path::<SceneAsset>(&asset.path) {
                    Ok(a) => a.text.clone(),
                    Err(e) => {
                        report.errors.push(Problem::new(&asset.path, e.to_string()));
                        continue;
                    }
                };
                let mut scene = match Scene::from_ron(&text, prefabs.registry()) {
                    Ok(s) => s,
                    Err(e) => {
                        report.errors.push(Problem::new(&asset.path, e.to_string()));
                        continue;
                    }
                };
                for e in prefab::expand_all(&mut scene, &prefabs.with(db)) {
                    report.errors.push(Problem::new(&asset.path, e));
                }
                if scene.count::<crate::Camera>() == 0 {
                    let message = "no Camera: the view stays at the world origin";
                    report.warnings.push(Problem::new(&asset.path, message));
                }
            }
            AssetKind::Prefab => {
                // A scene with one instance of it loads it the same way the
                // game does.
                let mut scene = Scene::new();
                let id = scene.spawn("probe");
                scene.insert(id, PrefabInstance::new(Handle::new(asset.guid)));
                for e in prefab::expand_all(&mut scene, &prefabs.with(db)) {
                    report.errors.push(Problem::new(&asset.path, e));
                }
            }
            AssetKind::Mesh => {
                // Imports the model (OBJ, glTF or FBX) as drawing would.
                if let Err(e) = db.load_path::<reign::assets::Mesh>(&asset.path) {
                    report.errors.push(Problem::new(&asset.path, e.to_string()));
                }
            }
            AssetKind::AnimatorController => {
                // Loading checks its states, transitions and parameters.
                if let Err(e) = db.load_path::<reign::assets::AnimatorController>(&asset.path) {
                    report.errors.push(Problem::new(&asset.path, e.to_string()));
                }
            }
            _ => {}
        }
    }
    if scenes == 0 {
        report.errors.push(Problem::new("scenes/", "the project has no scenes"));
    }

    for (path, guid) in db.missing_references() {
        let message = format!("refers to asset {guid}, which doesn't exist");
        report.errors.push(Problem::new(path, message));
    }
    report
}

/// An action held from tick `from` to tick `to`, both included, or mouse
/// motion each of those ticks when `look` is set (`button` is then unused).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Hold {
    pub button: Button,
    pub from: u64,
    pub to: u64,
    pub look: Option<(i32, i32)>,
}

/// Reads `--input`: actions separated by commas, each `Name` (held the
/// whole time), `Name@TICK` (pressed on that tick) or `Name@FROM-TO`.
/// `Right,Jump@30-45` runs right and holds Jump for ticks 30 to 45.
/// `Look:DX:DY` moves the mouse that much each tick (`Look:4:-2@0-60`).
pub fn parse_input(spec: &str, map: &InputMap) -> Result<Vec<Hold>, String> {
    let mut holds = Vec::new();
    for part in spec.split(',').map(str::trim).filter(|p| !p.is_empty()) {
        let (name, when) = match part.split_once('@') {
            Some((n, w)) => (n.trim(), Some(w.trim())),
            None => (part, None),
        };
        let look = match name.strip_prefix("Look:") {
            Some(d) => {
                let bad = || format!("{part:?}: mouse motion is Look:DX:DY, such as Look:4:-2");
                let (x, y) = d.split_once(':').ok_or_else(bad)?;
                Some((x.trim().parse().map_err(|_| bad())?, y.trim().parse().map_err(|_| bad())?))
            }
            None => None,
        };
        let index = if look.is_some() { Some(0) } else { map.index(name) };
        let Some(index) = index else {
            let known: Vec<&str> = map.actions.iter().map(|a| a.name.as_str()).collect();
            return Err(format!("no input action {name:?}: there's {}", known.join(", ")));
        };
        let tick = |s: &str| {
            s.trim().parse::<u64>().map_err(|_| format!("{part:?}: {s:?} isn't a tick number"))
        };
        let (from, to) = match when {
            None => (0, u64::MAX),
            Some(w) => match w.split_once('-') {
                Some((a, b)) => (tick(a)?, tick(b)?),
                None => (tick(w)?, tick(w)?),
            },
        };
        if to < from {
            return Err(format!("{part:?}: ends before it starts"));
        }
        holds.push(Hold { button: Button::ALL[index], from, to, look });
    }
    Ok(holds)
}

/// Where a `--click` points.
#[derive(Clone, Debug, PartialEq)]
pub enum ClickTarget {
    /// The middle of the UI element with this name, or `percent` of the
    /// way across it (a slider).
    Element { name: String, percent: Option<u16> },
    /// A point on the screen, in pixels from its top-left.
    Point(f32, f32),
}

/// The pointer's main button held on `target` from tick `from` to `to`, and
/// let go there the tick after: a click, or a drag along a slider.
#[derive(Clone, Debug, PartialEq)]
pub struct Click {
    pub target: ClickTarget,
    pub from: u64,
    pub to: u64,
}

/// Reads `--click`: clicks separated by commas, each `TARGET@TICK` (pressed
/// that tick, let go the next) or `TARGET@FROM-TO` (held, then let go).
/// `TARGET` is a UI element's name (`Play@60`), a name and how far across
/// it (`Volume:80%@100-110`), or a point on the screen in pixels
/// (`320:180@60`).
pub fn parse_clicks(spec: &str) -> Result<Vec<Click>, String> {
    let mut clicks = Vec::new();
    for part in spec.split(',').map(str::trim).filter(|p| !p.is_empty()) {
        let bad = || {
            format!(
                "{part:?}: a click is TARGET@TICK or TARGET@FROM-TO, such as Play@60 or 320:180@60"
            )
        };
        let (target, when) = part.split_once('@').ok_or_else(bad)?;
        let tick = |s: &str| s.trim().parse::<u64>().map_err(|_| bad());
        let (from, to) = match when.split_once('-') {
            Some((a, b)) => (tick(a)?, tick(b)?),
            None => (tick(when)?, tick(when)?),
        };
        if to < from {
            return Err(format!("{part:?}: ends before it starts"));
        }
        let target = match target.trim().split_once(':') {
            Some((a, b)) => match (a.trim().parse::<f32>(), b.trim().parse::<f32>()) {
                (Ok(x), Ok(y)) => ClickTarget::Point(x, y),
                _ => {
                    let percent =
                        b.trim().trim_end_matches('%').parse::<u16>().map_err(|_| bad())?;
                    ClickTarget::Element {
                        name: a.trim().to_owned(),
                        percent: Some(percent.min(100)),
                    }
                }
            },
            None => ClickTarget::Element { name: target.trim().to_owned(), percent: None },
        };
        clicks.push(Click { target, from, to });
    }
    Ok(clicks)
}

/// Where a click's target is on a screen `screen` big, if it's there.
fn click_point(scene: &Scene, screen: (u32, u32), target: &ClickTarget) -> Option<(f32, f32)> {
    let (name, percent) = match target {
        ClickTarget::Point(x, y) => return Some((*x, *y)),
        ClickTarget::Element { name, percent } => (name, percent),
    };
    let id = scene
        .walk()
        .into_iter()
        .find(|&id| scene.name(id) == Some(name.as_str()) && scene.is_active(id))?;
    let layout = crate::ui::layout::layout(
        scene,
        crate::ui::host::screen_fx(screen),
        &crate::ui::layout::font_cells,
    );
    let e = layout.get(id)?;
    let [x, y, w, h] = e.rect.to_f32();
    let across = percent.map_or(0.5, |p| f32::from(p) / 100.0);
    let (px, py) = (x + w * across, y + h * 0.5);
    if e.world {
        // A world canvas: back through the camera to the screen.
        let (vx, vy, vw, vh) = reign::render::integer_viewport(screen.0.max(1), screen.1.max(1));
        let ((ox, oy), zoom) = crate::view::camera_view(scene);
        let u = (px - ox) * zoom / reign::render::VIEW_WIDTH as f32;
        let v = (py - oy) * zoom / reign::render::VIEW_HEIGHT as f32;
        return Some((vx as f32 + u * vw as f32, vy as f32 + v * vh as f32));
    }
    Some((px, py))
}

/// What `--simulate` plays.
#[derive(Clone, Debug, Default)]
pub struct Simulation {
    /// The scene's asset path; `None` picks the start scene.
    pub scene: Option<String>,
    pub ticks: u64,
    pub input: Vec<Hold>,
    /// Also record the objects every this many ticks.
    pub every: Option<u64>,
    /// Only these objects, by name. Empty records all of them.
    pub watch: Vec<String>,
    /// Pointer clicks on the UI.
    pub clicks: Vec<Click>,
    /// The screen the UI is laid out on for the clicks, in pixels.
    pub screen: (u32, u32),
    /// The other seats' input, from seat 1 (see [`crate::seat`]). Empty
    /// plays one player.
    pub seats: Vec<Vec<Hold>>,
    /// Play the seats online instead: one world per seat, talking over an
    /// in-process network with this much lag (see [`crate::net`]).
    pub net: Option<NetTest>,
    /// Roll back this many ticks every tick and check the replay matches.
    pub sync_test: Option<usize>,
    /// Draw a frame every so many ticks into a folder, for a video.
    pub record: Option<Record>,
}

/// `--record`: frames of a `--simulate` run, as PNGs numbered from 0.
#[derive(Clone, Debug, PartialEq)]
pub struct Record {
    pub dir: PathBuf,
    /// A frame every this many ticks: 2 is 60 frames a second.
    pub every: u64,
    /// The first tick drawn: what comes before only sets the shot up.
    pub from: u64,
    pub size: (u32, u32),
    pub background: [u8; 3],
}

/// Draws a run's frames as it plays, on one renderer, with the effects on
/// the game's clock rather than the real one.
struct Recorder {
    record: Record,
    renderer: reign::render::Renderer,
    sprites: crate::view::Sprites,
    frames: u64,
}

impl Recorder {
    fn new(record: &Record) -> Result<Recorder, String> {
        use reign::render::wgpu::TextureFormat;
        let renderer = pollster::block_on(reign::render::Renderer::headless(
            record.size,
            TextureFormat::Rgba8UnormSrgb,
        ))
        .map_err(|e| format!("no GPU to draw with: {e}"))?;
        std::fs::create_dir_all(&record.dir)
            .map_err(|e| format!("{}: {e}", record.dir.display()))?;
        Ok(Recorder {
            record: record.clone(),
            renderer,
            sprites: crate::view::Sprites::default(),
            frames: 0,
        })
    }

    fn frame(&mut self, db: &AssetDb, world: &World, tick: u64) -> Result<(), String> {
        if tick < self.record.from || !(tick + 1).is_multiple_of(self.record.every.max(1)) {
            return Ok(());
        }
        let step = self.record.every.max(1) as f32 / TICKS_PER_SECOND as f32;
        let seconds = (tick + 1) as f32 / TICKS_PER_SECOND as f32;
        let background = crate::view::background(self.record.background);
        self.sprites.record_clock(seconds, step);
        self.sprites.note_scene(world.scenes_entered());
        self.sprites.draw_game(&mut self.renderer, &world.scene, Some(db), background);
        if self.sprites.lods_pending() {
            self.sprites.take_lods(&mut self.renderer, true);
            self.sprites.draw_game(&mut self.renderer, &world.scene, Some(db), background);
        }
        let mut pixels = self.renderer.read_offscreen().ok_or("the frame couldn't be read back")?;
        for alpha in pixels.iter_mut().skip(3).step_by(4) {
            *alpha = 255;
        }
        let path = self.record.dir.join(format!("frame_{:05}.png", self.frames));
        write_png(&path, self.record.size, &pixels)?;
        self.frames += 1;
        Ok(())
    }
}

/// The network `--net-test` plays over.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct NetTest {
    pub latency_ms: u64,
    pub jitter_ms: u64,
    pub loss_percent: u32,
}

/// `--seats`, `--seat-input`, `--net-test` and `--sync-test`, as typed.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Multi {
    pub seats: Option<usize>,
    /// `(seat, spec)` for each `--seat-input SEAT:SPEC`.
    pub seat_input: Vec<(usize, String)>,
    pub net: Option<NetTest>,
    pub sync_test: Option<usize>,
    /// Draw `--screenshot` as this seat's player sees it.
    pub view_seat: Option<u8>,
    /// `--record DIR` and `--record-every TICKS`.
    pub record: Option<(PathBuf, u64)>,
    /// `--record-from TICK`.
    pub record_from: u64,
}

impl NetTest {
    /// Reads `LATENCY[:JITTER[:LOSS]]`: milliseconds, milliseconds, percent.
    pub fn parse(spec: &str) -> Option<NetTest> {
        let mut parts = spec.split(':').map(|p| p.trim().parse::<u64>());
        let latency_ms = parts.next()?.ok()?;
        let jitter_ms = parts.next().transpose().ok()?.unwrap_or(0);
        let loss_percent = parts.next().transpose().ok()?.unwrap_or(0).min(100) as u32;
        Some(NetTest { latency_ms, jitter_ms, loss_percent })
    }
}

/// The input of `seat` on `tick` from its held actions.
fn held_frame(holds: &[Hold], tick: u64) -> InputFrame {
    let mut frame = InputFrame::default();
    let (mut dx, mut dy) = (0, 0);
    for hold in holds.iter().filter(|h| h.from <= tick && tick <= h.to) {
        match hold.look {
            Some((x, y)) => (dx, dy) = (dx + x, dy + y),
            None => frame.set(hold.button, true),
        }
    }
    frame.set_look(dx, dy);
    frame
}

/// Every object (or just the watched ones) as JSON: where it is in the
/// world, and its components' values.
fn snapshot(world: &mut World, watch: &[String]) -> Json {
    let mut objects = Vec::new();
    for id in world.scene.walk() {
        let Some(object) = world.scene.object(id) else { continue };
        if !watch.is_empty() && !watch.contains(&object.name) {
            continue;
        }
        let (name, tag, active) = (object.name.clone(), object.tag.clone(), object.active);
        let at = world.scene.world_position(id);
        let mut components = Vec::new();
        for component in world.scene.component_names(id) {
            if let Some(c) = world.scene.component_mut(id, component) {
                components.push((component, value(c)));
            }
        }
        let mut entry = vec![
            ("id", id_json(id)),
            ("name", Json::str(name)),
            ("x", Json::Number(at.x.to_string())),
            ("y", Json::Number(at.y.to_string())),
        ];
        if !tag.is_empty() {
            entry.push(("tag", Json::str(tag)));
        }
        if !active {
            entry.push(("active", Json::Bool(false)));
        }
        // In the world, like x and y; left out when it's neither turned
        // nor stretched.
        let t = world.scene.world_transform(id);
        if t.rotation != Fx::ZERO {
            entry.push(("rotation", Json::Number(t.rotation.to_string())));
        }
        if t.scale != FxVec2::ONE {
            let n = |v: Fx| Json::Number(v.to_string());
            entry.push(("scale", Json::List(vec![n(t.scale.x), n(t.scale.y)])));
        }
        if let Some(parent) = world.scene.parent(id) {
            entry.push(("parent", id_json(parent)));
        }
        let touching = world.touching(id);
        if !touching.is_empty() {
            entry.push(("touching", Json::List(touching.into_iter().map(id_json).collect())));
        }
        entry.push(("components", Json::Map(components)));
        objects.push(Json::Map(entry));
    }
    Json::Map(vec![("tick", Json::Int(world.tick().into())), ("objects", Json::List(objects))])
}

/// `--simulate`: plays `scene` for `sim.ticks` ticks, exactly as Play does,
/// and reports the objects at the end (and along the way, with `every`).
/// `state_hash` is the same for the same scene, code and input, every run.
pub fn simulate(
    db: &AssetDb,
    scene: Scene,
    scene_path: &str,
    scripts: &Scripts,
    sim: &Simulation,
) -> Json {
    simulate_world(db, scene, scene_path, scripts, sim).0
}

/// [`simulate`], also giving back the world as the last tick left it.
fn simulate_world(
    db: &AssetDb,
    scene: Scene,
    scene_path: &str,
    scripts: &Scripts,
    sim: &Simulation,
) -> (Json, World) {
    let registry = player::registry(scripts);
    let behaviours = player::behaviours(scripts);
    let schedule = schedule();
    let mut world = World::new(scene);
    let mut steps = Vec::new();
    let mut sounds = Vec::new();
    // A sound's path in assets/, or its GUID without the project's assets.
    let name =
        |guid: reign::assets::Guid| Json::str(db.path(guid).unwrap_or_else(|| guid.to_string()));
    let mut pointer = crate::ui::host::PointerHost::default();
    let mut ui_events = Vec::new();
    let mut scenes = Vec::new();
    let mut recorder = match &sim.record {
        Some(r) => match Recorder::new(r) {
            Ok(rec) => Some(rec),
            Err(e) => {
                log::error!("--record: {e}");
                None
            }
        },
        None => None,
    };
    let screen = if sim.screen.0 == 0 {
        (reign::render::VIEW_WIDTH, reign::render::VIEW_HEIGHT)
    } else {
        sim.screen
    };
    for tick in 0..sim.ticks {
        let mut frame = InputFrame::default();
        // The pointer: on a click's target from its first tick to the one
        // after its last, held down until then.
        let cells = &crate::ui::layout::font_cells;
        if let Some(click) = sim.clicks.iter().find(|c| c.from <= tick && tick <= c.to + 1) {
            let at = click_point(&world.scene, screen, &click.target);
            let down = tick <= click.to;
            frame.set_pointer(pointer.pointer(&world.scene, screen, at, down, cells));
        } else if !sim.clicks.is_empty() {
            frame.set_pointer(pointer.pointer(&world.scene, screen, None, false, cells));
        }
        let (mut dx, mut dy) = (0, 0);
        for hold in sim.input.iter().filter(|h| h.from <= tick && tick <= h.to) {
            match hold.look {
                Some((x, y)) => (dx, dy) = (dx + x, dy + y),
                None => frame.set(hold.button, true),
            }
        }
        frame.set_look(dx, dy);
        let mut frames = vec![frame];
        frames.extend(sim.seats.iter().map(|holds| held_frame(holds, tick)));
        let ticked =
            runtime::tick_seats(&mut world, &frames, &behaviours, &schedule, &registry, Some(db));
        for event in ticked {
            let mut entry = vec![("tick", Json::Int(tick.into()))];
            match event {
                Event::Sound { clip, pan, .. } => {
                    entry.push(("sound", name(clip)));
                    if pan != 0 {
                        entry.push(("pan", Json::Int(pan.into())));
                    }
                }
                Event::Sound3D { clip, at, .. } => {
                    entry.push(("sound", name(clip)));
                    let at = [at.x, at.y, at.z].map(|v| Json::Number(v.to_string()));
                    entry.push(("at", Json::List(at.to_vec())));
                }
                Event::Music { clip, .. } => entry.push(("music", name(clip))),
                Event::StopMusic => entry.push(("music", Json::Null)),
                Event::Volumes { master, music, effects } => entry.push((
                    "volumes",
                    Json::List([master, music, effects].map(|v| Json::Int(v.into())).to_vec()),
                )),
                Event::Quit => {
                    entry.push(("quit", Json::Bool(true)));
                    scenes.push(Json::Map(entry));
                    continue;
                }
                Event::SceneEntered { path, ui } => {
                    for (element, message, value) in ui {
                        ui_events.push(Json::Map(vec![
                            ("tick", Json::Int(tick.into())),
                            ("element", Json::str(element)),
                            ("message", Json::str(message)),
                            ("value", Json::Int(value.into())),
                        ]));
                    }
                    entry.push(("entered", Json::str(path)));
                    scenes.push(Json::Map(entry));
                    continue;
                }
            }
            sounds.push(Json::Map(entry));
        }
        for (from, message, value) in &world.ui().events {
            let element = world.scene.name(*from).unwrap_or("?");
            ui_events.push(Json::Map(vec![
                ("tick", Json::Int(tick.into())),
                ("element", Json::str(element)),
                ("message", Json::str(message)),
                ("value", Json::Int((*value).into())),
            ]));
        }
        if let Some(rec) = recorder.as_mut()
            && let Err(e) = rec.frame(db, &world, tick)
        {
            log::error!("--record: {e}");
            recorder = None;
        }
        if let Some(every) = sim.every.filter(|e| *e > 0)
            && (tick + 1) % every == 0
            && tick + 1 < sim.ticks
        {
            steps.push(snapshot(&mut world, &sim.watch));
        }
    }
    let mut hasher = DefaultHasher::new();
    world.hash(&mut hasher);
    let mut out = vec![
        ("scene", Json::str(scene_path)),
        ("ticks", Json::Int(sim.ticks.into())),
        ("seconds", Json::Number(format!("{:.3}", sim.ticks as f64 / TICKS_PER_SECOND as f64))),
        ("state_hash", Json::str(format!("{:016x}", hasher.finish()))),
    ];
    if !sounds.is_empty() {
        out.push(("sounds", Json::List(sounds)));
    }
    if !ui_events.is_empty() {
        out.push(("ui", Json::List(ui_events)));
    }
    if !scenes.is_empty() {
        out.push(("flow", Json::List(scenes)));
    }
    let showing: Vec<Json> = world
        .ui()
        .screens
        .iter()
        .filter_map(|(canvas, stack)| {
            let name = |id: &ObjectId| Json::str(world.scene.name(*id).unwrap_or("?"));
            Some(Json::Map(vec![
                ("canvas", name(canvas)),
                ("screen", name(stack.last()?)),
                ("back", Json::List(stack.iter().rev().skip(1).map(name).collect())),
            ]))
        })
        .collect();
    if !showing.is_empty() {
        out.push(("screens", Json::List(showing)));
    }
    if !steps.is_empty() {
        out.push(("steps", Json::List(steps)));
    }
    out.push(("end", snapshot(&mut world, &sim.watch)));
    (Json::Map(out), world)
}

/// Each seat's held actions, `seats` of them.
fn seat_holds(sim: &Simulation, seats: usize) -> Vec<Vec<Hold>> {
    let mut holds = vec![sim.input.clone()];
    holds.extend(sim.seats.iter().cloned());
    holds.resize(seats.max(holds.len()), Vec::new());
    holds
}

fn net_runner(db: &'static AssetDb, scripts: &Scripts) -> std::rc::Rc<crate::net::Runner> {
    std::rc::Rc::new(crate::net::Runner {
        behaviours: player::behaviours(scripts),
        schedule: schedule(),
        registry: player::registry(scripts),
        assets: Some(db),
    })
}

/// `--net-test`: every seat plays on its own world, as separate machines
/// would, over an in-process network with lag, in real time. Reports each
/// peer's rollbacks and desyncs (peers compare checksums every
/// [`reign::net::DESYNC_INTERVAL`] ticks), and the first peer's objects.
fn net_test(
    db: &'static AssetDb,
    scene: Scene,
    scene_path: &str,
    scripts: &Scripts,
    sim: &Simulation,
    test: NetTest,
) -> Result<(Json, World), String> {
    use reign::net::Seat;
    use reign::net::sim_net::{Conditions, SimNetwork};
    use std::time::{Duration, Instant};

    let seats = (1 + sim.seats.len()).max(2);
    let holds = seat_holds(sim, seats);
    let network = SimNetwork::new(
        Conditions {
            latency: Duration::from_millis(test.latency_ms),
            jitter: Duration::from_millis(test.jitter_ms),
            loss_percent: test.loss_percent,
        },
        1,
    );
    let mut peers = Vec::new();
    for me in 0..seats {
        let order: Vec<Seat> = (0..seats)
            .map(|s| if s == me { Seat::Local } else { Seat::Remote(SimNetwork::addr(s as u16)) })
            .collect();
        let session = reign::net::start::<crate::net::NetSim>(network.socket(me as u16), &order)
            .map_err(|e| e.to_string())?;
        let world = crate::net::NetSim::new(World::new(scene.clone()), net_runner(db, scripts));
        peers.push(crate::net::NetPlay::new(session, world, me));
    }
    let start = Instant::now();
    // Enough real time for the ticks, slow debug builds and connecting.
    let limit = Duration::from_secs_f64(sim.ticks as f64 / TICKS_PER_SECOND as f64 * 4.0 + 20.0);
    let mut clock = 0u64;
    let mut busy = Duration::ZERO;
    let mut timed_out = false;
    let mut events = Vec::new();
    loop {
        let due = (start.elapsed().as_secs_f64() * TICKS_PER_SECOND as f64) as u64;
        while clock < due {
            let began = Instant::now();
            for peer in &mut peers {
                let tick = peer.session.current_frame().max(0) as u64;
                let played = peer.tick(held_frame(&holds[peer.seat], tick));
                if peer.seat == 0 {
                    events.extend(played.into_iter().map(|e| (tick, e)));
                }
            }
            busy += began.elapsed();
            clock += 1;
            // Fallen far behind real time (a slow build): don't try to
            // catch up all at once.
            if due - clock > 60 {
                clock = due;
            }
        }
        let done = peers.iter().all(|p| p.session.confirmed_frame() >= sim.ticks as i32);
        if done {
            break;
        }
        if start.elapsed() > limit {
            timed_out = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(1));
    }
    let report = peers
        .iter()
        .map(|p| {
            let s = p.stats;
            let mut entry = vec![
                ("seat", Json::Int(p.seat as i128)),
                ("tick", Json::Int(p.session.current_frame().into())),
                ("confirmed", Json::Int(p.session.confirmed_frame().into())),
                ("rollbacks", Json::Int(s.rollbacks as i128)),
                ("simulated", Json::Int(s.simulated as i128)),
                ("waited", Json::Int(s.waited as i128)),
                ("desyncs", Json::Int(s.desyncs as i128)),
                ("ping_ms", Json::Int(s.ping_ms as i128)),
                (
                    "checksum",
                    Json::str(format!("{:016x}", reign::net::Simulation::checksum(&p.sim))),
                ),
            ];
            if let Some(at) = s.first_desync {
                entry.push(("first_desync", Json::Int(at as i128)));
            }
            Json::Map(entry)
        })
        .collect();
    let desynced = peers.iter().any(|p| p.stats.desyncs > 0);
    let connected = peers.iter().all(|p| p.stats.connected);
    let host_ticks = clock.max(1);
    let name =
        |guid: reign::assets::Guid| Json::str(db.path(guid).unwrap_or_else(|| guid.to_string()));
    let sounds: Vec<Json> = events
        .into_iter()
        .filter_map(|(tick, e)| match e {
            Event::Sound { clip, .. } | Event::Sound3D { clip, .. } => {
                Some(Json::Map(vec![("tick", Json::Int(tick as i128)), ("sound", name(clip))]))
            }
            Event::SceneEntered { path, .. } => Some(Json::Map(vec![
                ("tick", Json::Int(tick as i128)),
                ("entered", Json::str(path)),
            ])),
            _ => None,
        })
        .collect();
    let mut first = peers.swap_remove(0);
    let mut out = vec![
        ("scene", Json::str(scene_path)),
        ("ticks", Json::Int(sim.ticks as i128)),
        ("ok", Json::Bool(connected && !desynced && !timed_out)),
        ("connected", Json::Bool(connected)),
        ("desynced", Json::Bool(desynced)),
        ("timed_out", Json::Bool(timed_out)),
        (
            "network",
            Json::Map(vec![
                ("latency_ms", Json::Int(test.latency_ms as i128)),
                ("jitter_ms", Json::Int(test.jitter_ms as i128)),
                ("loss_percent", Json::Int(test.loss_percent.into())),
            ]),
        ),
        (
            "ms_per_tick_all_peers",
            Json::Number(format!("{:.3}", busy.as_secs_f64() * 1000.0 / host_ticks as f64)),
        ),
        ("peers", Json::List(report)),
    ];
    if !sounds.is_empty() {
        out.push(("seat0_events", Json::List(sounds)));
    }
    out.push(("end", snapshot(&mut first.sim.world, &sim.watch)));
    Ok((Json::Map(out), first.sim.world))
}

/// `--sync-test`: rolls back `distance` ticks every tick and plays them
/// again, failing on the first tick whose replay differs. Proves the world
/// survives rollback (everything it remembers is in its state).
fn sync_test(
    db: &'static AssetDb,
    scene: Scene,
    scene_path: &str,
    scripts: &Scripts,
    sim: &Simulation,
    distance: usize,
) -> Result<(Json, World), String> {
    let seats = 1 + sim.seats.len();
    let holds = seat_holds(sim, seats);
    let mut session = reign::net::sync_test::<crate::net::NetSim>(seats, distance.max(1))
        .map_err(|e| e.to_string())?;
    let mut world = crate::net::NetSim::new(World::new(scene), net_runner(db, scripts));
    let began = std::time::Instant::now();
    let mut mismatch = None;
    for tick in 0..sim.ticks {
        for (seat, holds) in holds.iter().enumerate() {
            session
                .add_local_input(seat, held_frame(holds, tick).pack())
                .map_err(|e| e.to_string())?;
        }
        match session.advance_frame() {
            Ok(requests) => {
                reign::net::fulfil(&mut world, requests);
            }
            Err(reign::net::GgrsError::MismatchedChecksum { current_frame, mismatched_frames }) => {
                mismatch = Some((current_frame, mismatched_frames));
                break;
            }
            Err(e) => return Err(e.to_string()),
        }
    }
    let mut out = vec![
        ("scene", Json::str(scene_path)),
        ("ticks", Json::Int(sim.ticks as i128)),
        ("seats", Json::Int(seats as i128)),
        ("check_distance", Json::Int(distance as i128)),
        ("ok", Json::Bool(mismatch.is_none())),
        (
            "ms_per_tick",
            Json::Number(format!(
                "{:.3}",
                began.elapsed().as_secs_f64() * 1000.0 / sim.ticks.max(1) as f64
            )),
        ),
    ];
    if let Some((at, frames)) = mismatch {
        out.push(("mismatch_at", Json::Int(at.into())));
        out.push((
            "mismatched_ticks",
            Json::List(frames.into_iter().map(|f| Json::Int(f.into())).collect()),
        ));
    }
    out.push(("end", snapshot(&mut world.world, &sim.watch)));
    Ok((Json::Map(out), world.world))
}

/// A frame to draw after `--simulate`: where to write it and how big.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Screenshot {
    pub path: PathBuf,
    /// Width and height in pixels; `None` is the game window's size from
    /// Project Settings.
    pub size: Option<(u32, u32)>,
}

/// How many frames `--bench` draws, and how big.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Bench {
    pub frames: u32,
    /// `None` is the game window's size from Project Settings.
    pub size: Option<(u32, u32)>,
}

/// Draws `scene` `frames` times (after a few to load its assets) and times
/// each: the CPU's part (gathering and recording the frame) and the whole
/// frame, waiting for the GPU to finish it.
pub fn run_bench(
    db: &AssetDb,
    scene: &Scene,
    background: [u8; 3],
    size: (u32, u32),
    frames: u32,
) -> Result<Json, String> {
    use reign::render::Renderer;
    use reign::render::wgpu::{PollType, TextureFormat};
    use std::time::Instant;
    let mut renderer = pollster::block_on(Renderer::headless(size, TextureFormat::Rgba8UnormSrgb))
        .map_err(|e| format!("no GPU to draw with: {e}"))?;
    let mut sprites = crate::view::Sprites::default();
    let clear = crate::view::background(background);
    let started = Instant::now();
    sprites.draw_game(&mut renderer, scene, Some(db), clear);
    let _ = renderer.device().poll(PollType::wait_indefinitely());
    let first = started.elapsed().as_secs_f64() * 1000.0;
    // Levels of detail are made on worker threads: wait for them all.
    let lods_started = Instant::now();
    sprites.take_lods(&mut renderer, true);
    let lod_build = lods_started.elapsed().as_secs_f64() * 1000.0;
    for _ in 0..3 {
        sprites.draw_game(&mut renderer, scene, Some(db), clear);
        let _ = renderer.device().poll(PollType::wait_indefinitely());
    }
    let (mut cpu, mut total) = (Vec::new(), Vec::new());
    for _ in 0..frames {
        let t0 = Instant::now();
        sprites.draw_game(&mut renderer, scene, Some(db), clear);
        let t1 = Instant::now();
        let _ = renderer.device().poll(PollType::wait_indefinitely());
        cpu.push((t1 - t0).as_secs_f64() * 1000.0);
        total.push(t0.elapsed().as_secs_f64() * 1000.0);
    }
    let (calls, instances) = renderer.mesh_stats();
    let s = renderer.frame_stats();
    let culled = renderer.gpu_culled_instances();
    // Then again with the camera sliding sideways a quarter unit a frame,
    // as when flying around: nothing cached by view holds.
    let mut moving = scene.clone();
    let camera = moving
        .iter::<crate::scene3d::Camera3D>()
        .min_by_key(|(id, c)| (std::cmp::Reverse(c.priority), *id))
        .map(|(id, _)| id);
    let (mut moving_cpu, mut moving_total) = (Vec::new(), Vec::new());
    if let Some(camera) = camera {
        for _ in 0..frames {
            if let Some(t) = moving.get_mut::<crate::scene3d::Transform3D>(camera) {
                t.position.x += reign::core::Fx::from_subpx(0, 64);
            }
            let t0 = Instant::now();
            sprites.draw_game(&mut renderer, &moving, Some(db), clear);
            let t1 = Instant::now();
            let _ = renderer.device().poll(PollType::wait_indefinitely());
            moving_cpu.push((t1 - t0).as_secs_f64() * 1000.0);
            moving_total.push(t0.elapsed().as_secs_f64() * 1000.0);
        }
    }
    let moving_stats = renderer.frame_stats();
    // GPU time by pass, over the still frame (timing slows the frame a
    // little, so it's measured after the rest): how much each pass added
    // to the frame, summed over passes of the same name.
    let mut passes: Vec<(String, Vec<f64>)> = Vec::new();
    let mut gpu_frame = Vec::new();
    if renderer.enable_gpu_timing() {
        for _ in 0..frames.min(30) {
            sprites.draw_game(&mut renderer, scene, Some(db), clear);
            let timings = renderer.gpu_timings();
            if let Some(end) = timings.iter().map(|t| t.end).reduce(f64::max) {
                gpu_frame.push(end);
            }
            let mut frame: Vec<(String, f64)> = Vec::new();
            for t in timings {
                match frame.iter_mut().find(|(l, _)| *l == t.label) {
                    Some((_, total)) => *total += t.added,
                    None => frame.push((t.label, t.added)),
                }
            }
            for (label, ms) in frame {
                match passes.iter_mut().find(|(l, _)| *l == label) {
                    Some((_, all)) => all.push(ms),
                    None => passes.push((label, vec![ms])),
                }
            }
        }
    }
    let gpu_passes = Json::List(
        passes
            .iter_mut()
            .map(|(label, all)| {
                all.sort_by(f64::total_cmp);
                let median = all[all.len() / 2];
                Json::Map(vec![
                    ("pass", Json::Str(label.clone())),
                    ("median_ms", Json::Number(format!("{median:.3}"))),
                ])
            })
            .collect(),
    );
    // The last moving frame, for comparing culling modes.
    if let Ok(path) = std::env::var("REIGN_BENCH_SHOT")
        && let Some(mut pixels) = renderer.read_offscreen()
    {
        for alpha in pixels.iter_mut().skip(3).step_by(4) {
            *alpha = 255;
        }
        write_png(Path::new(&path), size, &pixels)?;
    }
    let stat = |v: &mut Vec<f64>| {
        if v.is_empty() {
            return Json::Null;
        }
        v.sort_by(f64::total_cmp);
        let at = |q: f64| v[((v.len() - 1) as f64 * q).round() as usize];
        Json::Map(vec![
            ("median_ms", Json::Number(format!("{:.2}", at(0.5)))),
            ("p95_ms", Json::Number(format!("{:.2}", at(0.95)))),
            ("min_ms", Json::Number(format!("{:.2}", at(0.0)))),
        ])
    };
    Ok(Json::Map(vec![
        ("frames", Json::Int(frames.into())),
        ("width", Json::Int(size.0.into())),
        ("height", Json::Int(size.1.into())),
        ("first_frame_ms", Json::Number(format!("{first:.1}"))),
        ("lod_build_ms", Json::Number(format!("{lod_build:.1}"))),
        ("cpu", stat(&mut cpu)),
        ("frame", stat(&mut total)),
        ("moving_cpu", stat(&mut moving_cpu)),
        ("moving_frame", stat(&mut moving_total)),
        ("moving_shadow_maps_cached", Json::Int(moving_stats.shadow_maps_cached as i128)),
        ("mesh_batches", Json::Int(calls as i128)),
        ("mesh_instances", Json::Int(instances as i128)),
        ("draw_calls", Json::Int(s.draw_calls as i128)),
        ("shadow_draw_calls", Json::Int(s.shadow_draw_calls as i128)),
        ("instances_drawn", Json::Int(s.instances_drawn as i128)),
        ("shadow_instances_drawn", Json::Int(s.shadow_instances_drawn as i128)),
        ("gpu_culled_draws", Json::Int(s.gpu_draws as i128)),
        ("shadow_maps_cached", Json::Int(s.shadow_maps_cached as i128)),
        ("gpu_frame", stat(&mut gpu_frame)),
        ("gpu_ms_by_pass", gpu_passes),
        (
            "gpu_instances_by_view",
            Json::List(culled.iter().map(|&c| Json::Int(c as i128)).collect()),
        ),
    ]))
}

/// `WIDTHxHEIGHT`, such as `1280x720`, for `--size`.
pub fn parse_size(spec: &str) -> Option<(u32, u32)> {
    let (w, h) = spec.split_once(['x', 'X'])?;
    let (w, h) = (w.trim().parse::<u32>().ok()?, h.trim().parse::<u32>().ok()?);
    (1..=8192).contains(&w).then_some(())?;
    (1..=8192).contains(&h).then_some((w, h))
}

/// Draws `scene` on the GPU exactly as the game's window shows it, `size`
/// pixels over `background`, and returns its sRGB pixels (opaque, rows top
/// to bottom). 2D particles show as they are when the scene starts; 3D ones
/// are run `seconds` on first (at most ten), as long as the game ran.
pub fn render(
    db: &AssetDb,
    scene: &Scene,
    background: [u8; 3],
    size: (u32, u32),
    seconds: f32,
) -> Result<Vec<u8>, String> {
    use reign::render::Renderer;
    use reign::render::wgpu::TextureFormat;
    let mut renderer = pollster::block_on(Renderer::headless(size, TextureFormat::Rgba8UnormSrgb))
        .map_err(|e| format!("no GPU to draw with: {e}"))?;
    let mut sprites = crate::view::Sprites::default();
    sprites.prewarm_particles(scene, db, seconds);
    sprites.draw_game(&mut renderer, scene, Some(db), crate::view::background(background));
    if sprites.lods_pending() {
        // Draw again with every level of detail made.
        sprites.take_lods(&mut renderer, true);
        sprites.draw_game(&mut renderer, scene, Some(db), crate::view::background(background));
    }
    let mut pixels = renderer.read_offscreen().ok_or("the frame couldn't be read back")?;
    for alpha in pixels.iter_mut().skip(3).step_by(4) {
        *alpha = 255;
    }
    Ok(pixels)
}

/// Writes RGBA pixels as a PNG.
fn write_png(path: &Path, size: (u32, u32), rgba: &[u8]) -> Result<(), String> {
    let fail = |e: &dyn std::fmt::Display| format!("{}: {e}", path.display());
    if let Some(folder) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
        std::fs::create_dir_all(folder).map_err(|e| fail(&e))?;
    }
    let file = std::fs::File::create(path).map_err(|e| fail(&e))?;
    let mut encoder = png::Encoder::new(std::io::BufWriter::new(file), size.0, size.1);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    let mut writer = encoder.write_header().map_err(|e| fail(&e))?;
    writer.write_image_data(rgba).map_err(|e| fail(&e))?;
    writer.finish().map_err(|e| fail(&e))
}

/// Which headless command to run, from the command line.
pub enum Command {
    Check,
    Describe,
    /// Make a scene with a Main Camera at an asset path (a bare name goes
    /// in `scenes/`).
    NewScene {
        path: String,
    },
    Simulate {
        ticks: u64,
        scene: Option<String>,
        input: Option<String>,
        /// `--click`: pointer clicks on the UI.
        click: Option<String>,
        /// `--size`: the screen's size for clicks and screenshots.
        size: Option<(u32, u32)>,
        every: Option<u64>,
        watch: Vec<String>,
        screenshot: Option<Screenshot>,
        bench: Option<Bench>,
        /// More than one player, online or rollback tests.
        multi: Box<Multi>,
    },
    /// Type-checks the project's code.
    CheckCode,
    /// Edits a scene and saves it.
    Edit {
        scene: Option<String>,
        edits: Vec<crate::scene_edit::Edit>,
        dry_run: bool,
    },
}

/// Makes a scene with a Main Camera, as Scene > New Scene does. Returns its
/// asset path.
fn new_scene(db: &AssetDb, path: &str) -> Result<String, String> {
    let (folder, name) = path.rsplit_once('/').unwrap_or(("scenes", path));
    let path = reign::editor::new_scene_path(folder, name)?;
    let text = crate::editor::new_scene_text()?;
    db.create(&path, text.as_bytes()).map_err(|e| e.to_string())?;
    Ok(path)
}

/// `--check-code`: runs `cargo check` on the project's editor and reports
/// its errors and warnings with their places, and whether it compiled.
/// Cargo's other lines go to stderr as they come. A project without code
/// has nothing to compile and passes.
pub fn check_code(root: &Path) -> (Json, bool) {
    use reign_build::diagnostics::{Level, parse_short};
    use reign_build::progress::{Output, read_output};
    use reign_build::project;
    let fail = |message: String| {
        (Json::Map(vec![("ok", Json::Bool(false)), ("error", Json::Str(message))]), false)
    };
    if !project::has_code(root) {
        let report = Json::Map(vec![
            ("ok", Json::Bool(true)),
            ("compiled", Json::Bool(false)),
            ("note", Json::str("the project has no code: nothing to compile")),
        ]);
        return (report, true);
    }
    let Some(name) = project::read_crate_name(root) else {
        return fail("Cargo.toml has no package name".into());
    };
    let mut command = project::check_command(root, &name);
    command.stdout(std::process::Stdio::null()).stderr(std::process::Stdio::piped());
    let mut child = match command.spawn() {
        Ok(c) => c,
        Err(e) => return fail(format!("couldn't run cargo: {e}")),
    };
    let mut lines = Vec::new();
    if let Some(stderr) = child.stderr.take() {
        read_output(stderr, |output| {
            if let Output::Line(line) = output {
                eprintln!("{line}");
                lines.push(line);
            }
        });
    }
    let compiled = child.wait().is_ok_and(|status| status.success());
    let (mut errors, mut warnings) = (Vec::new(), Vec::new());
    for d in lines.iter().filter_map(|l| parse_short(l)) {
        let mut entry = vec![
            ("file", Json::str(d.file)),
            ("line", Json::Int(d.line.into())),
            ("column", Json::Int(d.column.into())),
        ];
        if !d.code.is_empty() {
            entry.push(("code", Json::str(d.code)));
        }
        entry.push(("message", Json::str(d.message)));
        match d.level {
            Level::Error => errors.push(Json::Map(entry)),
            Level::Warning => warnings.push(Json::Map(entry)),
        }
    }
    let unexplained = !compiled && errors.is_empty();
    let mut out = vec![
        ("ok", Json::Bool(compiled)),
        ("compiled", Json::Bool(compiled)),
        ("errors", Json::List(errors)),
        ("warnings", Json::List(warnings)),
    ];
    // Failed with nothing to point at (a bad Cargo.toml, no network): the
    // end of cargo's output says why.
    if unexplained {
        let tail = lines.len().saturating_sub(20);
        out.push(("log", Json::List(lines[tail..].iter().map(Json::str).collect())));
    }
    (Json::Map(out), compiled)
}

/// The scene a command works on: `wanted`, or the start scene.
fn pick_scene(db: &AssetDb, root: &Path, wanted: Option<String>) -> Result<String, String> {
    let start = Settings::read(root).start_scene;
    let choice = wanted.as_deref().or(Some(start.as_str()));
    let Some(path) = player::choose_scene(&player::scene_paths(db), choice) else {
        return Err("the project has no scenes".into());
    };
    match wanted.filter(|w| *w != path) {
        Some(wanted) => Err(format!("no scene {wanted:?}: try {path:?}")),
        None => Ok(path),
    }
}

/// `--spawn`, `--set` and `--remove`: applies `edits` to the scene at
/// `path` in order and saves it in the editor's form (prefab instances as
/// their prefab and overrides), unless `dry_run`. Any failed edit stops
/// everything before the file is touched.
pub fn edit_scene(
    db: &AssetDb,
    scripts: &Scripts,
    root: &Path,
    path: &str,
    edits: &[crate::scene_edit::Edit],
    dry_run: bool,
) -> Result<Json, String> {
    use crate::scene_edit::{Context, Edit, apply, object_of};
    let registry = player::registry(scripts);
    let mut scene = player::load_scene(db, &registry, path).map_err(|e| format!("{path}: {e}"))?;
    let settings = Settings::read(root);
    let cx = Context { registry: &registry, db: Some(db), layers: &settings.layers };
    let mut changes = Vec::new();
    for edit in edits {
        let said = apply(&mut scene, edit, &cx).map_err(|e| {
            let what = match edit {
                Edit::Spawn(name) => format!("--spawn {name}"),
                Edit::Set { target, value } => format!("--set {target}={value}"),
                Edit::Remove(target) => format!("--remove {target}"),
            };
            format!("{what}: {e} (nothing was saved)")
        })?;
        changes.push(Json::str(said));
    }
    let prefabs = Prefabs::new(registry.clone());
    let saved = prefab::saved_form(&scene, &prefabs.with(db))?;
    let text = saved.to_ron().map_err(|e| e.to_string())?;
    // What's written must load back.
    let mut again = Scene::from_ron(&text, prefabs.registry()).map_err(|e| e.to_string())?;
    if let Some(e) = prefab::expand_all(&mut again, &prefabs.with(db)).into_iter().next() {
        return Err(format!("the edited scene wouldn't load: {e} (nothing was saved)"));
    }
    if !dry_run {
        let guid = db.guid(path).ok_or_else(|| format!("no scene {path:?}"))?;
        db.write(guid, text.as_bytes()).map_err(|e| e.to_string())?;
    }
    let mut touched = Vec::new();
    for edit in edits {
        let target = match edit {
            Edit::Spawn(name) => name,
            Edit::Set { target, .. } => target,
            Edit::Remove(_) => continue,
        };
        if let Some(name) = object_of(&scene, target).and_then(|id| scene.name(id)) {
            let name = name.to_owned();
            if !touched.contains(&name) {
                touched.push(name);
            }
        }
    }
    let mut world = World::new(scene);
    let objects = if touched.is_empty() {
        Json::List(Vec::new())
    } else {
        match snapshot(&mut world, &touched) {
            Json::Map(mut fields) => fields.pop().map_or(Json::Null, |(_, v)| v),
            other => other,
        }
    };
    Ok(Json::Map(vec![
        ("ok", Json::Bool(true)),
        ("scene", Json::str(path)),
        ("saved", Json::Bool(!dry_run)),
        ("changes", Json::List(changes)),
        ("objects", objects),
    ]))
}

/// Runs a command on the project at `root` and prints its JSON. Returns the
/// process's exit code.
pub fn run(command: Command, db: &'static AssetDb, scripts: &Scripts, root: &Path) -> i32 {
    let title = crate::editor::Project { root: root.to_owned() }.title();
    let title = title.as_str();
    match command {
        Command::Check => {
            let mut report = check(db, scripts);
            let settings = Settings::load(root);
            if let Ok(settings) = &settings {
                check_tags(settings, db, scripts, &mut report);
            }
            check_settings(settings, db, &mut report);
            println!("{}", report.json().pretty());
            if report.errors.is_empty() { 0 } else { 1 }
        }
        Command::Describe => {
            println!("{}", describe(db, scripts, title, &Settings::read(root)).pretty());
            0
        }
        Command::NewScene { path } => match new_scene(db, &path) {
            Ok(created) => {
                let ok = Json::Map(vec![("ok", Json::Bool(true)), ("created", Json::Str(created))]);
                println!("{}", ok.pretty());
                0
            }
            Err(e) => {
                let error = Json::Map(vec![("ok", Json::Bool(false)), ("error", Json::Str(e))]);
                println!("{}", error.pretty());
                1
            }
        },
        Command::Simulate {
            ticks,
            scene,
            input,
            click,
            size,
            every,
            watch,
            screenshot,
            bench,
            multi,
        } => {
            let fail = |message: String| {
                let error =
                    Json::Map(vec![("ok", Json::Bool(false)), ("error", Json::Str(message))]);
                println!("{}", error.pretty());
                1
            };
            let map = match input_map(db) {
                Ok(m) => m,
                Err(e) => return fail(format!("{INPUT_FILE}: {e}")),
            };
            let holds = match parse_input(input.as_deref().unwrap_or(""), &map) {
                Ok(h) => h,
                Err(e) => return fail(e),
            };
            // No --scene: the start scene from Project Settings.
            let path = match pick_scene(db, root, scene) {
                Ok(p) => p,
                Err(e) => return fail(e),
            };
            let registry = player::registry(scripts);
            let loaded = match player::load_scene(db, &registry, &path) {
                Ok(s) => s,
                Err(e) => return fail(format!("{path}: {e}")),
            };
            let clicks = match parse_clicks(click.as_deref().unwrap_or("")) {
                Ok(c) => c,
                Err(e) => return fail(format!("--click: {e}")),
            };
            let settings = Settings::read(root);
            let screen = size.unwrap_or((settings.window.width, settings.window.height));
            let seat_count = multi
                .seats
                .unwrap_or(0)
                .max(1 + multi.seat_input.iter().map(|(s, _)| *s).max().unwrap_or(0));
            let mut seats = vec![Vec::new(); seat_count.saturating_sub(1)];
            for (seat, spec) in &multi.seat_input {
                if *seat == 0 {
                    return fail("--seat-input 0:... is --input".to_owned());
                }
                match parse_input(spec, &map) {
                    Ok(h) => seats[seat - 1].extend(h),
                    Err(e) => return fail(format!("--seat-input {seat}: {e}")),
                }
            }
            let sim = Simulation {
                scene: Some(path.clone()),
                ticks,
                input: holds,
                every,
                watch,
                clicks,
                screen,
                seats,
                net: multi.net,
                sync_test: multi.sync_test,
                record: multi.record.as_ref().map(|(dir, every)| Record {
                    dir: dir.clone(),
                    every: (*every).max(1),
                    from: multi.record_from,
                    size: size.unwrap_or((settings.window.width, settings.window.height)),
                    background: settings.background,
                }),
            };
            if let Some(seat) = multi.view_seat {
                crate::seat::set_local_seat(seat);
            }
            let ran = match (sim.net, sim.sync_test) {
                (Some(test), _) => net_test(db, loaded, &path, scripts, &sim, test),
                (None, Some(distance)) => sync_test(db, loaded, &path, scripts, &sim, distance),
                (None, None) => Ok(simulate_world(db, loaded, &path, scripts, &sim)),
            };
            let (mut report, world) = match ran {
                Ok(r) => r,
                Err(e) => return fail(e),
            };
            if let Some(shot) = screenshot {
                let settings = Settings::read(root);
                let size = shot.size.unwrap_or((settings.window.width, settings.window.height));
                // Alone, a second: enough for 3D particles to show.
                let seconds = if ticks == 0 { 1.0 } else { ticks as f32 / TICKS_PER_SECOND as f32 };
                let drawn = render(db, &world.scene, settings.background, size, seconds)
                    .and_then(|pixels| write_png(&shot.path, size, &pixels));
                if let Err(e) = drawn {
                    return fail(format!("--screenshot: {e}"));
                }
                if let Json::Map(fields) = &mut report {
                    let at = std::path::absolute(&shot.path).unwrap_or(shot.path);
                    fields.insert(
                        4,
                        (
                            "screenshot",
                            Json::Map(vec![
                                ("file", Json::str(at.to_string_lossy())),
                                ("width", Json::Int(size.0.into())),
                                ("height", Json::Int(size.1.into())),
                            ]),
                        ),
                    );
                }
            }
            if let Some(bench) = bench {
                let settings = Settings::read(root);
                let size = bench.size.unwrap_or((settings.window.width, settings.window.height));
                let measured =
                    match run_bench(db, &world.scene, settings.background, size, bench.frames) {
                        Ok(m) => m,
                        Err(e) => return fail(format!("--bench: {e}")),
                    };
                if let Json::Map(fields) = &mut report {
                    fields.insert(4, ("bench", measured));
                }
            }
            println!("{}", report.pretty());
            0
        }
        Command::CheckCode => {
            let (report, ok) = check_code(root);
            println!("{}", report.pretty());
            if ok { 0 } else { 1 }
        }
        Command::Edit { scene, edits, dry_run } => {
            let done = pick_scene(db, root, scene)
                .and_then(|path| edit_scene(db, scripts, root, &path, &edits, dry_run));
            match done {
                Ok(report) => {
                    println!("{}", report.pretty());
                    0
                }
                Err(e) => {
                    let error = Json::Map(vec![("ok", Json::Bool(false)), ("error", Json::Str(e))]);
                    println!("{}", error.pretty());
                    1
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::editor::Project;
    use std::fs::File;

    const SCENE: &str = r#"(
    version: 1,
    objects: [
        (id: (0, 0), name: "Main Camera", components: {"Camera": ()}),
        (id: (1, 0), name: "Box", components: {"BoxCollider": (size: (16, 16)), "Rigidbody": ()}),
        (
            id: (2, 0),
            name: "Floor",
            transform: (position: (x: "0", y: "100")),
            components: {"BoxCollider": (size: (200, 16))},
        ),
    ],
)"#;

    fn temp_project(name: &str, scene: &str) -> (Project, AssetDb) {
        let dir =
            std::env::temp_dir().join(format!("reign-headless-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let project = Project::open(dir).expect("project opens");
        std::fs::write(project.scenes().join("main.scene.ron"), scene).unwrap();
        let db = AssetDb::loose(project.assets()).expect("assets load");
        (project, db)
    }

    #[test]
    fn new_scenes_have_a_camera_and_never_overwrite() {
        let (_project, db) = temp_project("new-scene", SCENE);
        assert_eq!(new_scene(&db, "Level 2"), Ok("scenes/Level 2.scene.ron".into()));
        assert_eq!(new_scene(&db, "levels/boss.scene.ron"), Ok("levels/boss.scene.ron".into()));
        assert!(new_scene(&db, "Level 2").unwrap_err().contains("already exists"));
        assert!(new_scene(&db, "scenes/a?b").is_err());
        let registry = player::registry(&Scripts::none());
        let scene = player::load_scene(&db, &registry, "levels/boss.scene.ron").unwrap();
        let camera = scene.walk()[0];
        assert_eq!(scene.name(camera), Some("Main Camera"));
        assert!(scene.get::<crate::Camera>(camera).is_some());
    }

    #[test]
    fn check_warns_about_tags_the_project_doesnt_list() {
        let scene = r#"(version: 1, objects: [
            (id: (0, 0), name: "Main Camera", components: {"Camera": ()}),
            (id: (1, 0), name: "Hero", tag: "Player"),
            (id: (2, 0), name: "Bat", tag: "Enemmy"),
        ])"#;
        let (_project, db) = temp_project("tags", scene);
        let mut report = Report::default();
        check_tags(&Settings::default(), &db, &Scripts::none(), &mut report);
        assert!(report.errors.is_empty());
        let warnings: Vec<_> = report.warnings.iter().map(|w| w.message.as_str()).collect();
        assert_eq!(warnings.len(), 1, "{warnings:?}");
        assert!(warnings[0].starts_with("tag \"Enemmy\" isn't in the project's tags"));
        assert_eq!(report.warnings[0].file, "scenes/main.scene.ron");

        let out = describe(&db, &Scripts::none(), "Test", &Settings::default()).pretty();
        assert!(out.contains(r#""tags": ["Enemmy", "Player"]"#), "used: {out}");
        assert!(out.contains(r#""tags": ["Player", "Enemy"]"#), "listed: {out}");
    }

    #[test]
    fn json_escapes_strings_and_nests() {
        let doc = Json::Map(vec![
            ("name", Json::str("a \"b\"\n\\")),
            ("list", Json::List(vec![Json::Int(1), Json::Null, Json::Bool(true)])),
            ("empty", Json::Map(vec![])),
        ]);
        assert_eq!(
            doc.pretty(),
            "{\n  \"name\": \"a \\\"b\\\"\\n\\\\\",\n  \"list\": [1, null, true],\n  \"empty\": {}\n}"
        );
    }

    #[test]
    fn input_specs_name_actions_and_ticks() {
        let map = InputMap::default();
        let holds = parse_input("Right, Jump@30-45,Attack@7", &map).unwrap();
        assert_eq!(
            holds,
            vec![
                Hold { button: Button::Right, from: 0, to: u64::MAX, look: None },
                Hold { button: Button::Jump, from: 30, to: 45, look: None },
                Hold { button: Button::Attack, from: 7, to: 7, look: None },
            ]
        );
        assert_eq!(parse_input("", &map), Ok(vec![]));
        assert!(parse_input("Fly", &map).unwrap_err().contains("Jump"));
        assert!(parse_input("Jump@9-3", &map).is_err());
        assert!(parse_input("Jump@soon", &map).is_err());
    }

    #[test]
    fn check_passes_a_good_project_and_names_what_is_wrong() {
        let (project, db) = temp_project("check", SCENE);
        assert_eq!(check(&db, &Scripts::none()), Report::default());
        let _ = std::fs::remove_dir_all(&project.root);

        let broken =
            SCENE.replace("\"Rigidbody\": ()", "\"Jetpack\": ()").replace("Main Camera", "X");
        let broken = broken.replace("components: {\"Camera\": ()}", "");
        let (project, db) = temp_project("check-broken", &broken);
        let report = check(&db, &Scripts::none());
        assert_eq!(report.errors.len(), 1, "{report:?}");
        assert_eq!(report.errors[0].file, "scenes/main.scene.ron");
        assert!(report.errors[0].message.contains("Jetpack"), "{report:?}");
        assert!(report.json().pretty().contains("\"ok\": false"));
        let _ = std::fs::remove_dir_all(&project.root);
    }

    #[test]
    fn simulate_drops_the_box_onto_the_floor_the_same_way_every_time() {
        let (project, db) = temp_project("simulate", SCENE);
        let scripts = Scripts::none();
        let registry = player::registry(&scripts);
        let run = || {
            let scene = player::load_scene(&db, &registry, "scenes/main.scene.ron").unwrap();
            let sim = Simulation { ticks: 240, watch: vec!["Box".into()], ..Simulation::default() };
            simulate(&db, scene, "scenes/main.scene.ron", &scripts, &sim).pretty()
        };
        let out = run();
        // 16 px box centred on its position, on a floor whose top is at 92.
        assert!(out.contains("\"y\": 84"), "{out}");
        assert!(out.contains("\"grounded\": true"), "{out}");
        assert!(out.contains("\"touching\""), "{out}");
        assert!(!out.contains("\"Floor\""), "only the watched object: {out}");
        assert_eq!(out, run());
        let _ = std::fs::remove_dir_all(&project.root);
    }

    #[test]
    fn simulate_3d_bodies_settle_and_replay_with_identical_state_hashes() {
        let scene = r#"(version: 1, objects: [
            (id: (0, 0), name: "Floor", components: {
                "Transform3D": (position: (x: "0", y: "-0.5", z: "0")),
                "BoxCollider3D": (size: (x: "20", y: "1", z: "20")),
            }),
            (id: (1, 0), name: "Sphere", components: {
                "Transform3D": (position: (x: "-3", y: "4", z: "0")),
                "SphereCollider3D": (radius: "0.5"),
                "Rigidbody3D": (),
            }),
            (id: (2, 0), name: "Capsule", components: {
                "Transform3D": (position: (x: "0", y: "5", z: "0")),
                "CapsuleCollider3D": (radius: "0.5", height: "2"),
                "Rigidbody3D": (),
            }),
            (id: (3, 0), name: "Box", components: {
                "Transform3D": (position: (x: "3", y: "6", z: "0")),
                "BoxCollider3D": (size: (x: "1", y: "1", z: "1")),
                "Rigidbody3D": (),
            }),
        ])"#;
        let (project, db) = temp_project("simulate-3d", scene);
        let scripts = Scripts::none();
        let registry = player::registry(&scripts);
        let run = || {
            let scene = player::load_scene(&db, &registry, "scenes/main.scene.ron").unwrap();
            let sim = Simulation {
                ticks: 600,
                every: Some(120),
                watch: vec!["Sphere".into(), "Capsule".into(), "Box".into()],
                ..Simulation::default()
            };
            simulate(&db, scene, "scenes/main.scene.ron", &scripts, &sim)
        };
        fn field<'a>(json: &'a Json, name: &str) -> &'a Json {
            let Json::Map(fields) = json else { panic!("expected object, got {json:?}") };
            &fields.iter().find(|(key, _)| *key == name).unwrap().1
        }
        fn decimal(json: &Json) -> f32 {
            let Json::Str(value) = json else { panic!("expected fixed point, got {json:?}") };
            value.parse().unwrap()
        }
        let first = run();
        let second = run();
        assert_eq!(first, second, "the entire simulation output, including snapshots and hash");
        let Json::Str(hash) = field(&first, "state_hash") else { panic!("missing state hash") };
        assert_eq!(hash.len(), 16);
        assert!(hash.bytes().all(|b| b.is_ascii_hexdigit()));
        let end = field(&first, "end");
        assert_eq!(field(end, "tick"), &Json::Int(600));
        let Json::List(objects) = field(end, "objects") else { panic!("missing objects") };
        assert_eq!(objects.len(), 3, "the floor is not watched");
        for (name, x, y) in [("Sphere", -3.0, 0.5), ("Capsule", 0.0, 1.0), ("Box", 3.0, 0.5)] {
            let object = objects.iter().find(|o| field(o, "name") == &Json::str(name)).unwrap();
            let components = field(object, "components");
            let position = field(field(components, "Transform3D"), "position");
            assert!((decimal(field(position, "x")) - x).abs() < 0.02, "{object:?}");
            assert!((decimal(field(position, "y")) - y).abs() < 0.02, "{object:?}");
            assert!(decimal(field(position, "z")).abs() < 0.02, "{object:?}");
            let body = field(components, "Rigidbody3D");
            assert_eq!(field(body, "grounded"), &Json::Bool(true), "{object:?}");
            assert!(decimal(field(field(body, "velocity"), "y")).abs() < 0.1, "{object:?}");
            assert_eq!(
                field(object, "touching"),
                &Json::List(vec![Json::List(vec![Json::Int(0), Json::Int(0),])])
            );
        }
        let _ = std::fs::remove_dir_all(&project.root);
    }

    #[test]
    fn describe_lists_fields_with_defaults_and_hints() {
        let (project, db) = temp_project("describe", SCENE);
        let out = describe(&db, &Scripts::none(), "Test", &Settings::default()).pretty();
        for expected in [
            "\"name\": \"Rigidbody\"",
            "\"name\": \"Rigidbody3D\"",
            "\"name\": \"BoxCollider3D\"",
            "\"name\": \"SphereCollider3D\"",
            "\"name\": \"CapsuleCollider3D\"",
            "\"variants\": [\"Dynamic\", \"Kinematic\", \"Static\"]",
            "\"asset_kind\": \"Texture\"",
            "\"range\": [0, 31]",
            "\"name\": \"Jump\"",
            "\"scenes\": [\"scenes/main.scene.ron\"]",
        ] {
            assert!(out.contains(expected), "missing {expected}: {out}");
        }
        let _ = std::fs::remove_dir_all(&project.root);
    }

    #[test]
    fn sizes_parse_as_width_by_height() {
        assert_eq!(parse_size("1280x720"), Some((1280, 720)));
        assert_eq!(parse_size("64X36"), Some((64, 36)));
        for bad in ["", "1280", "0x720", "x", "99999x10", "-1x5"] {
            assert_eq!(parse_size(bad), None, "{bad:?}");
        }
    }

    const RED_CUBE: &str = r#"(
    version: 1,
    objects: [
        (id: (0, 0), name: "Eye", components: {
            "Transform3D": (position: (x: "0", y: "0", z: "4")),
            "Camera3D": (look_at: "Cube"),
        }),
        (id: (1, 0), name: "Cube", components: {
            "Transform3D": (position: (x: "0", y: "0", z: "0")),
            "MeshRenderer": (color: (r: 255, g: 0, b: 0, a: 255)),
        }),
    ],
)"#;

    #[test]
    fn screenshots_draw_the_scene_into_a_png() {
        use reign::render::Renderer;
        use reign::render::wgpu::TextureFormat;
        if let Err(e) =
            pollster::block_on(Renderer::headless((16, 16), TextureFormat::Rgba8UnormSrgb))
        {
            eprintln!("No GPU adapter available ({e}): skipping the screenshot test");
            return;
        }
        let (project, db) = temp_project("screenshot", RED_CUBE);
        let db: &'static AssetDb = Box::leak(Box::new(db));
        let path = project.root.join("shots").join("start.png");
        let command = Command::Simulate {
            ticks: 0,
            scene: None,
            input: None,
            click: None,
            size: None,
            every: None,
            watch: Vec::new(),
            screenshot: Some(Screenshot { path: path.clone(), size: Some((64, 36)) }),
            bench: None,
            multi: Box::default(),
        };
        assert_eq!(run(command, db, &Scripts::none(), &project.root), 0);

        let decoder = png::Decoder::new(std::io::BufReader::new(File::open(&path).unwrap()));
        let mut reader = decoder.read_info().unwrap();
        let mut rgba = vec![0; reader.output_buffer_size().unwrap()];
        let info = reader.next_frame(&mut rgba).unwrap();
        assert_eq!((info.width, info.height), (64, 36));
        let at = |x: usize, y: usize| &rgba[(y * 64 + x) * 4..][..4];
        let [r, g, b, a] = at(32, 18).try_into().unwrap();
        assert!(r > 100 && g < 60 && b < 60 && a == 255, "the cube is red: {:?}", at(32, 18));
        // A corner shows the background, not the cube.
        assert!(at(0, 0)[0] < 100 || at(0, 0)[2] > 60, "{:?}", at(0, 0));
        let _ = std::fs::remove_dir_all(&project.root);
    }

    #[test]
    fn edits_save_the_scene_only_when_every_one_works() {
        use crate::scene_edit::Edit;
        let (project, db) = temp_project("edit", SCENE);
        let file = project.scenes().join("main.scene.ron");
        let scripts = Scripts::none();
        let path = "scenes/main.scene.ron";
        let set = |arg: &str| Edit::set(arg).unwrap();

        // A dry run changes nothing on disk.
        let dry = edit_scene(&db, &scripts, &project.root, path, &[set("Box.z=4")], true).unwrap();
        assert!(dry.pretty().contains("\"saved\": false"));
        assert_eq!(std::fs::read_to_string(&file).unwrap(), SCENE);

        let edits = [
            Edit::Spawn("Coin".into()),
            set("Coin.position=(40, 20)"),
            set("Coin.BoxCollider.is_trigger=true"),
            set("Box.Rigidbody.gravity_scale=0.5"),
            Edit::Remove("Floor".into()),
        ];
        let out = edit_scene(&db, &scripts, &project.root, path, &edits, false).unwrap().pretty();
        assert!(out.contains("\"name\": \"Coin\""), "{out}");
        let text = std::fs::read_to_string(&file).unwrap();
        assert!(text.contains("\"Coin\"") && !text.contains("Floor"), "{text}");
        assert!(text.contains("gravity_scale: \"0.5\""), "{text}");
        assert!(text.contains("is_trigger: true"), "{text}");

        // One bad edit and nothing is written, not even the good ones.
        let bad = [set("Box.z=7"), set("Box.Rigidbody.gravity_scale=heavy")];
        let err = edit_scene(&db, &scripts, &project.root, path, &bad, false).unwrap_err();
        assert!(err.contains("isn't a number") && err.contains("nothing was saved"), "{err}");
        assert_eq!(std::fs::read_to_string(&file).unwrap(), text);
        let _ = std::fs::remove_dir_all(&project.root);
    }
}
