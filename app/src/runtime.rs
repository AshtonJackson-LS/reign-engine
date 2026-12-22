//! What runs in Play: the [`World`] (scene, input, random numbers), each
//! project's Behaviours on the fixed schedule, physics, and the keyboard.

use reign::app::winit::event::{ElementState, MouseButton, WindowEvent};
use reign::app::winit::keyboard::{KeyCode, PhysicalKey};
use std::sync::Arc;

use reign::assets::prefab::{self, PrefabLookup};
use reign::assets::{AssetDb, AssetKind, Guid, Handle, Prefabs};
use reign::behaviour::{
    Behaviour, BehaviourState, Behaviours, Flow, Game, Schedule, Stage, System,
};
use reign::core::{Button, Fx, FxVec2, FxVec3, InputBuffer, InputFrame, Rng};
use reign::scene::{Component, ComponentRegistry, ObjectId, Rgba8, Scene};

use crate::components::{Animator, AudioSource, ParticleSystem, Text, TrailRenderer};
use crate::{components, physics, script3d};

/// Fixed ticks per second: divide a per-second speed by this for one tick.
pub const TICKS_PER_SECOND: i32 = reign::core::TICK_HZ as i32;

/// A project's code, as the editor sees it. Generated for each project by
/// `reign_build`; [`Scripts::none`] for a project without code.
#[derive(Clone, Copy)]
pub struct Scripts {
    /// The project crate this editor was built for, if any.
    pub project: Option<&'static str>,
    /// Registers the project's components.
    pub register: fn(&mut ComponentRegistry),
    /// Registers the project's Behaviours.
    pub behaviours: fn(&mut Behaviours<World>),
    /// How an online game reaches peers that aren't UDP addresses: the
    /// project's [`crate::NetTransport`], if it has one.
    pub transport: Option<crate::net::Connect>,
}

impl Scripts {
    pub const fn none() -> Self {
        Scripts { project: None, register: |_| {}, behaviours: |_| {}, transport: None }
    }
}

/// What a Behaviour's `on_message` receives (as `msg.body`): a message
/// another Behaviour sent with [`Ctx::send`] or [`Ctx::broadcast`], or a
/// physics event about something this object touched.
///
/// ```ignore
/// fn on_message(ctx: &mut Ctx, me: ObjectId, msg: &Envelope<Message>) {
///     if let Some(other) = msg.body.trigger_enter() {
///         // `other` walked into this object's trigger.
///     }
/// }
/// ```
///
/// [`Ctx::send`]: reign::behaviour::Ctx::send
/// [`Ctx::broadcast`]: reign::behaviour::Ctx::broadcast
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Message {
    /// Sent by a Behaviour: a name, and a number for whatever it needs.
    Custom { name: String, value: i64 },
    /// This object's collider started touching `other`'s.
    CollisionEnter(ObjectId),
    /// This object's collider stopped touching `other`'s.
    CollisionExit(ObjectId),
    /// `other` started overlapping this object, and one of them is a trigger.
    TriggerEnter(ObjectId),
    /// `other` stopped overlapping this object, and one of them is a trigger.
    TriggerExit(ObjectId),
}

impl Message {
    /// A named message with no number.
    pub fn new(name: impl Into<String>) -> Self {
        Message::Custom { name: name.into(), value: 0 }
    }

    /// A named message carrying a number.
    pub fn with(name: impl Into<String>, value: i64) -> Self {
        Message::Custom { name: name.into(), value }
    }

    /// Whether it's the custom message called `name`.
    pub fn is(&self, name: &str) -> bool {
        matches!(self, Message::Custom { name: n, .. } if n == name)
    }

    /// The number a custom message carries.
    pub fn value(&self) -> Option<i64> {
        match self {
            Message::Custom { value, .. } => Some(*value),
            _ => None,
        }
    }

    /// What started touching this object, if that's what this is.
    pub fn collision_enter(&self) -> Option<ObjectId> {
        match self {
            Message::CollisionEnter(other) => Some(*other),
            _ => None,
        }
    }

    pub fn collision_exit(&self) -> Option<ObjectId> {
        match self {
            Message::CollisionExit(other) => Some(*other),
            _ => None,
        }
    }

    pub fn trigger_enter(&self) -> Option<ObjectId> {
        match self {
            Message::TriggerEnter(other) => Some(*other),
            _ => None,
        }
    }

    /// What a [`CharacterController3D`](crate::CharacterController3D)
    /// bumped into, if this is its "ControllerColliderHit".
    pub fn controller_collider_hit(&self) -> Option<ObjectId> {
        match self {
            Message::Custom { name, value } if name == "ControllerColliderHit" => {
                Some(crate::physics3d::character3d::decode(*value))
            }
            _ => None,
        }
    }

    pub fn trigger_exit(&self) -> Option<ObjectId> {
        match self {
            Message::TriggerExit(other) => Some(*other),
            _ => None,
        }
    }
}

/// What a tick asks the outside world to do: sounds and music. Never read
/// back by the simulation, so replaying a tick only replays the noise.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Event {
    /// Play a sound once. `volume` is a percentage; `pan` runs from -100
    /// (left) to 100 (right).
    Sound {
        clip: Guid,
        volume: u8,
        pan: i8,
    },
    /// Play a sound once at a point in 3D, heard from the scene's
    /// [`AudioListener3D`](crate::audio3d::AudioListener3D) as it is when
    /// it plays. `volume` and `pitch` are percentages.
    Sound3D {
        clip: Guid,
        volume: u8,
        pitch: u16,
        at: FxVec3,
        spatial: crate::audio3d::Spatial3D,
    },
    /// Switch the music to this, looping.
    Music {
        clip: Guid,
        volume: u8,
    },
    StopMusic,
    /// The player's volume settings, in percent: everything, the music,
    /// and sound effects. The mixer keeps them; the game doesn't.
    Volumes {
        master: u8,
        music: u8,
        effects: u8,
    },
    /// A UI button with the Quit action was clicked: the game closes, the
    /// editor stops playing.
    Quit,
    /// The tick ended by entering the scene at `path`, from
    /// `ctx.load_scene` or a button's LoadScene action. `ui` is what the
    /// left scene's UI did on its last tick (element name, message,
    /// value), which entering the new scene clears.
    SceneEntered {
        path: String,
        ui: Vec<(String, String, i64)>,
    },
}

/// Where `at` is across the view, as a [`Event::Sound`] pan: -100 at the
/// view's left edge, 100 at its right, 0 in the middle (held at the edges
/// beyond them). Whole numbers, so the same everywhere.
pub fn pan_at(scene: &Scene, at: FxVec2) -> i8 {
    use reign::render::VIEW_WIDTH;
    let centre = scene
        .iter::<crate::components::Camera>()
        .min_by_key(|(id, camera)| (std::cmp::Reverse(camera.priority), *id))
        .map_or(Fx::from_px(VIEW_WIDTH as i32 / 2), |(id, _)| scene.world_position(id).x);
    let half = i64::from(Fx::from_px(VIEW_WIDTH as i32 / 2).raw());
    let off = i64::from(at.x.raw()) - i64::from(centre.raw());
    (off * 100 / half).clamp(-100, 100) as i8
}

/// Everything the simulation is: the scene, player input and the random
/// number stream. Cloned for Play/Stop and compared for determinism.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct World {
    pub scene: Scene,
    input: InputBuffer,
    /// Seats 1 and up's input when more than one player plays (seat 0's is
    /// `input`): see [`crate::seat`].
    seat_inputs: Vec<InputBuffer>,
    /// Their input that arrived while frozen, as `held_input` is seat 0's.
    held_seats: Vec<Option<InputFrame>>,
    rng: Rng,
    tick: u64,
    behaviours: BehaviourState,
    /// Who touched whom at the end of the last tick, for enter and exit
    /// events.
    contacts: Vec<physics::Contact>,
    /// The scene a script asked for with `ctx.load_scene`, entered when
    /// the tick ends.
    next_scene: Option<String>,
    /// Parsed prefabs for `ctx.spawn`, set by [`tick`].
    prefabs: PrefabCache,
    /// How many scenes have been entered: drawing notices a new scene by
    /// it, and starts its particle effects afresh.
    entered: u32,
    /// Objects `ctx.keep_across_scenes` marked: copied into each scene
    /// entered, with everything under them.
    kept: Vec<ObjectId>,
    /// Whether a script asked for the cursor hidden and held, for mouse
    /// look. Hosts apply it; it's here so a replay asks the same.
    cursor_locked: bool,
    /// Ticks the simulation stays frozen, from `ctx.hitstop`: the
    /// schedule doesn't run, only the tick count moves on.
    hitstop: u16,
    /// `ctx.set_paused`: only the UI, messages, `late_update` and commands
    /// run, so a pause menu works while nothing else moves.
    paused: bool,
    /// Input that arrived while frozen, merged (buttons held or tapped,
    /// mouse motion added up) and handed over on the first tick after.
    held_input: Option<InputFrame>,
    /// What the UI's pointer and navigation are doing, and each canvas's
    /// screen stack.
    ui: crate::ui::EventSystem,
}

/// Adds `next` to `held`: buttons held in either, mouse motion summed.
pub(crate) fn merge_input(held: InputFrame, next: InputFrame) -> InputFrame {
    let mut merged = InputFrame::from_bits(held.bits() | next.bits());
    let ((ax, ay), (bx, by)) = (held.look(), next.look());
    merged.set_look(ax + bx, ay + by);
    // The UI pointer is where it is now.
    merged.set_pointer(next.pointer());
    merged
}

/// The prefabs `ctx.spawn` stamps, parsed once and shared by every copy of
/// a [`World`]. A cache, not simulation state, so `Eq` and `Hash` skip it.
#[derive(Clone, Default)]
struct PrefabCache(Option<Arc<Prefabs>>);

impl PartialEq for PrefabCache {
    fn eq(&self, _: &Self) -> bool {
        true
    }
}

impl Eq for PrefabCache {}

impl std::hash::Hash for PrefabCache {
    fn hash<H: std::hash::Hasher>(&self, _: &mut H) {}
}

impl std::fmt::Debug for PrefabCache {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("PrefabCache")
    }
}

impl World {
    pub fn new(scene: Scene) -> Self {
        World {
            scene,
            input: InputBuffer::default(),
            seat_inputs: Vec::new(),
            held_seats: Vec::new(),
            rng: Rng::new(0x52_45_49_47_4e), // "REIGN"
            tick: 0,
            behaviours: BehaviourState::default(),
            contacts: Vec::new(),
            next_scene: None,
            prefabs: PrefabCache::default(),
            entered: 0,
            kept: Vec::new(),
            cursor_locked: false,
            hitstop: 0,
            paused: false,
            held_input: None,
            ui: crate::ui::EventSystem::default(),
        }
    }

    /// Lets `ctx.spawn` read prefabs made of `registry`'s components.
    /// [`tick`] does this for every host.
    pub fn use_registry(&mut self, registry: &ComponentRegistry) {
        if self.prefabs.0.is_none() {
            self.prefabs.0 = Some(Arc::new(Prefabs::new(registry.clone())));
        }
    }

