//! Reign Engine's editor around a project folder.
//!
//! ```text
//! reign-engine [PROJECT_DIR] [--scene FILE] [--play] [--exit-after SECONDS]
//! reign-engine [PROJECT_DIR] --export OUT_DIR
//! reign-engine [PROJECT_DIR] --check | --describe | --simulate TICKS | --screenshot FILE
//! ```
//!
//! A project is a folder with an `assets/` directory. Scenes live in
//! `assets/scenes/*.scene.ron`; the editor opens `assets/scenes/main.scene.ron`
//! (making an empty one if needed) unless `--scene` names another. Without
//! `PROJECT_DIR` it uses `~/ReignProjects/Default`. `--export` builds the
//! game into `OUT_DIR` as Scripts → Export Game does, with no window.
//! `--check`, `--describe`, `--simulate`, `--screenshot` and the scene edits
//! (`--spawn`, `--set`, `--remove`) also open no window and print JSON: see
//! [`headless`].
//!
//! A project with code is a Rust crate whose binary is its own editor: it
//! calls [`run`] with the [`Scripts`] that `reign_build` generates from
//! `src/components/`. Code in a component file starts with
//! `use reign_engine::prelude::*;`. Its second binary calls [`play`]: the
//! game without the editor, which Scripts → Export Game builds and ships.

// Lets the engine's own tests compile the component templates, which say
// `use reign_engine::prelude::*;` as a project's code does.
extern crate self as reign_engine;

mod animation3d;
mod audio;
pub mod audio3d;
pub mod clouds;
mod code;
mod components;
pub mod daynight;
pub mod decal;
pub mod display;
mod editor;
mod exe_icon;
mod export;
pub mod fog3d;
mod foliage;
pub mod foliage2d;
mod font;
mod gizmos;
pub mod headless;
pub mod icon;
pub mod input;
mod live;
mod lod;
pub mod navmesh;
pub mod net;
pub mod ocean;
pub mod ocean_spray;
mod particles;
mod particles3d;
pub mod physics;
pub mod physics3d;
mod player;
mod project_settings;
mod runtime;
pub mod scene3d;
pub mod scene_edit;
mod script3d;
pub mod seat;
mod settings;
mod starter;
pub mod terrain;
mod texture_cache;
mod tilemap_assets;
mod trail;
pub mod ui;
mod view;
pub mod wind;

use std::path::PathBuf;
use std::sync::OnceLock;
use std::time::Duration;

use reign::app::AppConfig;
use reign::assets::AssetDb;
use reign::editor::{EditorConfig, StartOptions, init_logger, run_editor_with};

pub use audio3d::{AudioListener3D, AudioSource3D, Rolloff};
pub use clouds::Clouds;
pub use components::{
    AmbientLight, Animator, AudioSource, Camera, Image, Light2D, NamedClip, ParticleSystem,
    SpriteRenderer, Text, TextAlign, TextEffect, TilemapRenderer, TrailPoint, TrailRenderer,
};
pub use daynight::DayNightCycle;
pub use decal::Decal3D;
pub use fog3d::{FogVolume3D, VolumetricQuality};
pub use foliage::Foliage;
pub use foliage2d::Foliage2D;
pub use navmesh::{NavAgent3D, NavMeshSurface, NavStatus};
pub use net::NetTransport;
pub use ocean::{Buoyancy3D, Ocean3D};
pub use ocean_spray::OceanSpray;
pub use particles3d::ParticleSystem3D;
pub use physics3d::{
    BoxCollider3D, CapsuleAxis, CapsuleCollider3D, Joint3D, JointKind, MoveResult3D, RaycastHit3D,
    Rigidbody3D, SphereCollider3D,
};
pub use physics3d::{CharacterController3D, PlayerController3D, PlayerMode};
pub use player::{GAME_FILE, GameInfo, PACK_FILE};
pub use runtime::{Ctx, CtxExt, Event, Message, Scripts, TICKS_PER_SECOND, World};
pub use scene3d::{
    Animator3D, Blended, Camera3D, DirectionalLight, Environment3D, Fade, FogKind, Light3D,
    LightKind, LodGroup, LodLevel, MeshRenderer, PostProcess, ReflectionProbe3D, Shape,
    Transform3D,
};
pub use terrain::Terrain3D;
pub use wind::{FoliageBender, SwayMask, SwayPreset, WindMode, WindSway, WindZone};

