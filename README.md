# Reign Engine

A deterministic 2D engine in Rust (wgpu + winit), with a Unity-style editor:
scenes of game objects and components, reflection-driven Inspector, Project
browser with hot reload, Tilemap painter, Sprite slicer, Animation editor and
Particle editor.

## Download

- **Windows:** [ReignSetup.exe](https://github.com/AshtonJackson-LS/reign-engine/releases/latest/download/ReignSetup.exe)
  ([ARM64](https://github.com/AshtonJackson-LS/reign-engine/releases/latest/download/ReignSetup-arm64.exe))
  installs Reign Hub for your user (Start menu, Desktop, and Uninstall in
  Settings → Apps; no administrator rights). Windows may say "Windows
  protected your PC": click **More info → Run anyway**.
- **macOS** (Apple Silicon and Intel): [reign-macos.zip](https://github.com/AshtonJackson-LS/reign-engine/releases/latest/download/reign-macos.zip).
  Move **Reign Hub** to Applications, then right-click it → **Open** the first time.
- **Linux:** [x64](https://github.com/AshtonJackson-LS/reign-engine/releases/latest/download/reign-linux-x64.tar.gz)
  or [ARM64](https://github.com/AshtonJackson-LS/reign-engine/releases/latest/download/reign-linux-arm64.tar.gz).
  Unpack and run `./reign-hub`.

Reign Hub keeps itself up to date: it installs new releases in the
background and shows a green arrow to restart into them. Turn on **Beta
updates** in its Settings to get each change as soon as it's merged. Writing your own
components needs [Rust](https://rustup.rs).

Making releases: see [RELEASING.md](RELEASING.md).

## Layout

| Path | What it is |
| --- | --- |
| `engine/reign` | The facade crate: one dependency that re-exports every engine crate. |
| `engine/reign_core` | Fixed-point math, input, clock, RNG: the deterministic simulation primitives. |
| `engine/reign_scene`, `reign_derive` | Scenes, game objects, components, reflection, scene files. |
| `engine/reign_behaviour` | Per-object scripts run in fixed stages, with messages. |
| `engine/reign_assets` | GUIDs, `.meta` files, handles, prefabs, hot reload, packing. |
| `engine/reign_render` | wgpu renderer: 640x360 pixel target, integer upscale, post effects. |
| `engine/reign_particles` | Particle systems: plays and draws `*.particles.ron` effects. |
| `engine/reign_app` | Window, event loop, fixed-tick loop, gamepads. |
| `engine/reign_physics`, `reign_combat`, `reign_audio`, `reign_net` | Platformer physics, frame-data combat, audio mixing, rollback netcode. |
| `engine/reign_editor` | The editor shell (egui). |
| `app` | `reign-engine`: the editor around a project folder, with no game attached. |
| `hub` | `reign-hub`: Reign Hub, the launcher that creates, lists and opens projects. Also `reign-release`, which signs releases. |
| `installer` | `ReignSetup.exe`, the Windows installer, and the install/uninstall steps the hub shares. |
| `engine/reign_build` | Project tooling with no dependencies: registers `src/components/` from a project's `build.rs`, writes project and component templates, finds code editors. |

See [docs/ENGINE.md](docs/ENGINE.md) for the scene/component/asset model.

## Reign Hub

`scripts/bundle-macos.sh` builds `dist/Reign Hub.app` (universal: Apple
Silicon and Intel), which holds both the hub and the editor. Open it to make a new project, add an existing folder, or
open a project (double-click or Open) in the editor. The project list is kept
in `~/Library/Application Support/Reign Engine/hub.ron`. A project folder is
marked by `ReignProject.ron` (name and engine version).

For UI checks without a screen, `REIGN_HUB_SNAPSHOTS=<dir> reign-hub` plays a
fixed script (intro frames, each page, the New project and Engine version
dialogs), saves PNGs of the hub's window into `<dir>` and quits. Fonts are
Bebas Neue and Inter, both under the SIL Open Font License
(`hub/assets/fonts/`).

### Installing, updates and engine versions

On Windows, `ReignSetup.exe` (the `installer` crate) installs the hub and
editor to `%LOCALAPPDATA%\Programs\Reign Engine`, with shortcuts and a
Settings → Apps entry whose Uninstall runs `reign-hub.exe --uninstall`.
`update-reign.bat` builds it from your checkout and installs it.

When the hub starts it asks its repository's GitHub Releases for a newer
version. If there is one, it downloads this platform's archive
(`PACKAGE` in `hub/src/update.rs`), checks its signature against the public
key built into the hub (`hub/src/signing.rs`), swaps the new programs in
beside itself and shows a green arrow that restarts into them. Settings →
**Install updates automatically** off makes it wait for a click on the arrow
instead. The **Engine** dropdown (About page) picks what the hub follows:
**Official release (main)**; **Beta release**, which also takes betas
(`v0.3.0-beta.4`), built from every merge to `main`; or **Local version**,
which never updates and opens projects with an editor built from an engine
folder on this computer (type or paste its path, or **Browse…**), on
whatever branch you have checked out there. Projects with code are pointed
at that folder before they build. Debug builds and builds inside a Cargo
`target` folder never update on their own. `REIGN_NO_UPDATE_CHECK=1` turns
the check off; `REIGN_UPDATE_FAKE=9.9.9` shows the arrow, for UI checks.
While an update (or an engine version from **Engine version…**) downloads, a
window shows a bar, how much has arrived of the whole, the speed and the time
left, with **Cancel**; closing it doesn't stop the download, and the green
arrow brings it back. When an update has installed, a window offers **Restart
now** or **Later**. `REIGN_DOWNLOAD_BASE=http://127.0.0.1:8765` takes release
files from `<base>/<tag>/<file>` instead of GitHub, to try the window against
a slow local server (the signature check still applies, so an unsigned file is
never installed).
How releases are made, and forks: [RELEASING.md](RELEASING.md).

Each project records its engine version (••• → **Engine version…** changes
it, from the repository's releases). A project without code opens in that
version's editor, downloaded into `versions/` beside the hub when it isn't
the hub's own. A project with code builds its editor against what its
Cargo.toml names: a release's git tag, or a local engine checkout.

The hub starts a project's editor with the project folder as its only
argument. A game that writes its own editor binary around
`reign::editor::run_editor` and reads its own flags should read them from
`reign::editor::game_args()`, which leaves that folder out; otherwise the
editor exits on an argument it doesn't know.
If an editor the hub started exits with an error, the hub's status bar
says so with the most telling line of its output (it has no console of its
own); the rest goes to the hub's log.

The hub (and the editor's Reload and Export Game) builds a project with
plain `cargo build --bin <crate>-editor` / `--bin <crate>-game`. A project
that keeps its editor behind a Cargo feature names the features in its
`Cargo.toml`, and Cargo is asked where the build lands, so a project inside
a larger workspace or with its own `target-dir` works too:

```toml
[package.metadata.reign]
editor-features = ["editor"]   # what the hub and Reload build the editor with
game-features = []             # what Export Game builds the game with
```

## Running the editor directly

```bash
cargo run --release -- ~/ReignProjects/MyGame
```

or build the macOS app into `dist/`:

```bash
scripts/bundle-macos.sh
```

A project is a folder with an `assets/` directory; scenes are
`assets/scenes/*.scene.ron`, and `main.scene.ron` opens at startup (an empty
one with a camera is made if missing). With no folder given, the editor uses
`~/ReignProjects/Default`.

The standalone editor's built-in components: `Camera` (centres the Game
view), `SpriteRenderer` (one sprite of a sprite sheet, with a tint colour and
an optional stretched size), `Image` (a whole texture), `Animator`, `Text`,
`AudioSource`, `ParticleSystem`, `TilemapRenderer`, and the physics
components below. Every
project gets `assets/Reign/Shapes` (Square, Circle, Triangle, Diamond,
Hexagon, Capsule, Rounded Square) and `assets/Reign/Font`, a 5 by 7 pixel
font, with fixed GUIDs, so they work the same in any project.

## Writing components

Components are Rust, like Unity's C# scripts. In the editor, **Scripts → New
Component…** asks for a name and writes `src/components/<name>.rs` from a
template, opens it in your code editor, and rebuilds. The first time, it
also turns the project into a Rust crate:

```text
MyGame/
  Cargo.toml        the crate; its binary is MyGame's own editor
  build.rs          reign_build::components(): registers src/components/
  src/main.rs       reign_engine::run(my_game::scripts())
  src/lib.rs        includes the generated registration
  src/components/   one file per component: add files, nothing else to list
```

The dialog starts from a template: a blank **Behaviour**, plain **Data**,
**Platformer Movement** (run and jump on a Rigidbody, with acceleration,
coyote time, jump buffering and short hops) or **Top-down Movement**
(eight-way, even on diagonals, stopped by walls when it has a Rigidbody).
The templates live in `engine/reign_build/templates/` and the engine's
tests compile and play them as-is. A Rigidbody's `grounded` flag says
whether it's standing on something.

A component is a `#[derive(Component)]` struct (its public fields show in
the Inspector); `impl Behaviour<World> for It` gives it `start`,
`fixed_update` (120 Hz), `late_update` and `on_message`, and `gizmos` to draw
helper lines in the Scene view (below). Files start with
`use reign_engine::prelude::*;`, which brings in the engine types plus
shortcuts such as `ctx.get::<T>(me)`, `ctx.translate(me, delta)`,
`ctx.axis_x()` and `ctx.pressed(Button::Jump)` (arrows/WASD, Space, J/K/L).

**Gizmos** (Unity's `OnDrawGizmos`) are lines a component draws in the editor's
Scene view (stopped or playing; never the Game view), to show what it does: a range, a patrol
path, an aim direction. Implement `fn gizmos(scene: &Scene, me: ObjectId, g: &mut Gizmos)`
in the component's `impl Behaviour<World>` and draw with `g.set_color(Rgba8::rgb(..))`,
`g.line(a, b)`, `g.polyline(&points, closed)`, `g.rect(x, y, w, h)`, `g.circle(center, radius)`,
`g.cross(center, half)` and `g.arrow(from, to)`, all in world pixels. Gizmos are one
screen pixel wide at any zoom, are never drawn in the Game view or an exported game, and can't change
the scene. The editor also shows each camera's view and a marker at each particle emitter;
the editor's debug panel has "Show gizmos" and "Show tile grid" checkboxes.

**Input** is a list of named actions in `assets/input.ron` (up to 10),
each bound to keys, mouse buttons and gamepad buttons and sticks; edit them
in **Scripts → Input Actions…** (or **Edit bindings…** in the Input section
of **Project → Project Settings…**, which lists them): press **+** and then the key, pad button
or stick direction (or click a mouse button in the box), or click a binding
to change it. An input belongs to one action: binding it elsewhere moves it,
and changing a binding to another action's swaps the two. Scripts read
`ctx.action("Jump")`, `ctx.action_pressed("Interact")`,
`ctx.action_buffered(..)`, `ctx.axis_x()` and `ctx.mouse_delta()`
(mouse motion, recorded like the buttons; `ctx.lock_cursor(true)` hides
and holds the cursor for mouse look). The simulation only ever sees
which actions are held (and how far the mouse moved) each tick, so
rebinding never affects replays.

**Hitstop**: `ctx.hitstop(5)` freezes the whole game for that many ticks
once the tick ends, the weight behind a kill or a heavy hit. Nothing moves,
animates or runs scripts; sounds play on, and input given during the freeze
(a tap, mouse motion) arrives on the first tick after, so nothing is lost.
Two asks keep the longer; entering a scene clears it.

**Collisions** reach a Behaviour's `on_message` as
`Message::CollisionEnter(other)` / `CollisionExit` (solid colliders touching)
and `TriggerEnter` / `TriggerExit` (a collider with `is_trigger` overlapping
something); `ctx.touching(me)` lists current contacts, and
`ctx.is_touching(me, other)` and `ctx.touches_anything(me)` answer yes or
no without making a list. BoxCollider `layer` (0-31) and `mask` choose what
interacts with what. One of each pair needs a Rigidbody.

A **CircleCollider** (`radius`, `offset`, `is_trigger`, `layer`, `mask`) collides with boxes,
circles and tiles, and rolls off corners and slopes. `friction` and `bounciness` (percent) go on
the Rigidbody and every collider; where two surfaces meet, the larger wins. Friction 0, the
default, slides forever. A collider on a child object without its own Rigidbody belongs to the
nearest ancestor's body: it moves with it and stops it, and contact messages go to the child and,
once a tick, to the body. In tilemaps `/` and `\` are 45° slopes bodies walk up and down, and
`ctx.drop_through(me)` lets a body fall through one-way platforms (`-` tiles, and BoxColliders
with `one_way`) for a quarter second: call it on Down + Jump.

**Animation:** an `Animator` on an object with a `SpriteRenderer` plays an
animation clip (`*.anim.ron`, made in the Animation tab): each frame replaces
the sprite that's drawn. List clips by name in its `clips` and switch with
`ctx.play_animation(me, "run")`, which is safe to call every tick.
`speed` is a percentage. A frame's event arrives in `on_message` as a
message with that name (`msg.body.is("step")`), and a clip that doesn't
loop sends `"AnimationFinished"`; `ctx.animation_finished(me)` asks the
same. Dragging a clip from the Project panel into the Scene view makes an
animated sprite in one step: a `SpriteRenderer` on the clip's sheet and an
`Animator` playing it.

**Text:** GameObject → 2D Object → Text. A `Text` draws with the built-in
font (or any `*.font.ron`), with a colour, a whole-pixel `scale`, left,
centre or right alignment, and `screen` to pin it to the view (a score)
instead of the world. `effect` puts a `Shadow` or an `Outline` in
`effect_color` behind it (one font pixel out), so it reads over busy
backgrounds. `ctx.set_text(me, format!("Score: {score}"))` changes it.

**UI (Canvas).** GameObject → UI makes a Canvas, Panel, Image, Text, Button,
Toggle, Slider and the layout groups, as Unity's uGUI. A `Canvas` is the root:
`ScreenOverlay` draws over the whole window in the window's own pixels (not
the game's 640×360 view), `World` lays its elements out in world pixels at
its object. `scale_mode` is `ScaleWithScreen` (from `reference`, mixing width
and height by `match_height` percent; `pixel_perfect` rounds to whole steps)
or `ConstantPixelSize` (`scale_percent`). Every element has a
`RectTransform`: `anchor_min`/`anchor_max` are fractions of the parent's
rect (equal anchors pin a point, apart they stretch), `position` and `size`
are offsets from the anchors in canvas pixels, and `pivot` is the point that
`position` places. Elements draw parents first, then children in Hierarchy
order. `UiImage` draws a sprite (or a plain colour), 9-sliced when `slice`
(left, top, right, bottom texels) is set. `UiText` is aligned in nine places,
can `wrap`, and has the `Text`'s effects. `UiButton`, `UiToggle` (its `check`
object shows while on) and `UiSlider` (`min`, `max`, `step`, a `fill` and a
`handle` object) tint their image by state and send a message to `target`
(or themselves): `"Click"`, `"Toggled"` (1 or 0) and `"ValueChanged"` (the
value), unless `message` names another. `HorizontalLayout`, `VerticalLayout`
and `GridLayout` place an element's children; `ContentSizeFitter` sizes it to
them. The mouse reaches UI as the frame's pointer, worked out by the window
and replayed exactly; mouse-bound actions are left unpressed while it's over
UI that catches it (images do by default, text doesn't). With `navigation` on,
a canvas's selectables are chosen with Up/Down/Left/Right and pressed with
`submit_action` (Jump by default), starting from `first_selected`; Left/Right
move a selected slider. In the Scene view, selecting an element shows its
rect: drag inside to move, the edges and corners to resize, the anchor
triangles to re-anchor; the Inspector's `RectTransform` has a grid of anchor
presets (Shift sets the pivot too, Alt also moves it there). The Scene view
outlines the screen at the project's window size. Scripts: `ctx.clicked(id)`,
`ctx.slider_value(id)`/`set_slider_value`, `ctx.toggle_on(id)`/`set_toggle`,
`ctx.set_interactable(id, on)`, `ctx.set_ui_color`, `ctx.set_ui_sprite`,
`ctx.set_text` (also a `UiText`), `ctx.select_ui(Some(id))`/`selected_ui`,
`ctx.pointer_over_ui()` and `ctx.set_active(id, on)` to show or hide a panel.
**Screens and the Canvas tab.** GameObject → UI → Screen adds a screen to a
canvas; one shows at a time (the canvas's `start_screen`, else the first).
A button's `action` moves between them without a script: `OpenScreen` (its
`screen`), `Back`, `LoadScene` (its `scene`) or `Quit`. The canvas's
`back_action` names an input action that also goes back. Its canvas hears
every button's message too, so one script can run a whole menu.
`ctx.show_screen(screen)`, `ctx.screen_back(canvas)` and
`ctx.current_screen(canvas)` do the same from code. Window → Canvas (or
double-clicking a canvas in the Hierarchy) opens the Canvas tab: Design
shows the canvas at its reference resolution (or other sizes) to move,
resize and anchor elements; Flow shows the screens as boxes, and dragging
from a button to a screen links them.
Scripts → New Component → UI Menu is a starting point. The layout maths are also
`reign::ui` on their own (anchors, scaling, rows and grids, navigation, nine-slices), for a
game that runs its own loop.

**Sound:** `ctx.play_sound("sounds/jump.wav")` plays a 16-bit PCM `.wav`
from `assets/`; `ctx.play_music("music/theme.wav")` loops one and
`ctx.stop_music()` fades it out. An `AudioSource` gives an object a sound
that plays when it appears (`play_on_start`) or on `ctx.play(me)`; with
`spatial` it pans left or right by where the object is in the view, as
`ctx.play_sound_at("sounds/boom.wav", at)` does for a position.
`ctx.set_volumes(master, music, effects)` (percent) sets the player's
volumes, for an options menu. Sounds are presentation: they never feed
back into the simulation, and Stop silences them.

**Particles:** make an effect with **+ Create > Particle Effect** in the
Project panel (a `*.particles.ron`) and edit it in the **Particles** tab,
which plays it live as you change it, Unity style: a main module (duration,
looping, start lifetime, speed, size and colour) and modules you switch on
for emission (a rate and timed bursts), shape (point, cone, circle, box or
line), forces (gravity, drag, wind), velocity, colour and size over each
particle's life, collision (bounce off, stick to or die on a floor and the
level's solid tilemaps), sub-emitters (another effect where a particle is
born, hits something or dies), lights, and drawing (squares, streaks along
the way they move, soft glows or sprites from a sheet, blended normally or
added as light, in a draw order). A `ParticleSystem` component plays one at its object,
following it and mirroring with it: with `play_on_start` when the object
appears, or on `ctx.play_particles(me)`; `ctx.stop_particles(me)` stops it
emitting. Particles are drawn over the scene and are presentation only,
like sounds; Play, Stop and a new scene start them afresh.

A `TrailRenderer` (Unity's Trail Renderer) draws a ribbon behind a moving object: every tick the
object's position is added, and points older than `time` seconds fade away. The ribbon goes from
`start_width` and `start_color` at the object to `end_width` and `end_color` at the oldest point
(`additive` adds its colour like light), a new point comes every `min_vertex_distance` pixels, and
`max_points` caps its length. It draws at the object's `z`, behind the object. Unlike particles the
points are game state (whole subpixels), so a trail replays exactly and is in `state_hash`.
`ctx.clear_trail(me)` empties it after a teleport.

**Lighting.** A `Light2D` component puts a soft point light at an object, and an
`AmbientLight` (on any object) sets how bright the scene is where no light reaches: dim it (it
starts at 0.25) to let the lights show; without one the scene is fully lit, as it always was.
Sprites can be shaded as if they had shape. The **Lighting** tab (right-click a texture or sprite
sheet in the Project panel > Open in Lighting) makes a texture's **normal map** (which way each
pixel faces) and **light mask** (how much light each pixel receives) from its colours, lets you
edit them by hand, and previews one point light on the sprite as you work. Create Normal Map has
Presets (Architecture, Character, Object, Terrain), Shape Strength, Normal Strength, Edge Width,
Facet Splitting, Merge Outlines and "one sprite at a time" using the sheet's cells; Create Light
Mask has Shading Strength, Darkest, Lightest and Cavity Darkening. Modify has the Wand (W),
Pencil (B) and Marquee (M) with Shift to add and Alt to take away, Apply Direction (Average Angle,
Face Angle with a direction sphere, nine direction buttons, Angle Strength) and Normal Strength
for normals, and Brightness (Relative or Fixed) for masks. The preview has a draggable light with
Follow Mouse, colour (RGB, HSL, HEX), Brightness, Falloff, Height, Ambient and Light Mask
sliders, a View dropdown (Final, Albedo, Normal, Light Mask), and BG Color, Detect BG and Hide BG.
Save writes `name_n.png` and `name_m.png` beside the texture and links them from every sprite
sheet that uses it (`normal` and `light_mask` fields). "Generate lighting maps" in the Project
panel's right-click menu makes the missing maps for a texture or a whole folder at once. In the
game, a sprite whose sheet has maps is lit by every `Light2D` using its normals, and receives
light in proportion to its mask; sprites without maps are lit by the plain soft disc as before.
Normal maps are green-up (an image's top is +y); a flat pixel is (128, 128, 255). The light mask
is the red channel. The generated maps are estimates (pixel art holds no real depth), so large or
hard-surface art may need touching up with Modify. Lights and maps are only drawn: they never
reach the simulation.

**3D.** GameObject > 3D Object makes a Cube, Sphere, Plane, Camera, Directional Light, Point
Light, Spot Light, Environment or Reflection Probe, and ready-made Terrain, Grass (standing on
the ground below), Sky > Day and Night (sun, sky, clock and clouds), Physics > Crate, Ball and Floor,
and Effects > Particle System, Wind Zone, Fog Volume and Post Process. A
`Transform3D` places an object in 3D: `position`, `rotation` (degrees about x, y and z, applied z,
then x, then y, as in Unity) and `scale`, all fixed point, relative to the nearest ancestor that
has one. 3D space has **y up**, one unit per `Fx::ONE`, and is separate from the 2D position.
`MeshRenderer` draws a `mesh` (a `.obj`, `.gltf` or `.glb` file in the project; a glTF's
`.bin` buffers sit beside it) or, without one, a built-in `shape`
(`Cube` and `Sphere` one unit across, `Plane` a floor ten units square), with a `material` (a
`*.material.ron`; without one, plain white Lit) tinted by `color`. A model with several parts (a `.obj`'s
`usemtl` parts, a glTF's primitives by material) can give each its own material in `materials`, in
order; parts past the end use `material`. Mesh textures are mipmapped and filtered anisotropically.
Rigged glTF models import with their skeleton and animation clips, as Unity imports a rigged model,
and are skinned on the GPU (up to four joints a vertex). An `Animator3D` beside the `MeshRenderer`
plays one: `clip` names the animation (empty for the first), with `playing`, `looping` and `speed`
(percent). Its clock is game state run on by the fixed tick, so animation replays exactly; the pose
is only worked out when the model is drawn. Without an animator a rigged model stands in its rest
pose. Only a model's first skin is imported; morph targets and animations of nodes that aren't
joints are ignored.

`ctx.play_animation3d(me, "Run", Fx::from_subpx(0, 64))` crossfades to another clip over a quarter
second (zero cuts; the same clip again does nothing, so it's safe every tick): both clips play on
while their poses blend. A clip that doesn't loop sends `"AnimationFinished"` at its end. For more
than a couple of clips, give the `Animator3D` a `controller`: an **animator controller**
(`*.controller.ron`, Project > Create > Animator Controller), a state machine like Unity's. It has
parameters (whole numbers; bools are 0 or 1, triggers are used up by the transition they fire),
states (each plays a clip) and transitions with conditions (`True`, `False`, `Equals(n)`,
`Greater(n)`, ...), an optional `exit_percent` of the clip, and a crossfade in `fade_ms`. Scripts
set parameters with `ctx.set_anim_param3d(me, "Speed", speed)` and
`ctx.set_anim_trigger3d(me, "Jump")`, and read `ctx.anim_state3d(me)`. Every tick it takes the
first transition that holds, from-any-state ones (`from: ""`) first. A state can `blend` clips
by a parameter instead of playing one, a 1D blend tree:
`blend: Some((parameter: "Speed", clips: [(clip: "Walk", at: 0), (clip: "Run", at: 100)]))` plays
Walk at 0, Run at 100 and both in step between, weighted by how near each is. A state's `events`
(`[(percent: 50, message: "Footstep")]`) send a message to the object's `on_message` each time its
clip passes that point. Its clocks, state and parameters are game state, so it replays exactly;
it's edited as text for now.

**Characters.** A `CharacterController3D` is Unity's CharacterController: its own upright capsule
(`height`, `radius`, `center`) that `ctx.move_character3d(me, motion)` moves by a distance this tick.
It slides along walls, steps up kerbs up to `step_offset`, won't climb slopes steeper than
`slope_limit`, keeps to the ground going down slopes and stairs, rides moving platforms and boats,
and pushes dynamic bodies (`push_power`). It returns `SIDES | ABOVE | BELOW` flags.
`ctx.simple_move3d(me, velocity)` adds gravity. Each thing it touches sends
`ControllerColliderHit` (`msg.body.controller_collider_hit()` names it). For a walking player with no
code, GameObject > 3D Object > Character > Third Person Player makes a `PlayerController3D`. It walks
with Left/Right/Up/Down relative to its camera, runs with Run and turns the camera with
TurnLeft/TurnRight if the project defines them, and jumps with coyote time and buffering. Its
"Player Camera" follows and stays out of walls. Set `mode` to `FirstPerson` for a first-person
view. There's no mouse look yet, and platforms carry characters but don't turn them.

**Decals.** A `Decal3D` projects a `material` (or a `texture` and `color`) along its object's -z
through a `size` box onto the opaque meshes inside it, like URP's Decal Projector: bullet holes,
blood, cracks, road markings. It's lit and shadowed like the surface, fades on surfaces turned away
(`fade_angle`) and far off (`draw_distance`), and stacks by `sort_order`. With a `lifetime` (ticks)
it fades over its last part and is removed. `ctx.spawn_decal3d(path, at, normal, size, lifetime)`
leaves one where something hit. GameObject > 3D Object > Effects > Decal makes one. Every opaque
mesh in the box gets it, characters walking through included.

**Joints.** A `Joint3D` ties a `Rigidbody3D` to another body (`connected_body`, by name) or to the
world, like Unity's joints: `Fixed`, `Hinge` (with `use_limits`, `use_motor`, `use_spring`), `Ball`
(a cone limit), `Spring` and `Distance` (`min_distance`, `max_distance`). Anchors are in the
object's own space. Past `break_force` or `break_torque` it breaks and the object hears
`JointBreak`; `ctx.joint_force3d(id)` reads its pull and `ctx.break_joint3d(id)` lets go. Connected
bodies pass through each other unless `enable_collision` is on. GameObject > 3D Object > Physics >
Hinged Door makes one. One joint per object.

**Models.** 3D models are `.obj`, `.gltf`/`.glb` and `.fbx` (binary or ASCII FBX 7). FBX files are
converted to Y up and metres, like Unity's Convert Units, and bring their materials, textures (next
to the file, in its `.fbm` folder, or embedded), skeleton and animations (each take becomes a clip
named after it). Drop one from your file manager into the Project panel (its textures come along),
then drag it into the Scene view to make an object that draws it and plays its first clip. Blend
shapes and extra animation layers aren't imported yet.

**Synty environment demo.** The [local Synty conversion tools](scripts/synty-demo/README.md)
resolve the licensed packs in a Sail Unity project into editable Reign scenes, including
terrain, material textures and native ocean surfaces. This is a visual proof of concept;
custom shaders and gameplay have explicit conversion limits. Generated artwork stays in
the ignored `dist/synty-demo` folder and is not distributed with the engine.

**Spinning bodies.** A `Rigidbody3D` has `freeze_rotation` (on by default, so older scenes behave
as they did). Turn it off and crates tumble and settle on a face, balls roll, and floating crates
rock on the waves: inertia comes from the collider's shape, contacts touch at up to four points,
`angular_drag` slows spin, `freeze_rotation_x`/`y`/`z` lock world axes, and resting bodies fall
asleep until something moves them. GameObject > 3D Object > Physics presets turn it off.
`ctx.add_force3d(id, f)`, `ctx.add_force_at3d(id, f, point)`, `ctx.add_torque3d(id, torque)`,
`ctx.angular_velocity3d(id)` and `ctx.set_angular_velocity3d(id, degrees_a_second)` push and spin
a Dynamic body. It's all fixed point (orientation is a quaternion), so it replays exactly.

**3D sound.** An `AudioSource3D` is a sound at its object, as Unity's AudioSource: `clip`,
`volume`, `pitch`, `looping`, `spatial_blend` (0 is flat 2D, 100 fully placed), `min_distance` and
`max_distance` with `Logarithmic` or `Linear` `rolloff`, and `doppler` for moving loops. It's heard
from an `AudioListener3D` (put it on the camera or player), or from the 3D camera without one:
quieter further off, panned to its side and a little quieter behind. A looping source follows its
object every tick: a campfire, an engine, a waterfall. `ctx.play_sound3d("sounds/boom.wav", at)`
plays a sound once at a point; `ctx.play(me)` and `ctx.stop_audio(me)` start and stop a source.

**Navigation.** Put a `NavMeshSurface` over the level (`size`, `cell_size`, `agent_radius`,
`agent_height`, `max_slope`, `step_height`) and a `NavAgent3D` (`speed`, `acceleration`,
`angular_speed`, `stopping_distance`) on each walker, with a capsule collider and a Kinematic
`Rigidbody3D`. The surface bakes itself into a walkable grid from the terrain and colliders that
don't move, keeping out of steep slopes, low ceilings and the sea, and bakes again when they change.
Agents find the shortest route (A*, smoothed), walk it, turn to face where they're going and step
round each other. `ctx.set_destination3d(me, point)`, `ctx.stop_agent3d(me)`,
`ctx.agent_arrived3d(me)`, `ctx.find_path3d(a, b)` and `ctx.nearest_walkable3d(p)` drive them, and
the agent hears `DestinationReached` or `PathFailed`. Set `target` to an object's name to follow it.
It's all fixed point, so it replays exactly. One floor per spot: the ground under a bridge is lost.
With the Colliders gizmos on, the Scene view outlines where agents can walk (cyan) and each agent's
way ahead (yellow).

**Ocean.** An `Ocean3D` is a sea of Gerstner waves out to the horizon (or `size`), at its object's
height. Set `amplitude`, `wavelength`, `steepness`, `direction`, `waves`, `spread` and `speed`, or
`follow_wind` to let the strongest `WindZone` turn and grow them. It's drawn like Sea of Thieves:
crests glow turquoise when backlit (`scatter_color`), the sun glints, the sky, clouds and probes
reflect, what's under the surface shows through and fades to `deep_color` with depth (`clarity`),
and foam gathers on crests, along shores and round floating things (`foam_amount`, `shore_foam`).
Give a `Rigidbody3D` with a 3D collider a `Buoyancy3D` and it floats, bobs, drifts and tilts on the
waves (`float_strength` 100 floats half under; below 50 sinks), splashing when it lands. The waves
are fixed point and the same on every machine: `ctx.ocean_height3d(x, z)` is exactly where the water
is drawn. GameObject > 3D Object > Ocean and Physics > Floating Crate set one up. Dip the camera
under the surface and you're underwater: the sky shows through Snell's window overhead, the water
fades to blue-green with distance and depth, caustics play over what's beneath and shafts of sun
come down; straddle the surface for a clean waterline. Floating things moving through the water
leave V-shaped wakes, foam trails and bow spray. In a wind, breaking crests throw spray downwind,
waves burst into spray on shores and rocks and leave foam patches, and foam lingers in streaks
behind crests with bubbles up close. An `OceanSpray` beside the ocean sets how much (`wind_spray`,
`shore_spray`, `detailed_foam`, `reach`); without one it's on in a wind and off on a calm sea. Point
and spot lights light the water too: glints, a pool of light, spot shadows and soft cones under the
water. All of that is drawing only.

**Fog.** Besides distance fog, `Environment3D.height_fog` lays fog that thins above `fog_height`
(by `fog_falloff`) and glows towards the sun (`fog_anisotropy`). `volumetric_fog` marches it near
the camera (out to `volumetric_distance`, at `volumetric_quality`) through the sun's shadows, so
light shafts fall through gaps. A `FogVolume3D` is a box of drifting, wind-blown fog (`size`,
`density`, `color`, `noise_scale`, `noise_strength`, `edge_fade`), lit by the sun or moon and
nearby lights. With `reactive`, moving bodies and `FoliageBender`s part it and leave a short wake.
Point and spot lights scatter in volumetric fog too, and lights with `shadows` cut shafts out
of their beams; they glow in height fog even without volumetrics. Shafts read best looking towards a
low sun. It's drawing only, at half or quarter resolution, and
costs nothing when unused.

**Day and night, and clouds.** Add a `DayNightCycle` (and `Clouds`) to the object with your
`DirectionalLight` and `Environment3D`. The cycle moves the sun across the sky (`latitude` tilts
its path and `north` turns it), colours the sky, ambient light and fog through dawn, day, dusk and
night, and brings a moon and twinkling `stars` at night. A day takes `day_length_seconds`. Its
time is game state, so it replays exactly. `ctx.time_of_day()` gives the minutes after midnight (720
is noon), `ctx.set_time_of_day(minutes)` jumps there, and the cycle's object hears `Sunrise` at 6:00
and `Sunset` at 18:00. `Clouds` (`coverage`, `density`, `height`, `scale`, `speed`, `color`) drift
with the wind zones, light up at sunset and cast moving `shadows` on the ground. They're
volumetric by default: raymarched clouds filling `height` to `height + thickness`, from flat
stratus to heaped cumulus (`cloud_type` 0 to 100), lit by the sun or moon with silver linings and
warm sunsets, hidden behind terrain and fading into the horizon haze, at half resolution (about 1-2
ms). Coverage 0.3 is fair-weather cumulus, 0.9 overcast. Turn `volumetric` off for the old cheaper
flat layer. Reflections in probes and the ocean use a flat version of the same clouds.

**Wind and interactive grass.** A `WindZone` blows across the scene (`Directional`, along
`direction` or the object's forward) or out from its object (`Spherical`, within `radius`), with
`main` strength, `turbulence`, and gusts (`pulse_magnitude`, `pulse_frequency`) that roll across a
field. Foliage sways by its own `wind` percent, its shadows sway with it, and `ParticleSystem3D`
particles drift by their `wind_influence` percent. Interactive `Foliage` parts round anything
moving through it: every moving `Rigidbody3D` with a collider, or an object with a `FoliageBender`
(`radius`, `strength`). Grass stays flattened behind it for about a second, then springs back. Wind
is drawing only: the game never feels it. Up to 8 zones and 64 benders a frame.

**Swaying trees, bushes and plants.** Any model can sway, like the wind on Unity's tree and
Unreal's foliage materials: the trunk leans along the wind and rocks about that lean, bending more
the higher it goes, while leaves and branch tips flutter, and each plant keeps its own rhythm.
There are two ways to switch it on:

- A `WindSway` component sways the object's `MeshRenderer`s and every one below it about the
  object's origin, as one plant. Put it on a tree's root and its trunk, canopy and levels of
  detail bend together. Pick a `preset` (`Grass`, `Bush`, `Tree`, `Palm`) or set `bend`,
  `flutter` and `stiffness` yourself. `height` is 0 to measure the models, `phase` shifts its
  rhythm, `mask` says which corners move (`Auto` from the shape, a vertex colour channel such as
  `Red` that the model pack painted, or `Rigid` for the whole model), and `interactive` lets
  characters push it aside like grass.
- A material's `wind` (in the Material tab, or `wind: Some((bend: 2.5, interactive: true))` in its
  `.material.ron`) sways every model drawn with it about its object's origin. One edit to a pack's
  leaves or grass material then sways all of them, in every scene and prefab. A `WindSway`
  overrides it, and `bend: 0, flutter: 0` holds a model still.

A `Foliage` scatter whose material has wind, or whose object has a `WindSway`, sways each copy
about its root the same way. A `SpriteRenderer` with a `WindSway` leans its top edge in 2D. It all
happens in the vertex shader, with no work per plant on the CPU each frame. It works with instanced
and GPU-culled draws and with levels of detail. Shadows sway in the nearest cascade only: farther
cascades and spot lights' maps draw plants still, so they stay cached. The Scene view sways while
stopped, and `--simulate N --screenshot` draws the wind as it is N ticks in, the same every run.

**Interactive 2D grass.** A `Foliage2D` component (Create > 2D Object > Grass) grows a strip of
blades along its object: `width` pixels wide, `count` blades, rooted at the object's y. Each
blade is a small spring. The wind sets where it wants to lean, and bodies push it aside: anything
with a non-static `Rigidbody` and a solid collider, or a `FoliageBender`. Blades under a body lie
flat away from it, the ones at its edges lean away, a running body sweeps them ahead, and they
spring back with a little wobble once it has passed. Some blades (`front_share`) draw at
`front_z`, in front of the characters, so they walk through the grass rather than over it. With
`cut_on_trigger`, a trigger collider sweeping through (a sword's hitbox) cuts blades to stubs that
grow back over `regrow` seconds. Blades are the built-in tapered shapes tinted by `color`, or the
sprites of your own `sheet` whose names start with `sprite`. A `WindSway` sprite with
`interactive` springs aside the same way. Games that draw for themselves use the same grass
through `reign::foliage::Grass`: `touch` it with each body's rectangle, `cut` it, `step` it, and
draw it with `draw_back` and `draw_front`.
Up to 65,536 swaying draws a frame; the rest stand still.

**Camera effects.** A `PostProcess` component (like a Unity Volume, on any object, 2D or 3D)
adds effects to the whole frame:
- **Depth of field:** `Gaussian` (blur from `blur_start` to `blur_end`, optionally `near_blur`)
  or a physical `Bokeh` lens (`focus_distance`, `aperture`, `focal_length`). `focus_on` names an
  object to keep sharp from the main `Camera3D`.
- **2D layers:** with `layer_blur`, 2D blurs by draw order. The `focus_layer` stays sharp, and
  each `z` behind or in front sits `layer_spacing` further or nearer, so parallax layers soften.
- **Colour and lens:** `tonemapping` (Soft, None, Neutral, Aces), white balance
  (`temperature`, `tint`), `chromatic_aberration`, `lens_distortion` and a `bloom_tint`.

The blur works at half resolution on a disc of 22 to 71 taps (`quality`) and leaves in-focus
pixels exactly as they were. Everything is off by default and costs nothing when off.

**Ambient occlusion.** `Environment3D` can add screen-space ambient occlusion, like URP's Screen
Space Ambient Occlusion: tick `ambient_occlusion` to darken creases, corners and the ground round
objects. `ao_radius` is how far, in units, surfaces shade each other, and `ao_intensity` how dark
fully shut-in places get. It's worked out from each run of meshes' depth after its opaque meshes,
so transparent meshes aren't shaded, and it fades out by 100 units. It darkens the final colour,
not only the ambient light as URP mostly does.

**Terrain.** A `Terrain3D` is hilly ground centred on its object: `size` (width, highest point,
depth) and `resolution`, its heights from a greyscale `heightmap` image or, without one, seeded
fractal noise (`seed`, `hills`, `octaves`, `roughness`). Steep slopes past `cliff_angle` turn from
`color` to `cliff_color`. It collides deterministically with balls, capsules, boxes (by 26 points
round them) and rays, so a `Foliage` with `snap_to_ground` grows on it, and
`ctx.terrain_height3d(x, z)` gives the ground height under a point. Only position and scale count;
it isn't painted or sculpted in the editor yet.

**Lots of meshes.** Copies of a mesh with the same material at the same `z` draw as one
instanced call, whatever order the objects are in. A `LodGroup` beside a `MeshRenderer` swaps in
less detailed meshes as the object fills less of the screen, like Unity's LOD Group: each level has
a `screen_percent` and either its own `mesh` or a `detail` percent of the renderer's own
triangles (a simplified copy is made for you on worker threads, keeping texture seams, material
parts and flat shading; the full mesh draws until it's ready); below the last level it isn't seen,
though it still throws its shadow. `REIGN_LOD_BIAS=2` keeps detail twice as far (Unity's LOD
bias), `REIGN_LOD_FORCE=1` shows every object at level 1, and `REIGN_LOD=0` turns levels off. A `Foliage` scatters `count`
copies of a mesh (grass tufts, the built-in `Grass` shape, by default) over an `area` around its
object, from a `seed`, with random size, turn and shade, swaying in the `wind`, drawn as instanced
batches up to `draw_distance` away, and with `snap_to_ground` standing on the 3D colliders below.
A `ParticleSystem3D` plays a `*.particles.ron` effect in 3D as camera-facing quads: pixels become
units by its `pixels_per_unit`, the effect's up is the object's up, and `Glow` and `Add` effects draw
as soft additive light (collision, sub-emitters, lights and sprites are 2D only for now).
`ctx.play_particles` and `ctx.stop_particles` work on both kinds. A material can be `additive`.

Textures are PNG or JPEG (`.png`, `.jpg`, `.jpeg`, any case), told apart by their bytes; any colour
type loads (greyscale and RGB get an opaque alpha, CMYK JPEGs are converted; EXIF orientation isn't
applied). Maps the Lighting tab makes beside a JPEG are lossless PNGs. A model brings its own
materials, as Unity imports a model's: a glTF's base colour,
metallic/roughness, emission (with `KHR_materials_emissive_strength`), alpha blend or mask,
double-sided, `KHR_texture_transform` tiling and offset and `KHR_materials_unlit`, and an `.obj`'s
`mtllib` `.mtl` files (`Kd`, `d`, `Ke`, `Ns`/`Pr`, `Pm`, `map_Kd`, `norm`/`map_Bump`). Textures next to
the model become ordinary texture assets; PNG textures inside a `.glb` or a `data:` URI are decoded
with the mesh, PNG or JPEG. A part uses its own entry in `materials`, else
`material`, else the model's own material, else plain white Lit. `cast_shadows` and
`receive_shadows` say how it takes part in shadows. A material is like a URP material: A texture's import
settings take a `max_size` (Unity's Max Size): bigger images are halved on import until they fit,
in linear light. Mesh textures are sampled with mipmaps and 16x anisotropic filtering. When a
scene's mesh renderers change, the models, materials and textures they use are loaded on every
core at once before the first draw (`AssetDb::preload` does the same for any list of handles),
so a big scene opens in seconds rather than decoding its textures one by one. Where the GPU reads
BC7 (Apple Silicon, desktop GPUs), mesh material textures are stored compressed: a quarter of the
memory, mipmaps made on the CPU (colour in linear light), and no second mipmapped copy. The
compressed copies are kept in the project's `target/reign-cache/textures`, named by a hash of the
file and its import settings, so later opens skip decoding entirely (Pirate Isles: about 22 s to
about 2 s). A texture's `compress: false` import setting keeps it uncompressed (for crisp pixel art);
sprites are never compressed, and a texture whose sides aren't multiples of 4 draws uncompressed.

```ron
(shader: Lit, base_color: (200, 60, 60, 255), base_map: "<texture GUID>",
 normal_map: "<texture GUID>", metallic: 0.0, smoothness: 0.6,
 emission: (0, 0, 0), emission_intensity: 1.0, alpha_clip: 0.0,
 tiling: (1.0, 1.0), offset: (0.0, 0.0), double_sided: false, surface: Opaque)
```

The **Material** tab edits one (double-click it in the Project panel, or + Create > Material): every
setting in the order Unity's URP Lit shows them, textures dropped from the Project panel, Undo,
Redo, Save and Revert, and a live preview on a sphere or cube under a key light and the default sky
(drag it to move the light). The preview is drawn by the game's own renderer (a second one on the
same GPU), so it shades exactly as the game does: it's the material alone under its sky and sun,
without the scene's other lights or fog. The Project panel's thumbnails are still drawn on the CPU.

Materials follow URP Lit's maps: a base map, a normal map, a **metallic map** (metallic and
smoothness in one texture: URP's layout, red metallic and alpha smoothness, or glTF's, blue metallic
and green roughness, set by `metallic_channels`), an **occlusion map** (red, scaled by
`occlusion_strength`, darkens ambient light and reflections) and an **emission map** (multiplies the
emission colour and intensity). The maps multiply the sliders, so set metallic and smoothness to 1 to
use a map as it is. glTF models import their metallic-roughness, occlusion and emissive textures;
`.mtl` files import `map_Ke` and `map_Pm`.

`shader` is `Lit` (physically based: metallic and smoothness, lit by every light) or `Unlit`;
`surface: Transparent` blends by `base_color`'s alpha. Normal maps are green-up. `Camera3D` views
from its object down -z, or at the object named in `look_at`; the highest `priority` wins, with
`fov` in degrees, or `orthographic` with `size` units top to bottom; `antialiasing` smooths mesh
edges (4x MSAA, on by default; 2D is never touched) and `pixelated` draws meshes at the world's own
resolution, one texel per world pixel, to sit with pixel art. A `DirectionalLight` is the sun: it
shines along `direction` with an `ambient` fill and casts shadows (`shadows`, `shadow_strength`,
and `shadow_distance`, how far ahead of the camera they reach, in four cascades). A `Light3D` is a
`Point` light or a `Spot` shining down its object's -z, with `color`, `intensity`, `range` and, for
spots, `angle` and `inner_angle` in degrees; up to 1024 a frame. Lighting is clustered (Forward+):
the main camera's view is cut into 16 x 9 tiles and 32 depth slices, each listing the lights that
reach it, so a pixel only shades the lights near it and a scene can have hundreds. Reflection-probe
captures and other cameras use each object's nearest eight, as URP does. With `shadows` a light casts them:
lights share 16 shadow maps a frame, a spot taking one and a point light six. An `Environment3D` lights the scene
from a gradient (`sky`, `horizon`, `ground`) instead of the flat ambient, gives smooth surfaces
something to reflect, and with `draw_sky` is drawn as the background, sun disc and all. Give it a
`panorama` (an equirectangular image, twice as wide as tall) to use that instead of the colours:
it's drawn as the sky, reflected (blurrier on rougher surfaces) and, blurred right down, lights
everything, like URP's skybox lighting. Its `fog` (`Linear` between `fog_start` and `fog_end`,
`Exponential` or `ExponentialSquared` by `fog_density`, in `fog_color`) hazes meshes with distance
from the camera, like URP's Environment fog; the sky isn't fogged. A `ReflectionProbe3D` captures
everything round its object (the sky and every opaque mesh, lit) into a cube map, and shiny surfaces
inside its box (`size`) reflect that instead of the environment: rooms get reflections of their own
walls. `box_projection` makes those reflections line up with the box's walls, `blend_distance`
fades it in from the box's edge, and `intensity` scales it. A probe is captured when it first
appears and when it changes (and while the editor's scene is stopped, whenever the 3D scene does),
or every frame with `realtime`; up to four are used. Panoramas and probes are prefiltered like URP's:
each mip level holds what a surface of that roughness reflects, so rough metal shows a soft,
correctly bright blur rather than a smeared copy. Where probes' boxes overlap, the two that count
most blend, as in URP. The Project panel shows a material as its preview sphere and a mesh as a
shaded silhouette. Meshes out of the camera's view aren't drawn (they still
cast shadows). Meshes
layer by their object's 2D `z` like sprites: whatever has a higher `z` is in front, however far
away it is, and meshes at one `z` hide each other by distance. They're drawn into the lit world, so
fog, `Light2D`s, bloom and grading apply. Scripts move 3D objects through their `Transform3D`
(`ctx.get_mut::<Transform3D>(me)`).

The Scene view's strip has a **2D / 3D** switch. In 2D the mouse pans and zooms the 2D view and
meshes show through the scene's `Camera3D`, as in the game. In 3D the editor has its own camera:
right-drag (or Alt-drag) orbits, middle-drag (or Space-drag) pans, scroll zooms, and F (Focus)
frames the selection. Clicking selects by the mesh itself, so you get the nearest thing you
actually clicked on (cameras and lights are picked by a small sphere at their centre). It draws a
ground grid (x red, z blue; with the Gizmos menu's Origin or Grid), each `Camera3D`'s view as a
yellow pyramid, each `Light3D`'s reach, and handles on the selection like Unity's: **W** Move
(arrows), **E** Rotate (rings), **R** Scale (square-ended stalks; the centre square scales all
three axes). **X**, or the Global/Local button, switches the move and rotate handles between the
world's axes and the object's own; scale is always along the object's own axes. Hold **Ctrl** (Cmd
on a Mac) while dragging a handle to snap: moves in 0.25 units, turns in 15°, scale in steps of
0.1. Every handle drag is one undo step. 2D content stays where the 2D view had it.

**3D objects in scripts:** `ctx.position3d(id)`, `ctx.set_position3d(id, at)` and
`ctx.translate3d(id, delta)` read and move a 3D object's `Transform3D` (relative to its parent;
setting one adds a `Transform3D` if it has none), and `ctx.world_position3d(id)` is where it ends up
in the world. `ctx.rotation3d(id)`, `ctx.set_rotation3d(id, degrees)` and `ctx.rotate3d(id, delta)`
are its angles in degrees, always kept between -180 and 180. `ctx.forward3d(id)` is the way it faces
(its -z, like a camera), with `ctx.right3d(id)` and `ctx.up3d(id)`, all one unit long in the world:
`ctx.translate3d(me, ctx.forward3d(me) * step)` walks forwards.
`ctx.look_at3d(me, ctx.world_position3d(player))` turns it to face a point, and
`ctx.distance3d(a, b)` is how far apart two objects are. It's all fixed point (`Fx::sin_deg`,
`Fx::cos_deg`, `Fx::atan2_deg`, `Fx::sqrt`, and `FxVec3`'s `dot`, `cross`, `length`, `normalize`,
`lerp` are there for your own maths), so 3D games replay exactly too.

**3D physics.** Add `Rigidbody3D` and a `BoxCollider3D`, `SphereCollider3D` or
`CapsuleCollider3D` to an object with a `Transform3D`. A collider alone is static.
Dynamic bodies fall along **negative y** at 9.81 units/s², scaled by `gravity_scale`;
`velocity` is in world units per second. `BodyType::Kinematic` moves by velocity
without being stopped, and `Static` never moves automatically. Bodies have `mass`,
`drag` and a read-only `grounded` flag. The solver moves bodies and lets them slide;
**rotation is frozen** (no torque, rolling or angular momentum yet).

Collider `offset` and dimensions are local to the transform: `size` for boxes,
`radius` for spheres, and `radius`, total `height`, and `axis` (`X`, `Y`, `Z`) for
capsules. Boxes follow rotation. Each collider has `is_trigger`, `layer`, `mask`,
`friction` and `bounciness` (the last two are percentages). Both masks must permit
the other layer. Trigger overlaps and solid contacts use the existing
`CollisionEnter`/`CollisionExit`, `TriggerEnter`/`TriggerExit` messages and
`ctx.touching`; at least one participant needs a non-static `Rigidbody3D`.
The 2D and 3D collision worlds are separate. Colliders belong to their own object,
not an ancestor's rigidbody. Scene-view **Gizmos → Colliders** draws their outlines.

`ctx.raycast3d(origin, direction, max_distance, mask, include_triggers)` returns
`Option<RaycastHit3D>` with `object`, world-space `point` and `normal`, and
`distance`. Direction is normalized internally; shapes containing the origin
are ignored. For example, `ctx.raycast3d(ctx.world_position3d(me), ctx.forward3d(me),
Fx::from_px(10), u32::MAX, false)` checks ten units ahead.

`ctx.move_and_slide3d(me, velocity)` moves the object's colliders for one tick,
slides against solids, and returns `MoveResult3D { velocity, grounded }`. Supply
world units per second; the call adds no gravity. For a script-driven character,
use a Kinematic `Rigidbody3D` with its stored velocity kept zero and retain the
returned velocity/grounded state in the script. Calling this and setting a moving
rigidbody's velocity would move twice. Hidden, serialized fixed-point remainders
preserve speeds smaller than one `Fx` position step per tick, including after
rollback or a scene save. All simulation calculations use integers.


**Finding and spawning:** `ctx.find("Player")` is the first object with
that name (look it up in `start` and keep the id). `ctx.spawn("prefabs/bullet.prefab.ron", at)`
makes a copy of a prefab at a world position and returns its id straight
away, so you can set it up on the same tick; its Behaviours `start` before
their first update. A wrong path gives `None` and a warning in the Console.

**Tags:** every object can have one tag, picked under its name in the
Inspector (`tag: "Enemy"` in a scene file). The menu lists the project's
tags (a new project has Player and Enemy). To make one, choose **New tag…**,
type it and press Enter; it joins the list for every object. Project
Settings can rename or remove them. `ctx.find_with_tag("Player")`
is the first object with it, `ctx.find_all_with_tag("Enemy")` all of them,
`ctx.has_tag(other, "Enemy")` asks about one (handy in `on_message` when
something hits you) and `ctx.set_tag(id, "Dead")` changes it. Copies of a
prefab get its root's tag.

**Scenes:** `ctx.load_scene("scenes/level2.scene.ron")` moves to another
scene when the tick ends. Input, the tick count and the random numbers
carry on; the new scene's Behaviours start fresh. `ctx.keep_across_scenes(me)`
(Unity's `DontDestroyOnLoad`) brings an object and everything under it
along into every scene after: a player, a score. It arrives at the top
level with a new id (find it again with `ctx.find`; ids between kept
objects follow them) and its Behaviours don't start again. Leave it out of
the scenes it goes into, or there will be two.

When code changes and the editor is in front, it rebuilds in the
background (output in the Console), saves the scene, and reopens on it.
Ctrl/Cmd+R does it by hand. Reign Hub builds a project with code before
opening it; the first build compiles the engine and takes a few minutes.
While it builds, the hub's status bar shows a bar and `141 / 324` (cargo's
own count of finished build steps), and the editor's toolbar shows the same
as `Compiling 141 of 324` while it rebuilds or exports.
The hub's status bar has a **Cancel** button for a build in progress; it stops
cargo and the compilers it started, and the project can be opened again later.
Pick the code editor (VS Code, RustRover, Cursor, Zed, Sublime Text) in the
hub's About page or Scripts → Code editor. Projects build against this
checkout (`REIGN_ENGINE_SOURCE` overrides it). Where there's no checkout (a
downloaded release), new projects fetch the engine from GitHub at the
release's tag instead (`reign = { git = "…", tag = "v0.2.0" }`).

Physics: add a `Rigidbody` (Dynamic falls and collides, Kinematic moves by
its velocity through everything, Static never moves; gravity scale, velocity
in px/s, bounciness %) and a `BoxCollider` (size 0 fits the sprite; offset).
A collider with no rigidbody is solid scenery. Bodies move a pixel at a time
on the 120 Hz tick in fixed-point, so runs are deterministic. Colliders show
as green outlines in the edit view. GameObject → 2D Object → Physics has a
ready-made Dynamic Box and Static Platform.

**Tilemaps:** GameObject → 2D Object → Tilemap makes a level piece that's
already solid: a `TilemapRenderer` (draws the map's layers) plus a
`TilemapCollider` (its collision layer joins scene physics: `#` solid, `-`
one-way platform, with the same layers, triggers and collision events as
BoxColliders). It writes a starter map to `assets/tilemaps/` and a small
built-in tileset to `assets/Reign/`; double-click the map in the Project
panel to paint it in the Tilemap tab. Switching to the Tilemap tab opens the
selected object's map, or else the scene's first one. Slopes collide as solid
blocks for now.

**Scene → New Scene…** (or **+ Create → Scene** in the Project panel) makes
a scene with a Main Camera and opens it; double-click a scene in the Project
panel to open it. When the open scene has unsaved changes, the editor asks
whether to save them first. A game with its own `EditorApp` gets an empty
scene unless it overrides `new_scene_text` with its own starting point.

Drag files or folders from Explorer, Finder or a Linux file manager onto the
editor window to copy them into the folder the Project panel shows. Taken
names get a number (`hero 1.png`), and each copy gets a fresh `.meta`.
(Linux under Wayland doesn't pass drops to the window yet; X11 does.)

Create objects from the toolbar's **GameObject** menu or by right-clicking
the Hierarchy (on an object to make a child). Shortcuts: Ctrl/Cmd+Shift+N
(or Ctrl/Cmd+N) for an empty object, Alt+Shift+N for an empty child of the
selection, Ctrl/Cmd+I (or F2, or double-click) to rename the selection in
the Hierarchy (Enter keeps it, Esc cancels). The Hierarchy's search box
lists only the objects whose names match. New objects appear in the middle of the view. Dragging a PNG or
sprite sheet from the Project panel into the view also places it. Gameplay
comes from a game crate that depends on `reign` and implements
`reign::editor::EditorApp` (`create_items` / `create` fill the Create menus).

Flags: `--play` starts in Play mode; `--exit-after SECONDS` quits on its own.

## Exporting a game

**Scripts → Export Game…** builds the game on its own (no editor) and
puts it in a folder you pick (`Builds/` in the project by default): on
macOS `<Project>.app`, elsewhere a `<Project>/` folder with the
executable. It saves the scene, builds the project's second binary,
`<crate>-game` (`src/game.rs`, which calls `reign_engine::play`), with
`--release` in the background (output in the Console), packs `assets/`
into `assets.rpak` and writes `game.ron` (title, start scene and window) beside
it, inside `Contents/Resources` in the app. A game needs the project's
own crate, so a project without code is set up as one first, and a
project made before export existed gets `src/game.rs` and its `[[bin]]`
added. The first release build compiles the engine and takes a few
minutes.

## Project Settings

**Project → Project Settings…** in the editor holds what describes the game
rather than a scene. Edit the fields, then **Save** (the icon is saved as soon
as it's chosen):

- **Name**: the game's window title and the name of what Export Game makes.
  It is `name` in `ReignProject.ron`, and the hub lists the project by it; the
  project's folder and crate keep their names.
- **Version** (`1.0.0`; one to four numbers) and **Author** (optional): put in
  the exported game's file details on Windows (Properties → Details) and its
  `Info.plist` on macOS.
- **Start scene**: what the exported game and `--simulate` play first and what
  the editor opens on. Automatic is `scenes/main.scene.ron`, else the first
  scene. Export Game stops if the chosen scene has been deleted.
- **Game window**: its size when the game starts (at least the 640 × 360
  view) and whether it starts fullscreen. F11 still switches while it runs.
- **Background**: the colour behind everything, where nothing is drawn, in
  the game and in the editor's views.
- **Collision layers**: names for the layers (0 to 31) colliders are on. The
  Inspector shows a collider's `layer` by name and its `mask` as a list of
  named layers to tick, with Everything and Nothing. Names are only for
  people: scenes keep the numbers, so renaming a layer changes nothing in the
  game. Your own components can show a field this way with
  `#[reflect(layer)]` (a `u8`) or `#[reflect(layer_mask)]` (a `u32`).
- **Tags**: the tags the Inspector's tag menu offers. Taking one off the
  list leaves objects that have it alone; `--check` then warns about them.
- **App icon**: see below.

All but the name and icon are kept in `ProjectSettings.ron` beside
`ReignProject.ron`, a RON file you can also edit by hand (a missing field takes
its default). `--describe` prints the settings and `--check` reports any that
can't be used.

## Project icons

A project's windows (its editor and its game) and its exported game show an
icon. With none of its own, a project gets the Reign project icon (the hub's
"R", inverted: dark on crimson). To use your own, open **Project → Project
Settings…** in the editor and choose an image (it is copied into the project
as **`icon.png`**, next to `ReignProject.ron`; you can also put the file there
yourself). **Use the default** removes it again. The editor's window shows the
change at once. The image must be:

- a **PNG** (JPEG, GIF and `.ico` are not accepted),
- **square**,
- **64 to 1024 pixels** on a side (256 or 512 is a good choice; transparency
  is kept), and
- no larger than **8 MB**.

An image that breaks a rule is refused with the reason in plain words (and one
that is already in the project is skipped and logged). Export Game puts the
icon in the game: `icon.png` beside the game (its window icon), the icon of the `.exe`
file on Windows, and `AppIcon.icns` in the macOS app. The project's own icon
always wins; the default only fills a gap, so a game that already embeds an
icon of its own in its program keeps it.

The game plays its start scene (Project Settings; by default
`scenes/main.scene.ron`, else the first scene) with the same simulation and
drawing as Play mode, in the window Project Settings describes. F11 toggles fullscreen.
Flags: `--scene PATH`, `--fullscreen`, `--exit-after SECONDS`, and a
project folder to play its loose assets instead of a pack (with no pack
beside it, `cargo run --bin <crate>-game` plays the project it was built
in). Without the editor, `reign-engine PROJECT_DIR --export OUT_DIR` does
the same export from the command line.

## Without the window: tools and AI agents

These commands open no window and print one JSON document on stdout, so
scripts, CI and AI coding agents can work on a project:

```bash
reign-engine PROJECT_DIR --check                 # do all scenes and prefabs load? exit 1 if not
reign-engine PROJECT_DIR --describe              # components, fields, defaults, inputs, scenes, tags, assets
reign-engine PROJECT_DIR --check-code            # does the code compile? errors with file and line
reign-engine PROJECT_DIR --simulate 240 --input "Right,Jump@30-45" --watch Player
reign-engine PROJECT_DIR --new-scene scenes/level2.scene.ron   # a scene with a Main Camera
reign-engine PROJECT_DIR --simulate 240 --screenshot shot.png   # ...and a PNG of the last frame
reign-engine PROJECT_DIR --spawn Coin --set "Coin.position=(120, 40)" --set Coin.BoxCollider.is_trigger=true
```

`--simulate TICKS` plays the start scene (or `--scene scenes/x.scene.ron`)
at 120 ticks a second, exactly as Play does, and prints every object's
position and component values at the end. `--input` holds actions: `Name`
for the whole run, `Name@TICK` for one tick, `Name@FROM-TO` for a range.
`Look:DX:DY` moves the mouse that much each tick.
`--click` clicks UI: `Play@60` clicks the element named Play on tick 60
(pressed then released), `Volume:80%@100-110` holds it 80% across from 100
to 110 (a slider drag), `320:180@60` a window pixel; the window is `--size`
(the game window's by default), and the output's `ui` lists every
`Click`, `Toggled` and `ValueChanged` with its tick (and `ScreenShown`,
`LoadScene` and `Quit`), `screens` each canvas's screen showing, and `flow`
the scenes entered.
`--every N` adds a snapshot every N ticks, `--watch A,B` keeps only those
objects, `sounds` lists every sound played and on which tick, and
`state_hash` is the same for the same scene, code and input every time.
Animation frames and text show up as the `Animator`'s `time` and the
`Text`'s `text` in each object's components.

3D performance: the renderer draws resident objects from a cache (only what
changed is rebuilt), merges identical mesh/material draws into instanced
batches, culls on the GPU per view (camera, shadow cascades, spot lights)
with indirect draws, culls hidden objects with two-phase Hi-Z occlusion, and
reuses shadow maps while their casters and light haven't changed. Culling
tests each object's world box as well as its sphere, so trees and walls
aren't kept in view by the empty corners of a sphere round them; the Hi-Z
is built at half the depth's size, its first mips in one pass.

Solid meshes draw with a shader that never discards a pixel, so the GPU
can skip shading what's hidden behind them (on Apple's GPUs, any shader
that might discard turns that off). Cut-outs (materials with `alpha_clip`:
leaves, grass, fences) draw after them in two steps: a depth prepass that
only tests their alpha, then their shading where that prepass left the
depth, so each foliage pixel is lit once however many leaves overlap it.
Their shadows go through the same alpha test, so leaves cast leaf shapes.

`--bench FRAMES` renders the start scene (or `--scene`) that many frames,
still and with the camera moving, and prints frame times and draw counts.
Where the GPU can time passes it also prints `gpu_frame` and
`gpu_ms_by_pass`: how long each pass (by name) added to the frame on the
GPU, which unlike `frame` isn't slowed by other programs using it.
`REIGN_GPU_CULLING=0` and `REIGN_OCCLUSION=0` turn those stages off for
comparison; `REIGN_BENCH_SHOT=out.png` saves the bench's last frame.

`--spawn NAME`, `--set TARGET=VALUE` and `--remove TARGET` edit a scene (the start scene, or
`--scene`) and save it as the editor does, in the order given. A target is an object's name, a
component and a field path: `Player.Rigidbody.gravity_scale=2`; `Player.position=(10, 20)`,
`name`, `tag`, `active` and `parent` are the object's own. Setting a field of a component the object
doesn't have adds it, and `Player.Rigidbody=()` just adds it. Values are written as in a scene file,
but numbers needn't be quoted, colours can be `#rrggbb`, assets are paths and layers are names.
`--remove Enemy.Rigidbody` removes a component, `--remove Enemy` the object and its children. `#3`
names an object by index when two share a name. One bad edit saves nothing, with the reason in the
JSON; `--dry-run` prints the result without saving.

`--screenshot FILE` draws the frame as the game's window would show it
into a PNG: the last tick with `--simulate`, or the scene as it starts on
its own. It's the game window's size from Project Settings unless `--size
1280x720` says otherwise, and needs a GPU. Particles show as they start,
because their motion is drawing, not game state.

A project with code runs them through its own editor, which knows its
components: `cargo run --bin <crate>-editor -- . --check`.

`reign-hub new PATH [--name NAME] [--code]` makes a project without the
hub's window, as New Project does (`--code` sets it up for components),
adds it to the hub's list and prints JSON. (On Windows the installed hub is
a windowed program, so it prints nothing; its exit code still says.)

Every project gets an `AGENTS.md` explaining its layout, these commands,
the scene format and how to write a component.
[AGENTS.md](AGENTS.md) here is the same for working on the engine, and
[docs/ROADMAP.md](docs/ROADMAP.md) lists what's done and what's next.

## License

Reign Engine is licensed under the [Mozilla Public License 2.0](LICENSE)
(MPL-2.0). MPL is copyleft per file: if you change the engine's files and
ship them, share those changes under MPL-2.0. Your game's own code and assets
stay yours, under any license you like. The hub's fonts (Bebas Neue, Inter)
are under the SIL Open Font License; see `hub/assets/fonts/`.

## Camera follow

Set a Camera's `follow` to an object's exact name. It follows the first active
match in object ID order. A `smoothing` of 1 snaps to the target, while 8
closes one eighth of the gap each tick. Enable `bounded` and set `min` and
`max` to limit the camera centre in world coordinates. The highest active
`priority` supplies the Game view. Ties use the lowest object ID, and other
active cameras keep following their targets.

A Camera's `zoom` is a percent: 200 shows the world twice as big (and half
as much of it), 50 half as big. Text with `screen` on keeps its size and
place.

A Camera's `background` (`Some((r: 20, g: 30, b: 50, a: 255))`) replaces
the project's background colour while it's the camera showing the game.