    /// Replaces the scene, as `ctx.load_scene` does once its scene is
    /// loaded: Behaviours start again, nothing is touching yet. Input, the
    /// tick count and the random numbers carry on, and so do the objects
    /// [`World::keep`] marked: they're copied in at the top level, with new
    /// ids (ids between them follow; ids of objects left behind don't),
    /// and their Behaviours don't `start` again.
    pub fn enter(&mut self, scene: Scene) {
        let old = std::mem::replace(&mut self.scene, scene);
        let mut pairs = Vec::new();
        let mut kept = Vec::new();
        for &id in &self.kept {
            // Under another kept object it comes along with that one.
            let mut above = old.parent(id);
            let mut covered = false;
            while let Some(p) = above {
                covered |= self.kept.contains(&p);
                above = old.parent(p);
            }
            if !old.contains(id) || covered {
                continue;
            }
            let copied = self.scene.copy_tree_from(&old, id, None);
            kept.push(copied[0].1);
            pairs.extend(copied);
        }
        let lookup = |id: ObjectId| pairs.iter().find(|(o, _)| *o == id).map_or(id, |(_, n)| *n);
        for &(_, copy) in &pairs {
            for name in self.scene.component_names(copy) {
                if let Some(c) = self.scene.component_mut(copy, name) {
                    reign::scene::path::remap_objects(c, &mut |o| lookup(o));
                }
            }
        }
        kept.sort();
        self.kept = kept;
        self.behaviours = self.behaviours.carried(&pairs);
        self.contacts.clear();
        // A freeze (or a pause) belongs to the scene it happened in.
        self.hitstop = 0;
        self.paused = false;
        self.ui = crate::ui::EventSystem::default();
        self.entered = self.entered.wrapping_add(1);
    }

    /// Marks `id` (and everything under it) to be carried into every scene
    /// entered from now on, like Unity's `DontDestroyOnLoad`.
    pub fn keep(&mut self, id: ObjectId) {
        if self.scene.contains(id)
            && let Err(at) = self.kept.binary_search(&id)
        {
            self.kept.insert(at, id);
        }
    }

    /// Whether [`World::keep`] marked `id`.
    pub fn is_kept(&self, id: ObjectId) -> bool {
        self.kept.binary_search(&id).is_ok()
    }

    /// How many scenes [`World::enter`] has entered.
    pub fn scenes_entered(&self) -> u32 {
        self.entered
    }

    /// The scene a script asked for this tick, if any; asking clears it.
    pub fn take_scene_request(&mut self) -> Option<String> {
        self.next_scene.take()
    }

    /// What `id` is touching right now: solid contacts and trigger overlaps.
    pub fn touching(&self, id: ObjectId) -> Vec<ObjectId> {
        let mut objects: Vec<_> = self.contacts.iter().filter_map(|c| c.other(id)).collect();
        objects.sort();
        objects.dedup();
        objects
    }

    /// Whether `a` is touching `b` right now (a solid contact or a trigger
    /// overlap), without making a list.
    pub fn is_touching(&self, a: ObjectId, b: ObjectId) -> bool {
        self.contacts.iter().any(|c| c.other(a) == Some(b))
    }

    /// Whether `id` is touching anything right now, without making a list.
    pub fn touches_anything(&self, id: ObjectId) -> bool {
        self.contacts.iter().any(|c| c.other(id).is_some())
    }

    /// Whether a script locked the cursor with `ctx.lock_cursor`.
    /// What the UI's pointer and navigation are doing.
    pub fn ui(&self) -> &crate::ui::EventSystem {
        &self.ui
    }

    /// The next tick's number: how many have run.
    pub(crate) fn now(&self) -> u64 {
        self.tick
    }

    /// Whether a script locked the cursor with `ctx.lock_cursor`.
    pub fn cursor_locked(&self) -> bool {
        self.cursor_locked
    }

    /// Whether a script paused the game (see `ctx.set_paused`).
    pub fn paused(&self) -> bool {
        self.paused
    }

    /// Ticks of hitstop left (see `ctx.hitstop`).
    pub fn hitstop(&self) -> u16 {
        self.hitstop
    }

    /// One fixed tick: input, then the schedule. Returns the sounds it
    /// made. A scene change a script asked for waits in
    /// [`World::take_scene_request`]; `tick` does both.
    pub fn step(
        &mut self,
        input: InputFrame,
        behaviours: &Behaviours<World>,
        schedule: &Schedule<World>,
    ) -> Vec<Event> {
        self.step_with(input, behaviours, schedule, crate::DB.get())
    }

    /// [`World::step`] with the assets to use, instead of the open
    /// project's.
    pub fn step_with(
        &mut self,
        input: InputFrame,
        behaviours: &Behaviours<World>,
        schedule: &Schedule<World>,
        assets: Option<&AssetDb>,
    ) -> Vec<Event> {
        self.step_seats_with(&[input], behaviours, schedule, assets)
    }

    /// How many seats have played: 1 unless [`World::step_seats_with`]
    /// was given more than one input.
    pub fn seat_count(&self) -> usize {
        1 + self.seat_inputs.len()
    }

    /// Seat `seat`'s input.
    pub fn seat_input(&self, seat: usize) -> Option<&InputBuffer> {
        if seat == 0 { Some(&self.input) } else { self.seat_inputs.get(seat - 1) }
    }

    fn seat_input_mut(&mut self, seat: usize) -> Option<&mut InputBuffer> {
        if seat == 0 { Some(&mut self.input) } else { self.seat_inputs.get_mut(seat - 1) }
    }

    /// [`World::step_with`] for several players: one input per seat, in
    /// seat order (see [`crate::seat`]).
    pub fn step_seats_with(
        &mut self,
        inputs: &[InputFrame],
        behaviours: &Behaviours<World>,
        schedule: &Schedule<World>,
        assets: Option<&AssetDb>,
    ) -> Vec<Event> {
        let input = inputs.first().copied().unwrap_or_default();
        let rest = inputs.get(1..).unwrap_or(&[]);
        if self.seat_inputs.len() < rest.len() {
            self.seat_inputs.resize_with(rest.len(), InputBuffer::default);
            self.held_seats.resize(rest.len(), None);
        }
        // Hitstop: hold everything still, but keep the input for after.
        if self.hitstop > 0 {
            self.hitstop -= 1;
            self.held_input = Some(match self.held_input {
                Some(held) => merge_input(held, input),
                None => input,
            });
            for (held, &next) in self.held_seats.iter_mut().zip(rest) {
                *held = Some(match *held {
                    Some(h) => merge_input(h, next),
                    None => next,
                });
            }
            self.tick += 1;
            return Vec::new();
        }
        let input = match self.held_input.take() {
            Some(held) => merge_input(held, input),
            None => input,
        };
        self.input.push(input);
        for (i, &next) in rest.iter().enumerate() {
            let next = match self.held_seats[i].take() {
                Some(held) => merge_input(held, next),
                None => next,
            };
            self.seat_inputs[i].push(next);
        }
        let events = if self.paused {
            paused_schedule().run(behaviours, self, assets)
        } else {
            schedule.run(behaviours, self, assets)
        };
        crate::components::update_cameras(&mut self.scene);
        self.tick += 1;
        events
    }
}

impl Game for World {
    type Message = Message;
    type Event = Event;

    fn scene(&self) -> &Scene {
        &self.scene
    }

    fn scene_mut(&mut self) -> &mut Scene {
        &mut self.scene
    }

    fn input(&mut self, player: usize) -> Option<&mut InputBuffer> {
        self.seat_input_mut(player)
    }

    fn rng(&mut self) -> &mut Rng {
        &mut self.rng
    }

    fn tick(&self) -> u64 {
        self.tick
    }

    fn behaviours(&mut self) -> &mut BehaviourState {
        &mut self.behaviours
    }
}

/// What a Behaviour gets each callback.
pub type Ctx<'a> = reign::behaviour::Ctx<'a, World>;

/// The tick: Behaviours' `start` and `fixed_update`, physics, messages,
/// `late_update`, animation, then spawns and despawns.
pub fn schedule() -> Schedule<World> {
    Schedule::new()
        .then(Stage::Start)
        .then(Stage::Systems("ui"))
        .then(Stage::FixedUpdate)
        .then(Stage::Systems("physics"))
        .then(Stage::Messages)
        .then(Stage::LateUpdate)
        .then(Stage::Systems("animation"))
        .then(Stage::Systems("trails"))
        .then(Stage::Messages)
        .then(Stage::Commands)
        .system(System::new("ui", "ui", 0, ui_system))
        .system(System::new("navigation", "physics", -2, navigation_system))
        .system(System::new("ocean", "physics", -1, ocean_system))
        .system(System::new("physics", "physics", 0, physics_system))
        .system(System::new("characters", "physics", 1, character_system))
        .system(System::new("animation", "animation", 0, animation_system))
        .system(System::new("animation 3D", "animation", 1, animation3d_system))
        .system(System::new("day night", "animation", 2, crate::daynight::system))
        .system(System::new("trails", "trails", 0, trail_system))
        .system(System::new("decals", "trails", 1, crate::decal::system))
}

/// The tick while paused (`ctx.set_paused(true)`): new objects start, the
/// UI runs and its messages arrive, and `late_update` runs (a pause menu
/// reads its keys there), but nothing updates, moves or animates.
pub fn paused_schedule() -> Schedule<World> {
    Schedule::new()
        .then(Stage::Start)
        .then(Stage::Systems("ui"))
        .then(Stage::Messages)
        .then(Stage::LateUpdate)
        .then(Stage::Messages)
        .then(Stage::Commands)
        .system(System::new("ui", "ui", 0, ui_system))
}

/// The UI's tick, before the Behaviours' `fixed_update`: hover, press and
/// click from the input frame's pointer, navigation from the Up, Down, Left
/// and Right actions and each canvas's submit action, the messages
/// (`"Click"`, `"Toggled"`, `"ValueChanged"`) that sends, delivered this
/// tick, and the buttons' actions: screens, scenes, quitting. Nothing in a
/// scene without a canvas.
fn ui_system(ctx: &mut Ctx) -> Flow {
    if ctx.game.scene.iter::<crate::ui::Canvas>().next().is_none() {
        if ctx.game.ui != crate::ui::EventSystem::default() {
            ctx.game.ui = crate::ui::EventSystem::default();
        }
        return Flow::Continue;
    }
    let input = ctx.game.input.clone();
    let just = |name: &str| {
        crate::input::current().index(name).is_some_and(|i| input.just_pressed(Button::ALL[i]))
    };
    let nav = crate::ui::system::Nav {
        up: just("Up"),
        down: just("Down"),
        left: just("Left"),
        right: just("Right"),
    };
    let pointer = input.frame().pointer();
    let world = &mut *ctx.game;
    let messages =
        world.ui.tick(&mut world.scene, pointer, nav, &just, &crate::ui::layout::font_cells);
    for (to, message) in messages {
        ctx.send(to, message);
    }
    for request in std::mem::take(&mut ctx.game.ui.requests) {
        match request {
            crate::ui::system::FlowRequest::LoadScene(scene) => {
                match ctx.assets().and_then(|db| db.path(scene.guid)) {
                    Some(path) => ctx.game.next_scene = Some(path),
                    None => warn_once(
                        "a button's LoadScene has a scene that isn't in the project".into(),
                    ),
                }
            }
            crate::ui::system::FlowRequest::Quit => ctx.emit(Event::Quit),
        }
    }
    Flow::Continue
}

/// Moves every [`crate::NavAgent3D`] along its path, before physics, and
/// tells agents that arrive (`DestinationReached`) or have no way
/// (`PathFailed`). Nothing in a scene without agents.
fn navigation_system(ctx: &mut Ctx) -> Flow {
    for (id, name) in crate::navmesh::tick(ctx.game.scene_mut()) {
        ctx.send(id, Message::new(name));
    }
    Flow::Continue
}