use editor::{Project, ReignEngine};

/// The project's assets, loaded once at startup.
pub(crate) static DB: OnceLock<AssetDb> = OnceLock::new();

/// Everything a component file needs: `use reign_engine::prelude::*;`.
pub mod prelude {
    pub use reign::assets::{
        AnimationClip, AnimatorController, AudioClip, Font, Handle, Material, Mesh, ParticleEffect,
        SpriteSheet, Texture, Tilemap,
    };
    pub use reign::behaviour::{Behaviour, Envelope, To};
    pub use reign::core::{Button, Fx, FxVec2, FxVec3};
    pub use reign::scene::{Component, Gizmos, ObjectId, Reflect, Rgba8, Scene, Transform};
    pub use serde::{Deserialize, Serialize};

    pub use crate::Decal3D;
    pub use crate::physics::{BodyType, BoxCollider, CircleCollider, Rigidbody, TilemapCollider};
    pub use crate::physics3d::{
        BoxCollider3D, CapsuleAxis, CapsuleCollider3D, Joint3D, JointKind, MoveResult3D,
        RaycastHit3D, Rigidbody3D, SphereCollider3D,
    };
    pub use crate::seat::{PlayerSeat, SeatShow, SeatView};
    pub use crate::ui::{
        ButtonAction, Canvas, ContentSizeFitter, FitMode, GridLayout, HorizontalLayout, Padding,
        RectTransform, RenderMode, ScaleMode, Tints, UiAlign, UiButton, UiImage, UiScreen,
        UiSlider, UiState, UiText, UiToggle, VerticalLayout,
    };
    pub use crate::{
        AmbientLight, Animator, AudioSource, Camera, Ctx, CtxExt, Image, Light2D, Message,
        NamedClip, ParticleSystem, SpriteRenderer, TICKS_PER_SECOND, Text, TextAlign, TextEffect,
        TilemapRenderer, TrailRenderer, World,
    };
    pub use crate::{
        Animator3D, Camera3D, DirectionalLight, Environment3D, FogKind, FogVolume3D, Foliage,
        Light3D, LightKind, LodGroup, LodLevel, MeshRenderer, ParticleSystem3D, PostProcess,
        ReflectionProbe3D, Shape, Terrain3D, Transform3D, VolumetricQuality,
    };
    pub use crate::{AudioListener3D, AudioSource3D, Rolloff};
    pub use crate::{Buoyancy3D, Ocean3D, OceanSpray};
    pub use crate::{CharacterController3D, PlayerController3D, PlayerMode};
    pub use crate::{
        Clouds, DayNightCycle, Foliage2D, FoliageBender, SwayPreset, WindMode, WindSway, WindZone,
    };
    pub use crate::{NavAgent3D, NavMeshSurface, NavStatus};
}