/// Runs every [`crate::Ocean3D`]'s waves on a tick and floats every
/// [`crate::Buoyancy3D`] on them, before physics moves anything. Nothing
/// in a scene without an ocean.
fn ocean_system(ctx: &mut Ctx) -> Flow {
    if ctx.game.scene.iter::<crate::Ocean3D>().next().is_some() {
        crate::ocean::tick(ctx.game.scene_mut());
    }
    Flow::Continue
}

/// Adds each [`TrailRenderer`]'s object's position to its trail, after
/// everything that moves objects has run this tick.
fn trail_system(ctx: &mut Ctx) -> Flow {
    let ids: Vec<ObjectId> = ctx.game.scene.iter::<TrailRenderer>().map(|(id, _)| id).collect();
    for id in ids {
        let at = ctx.game.scene.world_position(id);
        if let Some(trail) = ctx.game.scene.get_mut::<TrailRenderer>(id) {
            trail.step(at);
        }
    }
    Flow::Continue
}

/// One tick of a game as every host plays it (the editor's Play, the
/// exported game, `--simulate`): [`World::step`], then the scene a script
/// asked for with `ctx.load_scene`, loaded from `assets`. Returns the
/// tick's sounds.
pub fn tick(
    world: &mut World,
    input: InputFrame,
    behaviours: &Behaviours<World>,
    schedule: &Schedule<World>,
    registry: &ComponentRegistry,
    assets: Option<&AssetDb>,
) -> Vec<Event> {
    tick_seats(world, &[input], behaviours, schedule, registry, assets)
}

/// [`tick`] with one input per seat (see [`crate::seat`]).
pub fn tick_seats(
    world: &mut World,
    inputs: &[InputFrame],
    behaviours: &Behaviours<World>,
    schedule: &Schedule<World>,
    registry: &ComponentRegistry,
    assets: Option<&AssetDb>,
) -> Vec<Event> {
    world.use_registry(registry);
    let mut events = world.step_seats_with(inputs, behaviours, schedule, assets);
    if let Some(path) = world.take_scene_request() {
        let started = std::time::Instant::now();
        let mut ready = false;
        let loaded = match assets {
            Some(db) => match take_ready_scene(&path) {
                Some(scene) => {
                    ready = true;
                    Ok(scene)
                }
                None => crate::player::load_scene(db, registry, &path),
            },
            None => Err("the project's assets aren't loaded".to_owned()),
        };
        match loaded {
            Ok(scene) => {
                let how = if ready { "read ahead" } else { "read now" };
                log::info!("entering {path} ({how}, {} ms)", started.elapsed().as_millis());
                let ui = (world.ui.events.iter())
                    .map(|(from, m, v)| {
                        (world.scene.name(*from).unwrap_or("?").to_owned(), m.clone(), *v)
                    })
                    .collect();
                world.enter(scene);
                events.push(Event::SceneEntered { path, ui });
                // The new scene's objects start now, with a paused tick (UI
                // and `late_update` too, nothing moving), not at the top of
                // the next tick: the frame drawn in between would show them
                // as saved, before any `start` had put them right (a player
                // carried in through a door, a menu not yet hidden).
                let started = paused_schedule().run(behaviours, world, assets);
                events.extend(started);
                crate::components::update_cameras(&mut world.scene);
            }
            Err(e) => log::error!("load_scene({path:?}): {e}"),
        }
    }
    events
}

/// The seat whose input the running Behaviour reads: its object's (see
/// [`crate::seat`]), or 0.
fn acting_seat(ctx: &Ctx) -> usize {
    ctx.current().and_then(|id| crate::seat::seat_of(&ctx.game.scene, id)).unwrap_or(0) as usize
}

/// Says something once, however many ticks ask.
fn warn_once(message: String) {
    static SAID: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());
    let mut said = SAID.lock().expect("warnings");
    if !said.contains(&message) {
        log::warn!("{message}");
        said.push(message);
    }
}

/// Advances every playing [`Animator`], and tells its object about the
/// frame events it reaches and the end of a clip that doesn't loop.
/// Runs every playing [`crate::Animator3D`]'s clock on by its speed. The
/// pose is worked out from the clock when the model is drawn.
/// Runs each [`Animator3D`](crate::scene3d::Animator3D) on by a tick
/// (clocks, crossfades, its controller's transitions), and sends
/// `AnimationFinished` when a clip that doesn't loop reaches its end.
fn animation3d_system(ctx: &mut Ctx) -> Flow {
    use crate::scene3d::{Animator3D, MeshRenderer};
    let ids: Vec<ObjectId> = ctx.game.scene.iter::<Animator3D>().map(|(id, _)| id).collect();
    for id in ids {
        let Some(mut animator) = ctx.game.scene.get::<Animator3D>(id).cloned() else { continue };
        let db = ctx.assets();
        let mesh = ctx
            .game
            .scene
            .get::<MeshRenderer>(id)
            .map(|m| m.mesh)
            .filter(|m| !m.is_none())
            .and_then(|m| db?.load(m).ok());
        let controller =
            Some(animator.controller).filter(|c| !c.is_none()).and_then(|c| db?.load(c).ok());
        let length = |clip: &str| crate::animation3d::clip_length(mesh.as_deref()?, clip);
        let ticked = crate::animation3d::advance(&mut animator, controller.as_deref(), length);
        if let Some(a) = ctx.game.scene.get_mut::<Animator3D>(id)
            && *a != animator
        {
            *a = animator;
        }
        for event in ticked.events {
            ctx.send(id, Message::with(event, 0));
        }
        if ticked.finished {
            ctx.send(id, Message::new("AnimationFinished"));
        }
    }
    Flow::Continue
}

fn animation_system(ctx: &mut Ctx) -> Flow {
    let playing: Vec<(ObjectId, Animator)> = ctx
        .game
        .scene
        .iter::<Animator>()
        .filter(|(_, a)| a.playing && a.speed > 0 && !a.clip.is_none())
        .map(|(id, a)| (id, a.clone()))
        .collect();
    for (id, animator) in playing {
        let before = animator.time;
        let mut after = before.saturating_add(u32::from(animator.speed));
        let clip = ctx.assets().and_then(|db| db.load(animator.clip).ok());
        if let Some(clip) = clip.filter(|c| !c.frames.is_empty()) {
            let frame = |time: u32| clip.frame_at_tick(time / 100);
            let event = |f: u32| clip.frames.get(f as usize).and_then(|fr| fr.event.clone());
            if before == 0
                && let Some(name) = event(frame(0))
            {
                ctx.send(id, Message::with(name, 0));
            }
            let end = u32::from(clip.ticks());
            if !clip.looping() {
                // Holds the last frame; the clock stops there too.
                after = after.min(end * 100);
            }
            if frame(after) != frame(before)
                && let Some(name) = event(frame(after))
            {
                ctx.send(id, Message::with(name, i64::from(frame(after))));
            }
            if !clip.looping() && before / 100 < end && after / 100 >= end {
                ctx.send(id, Message::new("AnimationFinished"));
            }
        }
        if let Some(a) = ctx.game.scene.get_mut::<Animator>(id) {
            a.time = after;
        }
    }
    Flow::Continue
}

/// An [`AudioSource`] with `play_on_start` plays when its object appears.
impl Behaviour<World> for AudioSource {
    fn start(ctx: &mut Ctx, me: ObjectId) {
        if ctx.get::<AudioSource>(me).is_some_and(|s| s.play_on_start) {
            ctx.play(me);
        }
    }
}

/// The built-in Behaviours, before a project's own.
pub fn register_builtin_behaviours(behaviours: &mut Behaviours<World>) {
    behaviours.behaviour::<AudioSource>();
    behaviours.behaviour::<crate::audio3d::AudioSource3D>();
    behaviours.behaviour::<crate::physics3d::PlayerController3D>();
}

/// Moves each [`CharacterController3D`](crate::CharacterController3D)
/// with what it stands on, after physics has moved that. Nothing in a
/// scene without controllers.
fn character_system(ctx: &mut Ctx) -> Flow {
    if ctx.game.scene.iter::<crate::physics3d::CharacterController3D>().next().is_some() {
        crate::physics3d::character3d::carry(&mut ctx.game.scene);
    }
    Flow::Continue
}

/// Moves the bodies, then tells both objects in each contact that began or
/// ended: [`Message::CollisionEnter`], [`Message::TriggerExit`] and so on,
/// delivered in the Messages stage right after. A collider on a child
/// object without a Rigidbody belongs to its nearest ancestor's body, so
/// that body hears about the child's contacts too (like Unity), once per
/// message each tick however many of its colliders touch. An object whose
/// [`Joint3D`](crate::Joint3D) was pulled apart hears "JointBreak" first.
fn physics_system(ctx: &mut Ctx) -> Flow {
    let mut now = physics::step(ctx.game.scene_mut(), &components::sprite_size);
    let (touching, broke) = crate::physics3d::step_with_breaks(ctx.game.scene_mut());
    now.extend(touching);
    for (id, force) in broke {
        ctx.send(id, Message::with("JointBreak", force));
    }
    now.sort();
    now.dedup();
    let before = std::mem::replace(&mut ctx.game.contacts, now.clone());
    // Both lists are sorted, so ends and starts come out in a fixed order.
    let mut forwarded = Vec::new();
    for c in before.iter().filter(|c| now.binary_search(c).is_err()) {
        let exit = if c.trigger { Message::TriggerExit } else { Message::CollisionExit };
        notify(ctx, c, exit, &mut forwarded);
    }
    for c in now.iter().filter(|c| before.binary_search(c).is_err()) {
        let enter = if c.trigger { Message::TriggerEnter } else { Message::CollisionEnter };
        notify(ctx, c, enter, &mut forwarded);
    }
    Flow::Continue
}

/// Tells both objects in `contact`, and the body a child collider belongs
/// to (each message once per tick, kept in `forwarded`).
fn notify(
    ctx: &mut Ctx,
    contact: &physics::Contact,
    event: fn(ObjectId) -> Message,
    forwarded: &mut Vec<(ObjectId, ObjectId)>,
) {
    for (me, other) in [(contact.a, contact.b), (contact.b, contact.a)] {
        if !ctx.game.scene.contains(me) {
            continue;
        }
        ctx.send(me, event(other));
        if let Some(body) = physics::body_of(&ctx.game.scene, me).filter(|&b| b != me && b != other)
            && !forwarded.contains(&(body, other))
        {
            forwarded.push((body, other));
            ctx.send(body, event(other));
        }
    }
}

/// Shortcuts for Behaviours.
pub trait CtxExt {
    /// A component on an object.
    fn get<T: Component>(&self, id: ObjectId) -> Option<&T>;
    fn get_mut<T: Component>(&mut self, id: ObjectId) -> Option<&mut T>;
    /// Where an object is in the world, in pixels.
    fn position(&self, id: ObjectId) -> FxVec2;
    fn set_position(&mut self, id: ObjectId, at: FxVec2);
    /// Moves an object by `delta` pixels.
    fn translate(&mut self, id: ObjectId, delta: FxVec2);
    /// How far an object is turned in the world, in degrees clockwise on
    /// screen: its own rotation plus its parents'.
    fn rotation(&self, id: ObjectId) -> Fx;
    /// Turns an object to `degrees` in the world (clockwise on screen). Its
    /// own rotation is kept in (-180, 180], so 270 becomes -90.
    fn set_rotation(&mut self, id: ObjectId, degrees: Fx);
    /// Turns an object `delta` degrees further, clockwise on screen:
    /// `ctx.rotate(me, Fx::from_px(90) / TICKS_PER_SECOND as i32)` spins it a
    /// quarter turn a second. Its children turn with it.
    fn rotate(&mut self, id: ObjectId, delta: Fx);
    /// An object's own scale (Unity's `localScale`): (1, 1) is its own size,
    /// and a negative axis mirrors it. Its children stretch with it.
    fn scale(&self, id: ObjectId) -> FxVec2;
    /// Sets an object's own scale: `ctx.set_scale(me, FxVec2::from_px(2, 2))`
    /// draws it twice the size, and its colliders grow with it.
    fn set_scale(&mut self, id: ObjectId, scale: FxVec2);
    /// What this object is touching right now: solid contacts and trigger
    /// overlaps, by object id.
    fn touching(&self, id: ObjectId) -> Vec<ObjectId>;
    /// Whether `a` is touching `b` right now. Cheaper than searching
    /// [`touching`](CtxExt::touching) when that's all you ask.
    fn is_touching(&self, a: ObjectId, b: ObjectId) -> bool;
    /// Whether an object is touching anything right now.
    fn touches_anything(&self, id: ObjectId) -> bool;
    /// Whether a button is held this tick.
    fn held(&self, button: Button) -> bool;
    /// Whether a button went down this tick.
    fn pressed(&self, button: Button) -> bool;
    /// Whether a button was pressed within the last `ticks` ticks and not
    /// yet [`consume`](CtxExt::consume)d: forgiving input such as jump
    /// buffering.
    fn buffered(&self, button: Button, ticks: u16) -> bool;
    /// Uses up a buffered press, so one press does one thing.
    fn consume(&mut self, button: Button);
    /// The seat (player) the running Behaviour's object belongs to: its
    /// own or an ancestor's [`crate::seat::PlayerSeat`], or 0. Input calls
    /// read this seat's input.
    fn seat(&self) -> u8;
    /// The seat an object belongs to, if any.
    fn seat_of(&self, id: ObjectId) -> Option<u8>;
    /// How many seats are playing (1 in single player).
    fn seat_count(&self) -> u8;
    /// Whether seat `seat` holds an action, wherever this runs.
    fn seat_action(&self, seat: u8, name: &str) -> bool;
    /// Whether seat `seat` pressed an action this tick.
    fn seat_action_pressed(&self, seat: u8, name: &str) -> bool;
    /// Whether a named input action (from `assets/input.ron`) is held.
    fn action(&self, name: &str) -> bool;
    /// Whether a named action went down this tick.
    fn action_pressed(&self, name: &str) -> bool;
    /// Whether a named action was pressed within the last `ticks` ticks and
    /// not yet consumed.
    fn action_buffered(&self, name: &str, ticks: u16) -> bool;
    /// Uses up a buffered press of a named action.
    fn consume_action(&mut self, name: &str);
    /// -1 (left), 0 or 1 (right).
    fn axis_x(&self) -> i32;
    /// -1 (up), 0 or 1 (down): world y grows downwards.
    fn axis_y(&self) -> i32;
    /// How far the mouse moved this tick, in device counts: x right, y
    /// down. Recorded with the input, so replays and rollback see it too.
    fn mouse_delta(&self) -> FxVec2;
    /// Hides the cursor and holds it in place while `true` (mouse look);
    /// the editor lets it go when Play stops.
    fn lock_cursor(&mut self, locked: bool);
    /// Freezes the whole game for `ticks` ticks (120 a second) once this
    /// tick ends: a hit's weight, as fighting games and shooters do on
    /// kills. Nothing moves, animates or runs scripts; what's drawn holds
    /// still and sounds play on. Input isn't lost: a press or mouse motion
    /// during the freeze arrives on the first tick after. Asking during a
    /// freeze already set keeps the longer of the two. With more than one
    /// seat it does nothing: it would freeze everyone.
    fn hitstop(&mut self, ticks: u16);
    /// Pauses the game (`true`) or carries on. While paused only new
    /// objects' `start`, the UI, messages, `late_update` and queued
    /// commands run: put a pause menu's key check in `late_update`. Loading
    /// a scene unpauses.
    fn set_paused(&mut self, paused: bool);
    /// Whether the game is paused.
    fn paused(&self) -> bool;
    /// Switches an object's [`Animator`] to the clip it lists under `name`,
    /// from the start. Asking for the clip that's already playing leaves it
    /// running, so it's safe to call every tick. False if the object has no
    /// Animator or no clip by that name.
    fn play_animation(&mut self, id: ObjectId, name: &str) -> bool;
    /// Whether an object's animation has played to its end. Always false
    /// for a looping clip.
    fn animation_finished(&self, id: ObjectId) -> bool;
    /// Changes what an object's [`Text`] or
    /// [`UiText`](crate::ui::UiText) says.
    fn set_text(&mut self, id: ObjectId, text: impl Into<String>);
    /// Plays a sound once, by its path in `assets/`:
    /// `ctx.play_sound("sounds/jump.wav")`.
    fn play_sound(&mut self, path: &str);
    /// Plays a sound once, panned left or right by where `at` (a world
    /// position) is in the view: `ctx.play_sound_at("sounds/boom.wav", at)`.
    fn play_sound_at(&mut self, path: &str, at: FxVec2);
    /// Plays a sound once at a point in 3D: quieter the further it is from
    /// the [`AudioListener3D`](crate::audio3d::AudioListener3D) (or the
    /// camera), and panned to its side.
    /// `ctx.play_sound3d("sounds/boom.wav", ctx.world_position3d(me))`.
    fn play_sound3d(&mut self, path: &str, at: FxVec3);
    /// The player's volume settings, in percent (100 is full, up to 100):
    /// everything, the music, and sound effects. For an options menu; the
    /// mixer keeps them, outside the game's state.
    fn set_volumes(&mut self, master: u8, music: u8, effects: u8);
    /// Plays an object's [`AudioSource`] or
    /// [`AudioSource3D`](crate::audio3d::AudioSource3D): a one-shot once, a
    /// looping one until [`stop_audio`](CtxExt::stop_audio).
    fn play(&mut self, id: ObjectId);
    /// Stops an object's looping
    /// [`AudioSource3D`](crate::audio3d::AudioSource3D).
    fn stop_audio(&mut self, id: ObjectId);
    /// Starts an object's [`ParticleSystem`] again from the start (the
    /// particles still out finish).
    fn play_particles(&mut self, id: ObjectId);
    /// Stops an object's [`ParticleSystem`] emitting; the particles still
    /// out finish their lives.
    fn stop_particles(&mut self, id: ObjectId);
    /// Empties an object's [`TrailRenderer`], so a teleport doesn't draw a
    /// streak across the screen: `ctx.set_position(me, spawn); ctx.clear_trail(me);`
    fn clear_trail(&mut self, id: ObjectId);
    /// Lets the object's Rigidbody fall through one-way platforms (`-`
    /// tiles and one-way BoxColliders) for a quarter of a second: press
    /// down and jump to drop off a platform.
    fn drop_through(&mut self, id: ObjectId);
    /// Switches the music to a `.wav` by its path in `assets/`, looping.
    fn play_music(&mut self, path: &str);
    fn stop_music(&mut self);
    /// Leaves this scene for another when the tick ends, by its path in
    /// `assets/`: `ctx.load_scene("scenes/level2.scene.ron")`.
    fn load_scene(&mut self, path: &str);
    /// Carries `id` and everything under it into each scene loaded from
    /// now on (Unity's `DontDestroyOnLoad`): a player, a score. It arrives
    /// at the top level with a new id (find it again with `ctx.find`); its
    /// Behaviours don't `start` again. Despawning it ends that.
    fn keep_across_scenes(&mut self, id: ObjectId);
    /// The first object called `name`, active or not, searching parents
    /// before children: `ctx.find("Player")`. Look it up in `start` and
    /// keep the id if you need it every tick.
    fn find(&self, name: &str) -> Option<ObjectId>;
    /// The first object tagged `tag`, active or not, parents before
    /// children: `ctx.find_with_tag("Player")`.
    fn find_with_tag(&self, tag: &str) -> Option<ObjectId>;
    /// Every object tagged `tag`, active or not, in hierarchy order:
    /// `for enemy in ctx.find_all_with_tag("Enemy") { ... }`.
    fn find_all_with_tag(&self, tag: &str) -> Vec<ObjectId>;
    /// Whether an object is tagged `tag`: `ctx.has_tag(other, "Enemy")`.
    fn has_tag(&self, id: ObjectId, tag: &str) -> bool;
    /// Changes an object's tag; `""` untags it.
    fn set_tag(&mut self, id: ObjectId, tag: &str);
    /// A new copy of a prefab, by its path in `assets/`, at `at` in world
    /// pixels: `ctx.spawn("prefabs/bullet.prefab.ron", ctx.position(me))`.
    /// It's in the scene straight away, so you can change its components
    /// now; its Behaviours `start` before their first update. `None` (and a
    /// warning) if there's no prefab at that path.
    fn spawn(&mut self, path: &str, at: FxVec2) -> Option<ObjectId>;
    /// Loads a prefab and the models, materials and textures it draws with
    /// (nested prefabs included), so its first [`spawn`](Self::spawn)
    /// doesn't stall a tick decoding them: call it from `start` for what a
    /// level will spawn later (enemies, gibs, effects). Only the asset cache
    /// changes, never the world, so it's safe online and in replays.
    fn preload(&mut self, path: &str);
    /// Gets a scene ready ahead of [`load_scene`](Self::load_scene): reads
    /// and stamps it, and decodes every model, material and texture it
    /// draws with, on a thread of its own in the game's window (here and
    /// now elsewhere), so walking into it later is a quick swap rather than
    /// a stall. Call it when the way out opens. Only caches change, never
    /// the world, so it's safe online and in replays.
    fn preload_scene(&mut self, path: &str);
    /// Whether a scene [`preload_scene`](Self::preload_scene) was asked for
    /// is read and decoded, so [`load_scene`](Self::load_scene) would be a
    /// quick swap: an elevator can ride until it is. It depends on this
    /// machine's speed, so don't let it decide anything with several seats.
    fn scene_ready(&self, path: &str) -> bool;
    /// Turns an object (and everything under it) on or off, like its
    /// `active` box: a menu panel, a pickup.
    fn set_active(&mut self, id: ObjectId, active: bool);