const USAGE: &str = "usage: reign-engine [PROJECT_DIR] [--scene FILE] [--play] [--fullscreen] [--exit-after SECONDS]
                                  [--profile FILE] [--ticks FROM-TO] [--input SPEC] [--no-vsync]
       reign-engine [PROJECT_DIR] --export OUT_DIR
       reign-engine [PROJECT_DIR] --check
       reign-engine [PROJECT_DIR] --describe
       reign-engine [PROJECT_DIR] --check-code
       reign-engine [PROJECT_DIR] --simulate TICKS [--scene ASSET_PATH] [--input SPEC] [--click SPEC] [--every TICKS]
                                  [--watch NAMES] [--screenshot FILE] [--size WIDTHxHEIGHT] [--bench FRAMES]
                                  [--seats N] [--seat-input SEAT:SPEC]... [--net-test MS[:JITTER[:LOSS]] | --sync-test TICKS] [--view-seat N]
                                  [--record DIR [--record-every TICKS] [--record-from TICK]]
       reign-engine [PROJECT_DIR] --bench FRAMES [--scene ASSET_PATH] [--size WIDTHxHEIGHT]
       reign-engine [PROJECT_DIR] --screenshot FILE [--scene ASSET_PATH] [--size WIDTHxHEIGHT]
       reign-engine [PROJECT_DIR] --new-scene ASSET_PATH
       reign-engine [PROJECT_DIR] [--scene ASSET_PATH] (--spawn NAME | --set TARGET=VALUE | --remove TARGET)... [--dry-run]
  --play      start in Play; --fullscreen with the Game view over the whole screen, as F11 does
  --profile   write where each frame's time went to FILE, as JSON: ticks, scripts, drawing, waiting,
              the editor and the GPU's passes (with --play, or on the game itself)
  --ticks     play the first FROM ticks at once, then quit after tick TO; --input works here too
  --no-vsync  don't wait for the display, to see what a frame costs
  --check     load every scene and prefab; print problems as JSON (exit 1 on errors)
  --check-code compile the project's code (cargo check); print errors and warnings with file and
              line as JSON (exit 1 if it doesn't compile)
  --describe  print components, fields, input actions, scenes and assets as JSON
  --simulate  play a scene for TICKS ticks (120 a second) with no window; print the objects as JSON
  --input     held actions: Name, Name@TICK or Name@FROM-TO, comma separated (Right,Jump@30-45);
              Up/Down/Left/Right move the UI's selection, a canvas's submit action (Jump) presses it
  --click     pointer clicks on the UI: TARGET@TICK or TARGET@FROM-TO, comma separated; TARGET is
              an element's name (Play), a name and how far across it (Volume:80%) or a screen
              point in pixels (320:180), on a screen --size big (Play@60,Volume:80%@90-100)
  --seats     play N players (seats 0 to N-1; see PlayerSeat): --input is seat 0's
  --seat-input another seat's held actions, as --input (1:Right,Fire@30); implies --seats
  --net-test  play every seat on its own world over a simulated network with this much latency
              (ms), jitter (ms) and packet loss (%), with rollback, in real time; report rollbacks
              and desyncs
  --sync-test roll back TICKS ticks every tick and replay them; fail where a replay differs
  --view-seat draw --screenshot (and --record) as that seat's player sees it (default 0)
  --record    draw a frame every --record-every ticks (default 2: 60 a second) into a folder, as
              frame_00000.png on, at --size, starting at --record-from's tick; the sounds in the
              JSON line up by tick
  --every     also print the objects every that many ticks
  --watch     only these objects, by name, comma separated
  --screenshot draw the last tick (or, without --simulate, the scene as it starts) into a PNG,
              as the game's window shows it
  --size      the screenshot's (and --click's screen's) size in pixels (default: the game window's,
              from Project Settings); without a command, the editor window's
  --bench     draw the last tick FRAMES times on the GPU; print frame times and draw-call counts
  --spawn     add an object called NAME to the scene
  --set       set a field: Object.Component.field=value, or Object.position / name / tag / active /
              parent; adds the component if it's missing (Player.Rigidbody.gravity_scale=2)
  --remove    remove an object (and its children) or one of its components (Enemy.Rigidbody)
  --dry-run   apply the edits and print the result without saving
  --new-scene make a scene with a Main Camera, like Scene > New Scene (scenes/level2.scene.ron;
              a bare name goes in scenes/)";

fn default_project() -> PathBuf {
    reign_build::ide::home().join("ReignProjects").join("Default")
}