    /// Whether a [`UiButton`](crate::ui::UiButton) was clicked this tick
    /// (by the pointer or by navigation's submit). Its message arrives in
    /// `on_message` too, on the button and on its canvas.
    fn clicked(&self, id: ObjectId) -> bool;
    /// Changes a UI element's [`UiImage`](crate::ui::UiImage) colour, or
    /// its [`UiText`](crate::ui::UiText)'s if it has no image.
    fn set_ui_color(&mut self, id: ObjectId, color: Rgba8);
    /// Shows another sprite of the same sheet in a UI element's
    /// [`UiImage`](crate::ui::UiImage), by name.
    fn set_ui_sprite(&mut self, id: ObjectId, sprite: &str);
    /// A [`UiSlider`](crate::ui::UiSlider)'s value (0 without one).
    fn slider_value(&self, id: ObjectId) -> i32;
    /// Sets a [`UiSlider`](crate::ui::UiSlider)'s value (clamped and
    /// snapped to its step), without sending its message.
    fn set_slider_value(&mut self, id: ObjectId, value: i32);
    /// Whether a [`UiToggle`](crate::ui::UiToggle) is on.
    fn toggle_on(&self, id: ObjectId) -> bool;
    /// Turns a [`UiToggle`](crate::ui::UiToggle) on or off, without
    /// sending its message.
    fn set_toggle(&mut self, id: ObjectId, on: bool);
    /// Lets the pointer and navigation use a button, toggle or slider, or
    /// greys it out (its `disabled` tint).
    fn set_interactable(&mut self, id: ObjectId, interactable: bool);
    /// Moves navigation's selection to a button, toggle or slider (`None`
    /// clears it): the first button of a menu that just opened.
    fn select_ui(&mut self, id: Option<ObjectId>);
    /// The button, toggle or slider navigation has selected.
    fn selected_ui(&self) -> Option<ObjectId>;
    /// Whether the pointer is over UI that catches it this tick: skip
    /// game clicks when it is. (Mouse-bound actions are already left
    /// unpressed while the pointer is over UI.)
    fn pointer_over_ui(&self) -> bool;
    /// Shows a [`UiScreen`](crate::ui::UiScreen) on its canvas, as a
    /// button with the OpenScreen action does; Back returns from it.
    fn show_screen(&mut self, screen: ObjectId);
    /// Goes back a screen on `canvas` (the one shown before); false when
    /// it's on its first.
    fn screen_back(&mut self, canvas: ObjectId) -> bool;
    /// The screen showing on `canvas`, if it has screens.
    fn current_screen(&self, canvas: ObjectId) -> Option<ObjectId>;

    /// Where a 3D object is: its [`Transform3D`](crate::Transform3D)'s
    /// position, relative to its nearest ancestor with one (for an object
    /// without one, that's the world). Zero if it has no Transform3D.
    fn position3d(&self, id: ObjectId) -> FxVec3;
    /// Moves a 3D object to `at`, relative to its parent as in
    /// [`position3d`](CtxExt::position3d). Adds a Transform3D if it has
    /// none.
    fn set_position3d(&mut self, id: ObjectId, at: FxVec3);
    /// Moves a 3D object by `delta` units, relative to its parent. To go
    /// the way it faces: `ctx.translate3d(me, ctx.forward3d(me) * step)`.
    fn translate3d(&mut self, id: ObjectId, delta: FxVec3);
    /// Where a 3D object is in the world, after its parents have moved,
    /// turned and scaled it.
    fn world_position3d(&self, id: ObjectId) -> FxVec3;
    /// A 3D object's rotation in degrees about x, y and z (applied z, then
    /// x, then y, as in Unity).
    fn rotation3d(&self, id: ObjectId) -> FxVec3;
    /// Sets a 3D object's rotation in degrees; each angle is kept in
    /// (-180, 180], so 270 becomes -90. Adds a Transform3D if it has none.
    fn set_rotation3d(&mut self, id: ObjectId, degrees: FxVec3);
    /// Adds `delta` degrees to each of a 3D object's angles, kept in
    /// (-180, 180]: `ctx.rotate3d(me, FxVec3::from_units(0, 1, 0))` turns
    /// it a degree left every tick.
    fn rotate3d(&mut self, id: ObjectId, delta: FxVec3);
    /// The way a 3D object faces (its -z, like a [`Camera3D`](crate::Camera3D)),
    /// in the world, about one unit long.
    fn forward3d(&self, id: ObjectId) -> FxVec3;
    /// A 3D object's right (its +x), in the world, about one unit long.
    fn right3d(&self, id: ObjectId) -> FxVec3;
    /// A 3D object's up (its +y), in the world, about one unit long.
    fn up3d(&self, id: ObjectId) -> FxVec3;
    /// Turns a 3D object to face a point in the world:
    /// `ctx.look_at3d(me, ctx.world_position3d(player))`. It turns left or
    /// right and up or down, never rolls.
    fn look_at3d(&mut self, id: ObjectId, target: FxVec3);
    /// How far apart two 3D objects are in the world, in units.
    fn distance3d(&self, a: ObjectId, b: ObjectId) -> Fx;
    /// The nearest 3D collider entered by a world-space ray. Direction is
    /// normalized internally; zero direction or nonpositive distance misses.
    /// `mask` selects collider layers. Shapes containing the origin are skipped.
    fn raycast3d(
        &self,
        origin: FxVec3,
        direction: FxVec3,
        max_distance: Fx,
        mask: u32,
        include_triggers: bool,
    ) -> Option<crate::RaycastHit3D>;
    /// Moves a collider one tick using world units per second, sliding along
    /// solids and returning the remaining velocity and grounded state. Adds
    /// no gravity. Use for script-controlled characters; see physics3d's
    /// movement documentation before combining with a moving Rigidbody3D.
    fn move_and_slide3d(&mut self, id: ObjectId, velocity: FxVec3) -> crate::MoveResult3D;
    /// Moves a [`CharacterController3D`](crate::CharacterController3D) by
    /// `motion` (world units, this tick), like Unity's `Move`: it slides
    /// along walls, steps up kerbs, keeps to the ground and shoves Dynamic
    /// bodies. No gravity. Returns its collision flags
    /// (`CharacterController3D::SIDES`, `ABOVE`, `BELOW`); the object
    /// hears "ControllerColliderHit" for each thing it touched
    /// ([`Message::controller_collider_hit`]).
    fn move_character3d(&mut self, id: ObjectId, motion: FxVec3) -> u8;
    /// Walks a [`CharacterController3D`](crate::CharacterController3D) at
    /// `velocity` (units a second; y is ignored) and lets it fall with
    /// gravity, like Unity's `SimpleMove`. Returns whether it's grounded.
    fn simple_move3d(&mut self, id: ObjectId, velocity: FxVec3) -> bool;
    /// Pushes a Dynamic [`Rigidbody3D`](crate::Rigidbody3D) with a force
    /// for this tick (mass times units a second squared, like Unity's
    /// `AddForce`): `ctx.add_force3d(me, FxVec3::from_units(0, 20, 0))`.
    fn add_force3d(&mut self, id: ObjectId, force: FxVec3);
    /// Pushes a Dynamic Rigidbody3D with a force at a point in the world,
    /// like Unity's `AddForceAtPosition`: off centre, it spins a body
    /// whose `freeze_rotation` is off.
    fn add_force_at3d(&mut self, id: ObjectId, force: FxVec3, point: FxVec3);
    /// Twists a Dynamic Rigidbody3D whose `freeze_rotation` is off, for this
    /// tick, about the world's x, y and z (right-handed: positive y spins
    /// it counter-clockwise seen from above), like Unity's `AddTorque`.
    fn add_torque3d(&mut self, id: ObjectId, torque: FxVec3);
    /// How fast a Rigidbody3D spins, in degrees a second about the world's
    /// axes. Zero without one.
    fn angular_velocity3d(&self, id: ObjectId) -> FxVec3;
    /// Sets how fast a Rigidbody3D spins, in degrees a second (it turns
    /// only with `freeze_rotation` off).
    fn set_angular_velocity3d(&mut self, id: ObjectId, degrees_per_second: FxVec3);
    /// The force an object's [`Joint3D`](crate::Joint3D) put on its body
    /// last tick (zero with no joint): how hard a rope pulls, to fray it.
    fn joint_force3d(&self, id: ObjectId) -> FxVec3;
    /// Breaks an object's [`Joint3D`](crate::Joint3D): it lets go for good
    /// (no "JointBreak" message; that's for joints pulled apart).
    fn break_joint3d(&mut self, id: ObjectId);
    /// The height of the ground of the solid [`Terrain3D`](crate::Terrain3D)s
    /// at world `(x, z)` (the highest, where they overlap), or `None` off
    /// every terrain: `ctx.terrain_height3d(p.x, p.z)`.
    fn terrain_height3d(&self, x: Fx, z: Fx) -> Option<Fx>;
    /// The height of an [`Ocean3D`](crate::Ocean3D)'s rolling surface over
    /// world `(x, z)` this tick, or `None` where no ocean reaches:
    /// `ctx.ocean_height3d(p.x, p.z)`. The same on every machine.
    fn ocean_height3d(&self, x: Fx, z: Fx) -> Option<Fx>;
    /// Crossfades an object's [`Animator3D`](crate::Animator3D) to one of
    /// its model's clips over `fade` seconds (zero cuts):
    /// `ctx.play_animation3d(me, "Run", Fx::from_subpx(0, 64))`. Nothing
    /// happens if that clip is already playing. False if it has no
    /// Animator3D. With a controller, the controller's next transition
    /// takes over again.
    fn play_animation3d(&mut self, id: ObjectId, clip: &str, fade: Fx) -> bool;
    /// Sets one of an Animator3D's controller parameters (a bool is 0 or
    /// 1): `ctx.set_anim_param3d(me, "Speed", speed)`.
    fn set_anim_param3d(&mut self, id: ObjectId, name: &str, value: i32);
    /// Sets a trigger parameter, which stays set until a transition uses
    /// it: `ctx.set_anim_trigger3d(me, "Jump")`.
    fn set_anim_trigger3d(&mut self, id: ObjectId, name: &str);
    /// One of an Animator3D's controller parameters (0 if unset).
    fn anim_param3d(&self, id: ObjectId, name: &str) -> i32;
    /// The state an Animator3D's controller is in, or `""`.
    fn anim_state3d(&self, id: ObjectId) -> String;

    /// Sends a [`NavAgent3D`](crate::NavAgent3D) walking to a world point
    /// over the scene's [`NavMeshSurface`](crate::NavMeshSurface): it
    /// hears `DestinationReached` there, or `PathFailed` if there's no way.
    fn set_destination3d(&mut self, id: ObjectId, point: FxVec3);
    /// Stops a NavAgent3D where it is and forgets its destination.
    fn stop_agent3d(&mut self, id: ObjectId);
    /// Whether a NavAgent3D has reached its destination.
    fn agent_arrived3d(&self, id: ObjectId) -> bool;
    /// The way from one world point to another over the scene's
    /// NavMeshSurface: its corners, both ends included, or `None` if
    /// there's no way.
    fn find_path3d(&self, from: FxVec3, to: FxVec3) -> Option<Vec<FxVec3>>;
    /// The walkable point nearest `point` on the scene's NavMeshSurface, on
    /// the ground; `None` if nothing is walkable.
    fn nearest_walkable3d(&self, point: FxVec3) -> Option<FxVec3>;

    /// The scene's [`DayNightCycle`](crate::DayNightCycle) time, in minutes
    /// after midnight (720 is noon); 0 without one.
    fn time_of_day(&self) -> Fx;
    /// Sets the scene's day-night time, in minutes after midnight (wrapped
    /// into a day). Jumping doesn't send `Sunrise` or `Sunset`.
    fn set_time_of_day(&mut self, minutes: Fx);
    /// Projects an image (a texture, or a `.material.ron`) onto whatever
    /// is at `at`, a world point on a surface whose normal is `normal`:
    /// bullet holes, scorch marks, footprints. `size` units across and
    /// half as deep; despawned after `lifetime` ticks (0: never), fading
    /// out over its last quarter. Returns its object, whose
    /// [`Decal3D`](crate::Decal3D) can be changed:
    /// `ctx.spawn_decal3d("decals/hole.png", hit.point, hit.normal, Fx::from_subpx(0, 64), 600)`.
    fn spawn_decal3d(
        &mut self,
        path: &str,
        at: FxVec3,
        normal: FxVec3,
        size: Fx,
        lifetime: u32,
    ) -> Option<ObjectId>;
}

/// The sound file at `path`, if the project has one.
fn sound(ctx: &Ctx, path: &str) -> Option<Guid> {
    let db = ctx.assets()?;
    let found = db
        .guid(path)
        .filter(|g| matches!(db.kind(*g), Some(AssetKind::AudioClip | AssetKind::Music)));
    if found.is_none() {
        warn_once(format!("no sound at {path:?}: paths start in assets/, such as sounds/jump.wav"));
    }
    found
}

impl CtxExt for Ctx<'_> {
    fn get<T: Component>(&self, id: ObjectId) -> Option<&T> {
        self.game.scene.get::<T>(id)
    }

    fn get_mut<T: Component>(&mut self, id: ObjectId) -> Option<&mut T> {
        self.game.scene.get_mut::<T>(id)
    }

    fn position(&self, id: ObjectId) -> FxVec2 {
        self.game.scene.world_position(id)
    }

    fn set_position(&mut self, id: ObjectId, at: FxVec2) {
        self.game.scene.set_world_position(id, at);
    }

    fn translate(&mut self, id: ObjectId, delta: FxVec2) {
        let at = self.position(id) + delta;
        self.set_position(id, at);
    }

    fn rotation(&self, id: ObjectId) -> Fx {
        self.game.scene.world_rotation(id)
    }

    fn set_rotation(&mut self, id: ObjectId, degrees: Fx) {
        let scene = &mut self.game.scene;
        let parent = scene.parent(id).map(|p| scene.world_transform(p)).unwrap_or_default();
        if let Some(t) = scene.transform_mut(id) {
            t.rotation = parent.local_rotation(degrees).wrap_deg();
        }
    }

    fn rotate(&mut self, id: ObjectId, delta: Fx) {
        if let Some(t) = self.game.scene.transform_mut(id) {
            t.rotation = (t.rotation + delta).wrap_deg();
        }
    }

    fn scale(&self, id: ObjectId) -> FxVec2 {
        self.game.scene.transform(id).map_or(FxVec2::ONE, |t| t.scale)
    }

    fn set_scale(&mut self, id: ObjectId, scale: FxVec2) {
        if let Some(t) = self.game.scene.transform_mut(id) {
            t.scale = scale;
        }
    }

    fn touching(&self, id: ObjectId) -> Vec<ObjectId> {
        self.game.touching(id)
    }

    fn is_touching(&self, a: ObjectId, b: ObjectId) -> bool {
        self.game.is_touching(a, b)
    }

    fn touches_anything(&self, id: ObjectId) -> bool {
        self.game.touches_anything(id)
    }

    fn held(&self, button: Button) -> bool {
        self.game.seat_input(acting_seat(self)).is_some_and(|i| i.frame().held(button))
    }

    fn pressed(&self, button: Button) -> bool {
        self.game.seat_input(acting_seat(self)).is_some_and(|i| i.just_pressed(button))
    }

    fn buffered(&self, button: Button, ticks: u16) -> bool {
        self.game.seat_input(acting_seat(self)).is_some_and(|i| i.buffered(button, ticks))
    }

    fn consume(&mut self, button: Button) {
        let seat = acting_seat(self);
        if let Some(i) = self.game.seat_input_mut(seat) {
            i.consume(button);
        }
    }

    fn seat(&self) -> u8 {
        acting_seat(self) as u8
    }

    fn seat_of(&self, id: ObjectId) -> Option<u8> {
        crate::seat::seat_of(&self.game.scene, id)
    }

    fn seat_count(&self) -> u8 {
        self.game.seat_count() as u8
    }

    fn seat_action(&self, seat: u8, name: &str) -> bool {
        let button = crate::input::button(name);
        self.game
            .seat_input(seat as usize)
            .is_some_and(|i| button.is_some_and(|b| i.frame().held(b)))
    }

    fn seat_action_pressed(&self, seat: u8, name: &str) -> bool {
        let button = crate::input::button(name);
        self.game
            .seat_input(seat as usize)
            .is_some_and(|i| button.is_some_and(|b| i.just_pressed(b)))
    }

    fn action(&self, name: &str) -> bool {
        crate::input::button(name).is_some_and(|b| self.held(b))
    }

    fn action_pressed(&self, name: &str) -> bool {
        crate::input::button(name).is_some_and(|b| self.pressed(b))
    }

    fn action_buffered(&self, name: &str, ticks: u16) -> bool {
        crate::input::button(name).is_some_and(|b| self.buffered(b, ticks))
    }

    fn consume_action(&mut self, name: &str) {
        if let Some(b) = crate::input::button(name) {
            self.consume(b);
        }
    }

    fn axis_x(&self) -> i32 {
        self.game.seat_input(acting_seat(self)).map_or(0, |i| i.frame().axis_x())
    }

    fn axis_y(&self) -> i32 {
        self.game.seat_input(acting_seat(self)).map_or(0, |i| {
            let f = i.frame();
            f.held(Button::Down) as i32 - f.held(Button::Up) as i32
        })
    }

    fn mouse_delta(&self) -> FxVec2 {
        let (x, y) = self.game.seat_input(acting_seat(self)).map_or((0, 0), |i| i.frame().look());
        FxVec2::from_px(x, y)
    }

    fn hitstop(&mut self, ticks: u16) {
        // With more than one player, one player's hit would freeze the
        // others' game too.
        if self.game.seat_count() > 1 {
            return;
        }
        self.game.hitstop = self.game.hitstop.max(ticks);
    }

    fn set_paused(&mut self, paused: bool) {
        // Nor can one player stop the world for everyone.
        if self.game.seat_count() > 1 && paused {
            return;
        }
        self.game.paused = paused;
    }

    fn paused(&self) -> bool {
        self.game.paused
    }

    fn lock_cursor(&mut self, locked: bool) {
        self.game.cursor_locked = locked;
    }

    fn play_animation(&mut self, id: ObjectId, name: &str) -> bool {
        let Some(animator) = self.game.scene.get::<Animator>(id) else { return false };
        let Some(clip) = animator.named(name) else {
            warn_once(format!("play_animation: no clip called {name:?} in the Animator's clips"));
            return false;
        };
        // Only touch the component when something changes, so asking every
        // tick doesn't copy the scene's animators.
        if (animator.clip != clip || !animator.playing)
            && let Some(animator) = self.game.scene.get_mut::<Animator>(id)
        {
            animator.play(clip);
        }
        true
    }

    fn animation_finished(&self, id: ObjectId) -> bool {
        let Some(animator) = self.game.scene.get::<Animator>(id) else { return false };
        self.assets()
            .and_then(|db| db.load(animator.clip).ok())
            .is_some_and(|clip| animator.finished(&clip))
    }

    fn set_text(&mut self, id: ObjectId, text: impl Into<String>) {
        let text = text.into();
        if self.game.scene.get::<Text>(id).is_some_and(|t| t.text != text)
            && let Some(t) = self.game.scene.get_mut::<Text>(id)
        {
            t.text.clone_from(&text);
        }
        if self.game.scene.get::<crate::ui::UiText>(id).is_some_and(|t| t.text != text)
            && let Some(t) = self.game.scene.get_mut::<crate::ui::UiText>(id)
        {
            t.text = text;
        }
    }

    fn play_sound(&mut self, path: &str) {
        if let Some(clip) = sound(self, path) {
            self.emit(Event::Sound { clip, volume: 100, pan: 0 });
        }
    }

    fn play_sound_at(&mut self, path: &str, at: FxVec2) {
        if let Some(clip) = sound(self, path) {
            let pan = pan_at(&self.game.scene, at);
            self.emit(Event::Sound { clip, volume: 100, pan });
        }
    }

    fn play_sound3d(&mut self, path: &str, at: FxVec3) {
        if let Some(clip) = sound(self, path) {
            let spatial = crate::audio3d::Spatial3D::default();
            self.emit(Event::Sound3D { clip, volume: 100, pitch: 100, at, spatial });
        }
    }

    fn set_volumes(&mut self, master: u8, music: u8, effects: u8) {
        let [master, music, effects] = [master, music, effects].map(|v| v.min(100));
        self.emit(Event::Volumes { master, music, effects });
    }

    fn play(&mut self, id: ObjectId) {
        if let Some(source) = self.game.scene.get::<AudioSource>(id)
            && !source.clip.is_none()
        {
            let pan = if source.spatial {
                pan_at(&self.game.scene, self.game.scene.world_position(id))
            } else {
                0
            };
            let event = Event::Sound { clip: source.clip.guid, volume: source.volume, pan };
            self.emit(event);
        }
        use crate::audio3d::AudioSource3D;
        if let Some(source) = self.game.scene.get::<AudioSource3D>(id)
            && !source.clip.is_none()
        {
            if source.looping {
                // Heard by the audio output while it's set.
                if !source.playing
                    && let Some(source) = self.game.scene.get_mut::<AudioSource3D>(id)
                {
                    source.playing = true;
                }
            } else {
                let event = Event::Sound3D {
                    clip: source.clip.guid,
                    volume: source.volume,
                    pitch: source.pitch,
                    at: crate::script3d::world_position(&self.game.scene, id),
                    spatial: source.spatial(),
                };
                self.emit(event);
            }
        }
    }

    fn stop_audio(&mut self, id: ObjectId) {
        use crate::audio3d::AudioSource3D;
        if self.game.scene.get::<AudioSource3D>(id).is_some_and(|s| s.playing)
            && let Some(source) = self.game.scene.get_mut::<AudioSource3D>(id)
        {
            source.playing = false;
        }
    }

    fn play_particles(&mut self, id: ObjectId) {
        if let Some(p) = self.game.scene.get_mut::<ParticleSystem>(id) {
            p.plays = p.plays.wrapping_add(1);
            p.emitting = true;
        }
        if let Some(p) = self.game.scene.get_mut::<crate::particles3d::ParticleSystem3D>(id) {
            p.plays = p.plays.wrapping_add(1);
            p.emitting = true;
        }
    }

    fn stop_particles(&mut self, id: ObjectId) {
        if self.game.scene.get::<ParticleSystem>(id).is_some_and(|p| p.emitting)
            && let Some(p) = self.game.scene.get_mut::<ParticleSystem>(id)
        {
            p.emitting = false;
        }
        use crate::particles3d::ParticleSystem3D;
        if self.game.scene.get::<ParticleSystem3D>(id).is_some_and(|p| p.emitting)
            && let Some(p) = self.game.scene.get_mut::<ParticleSystem3D>(id)
        {
            p.emitting = false;
        }
    }

    fn clear_trail(&mut self, id: ObjectId) {
        if let Some(t) = self.game.scene.get_mut::<TrailRenderer>(id) {
            t.points.clear();
        }
    }

    fn drop_through(&mut self, id: ObjectId) {
        if let Some(rb) = self.game.scene.get_mut::<physics::Rigidbody>(id) {
            rb.drop_through = physics::DROP_THROUGH_TICKS;
        }
    }

    fn play_music(&mut self, path: &str) {
        if let Some(clip) = sound(self, path) {
            self.emit(Event::Music { clip, volume: 100 });
        }
    }

    fn stop_music(&mut self) {
        self.emit(Event::StopMusic);
    }

    fn load_scene(&mut self, path: &str) {
        self.game.next_scene = Some(path.to_owned());
    }

    fn keep_across_scenes(&mut self, id: ObjectId) {
        self.game.keep(id);
    }

    fn find(&self, name: &str) -> Option<ObjectId> {
        let scene = &self.game.scene;
        let all = scene.walk();
        // From an object of a seat, that seat's own objects first.
        if let Some(root) = self.current().and_then(|c| crate::seat::seat_root(scene, c))
            && let Some(id) = all
                .iter()
                .copied()
                .find(|&id| scene.name(id) == Some(name) && crate::seat::is_under(scene, id, root))
        {
            return Some(id);
        }
        all.into_iter().find(|id| scene.name(*id) == Some(name))
    }

    fn find_with_tag(&self, tag: &str) -> Option<ObjectId> {
        let scene = &self.game.scene;
        let all = scene.walk();
        if let Some(root) = self.current().and_then(|c| crate::seat::seat_root(scene, c))
            && let Some(id) = all
                .iter()
                .copied()
                .find(|&id| self.has_tag(id, tag) && crate::seat::is_under(scene, id, root))
        {
            return Some(id);
        }
        all.into_iter().find(|id| self.has_tag(*id, tag))
    }

    fn find_all_with_tag(&self, tag: &str) -> Vec<ObjectId> {
        let scene = &self.game.scene;
        scene.walk().into_iter().filter(|id| self.has_tag(*id, tag)).collect()
    }

    fn has_tag(&self, id: ObjectId, tag: &str) -> bool {
        !tag.is_empty() && self.game.scene.object(id).is_some_and(|o| o.tag == tag)
    }

    fn set_tag(&mut self, id: ObjectId, tag: &str) {
        if self.game.scene.object(id).is_some_and(|o| o.tag != tag)
            && let Some(o) = self.game.scene.object_mut(id)
        {
            o.tag = tag.to_owned();
        }
    }

    fn preload(&mut self, path: &str) {
        let Some(db) = self.assets() else { return };
        let Some(guid) = db.guid(path).filter(|g| db.kind(*g) == Some(AssetKind::Prefab)) else {
            warn_once(format!("ctx.preload: no prefab at {path:?}"));
            return;
        };
        let Some(prefabs) = self.game.prefabs.0.clone() else { return };
        match prefabs.with(db).template(Handle::new(guid)) {
            Ok(template) => preload_scene_assets(db, &template.scene),
            Err(e) => warn_once(format!("ctx.preload({path:?}): {e}")),
        }
    }

    fn preload_scene(&mut self, path: &str) {
        let Some(db) = self.assets() else { return };
        let Some(registry) = self.game.prefabs.0.as_ref().map(|p| p.registry().clone()) else {
            return;
        };
        if db.guid(path).is_none_or(|g| db.kind(g) != Some(AssetKind::Scene)) {
            warn_once(format!("ctx.preload_scene: no scene at {path:?}"));
            return;
        }
        {
            let mut ready = READY_SCENES.lock().expect("ready scenes");
            if ready.iter().any(|(p, _)| p == path) {
                return;
            }
            // Claimed now (with no scene yet), so it's only read once.
            ready.push((path.to_owned(), None));
        }
        let path = path.to_owned();
        let work = move |db: &AssetDb| {
            let scene = crate::player::load_scene(db, &registry, &path);
            if let Ok(scene) = &scene {
                preload_scene_assets(db, scene);
            }
            let mut ready = READY_SCENES.lock().expect("ready scenes");
            match (scene, ready.iter_mut().find(|(p, _)| *p == path)) {
                (Ok(scene), Some(slot)) => slot.1 = Some(scene),
                (Err(e), _) => {
                    log::warn!("ctx.preload_scene({path:?}): {e}");
                    ready.retain(|(p, _)| *p != path);
                }
                _ => {}
            }
        };
        // The game's window holds the database for the whole run, so a
        // thread can borrow it; anywhere else it's done here and now.
        match crate::DB.get().filter(|d| std::ptr::eq(*d, db)) {
            Some(db) => {
                std::thread::spawn(move || work(db));
            }
            None => work(db),
        }
    }

    fn scene_ready(&self, path: &str) -> bool {
        READY_SCENES.lock().expect("ready scenes").iter().any(|(p, s)| p == path && s.is_some())
    }

    fn spawn(&mut self, path: &str, at: FxVec2) -> Option<ObjectId> {
        let db = self.assets()?;
        let Some(guid) = db.guid(path).filter(|g| db.kind(*g) == Some(AssetKind::Prefab)) else {
            warn_once(format!(
                "no prefab at {path:?}: paths start in assets/, such as prefabs/bullet.prefab.ron"
            ));
            return None;
        };
        let Some(prefabs) = self.game.prefabs.0.clone() else {
            warn_once(
                "ctx.spawn: the world has no component registry (call World::use_registry)".into(),
            );
            return None;
        };
        match prefabs.with(db).template(Handle::new(guid)) {
            Ok(template) => Some(prefab::instantiate(&mut self.game.scene, &template, at, None)),
            Err(e) => {
                warn_once(format!("ctx.spawn({path:?}): {e}"));
                None
            }
        }
    }

    fn set_active(&mut self, id: ObjectId, active: bool) {
        if self.game.scene.object(id).is_some_and(|o| o.active != active)
            && let Some(o) = self.game.scene.object_mut(id)
        {
            o.active = active;
        }
    }

    fn clicked(&self, id: ObjectId) -> bool {
        self.game.ui.clicked.contains(&id)
    }

    fn set_ui_color(&mut self, id: ObjectId, color: Rgba8) {
        let scene = &mut self.game.scene;
        if scene.has::<crate::ui::UiImage>(id) {
            if scene.get::<crate::ui::UiImage>(id).is_some_and(|i| i.color != color)
                && let Some(i) = scene.get_mut::<crate::ui::UiImage>(id)
            {
                i.color = color;
            }
        } else if scene.get::<crate::ui::UiText>(id).is_some_and(|t| t.color != color)
            && let Some(t) = scene.get_mut::<crate::ui::UiText>(id)
        {
            t.color = color;
        }
    }

    fn set_ui_sprite(&mut self, id: ObjectId, sprite: &str) {
        if self.game.scene.get::<crate::ui::UiImage>(id).is_some_and(|i| i.sprite != sprite)
            && let Some(i) = self.game.scene.get_mut::<crate::ui::UiImage>(id)
        {
            sprite.clone_into(&mut i.sprite);
        }
    }

    fn slider_value(&self, id: ObjectId) -> i32 {
        self.game.scene.get::<crate::ui::UiSlider>(id).map_or(0, |s| s.value)
    }

    fn set_slider_value(&mut self, id: ObjectId, value: i32) {
        if let Some(s) = self.game.scene.get::<crate::ui::UiSlider>(id)
            && s.snapped(value) != s.value
        {
            let value = s.snapped(value);
            if let Some(s) = self.game.scene.get_mut::<crate::ui::UiSlider>(id) {
                s.value = value;
            }
        }
    }

    fn toggle_on(&self, id: ObjectId) -> bool {
        self.game.scene.get::<crate::ui::UiToggle>(id).is_some_and(|t| t.on)
    }

    fn set_toggle(&mut self, id: ObjectId, on: bool) {
        if self.game.scene.get::<crate::ui::UiToggle>(id).is_some_and(|t| t.on != on)
            && let Some(t) = self.game.scene.get_mut::<crate::ui::UiToggle>(id)
        {
            t.on = on;
        }
    }

    fn set_interactable(&mut self, id: ObjectId, interactable: bool) {
        let scene = &mut self.game.scene;
        if let Some(b) = scene.get_mut::<crate::ui::UiButton>(id) {
            b.interactable = interactable;
        }
        if let Some(t) = scene.get_mut::<crate::ui::UiToggle>(id) {
            t.interactable = interactable;
        }
        if let Some(s) = scene.get_mut::<crate::ui::UiSlider>(id) {
            s.interactable = interactable;
        }
    }

    fn select_ui(&mut self, id: Option<ObjectId>) {
        self.game.ui.selected = id.filter(|&i| crate::ui::is_selectable(&self.game.scene, i));
    }

    fn selected_ui(&self) -> Option<ObjectId> {
        self.game.ui.selected
    }

    fn pointer_over_ui(&self) -> bool {
        self.game.ui.over_ui
    }

    fn show_screen(&mut self, screen: ObjectId) {
        let world = &mut *self.game;
        world.ui.open(&mut world.scene, screen);
    }

    fn screen_back(&mut self, canvas: ObjectId) -> bool {
        let world = &mut *self.game;
        world.ui.back(&mut world.scene, canvas)
    }

    fn current_screen(&self, canvas: ObjectId) -> Option<ObjectId> {
        self.game.ui.current_screen(canvas)
    }

    fn position3d(&self, id: ObjectId) -> FxVec3 {
        script3d::position(&self.game.scene, id)
    }

    fn set_position3d(&mut self, id: ObjectId, at: FxVec3) {
        script3d::set_position(&mut self.game.scene, id, at);
    }

    fn translate3d(&mut self, id: ObjectId, delta: FxVec3) {
        let at = self.position3d(id) + delta;
        self.set_position3d(id, at);
    }

    fn world_position3d(&self, id: ObjectId) -> FxVec3 {
        script3d::world_position(&self.game.scene, id)
    }

    fn rotation3d(&self, id: ObjectId) -> FxVec3 {
        script3d::rotation(&self.game.scene, id)
    }

    fn set_rotation3d(&mut self, id: ObjectId, degrees: FxVec3) {
        script3d::set_rotation(&mut self.game.scene, id, degrees);
    }

    fn rotate3d(&mut self, id: ObjectId, delta: FxVec3) {
        let degrees = self.rotation3d(id) + script3d::wrap(delta);
        self.set_rotation3d(id, degrees);
    }

    fn forward3d(&self, id: ObjectId) -> FxVec3 {
        script3d::world_direction(&self.game.scene, id, FxVec3::FORWARD)
    }

    fn right3d(&self, id: ObjectId) -> FxVec3 {
        script3d::world_direction(&self.game.scene, id, FxVec3::RIGHT)
    }

    fn up3d(&self, id: ObjectId) -> FxVec3 {
        script3d::world_direction(&self.game.scene, id, FxVec3::UP)
    }

    fn look_at3d(&mut self, id: ObjectId, target: FxVec3) {
        script3d::look_at(&mut self.game.scene, id, target);
    }

    fn distance3d(&self, a: ObjectId, b: ObjectId) -> Fx {
        self.world_position3d(a).distance(self.world_position3d(b))
    }

    fn raycast3d(
        &self,
        origin: FxVec3,
        direction: FxVec3,
        max_distance: Fx,
        mask: u32,
        include_triggers: bool,
    ) -> Option<crate::RaycastHit3D> {
        crate::physics3d::raycast(
            &self.game.scene,
            origin,
            direction,
            max_distance,
            mask,
            include_triggers,
        )
    }

    fn move_character3d(&mut self, id: ObjectId, motion: FxVec3) -> u8 {
        let motion = reign::physics::precise::P3::from_fx(motion);
        crate::physics3d::character3d::move_character(self, id, motion).flags
    }

    fn simple_move3d(&mut self, id: ObjectId, velocity: FxVec3) -> bool {
        crate::physics3d::character3d::simple_move(self, id, velocity)
    }

    fn move_and_slide3d(&mut self, id: ObjectId, velocity: FxVec3) -> crate::MoveResult3D {
        crate::physics3d::move_and_slide(&mut self.game.scene, id, velocity)
    }

    fn add_force3d(&mut self, id: ObjectId, force: FxVec3) {
        crate::physics3d::add_force(&mut self.game.scene, id, force);
    }

    fn add_force_at3d(&mut self, id: ObjectId, force: FxVec3, point: FxVec3) {
        crate::physics3d::add_force_at(&mut self.game.scene, id, force, point);
    }

    fn add_torque3d(&mut self, id: ObjectId, torque: FxVec3) {
        crate::physics3d::add_torque(&mut self.game.scene, id, torque);
    }

    fn angular_velocity3d(&self, id: ObjectId) -> FxVec3 {
        self.game.scene.get::<crate::Rigidbody3D>(id).map_or(FxVec3::ZERO, |b| b.angular_velocity)
    }

    fn set_angular_velocity3d(&mut self, id: ObjectId, degrees_per_second: FxVec3) {
        if let Some(b) = self.game.scene.get_mut::<crate::Rigidbody3D>(id)
            && b.angular_velocity != degrees_per_second
        {
            b.angular_velocity = degrees_per_second;
        }
    }

    fn joint_force3d(&self, id: ObjectId) -> FxVec3 {
        crate::physics3d::joints3d::joint_force(&self.game.scene, id)
    }

    fn break_joint3d(&mut self, id: ObjectId) {
        crate::physics3d::joints3d::break_joint(&mut self.game.scene, id);
    }

    fn terrain_height3d(&self, x: Fx, z: Fx) -> Option<Fx> {
        crate::terrain::height_at(&self.game.scene, x, z)
    }

    fn ocean_height3d(&self, x: Fx, z: Fx) -> Option<Fx> {
        crate::ocean::height_at(&self.game.scene, x, z)
    }

    fn play_animation3d(&mut self, id: ObjectId, clip: &str, fade: Fx) -> bool {
        let Some(a) = self.game.scene.get::<crate::Animator3D>(id) else { return false };
        if a.clip == clip && a.playing {
            return true;
        }
        let (looping, speed) = (a.looping, a.speed);
        let fade = crate::animation3d::fade_from_seconds(fade);
        if let Some(a) = self.game.scene.get_mut::<crate::Animator3D>(id) {
            a.crossfade(clip, looping, speed, fade);
        }
        true
    }

    fn set_anim_param3d(&mut self, id: ObjectId, name: &str, value: i32) {
        let Some(a) = self.game.scene.get::<crate::Animator3D>(id) else { return };
        if a.parameters.get(name) != Some(&value)
            && let Some(a) = self.game.scene.get_mut::<crate::Animator3D>(id)
        {
            a.parameters.insert(name.to_owned(), value);
        }
    }

    fn set_anim_trigger3d(&mut self, id: ObjectId, name: &str) {
        self.set_anim_param3d(id, name, 1);
    }

    fn anim_param3d(&self, id: ObjectId, name: &str) -> i32 {
        self.game
            .scene
            .get::<crate::Animator3D>(id)
            .and_then(|a| a.parameters.get(name).copied())
            .unwrap_or(0)
    }

    fn anim_state3d(&self, id: ObjectId) -> String {
        self.game.scene.get::<crate::Animator3D>(id).map(|a| a.state.clone()).unwrap_or_default()
    }

    fn set_destination3d(&mut self, id: ObjectId, point: FxVec3) {
        if let Some(a) = self.game.scene.get_mut::<crate::NavAgent3D>(id) {
            a.set_destination(point);
        }
    }

    fn stop_agent3d(&mut self, id: ObjectId) {
        if let Some(a) = self.game.scene.get_mut::<crate::NavAgent3D>(id) {
            a.stop();
        }
    }

    fn agent_arrived3d(&self, id: ObjectId) -> bool {
        self.game
            .scene
            .get::<crate::NavAgent3D>(id)
            .is_some_and(|a| a.status == crate::NavStatus::Arrived)
    }

    fn find_path3d(&self, from: FxVec3, to: FxVec3) -> Option<Vec<FxVec3>> {
        crate::navmesh::find_path(&self.game.scene, from, to)
    }

    fn nearest_walkable3d(&self, point: FxVec3) -> Option<FxVec3> {
        crate::navmesh::nearest_walkable(&self.game.scene, point)
    }

    fn time_of_day(&self) -> Fx {
        crate::daynight::scene_cycle(&self.game.scene).map_or(Fx::ZERO, |c| c.time_of_day)
    }

    fn set_time_of_day(&mut self, minutes: Fx) {
        let first = self.game.scene.iter::<crate::DayNightCycle>().next().map(|(id, _)| id);
        if let Some(c) = first.and_then(|id| self.game.scene.get_mut::<crate::DayNightCycle>(id)) {
            c.set_time(minutes);
        }
    }

    fn spawn_decal3d(
        &mut self,
        path: &str,
        at: FxVec3,
        normal: FxVec3,
        size: Fx,
        lifetime: u32,
    ) -> Option<ObjectId> {
        let db = self.assets()?;
        let guid = db.guid(path);
        let (material, texture) = match guid.and_then(|g| db.kind(g).map(|k| (g, k))) {
            Some((g, AssetKind::Material)) => (Handle::new(g), Handle::NONE),
            Some((g, AssetKind::Texture)) => (Handle::NONE, Handle::new(g)),
            _ => {
                warn_once(format!(
                    "ctx.spawn_decal3d: no texture or material at {path:?} (paths start in assets/)"
                ));
                return None;
            }
        };
        let scene = self.game.scene_mut();
        Some(crate::decal::spawn(scene, material, texture, at, normal, size, lifetime))
    }
}