/// Runs the editor with a project's code (or [`Scripts::none`]), reading
/// the project and options from the command line.
pub fn run(scripts: Scripts) {
    init_logger();

    let mut project_dir = None;
    let mut scene = None;
    let mut start_playing = false;
    let mut fullscreen = false;
    let mut live = live::Live::default();
    let mut exit_after = None;
    let mut export_to = None;
    let mut headless = None;
    let (mut sim_input, mut sim_every, mut sim_watch) = (None, None, Vec::new());
    let mut sim_click = None;
    let (mut screenshot, mut shot_size) = (None, None);
    let mut bench: Option<u32> = None;
    let mut multi = headless::Multi::default();
    let (mut edits, mut dry_run) = (Vec::new(), false);
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        if let Some(taken) = live.flag(&arg, || args.next()) {
            if let Err(e) = taken {
                eprintln!("{e}\n{USAGE}");
                std::process::exit(2);
            }
            continue;
        }
        match arg.as_str() {
            "--fullscreen" => fullscreen = true,
            "--play" => start_playing = true,
            "--scene" => {
                let Some(path) = args.next() else {
                    eprintln!("--scene needs a file\n{USAGE}");
                    std::process::exit(2);
                };
                scene = Some(PathBuf::from(path));
            }
            "--export" => {
                let Some(path) = args.next() else {
                    eprintln!("--export needs an output folder\n{USAGE}");
                    std::process::exit(2);
                };
                export_to = Some(PathBuf::from(path));
            }
            "--exit-after" => {
                let secs = args.next().and_then(|s| s.parse::<f64>().ok());
                let Some(secs) = secs else {
                    eprintln!("--exit-after needs a number of seconds\n{USAGE}");
                    std::process::exit(2);
                };
                exit_after = Some(Duration::from_secs_f64(secs));
            }
            "--check" => headless = Some(Headless::Check),
            "--check-code" => headless = Some(Headless::CheckCode),
            "--new-scene" => {
                let Some(path) = args.next() else {
                    eprintln!(
                        "--new-scene needs a scene path, like scenes/level2.scene.ron\n{USAGE}"
                    );
                    std::process::exit(2);
                };
                headless = Some(Headless::NewScene(PathBuf::from(path)));
            }
            "--describe" => headless = Some(Headless::Describe),
            "--simulate" => {
                let Some(ticks) = args.next().and_then(|s| s.parse::<u64>().ok()) else {
                    eprintln!("--simulate needs a number of ticks (120 a second)\n{USAGE}");
                    std::process::exit(2);
                };
                headless = Some(Headless::Simulate(ticks));
            }
            "--input" => {
                let Some(spec) = args.next() else {
                    eprintln!("--input needs actions, such as Right,Jump@30-45\n{USAGE}");
                    std::process::exit(2);
                };
                sim_input = Some(spec);
            }
            "--click" => {
                let Some(spec) = args.next() else {
                    eprintln!("--click needs clicks, such as Play@60 or 320:180@60\n{USAGE}");
                    std::process::exit(2);
                };
                sim_click = Some(spec);
            }
            "--every" => {
                let Some(ticks) = args.next().and_then(|s| s.parse::<u64>().ok()) else {
                    eprintln!("--every needs a number of ticks\n{USAGE}");
                    std::process::exit(2);
                };
                sim_every = Some(ticks);
            }
            "--watch" => {
                let Some(names) = args.next() else {
                    eprintln!("--watch needs object names, comma separated\n{USAGE}");
                    std::process::exit(2);
                };
                sim_watch = names.split(',').map(|n| n.trim().to_owned()).collect();
            }
            "--spawn" | "--set" | "--remove" => {
                let Some(value) = args.next() else {
                    eprintln!("{arg} needs a value\n{USAGE}");
                    std::process::exit(2);
                };
                edits.push(match arg.as_str() {
                    "--spawn" => scene_edit::Edit::Spawn(value),
                    "--remove" => scene_edit::Edit::Remove(value),
                    _ => match scene_edit::Edit::set(&value) {
                        Ok(edit) => edit,
                        Err(e) => {
                            eprintln!("{e}\n{USAGE}");
                            std::process::exit(2);
                        }
                    },
                });
            }
            "--seats" => {
                let Some(n) = args.next().and_then(|s| s.parse::<usize>().ok()) else {
                    eprintln!("--seats needs a number of players\n{USAGE}");
                    std::process::exit(2);
                };
                multi.seats = Some(n.max(1));
            }
            "--seat-input" => {
                let parsed = args.next().and_then(|v| {
                    let (seat, spec) = v.split_once(':')?;
                    Some((seat.trim().parse::<usize>().ok()?, spec.to_owned()))
                });
                let Some(seat_input) = parsed else {
                    eprintln!("--seat-input needs SEAT:ACTIONS, such as 1:Right,Jump@30\n{USAGE}");
                    std::process::exit(2);
                };
                multi.seat_input.push(seat_input);
            }
            "--net-test" => {
                let Some(test) = args.next().as_deref().and_then(headless::NetTest::parse) else {
                    eprintln!("--net-test needs LATENCY_MS[:JITTER_MS[:LOSS_PERCENT]]\n{USAGE}");
                    std::process::exit(2);
                };
                multi.net = Some(test);
            }
            "--record" => {
                let Some(dir) = args.next() else {
                    eprintln!(
                        "--record needs a folder for the frames
{USAGE}"
                    );
                    std::process::exit(2);
                };
                let every = multi.record.as_ref().map_or(2, |r| r.1);
                multi.record = Some((PathBuf::from(dir), every));
            }
            "--record-every" => {
                let Some(n) = args.next().and_then(|s| s.parse::<u64>().ok()) else {
                    eprintln!(
                        "--record-every needs a number of ticks
{USAGE}"
                    );
                    std::process::exit(2);
                };
                let dir = multi.record.take().map(|r| r.0).unwrap_or_default();
                multi.record = Some((dir, n.max(1)));
            }
            "--record-from" => {
                let Some(n) = args.next().and_then(|s| s.parse::<u64>().ok()) else {
                    eprintln!(
                        "--record-from needs a tick
{USAGE}"
                    );
                    std::process::exit(2);
                };
                multi.record_from = n;
            }
            "--view-seat" => {
                let Some(n) = args.next().and_then(|s| s.parse::<u8>().ok()) else {
                    eprintln!(
                        "--view-seat needs a seat number
{USAGE}"
                    );
                    std::process::exit(2);
                };
                multi.view_seat = Some(n);
            }
            "--sync-test" => {
                let Some(n) = args.next().and_then(|s| s.parse::<usize>().ok()) else {
                    eprintln!("--sync-test needs how many ticks to roll back\n{USAGE}");
                    std::process::exit(2);
                };
                multi.sync_test = Some(n);
            }
            "--dry-run" => dry_run = true,
            "--screenshot" => {
                let Some(path) = args.next() else {
                    eprintln!("--screenshot needs a PNG file to write\n{USAGE}");
                    std::process::exit(2);
                };
                screenshot = Some(PathBuf::from(path));
            }
            "--bench" => {
                let Some(frames) = args.next().and_then(|s| s.parse::<u32>().ok()) else {
                    eprintln!("--bench needs a number of frames\n{USAGE}");
                    std::process::exit(2);
                };
                bench = Some(frames.max(1));
            }
            "--size" => {
                let Some(size) = args.next().as_deref().and_then(headless::parse_size) else {
                    eprintln!("--size needs WIDTHxHEIGHT in pixels, such as 1280x720\n{USAGE}");
                    std::process::exit(2);
                };
                shot_size = Some(size);
            }
            "-h" | "--help" => {
                println!("Reign Engine {}\n{USAGE}", env!("CARGO_PKG_VERSION"));
                return;
            }
            // macOS passes this when an app is launched from Finder.
            s if s.starts_with("-psn_") => {}
            s if s.starts_with('-') => {
                eprintln!("unknown flag {s}\n{USAGE}");
                std::process::exit(2);
            }
            _ => project_dir = Some(PathBuf::from(arg)),
        }
    }

    let project = match Project::open(project_dir.unwrap_or_else(default_project)) {
        Ok(p) => p,
        Err(e) => {
            eprintln!("can't open the project: {e}");
            std::process::exit(1);
        }
    };
    let code = match scripts.project {
        Some(name) => format!(" with {name}'s code"),
        None => String::new(),
    };
    log::info!(
        "Reign Engine {}: project {}{code}",
        env!("CARGO_PKG_VERSION"),
        project.root.display()
    );

    if let Some(out_dir) = export_to {
        // Opening the assets writes any missing .meta, as the editor would.
        if let Err(e) = AssetDb::loose(project.assets()) {
            log::error!("can't read the project's assets: {e}");
            std::process::exit(1);
        }
        match export::export_project(&project.root, &project.title(), &out_dir) {
            Ok(path) => log::info!("exported the game: {}", path.display()),
            Err(e) => {
                log::error!("couldn't export the game: {e}");
                std::process::exit(1);
            }
        }
        return;
    }

    if !edits.is_empty() {
        if headless.is_some() || screenshot.is_some() {
            eprintln!(
                "--spawn, --set and --remove go on their own: run the other command after\n{USAGE}"
            );
            std::process::exit(2);
        }
        headless = Some(Headless::Edit(std::mem::take(&mut edits)));
    }
    // A screenshot alone draws the scene as it starts.
    if (screenshot.is_some() || bench.is_some()) && headless.is_none() {
        headless = Some(Headless::Simulate(0));
    }
    if let Some(command) = headless {
        let db = match AssetDb::loose(project.assets()) {
            Ok(db) => DB.get_or_init(|| db),
            Err(e) => {
                log::error!("can't read the project's assets: {e}");
                std::process::exit(1);
            }
        };
        let command = match command {
            Headless::Check => headless::Command::Check,
            Headless::CheckCode => headless::Command::CheckCode,
            Headless::Describe => headless::Command::Describe,
            Headless::NewScene(path) => {
                headless::Command::NewScene { path: asset_path(&project, &path) }
            }
            Headless::Edit(edits) => headless::Command::Edit {
                scene: scene.map(|s| asset_path(&project, &s)),
                edits,
                dry_run,
            },
            Headless::Simulate(ticks) => headless::Command::Simulate {
                ticks,
                // An asset path (scenes/x.scene.ron), or a file under assets/.
                scene: scene.map(|s| asset_path(&project, &s)),
                input: sim_input,
                click: sim_click,
                size: shot_size,
                every: sim_every,
                watch: sim_watch,
                screenshot: screenshot.map(|path| headless::Screenshot { path, size: shot_size }),
                bench: bench.map(|frames| headless::Bench { frames, size: shot_size }),
                multi: Box::new(multi),
            },
        };
        std::process::exit(headless::run(command, db, &scripts, &project.root));
    }

    match AssetDb::loose(project.assets()) {
        Ok(db) => {
            let db = DB.get_or_init(|| db);
            if let Err(e) = db.watch() {
                log::warn!("hot reload is off: {e}");
            }
        }
        Err(e) => log::error!("can't read the project's assets: {e}"),
    }

    let mut config = EditorConfig::default();
    config.app = AppConfig {
        title: project_settings::editor_title(&project.title()),
        icon: Some(icon::window_icon(&icon::project_icon(&project.root))),
        exit_after,
        ..config.app
    };
    config.start_playing = start_playing;
    config.app.fullscreen = fullscreen;
    if let Some(size) = shot_size {
        config.app.size = size;
    }
    let options = StartOptions { game_fullscreen: fullscreen, no_vsync: live.no_vsync };
    live.input = sim_input;
    if let Err(e) = live.begin(DB.get()) {
        eprintln!("{e}\n{USAGE}");
        std::process::exit(2);
    }
    run_editor_with(config, options, move |_ctx| ReignEngine::new(project, scripts, scene));
}