/// Keys and mouse buttons held, turned into each tick's buttons, the
/// mouse motion since the last tick, and the UI pointer.
#[derive(Default)]
pub struct Keyboard {
    held: Vec<KeyCode>,
    mouse: Vec<MouseButton>,
    look: (f64, f64),
    /// The cursor in screen pixels (see [`Keyboard::cursor`]).
    cursor: Option<(f32, f32)>,
    /// The size of the screen the cursor is on.
    screen: (u32, u32),
    pointer: crate::ui::host::PointerHost,
}

impl Keyboard {
    pub fn event(&mut self, event: &WindowEvent) {
        match event {
            WindowEvent::KeyboardInput { event, .. } => {
                let PhysicalKey::Code(code) = event.physical_key else { return };
                if event.state == ElementState::Pressed && !event.repeat {
                    crate::input::hear_key(code);
                }
                match event.state {
                    ElementState::Pressed if !self.held.contains(&code) => self.held.push(code),
                    ElementState::Released => self.held.retain(|k| *k != code),
                    _ => {}
                }
            }
            WindowEvent::MouseInput { state, button, .. } => match state {
                ElementState::Pressed if !self.mouse.contains(button) => {
                    crate::input::hear_mouse(*button);
                    self.mouse.push(*button)
                }
                ElementState::Released => self.mouse.retain(|b| b != button),
                _ => {}
            },
            WindowEvent::Focused(false) => self.clear(),
            _ => {}
        }
    }

    pub fn clear(&mut self) {
        self.held.clear();
        self.mouse.clear();
        self.look = (0.0, 0.0);
    }

    /// Where the cursor is, in the pixels of the screen the game draws
    /// into (`screen` big), or `None` when it's off it: what the UI pointer
    /// hit-tests. Hosts call this on each cursor move.
    pub fn cursor(&mut self, at: Option<(f32, f32)>, screen: (u32, u32)) {
        self.cursor = at;
        self.screen = screen;
    }

    /// [`Keyboard::frame`] with the UI pointer for `scene`: which element
    /// the cursor is over and whether the left button is held. While the
    /// pointer is on UI, the mouse buttons don't press the game's actions.
    pub fn frame_with_ui(&mut self, pads: Option<&reign::app::Pads>, scene: &Scene) -> InputFrame {
        // Binding a mouse button mustn't also click the screen under it.
        let quiet = crate::input::quiet(&self.held, &self.mouse, pads);
        let down = !quiet && self.mouse.contains(&MouseButton::Left);
        let pointer = self.pointer.pointer(
            scene,
            self.screen,
            self.cursor,
            down,
            &crate::ui::layout::font_cells,
        );
        if pointer.index().is_none() {
            let mut frame = self.frame(pads);
            frame.set_pointer(pointer);
            return frame;
        }
        let mouse = std::mem::take(&mut self.mouse);
        let mut frame = self.frame(pads);
        self.mouse = mouse;
        frame.set_pointer(pointer);
        frame
    }

    /// Raw mouse motion from the window; the next tick carries it.
    pub fn mouse_motion(&mut self, dx: f64, dy: f64) {
        self.look.0 += dx;
        self.look.1 += dy;
    }

    #[cfg(test)]
    pub fn press_for_tests(&mut self, keys: &[KeyCode]) {
        self.held.extend_from_slice(keys);
    }

    /// The actions the held keys, mouse buttons and the pads trigger this
    /// tick, by the project's `input.ron`, and the whole counts of mouse
    /// motion since the last tick (fractions wait for the next).
    pub fn frame(&mut self, pads: Option<&reign::app::Pads>) -> InputFrame {
        let mut frame = crate::input::frame(&self.held, &self.mouse, pads);
        let (dx, dy) = (self.look.0.trunc(), self.look.1.trunc());
        self.look = (self.look.0 - dx, self.look.1 - dy);
        frame.set_look(dx as i32, dy as i32);
        frame
    }
}

/// [`CtxExt::touching`] without a running tick.
#[cfg(test)]
pub fn touching_for_tests(world: &World, id: ObjectId) -> Vec<ObjectId> {
    world.touching(id)
}

/// Decodes (in parallel) every model, material and texture `scene`'s mesh
/// renderers and 3D particle systems use, into the asset cache.
/// Scenes [`Ctx::preload_scene`] has read (or is reading: `None`), by path.
static READY_SCENES: std::sync::Mutex<Vec<(String, Option<Scene>)>> =
    std::sync::Mutex::new(Vec::new());

/// A scene [`Ctx::preload_scene`] finished reading, taken out; `None` if it
/// isn't ready (then it's read now, as before). Any other ready scene is
/// dropped: a scene is only kept ready until the next load.
fn take_ready_scene(path: &str) -> Option<Scene> {
    let mut ready = READY_SCENES.lock().expect("ready scenes");
    let found = ready.iter().position(|(p, s)| p == path && s.is_some());
    let scene = found.and_then(|i| ready.swap_remove(i).1);
    ready.retain(|(_, s)| s.is_none());
    scene
}

fn preload_scene_assets(db: &AssetDb, scene: &Scene) {
    use reign::assets::{Material, Texture};
    let mut meshes = Vec::new();
    let mut materials = Vec::new();
    let mut textures: Vec<Handle<Texture>> = Vec::new();
    for (_, m) in scene.iter::<crate::scene3d::MeshRenderer>() {
        meshes.push(m.mesh);
        materials.push(m.material);
        materials.extend(m.materials.iter().copied());
    }
    for (_, p) in scene.iter::<crate::particles3d::ParticleSystem3D>() {
        textures.push(p.texture);
    }
    db.preload(meshes.iter().copied());
    db.preload(materials.iter().copied());
    let mut maps = |m: &Material| {
        textures.extend([
            m.base_map,
            m.emission_map,
            m.normal_map,
            m.metallic_map,
            m.occlusion_map,
        ]);
    };
    for h in materials.iter().filter(|h| !h.is_none()) {
        if let Ok(m) = db.load(*h) {
            maps(&m);
        }
    }
    for h in meshes.iter().filter(|h| !h.is_none()) {
        if let Ok(mesh) = db.load(*h) {
            mesh.materials.iter().for_each(&mut maps);
        }
    }
    db.preload(textures);
}