/// A headless command named on the command line.
enum Headless {
    Check,
    CheckCode,
    Describe,
    Simulate(u64),
    NewScene(PathBuf),
    Edit(Vec<scene_edit::Edit>),
}

/// `--scene` as an asset path: a file under the project's `assets/` loses
/// that prefix; anything else is taken as an asset path already.
fn asset_path(project: &Project, scene: &std::path::Path) -> String {
    let full = std::path::absolute(scene).unwrap_or_else(|_| scene.to_owned());
    let assets = std::path::absolute(project.assets()).unwrap_or_else(|_| project.assets());
    let relative = full.strip_prefix(&assets).unwrap_or(scene);
    relative.to_string_lossy().replace('\\', "/")
}

/// Plays the game with a project's code, no editor: the start scene, the
/// same simulation and drawing as the editor's Play mode.
///
/// ```text
/// <game> [PROJECT_DIR] [--scene PATH] [--fullscreen] [--exit-after SECONDS]
/// ```
///
/// Assets come from [`PACK_FILE`] beside the executable (or in a macOS
/// app's `Contents/Resources`), as Export Game lays them out. Without one
/// they come from a project's loose `assets/`: `PROJECT_DIR`, else the
/// project the executable was built in, else the current folder. The start
/// scene is `--scene`, else the one [`GAME_FILE`] names, else
/// `scenes/main.scene.ron`, else the first scene. F11 toggles fullscreen.
pub fn play(scripts: Scripts) {
    player::run(scripts);
}

#[cfg(test)]
mod export_tests;
#[cfg(test)]
mod feature_tests;
#[cfg(test)]
mod hitstop_tests;
#[cfg(test)]
mod lighting_tests;
#[cfg(test)]
mod tests;

#[cfg(test)]
mod physics3d_integration_tests;

#[cfg(test)]
mod navmesh_tests;

#[cfg(test)]
mod joints3d_tests;
