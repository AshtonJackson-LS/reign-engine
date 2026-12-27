# {project}: a Reign Engine project (for AI agents)

This folder is a game made with Reign Engine, a deterministic 2D engine in
Rust with a Unity-style editor. Everything in it is text you can read and
edit; nothing needs the editor's window.

The engine's source is at `{engine}`. Its `README.md` and `docs/ENGINE.md`
are the full reference.

## Layout

```text
ReignProject.ron        marks the folder as a project (name, engine version)
ProjectSettings.ron     start scene, game window, version, author (optional)
icon.png                the game's icon (optional)
assets/                 everything the game loads
  scenes/*.scene.ron    scenes; main.scene.ron is where the game starts,
                        unless ProjectSettings.ron names another
  input.ron             input actions and their keys (optional; has defaults)
  *.prefab.ron, *.tilemap.ron, *.sheet.ron, *.anim.ron, *.particles.ron, *.png, *.wav
  *.meta                one beside every asset: its GUID. Never delete or
                        hand-write these; they're made when the project opens.
Cargo.toml, build.rs    only once the project has code
src/components/*.rs     one component per file, registered automatically
src/main.rs, game.rs    the project's editor and its game; don't edit
```

## Commands

Each prints one JSON document on stdout (logs go to stderr).

With code (`Cargo.toml` exists), run them through the project's own editor,
so your components are known. `<crate>` is the package name in `Cargo.toml`:

```bash
cargo build --bin <crate>-editor                      # compile; errors name file and line
cargo run --bin <crate>-editor -- . --check           # do all scenes and prefabs load?
cargo run --bin <crate>-editor -- . --describe        # components, fields, defaults, inputs, tags, assets
cargo run --bin <crate>-editor -- . --simulate 240    # play 2 seconds, print every object
cargo run --bin <crate>-editor -- . --new-scene scenes/level2.scene.ron   # a new scene with a camera
cargo run --bin <crate>-editor -- . --simulate 240 --screenshot shot.png  # ...and a picture of the end
cargo run --bin <crate>-editor -- . --play --profile frames.json --ticks 600-1800  # is it slow? opens the window, says where the time goes
cargo run --bin <crate>-editor -- . --spawn Coin --set "Coin.position=(120, 40)" --set Coin.BoxCollider.is_trigger=true
```

Without code, use the engine's editor instead:

```bash
{engine_cli} . --check
```

To see compile errors as JSON, each with its file, line, column and
message, run the engine's editor: it runs even while your code doesn't
compile, which your own editor can't.

```bash
{engine_cli} . --check-code
```

`--simulate TICKS` runs at 120 ticks a second. Options:

- `--scene scenes/level2.scene.ron`: a scene other than the start scene.
- `--input "Right,Jump@30-45"`: actions to hold. `Name` holds it the whole
  time, `Name@30` presses it on tick 30, `Name@30-45` holds it from 30 to 45.
- `Look:DX:DY` in `--input` moves the mouse that much each tick
  (`Look:10:-5@0-59`), for testing mouse look.
- `--click "Play@60,Volume:80%@100-110,320:180@200"`: click UI. `Name@T`
  presses the element named Name on tick T and releases it on the next;
  `Name:80%@100-110` holds it 80% of the way across (a slider drag);
  `X:Y@T` clicks a window pixel. The output's `ui` lists each `Click`,
  `Toggled` and `ValueChanged` with its tick, `screens` the screen showing
  on each canvas, and `flow` the scenes entered.
- `--every 60`: also print the objects every 60 ticks.
- The output's `sounds` lists each sound with the tick it played on, so you
  can check a jump made its noise without hearing it.
- `--watch Player,Coin`: only these objects, by name.
- `--screenshot shot.png`: also draw the last tick into a PNG, as the
  game's window shows it, then open the PNG to look. `--size 640x360`
  picks its size (the game window's by default). Without `--simulate` it
  draws the scene as it starts. Particles show as they start.

Editing scenes: `--spawn NAME`, `--set TARGET=VALUE` and `--remove TARGET`
change the start scene (or `--scene`) and save it, in the order given, so
you never have to write ids by hand.

- A target is `Object.Component.field` (`Player.Rigidbody.gravity_scale=2`,
  `Player.BoxCollider.size=(16, 24)`), or the object's own `position`,
  `name`, `tag`, `active` and `parent`. List items are numbers
  (`Path.points.0=(1, 2)`); `#3` is the object at index 3 if names clash.
- Setting a field of a component the object lacks adds the component;
  `Player.Rigidbody=()` only adds it. `--remove Enemy.Rigidbody` takes one
  off; `--remove Enemy` deletes the object and its children.
- Values are as in scene files, but numbers needn't be quoted, colours may
  be `#rrggbb`, asset fields take the asset's path, enums the variant's
  name and layers their name.
- If any edit fails, nothing is saved and the JSON says why. `--dry-run`
  shows the result without saving. Run `--check` afterwards as usual.

The first build compiles the engine and takes a few minutes. After that
it's seconds.

**The loop to work in:** edit, `--check`, `--simulate` with the input that
exercises what you changed, read the positions and component values (and
a `--screenshot` when how it looks matters), repeat.
Run `--describe` first: it tells you every component and field that exists,
so you never have to guess a name.

## Project Settings

The editor's **Project → Project Settings…** edits these. The game's name is
`name` in `ReignProject.ron` (keep `engine_version` as it is). The rest is
`ProjectSettings.ron`; any field left out has the default shown:

```ron
(
    start_scene: "",          // an asset path such as "scenes/title.scene.ron"; "" = main.scene.ron
    window: (width: 1280, height: 720, fullscreen: false),   // at least 640 x 360
    version: "1.0.0",         // one to four numbers with dots between
    author: "",               // a person or studio; "" leaves it out
    background: (24, 24, 32), // red, green, blue (0-255) behind everything
    layers: {0: "Default"},   // collision layer names by number (0-31), for the Inspector
    tags: ["Player", "Enemy"],  // tags objects can have; add one here before using it
)
```

`--describe` prints them under `settings`; `--check` reports a value that
can't be used, a start scene that doesn't exist, or an object whose tag
isn't in `tags` (usually a typo).

## Scenes

A scene is RON. Objects are listed parents before children.

```ron
(
    version: 1,
    objects: [
        (id: (0, 0), name: "Main Camera", components: {"Camera": ()}),
        (
            id: (1, 0),
            name: "Player",
            transform: (position: (x: "0", y: "-40"), z: 1),
            components: {
                "SpriteRenderer": (sheet: "524549474e0053484150455300000002", sprite: "square", size: (16, 24)),
                "BoxCollider": (size: (16, 24)),
                "Rigidbody": (),
                "PlatformerMovement": (),
            },
        ),
        (
            id: (2, 0),
            name: "Ground",
            transform: (position: (x: "0", y: "100")),
            components: {
                "SpriteRenderer": (sheet: "524549474e0053484150455300000002", sprite: "square", size: (320, 16)),
                "BoxCollider": (size: (320, 16)),
            },
        ),
    ],
)
```

- `id` is `(index, generation)`. Give each object the next unused index and
  generation 0. A child names its parent: `parent: Some((1, 0))`.
- **Fixed-point numbers are quoted decimal strings**: `x: "1.5"`. Unquoted
  `1.5` is an error. Integers such as sizes are plain numbers.
- Leave out any field to get its default; `"Rigidbody": ()` is all defaults.
- An object can have a tag for scripts to find it by: `name: "Bat", tag: "Enemy"`.
  Use one from `ProjectSettings.ron`'s `tags`, adding it there if it's new.
  A prefab instance gets its prefab root's tag.
- Positions are in pixels. The view is 640 by 360. **y grows downwards.**
- Higher `z` draws on top.
- A transform can also turn and stretch: `transform: (position: (x: "0", y: "0"),
  rotation: "45", scale: (x: "2", y: "2"))`. Rotation is degrees, clockwise on
  screen; children turn and stretch with their parent.
- Assets are named by GUID (32 hex digits), from `--describe`'s `assets`
  list or the asset's `.meta` file. `524549474e0053484150455300000002` is the
  built-in shapes sheet: sprites `square`, `circle`, `triangle`, `diamond`,
  `hexagon`, `capsule`, `rounded_square`. Tint with
  `color: (r: 255, g: 80, b: 80, a: 255)`.
- Circles: `"CircleCollider": (radius: 8)` collides and rolls like a ball; `friction` (percent) on a
  Rigidbody or collider stops sliding. `/` and `\` tiles are slopes.
- Text: `"Text": (text: "Score: 0", scale: 2, screen: true)` draws in the
  built-in font; `screen: true` pins it to the view, counting from its
  top-left corner. `align` is `Left`, `Center` or `Right`. `effect: Shadow`
  or `effect: Outline` (in `effect_color`, black by default) keeps it
  readable over busy backgrounds.
- UI: a `Canvas` object (`render_mode: ScreenOverlay` covers the window,
  scaled so its `reference` of 640x360 fits it; on an ultrawide the extra
  width goes to the sides, so anchor HUD elements to the edges)
  holds elements, each with a `RectTransform` (`anchor_min`, `anchor_max`,
  `pivot`: fractions; `position`, `size`: canvas pixels from the anchors)
  and any of `UiImage` (`sheet`, `sprite`, `color`, 9-slice `slice: (8, 8,
  8, 8)`), `UiText` (`text`, `scale`, `align: Center`, `wrap`), `UiButton`,
  `UiToggle` (`on`, `check`), `UiSlider` (`min`, `max`, `value`, `fill`,
  `handle`), `HorizontalLayout`, `VerticalLayout`, `GridLayout` and
  `ContentSizeFitter`. A button's `target` gets `"Click"` in `on_message`
  (a toggle `"Toggled"` 1/0, a slider `"ValueChanged"` and the value).
  Anchor to corners and edges so the UI fits any window size, and check
  with `--screenshot` at two `--size`s.
- UI screens: children of the canvas with `"UiScreen": ()` and a stretched
  `RectTransform` are its screens; one shows at a time (the canvas's
  `start_screen`, else the first). A button's `action` is `OpenScreen`
  (with `screen: Some(<id>)`), `Back`, `LoadScene` (with `scene: "<scene
  GUID>"`) or `Quit`; no script needed. For example, a title screen with
  a Start button that loads a level and a Settings button, and a settings
  screen with Back:

  ```ron
  (id: (1, 0), name: "Canvas", components: {"Canvas": (navigation: true)}),
  (id: (2, 0), name: "Title", parent: Some((1, 0)), components: {
      "RectTransform": (anchor_min: (x: "0", y: "0"), anchor_max: (x: "1", y: "1"), size: (x: "0", y: "0")),
      "UiScreen": (),
  }),
  (id: (3, 0), name: "Start", parent: Some((2, 0)), components: {
      "RectTransform": (position: (x: "0", y: "-30"), size: (x: "160", y: "32")),
      "UiImage": (color: (r: 60, g: 120, b: 200, a: 255)),
      "UiButton": (action: LoadScene, scene: "<level2 scene GUID>"),
  }),
  (id: (4, 0), name: "Start Label", parent: Some((3, 0)), components: {"UiText": (text: "START", align: Center)}),
  (id: (5, 0), name: "Options", parent: Some((2, 0)), components: {
      "RectTransform": (position: (x: "0", y: "30"), size: (x: "160", y: "32")),
      "UiImage": (color: (r: 90, g: 90, b: 110, a: 255)),
      "UiButton": (action: OpenScreen, screen: Some((6, 0))),
  }),
  (id: (6, 0), name: "Settings", parent: Some((1, 0)), active: false, components: {
      "RectTransform": (anchor_min: (x: "0", y: "0"), anchor_max: (x: "1", y: "1"), size: (x: "0", y: "0")),
      "UiScreen": (),
  }),
  (id: (7, 0), name: "Back", parent: Some((6, 0)), components: {
      "RectTransform": (position: (x: "0", y: "40"), size: (x: "160", y: "32")),
      "UiImage": (color: (r: 160, g: 70, b: 70, a: 255)),
      "UiButton": (action: Back),
  }),
  ```

  Give each button a child with `UiText` for its label (Options and Back
  need one too). Easier than writing ids: `--spawn Start --set
  Start.parent=Title --set Start.UiButton.action=LoadScene --set
  Start.UiButton.scene=scenes/level2.scene.ron` (a path or GUID; screens
  and targets by object name). Then `--simulate 100 --click
  "Options@10,Back@40,Start@70"` shows each `ScreenShown`, `screens` and
  the scene `flow` entered.
- Animation: `"Animator": (clip: "<anim GUID>", clips: [(name: "run", clip:
  "<anim GUID>")])` beside a `SpriteRenderer`. Clips are `*.anim.ron`:
  `(sheet: "<sheet GUID>", row: 0, mode: Loop, frames: [(cell: 0, ms: 100),
  (cell: 1, ms: 100)])`. A frame's `cell` is a grid cell in that row, or the
  sheet's nth sprite if the sheet has no grid.
- Sound: `"AudioSource": (clip: "<wav GUID>", volume: 100, play_on_start: true)`;
  `spatial: true` pans it by where the object is in the view.
  Sounds must be 16-bit PCM `.wav`.
- Particles: `"ParticleSystem": (effect: "<particles GUID>", play_on_start: true)`
  plays a `*.particles.ron` effect at the object, following it. Effects are
  made in the editor's Particles tab; they're only drawn, never simulated.
- Trail: `"TrailRenderer": (time: "0.5", start_width: "6", end_width: "0")` draws a
  ribbon behind the object that fades after `time` seconds. Also `min_vertex_distance`,
  `start_color`, `end_color`, `additive`, `max_points`, `emitting`.
- Lights: `"Light2D": (color: (r: 255, g: 200, b: 120, a: 255), radius: "120", height: "24")`
  is a soft point light at the object (also `intensity`, `on`). `"AmbientLight": (intensity: "0.25")`
  on any object sets how bright the scene is where no light reaches; add one, or lights have
  nothing to show against. A sprite sheet with `normal` and `light_mask` PNGs (make them in the
  editor's Lighting tab: right-click the texture > Open in Lighting) is shaded by the lights using
  its normals; sprites without maps just get the soft disc. Lights are only drawn.
- 3D: `"Transform3D": (position: (x: "0", y: "1", z: "0"), rotation: (x: "0", y: "45", z: "0"),
  scale: (x: "1", y: "1", z: "1"))` places an object in 3D (**y is up** here, rotation in degrees;
  a child's is relative to its parent's). `"MeshRenderer": (shape: Cube, color: (r: 200, g: 40,
  b: 40, a: 255))` draws `Cube`, `Sphere` (one unit across) or `Plane` (a 10x10 floor).
  `"Camera3D": (look_at: "Player")` views from its `Transform3D` (also `fov`, `orthographic`,
  `size`, `near`, `far`, `priority`); `"DirectionalLight": (direction: (x: "-0.5", y: "-1",
  z: "-0.25"))` lights every mesh and casts shadows. Meshes layer with sprites by `z`.
  `MeshRenderer` also takes `mesh: "<.obj, .gltf or .glb GUID>"` and `material: "<.material.ron GUID>"`;
  a material file is `(shader: Lit, base_color: (r, g, b, a), base_map: "<texture GUID>",
  metallic: 0.0, smoothness: 0.5, surface: Opaque)` (every field optional). `"Light3D": (kind:
  Spot, color: (r: 255, g: 220, b: 180, a: 255), intensity: "3", range: "8", angle: "40")`
  beside a `Transform3D` is a point or spot light (a spot shines down -z).
  `"Environment3D": ()` gives a sky gradient background and lighting; with
  `ambient_occlusion: true` (and `ao_radius`, `ao_intensity`) creases and contact points darken.
  A `Camera3D`'s `render_scale` (25 to 100 percent) draws the world smaller and enlarges it,
  the quickest way to ease the GPU; the UI stays sharp. Up to 1024 lights a
  frame, shaded per cluster of the view (Forward+), so many small lights are cheap.
  For a walking 3D player with no code: GameObject > 3D Object > Character > Third Person Player
  (`PlayerController3D`). In code, `ctx.move_character3d(me, motion)` / `ctx.simple_move3d(me,
  velocity)` move a `CharacterController3D` like Unity's Move/SimpleMove.
  To leave a mark where something hit: `ctx.spawn_decal3d("decals/hole.png", hit.point, hit.normal,
  Fx::from_subpx(0, 64), 600)`, or put a `"Decal3D": (size: (1, 1, 1))` on an object.
  `"Joint3D": (kind: Hinge, connected_body: "Frame", use_limits: true, max_angle: "90")` joins
  3D bodies (empty `connected_body` is the world); listen for `msg.body.is("JointBreak")`.
  A model (`.fbx`, `.gltf`, `.glb`, `.obj`) is a Mesh asset: set `MeshRenderer.mesh` to its GUID, and
  `Animator3D.clip` to one of its animation names (an FBX clip is named after its take).
  A `Rigidbody3D` with `freeze_rotation: false` tumbles and rolls; spin it with
  `ctx.add_torque3d(me, FxVec3::from_units(0, 5, 0))`, read `ctx.angular_velocity3d(me)`.
  `"AudioSource3D": (clip: "<wav GUID>", looping: true)` is a sound in the world, heard from
  `"AudioListener3D": ()` on the camera or player; one-shots with
  `ctx.play_sound3d("sounds/boom.wav", ctx.world_position3d(me))`.
  `"NavMeshSurface": (size: (40, 10, 40))` over the level and `"NavAgent3D": (target: "Player")`
  (with a `CapsuleCollider3D` and a Kinematic `Rigidbody3D`) make a walker that paths round
  walls; `ctx.set_destination3d(me, point)`, then listen for `msg.body.is("DestinationReached")`.
  `"OceanSpray": ()` next to an ocean tunes spray and foam; lights with `shadows` cast shafts in
  volumetric fog.
  `"Ocean3D": (amplitude: "2")` is a sea at its object's height; a `Rigidbody3D` with a 3D
  collider and `"Buoyancy3D": ()` floats on it. `ctx.ocean_height3d(x, z)` reads the water.
  `"FogVolume3D": (size: (20, 4, 20), density: "0.3")` is a box of drifting mist that moving
  bodies part; `Environment3D`'s `height_fog: true` and `volumetric_fog: true` add ground fog and
  light shafts from a low sun.
  `"Clouds": (coverage: "0.4", cloud_type: 80)` are volumetric (`volumetric: false` for a flat
  layer); 0.3 coverage is fair weather, 0.9 overcast.
  `"DayNightCycle": (time_of_day: "1080", day_length_seconds: 600)` and `"Clouds": ()` beside
  the `DirectionalLight` make a moving sun, sky colours, a night with stars, and drifting
  clouds; `ctx.time_of_day()` / `ctx.set_time_of_day(Fx::from_px(18 * 60))`, and the cycle's
  object hears `msg.body.is("Sunset")`.
  `"WindZone": (main: "1.5", pulse_magnitude: "1")` blows foliage and 3D particles about;
  grass parts round moving bodies, or anything with `"FoliageBender": (radius: "1")`.
  `"WindSway": (preset: Tree)` on a tree's root object sways its `MeshRenderer` and every one
  under it about that object's origin, as one plant (`Grass`, `Bush`, `Tree`, `Palm`, or
  `Custom` with `bend`, `flutter`, `stiffness` in percent; `interactive: true` lets characters
  push it; `mask: Red` reads a painted vertex colour). Or give a material
  `wind: Some((bend: 2.5, flutter: 0.3, interactive: true))` to sway every model drawn with it.
  On a `SpriteRenderer`, `WindSway` leans the sprite's top. It's only drawn: check it by
  comparing `--screenshot`s at two `--simulate` tick counts.
  2D grass: `"Foliage2D": (width: 256, count: 120)` grows blades along the object, rooted at its
  y. They sway, part around moving bodies (a non-static `Rigidbody` with a solid collider, or a
  `FoliageBender`), and some draw in front of the characters at `front_z` (10). Also `color`,
  `sheet` and `sprite` (your own blades: sprites whose names start with it), `blade_size`,
  `min_scale`/`max_scale`, `front_share`, `wind`, `stiffness`, and `cut_on_trigger: true` with
  `regrow: "4"` (moving trigger colliders cut it). A screenshot draws one frame: it shows grass
  parted where bodies are, not the trail behind them.
  `"PostProcess": (depth_of_field: Bokeh, focus_on: "Player", aperture: "2")` adds camera effects
  to the whole frame, 2D too: depth of field (`Gaussian` ranges, or 2D by layer with
  `layer_blur`, `focus_layer`), `tonemapping: Aces`, `temperature`, `chromatic_aberration`,
  `lens_distortion`.
  `"Terrain3D": (size: (64, 8, 64), seed: 3)` is hilly ground (or a greyscale `heightmap`)
  that bodies stand on; `ctx.terrain_height3d(x, z)` reads its height.
  `"LodGroup": ()` beside a `MeshRenderer` draws simpler copies as it gets smaller on screen
  and none below 1% (`levels: [(screen_percent: 50, detail: 100), ...]`: `detail` is the
  percent of triangles kept, or give a level its own `mesh`; hidden objects still cast shadows). `"Foliage": (area: (20, 20), count: 2000, snap_to_ground: true)` scatters grass
  (or `mesh`/`shape`) around the object, swaying in the `wind`. `"ParticleSystem3D": (effect:
  "<.particles.ron GUID>", pixels_per_unit: 32)` plays a particle effect in 3D.
  `"Animator3D": (clip: "Walk")` beside a `MeshRenderer` with a rigged glTF plays its animation
  (also `playing`, `looping`, `speed` in percent). `controller: "<guid>"` hands the choice of
  clip to an animator controller (`*.controller.ron`: `parameters`, `states` with a `clip`, and
  `transitions` with `conditions`, `exit_percent` and `fade_ms`; see the comments in a new one
  from Project > Create > Animator Controller). A state's `blend` mixes clips by a parameter
  (`blend: Some((parameter: "Speed", clips: [(clip: "Walk", at: 0), (clip: "Run", at: 100)]))`),
  and its `events` (`[(percent: 50, message: "Footstep")]`) arrive in `on_message` as the clip
  passes them. `--check` reports a controller's mistakes.
- A `BoxCollider` is centred on the object. With a `Rigidbody` the object
  moves (Dynamic falls, Kinematic moves by its velocity, Static never
  moves); without one it's solid scenery.

## Components (scripts)

One file per component in `src/components/`. Adding a file is enough: it's
registered on the next build. If the project has no `Cargo.toml` yet, make
the first component from the editor (Scripts → New Component), which sets
the crate up.

```rust
{example}```

What a script can call (`ctx` is the `&mut Ctx`):

| Call | Does |
| --- | --- |
| `ctx.get::<T>(id)`, `ctx.get_mut::<T>(id)` | A component on an object |
| `ctx.position(id)`, `ctx.set_position(id, at)`, `ctx.translate(id, delta)` | World position, in pixels |
| `ctx.rotation(id)`, `ctx.set_rotation(id, degrees)`, `ctx.rotate(id, delta)` | World rotation in degrees (`Fx`), clockwise on screen; children turn with it |
| `ctx.scale(id)`, `ctx.set_scale(id, scale)` | The object's own scale (`FxVec2`, `(1, 1)` is its own size, negative mirrors); children and colliders stretch with it, boxes stay upright |
| `ctx.axis_x()`, `ctx.axis_y()` | -1, 0 or 1 from the Left/Right and Up/Down actions |
| `ctx.action("Jump")`, `ctx.action_pressed("Jump")` | Held; went down this tick |
| `ctx.action_buffered("Jump", 12)`, `ctx.consume_action("Jump")` | Pressed in the last 12 ticks; use it up |
| `ctx.mouse_delta()` | Mouse motion this tick (`FxVec2`, device counts, y down), recorded with the input so replays match |
| `ctx.lock_cursor(true)` | Hide the cursor and hold it in place for mouse look (released when Play stops) |
| `ctx.hitstop(5)` | Freeze the whole game for that many ticks (a kill's weight); input during it arrives after, and the longer of two freezes wins |
| `ctx.touching(id)` | Objects it's in contact with |
| `ctx.drop_through(id)` | Fall through one-way platforms for a quarter second (Down + Jump) |
| `ctx.is_touching(a, b)`, `ctx.touches_anything(id)` | The same as yes or no, without making a list |
| `ctx.send(id, Message::with("Hit", 3))`, `ctx.broadcast(Message::new("Reset"))` | Messages, received in `on_message` |
| `msg.body.is("Hit")`, `msg.body.value()`, `msg.from` | Reading a message |
| `ctx.find("Player")` | The first object with that name, or `None` |
| `ctx.find_with_tag("Player")`, `ctx.find_all_with_tag("Enemy")` | The first object, or every object, with that tag |
| `ctx.has_tag(id, "Enemy")`, `ctx.set_tag(id, "Dead")` | Ask about or change an object's tag |
| `ctx.spawn("prefabs/bullet.prefab.ron", at)` | A copy of a prefab at `at`, there now: set it up, then it `start`s before its first update |
| `ctx.commands.spawn("Name")`, `.insert(id, component)`, `.despawn(id)` | Changes applied at the end of the tick |
| `ctx.play_animation(id, "run")`, `ctx.animation_finished(id)` | Switch an `Animator` to a named clip (safe every tick) |
| `ctx.set_text(id, format!("Score: {n}"))` | Change what a `Text` (or `UiText`) says |
| `ctx.clicked(id)`, `ctx.pointer_over_ui()` | A `UiButton` clicked this tick; whether the mouse is over UI |
| `ctx.slider_value(id)`, `ctx.set_slider_value(id, v)`, `ctx.toggle_on(id)`, `ctx.set_toggle(id, on)` | Read or set a `UiSlider` or `UiToggle` without sending its message |
| `ctx.set_interactable(id, on)`, `ctx.set_ui_color(id, c)`, `ctx.set_ui_sprite(id, "name")` | Grey out a UI control; recolour or swap an element's image |
| `ctx.select_ui(Some(id))`, `ctx.selected_ui()`, `ctx.set_active(id, on)` | Navigation's selection; show or hide a panel and its children |
| `ctx.show_screen(screen)`, `ctx.screen_back(canvas)`, `ctx.current_screen(canvas)` | Switch a canvas's `UiScreen`s (Back returns to the one before) |
| `ctx.play_sound("sounds/jump.wav")`, `ctx.play(id)` | A sound by path in `assets/`; an object's `AudioSource` |
| `ctx.play_sound_at("sounds/boom.wav", at)` | A sound panned by where `at` is in the view |
| `ctx.set_volumes(master, music, effects)` | The player's volumes in percent (an options menu) |
| `ctx.play_music("music/theme.wav")`, `ctx.stop_music()` | Looping music |
| `ctx.play_particles(id)`, `ctx.stop_particles(id)` | Start an object's `ParticleSystem` again; stop it emitting |
| `fn gizmos(scene: &Scene, me: ObjectId, g: &mut Gizmos)` in `impl Behaviour<World>` | Lines drawn in the editor's Scene view (stopped or playing): `g.set_color(..)`, `g.line`, `g.rect`, `g.circle`, `g.arrow`, `g.cross`, `g.polyline`. Never drawn in the Game view or an exported game |
| `ctx.clear_trail(id)` | Empty an object's `TrailRenderer` (after a teleport) |
| `ctx.load_scene("scenes/level2.scene.ron")` | Go to another scene when this tick ends |
| `ctx.keep_across_scenes(id)` | Bring an object (and its children) into every scene loaded after; it gets a new id, so `ctx.find` it again |
| `ctx.rng()` | The only allowed source of randomness |
| `ctx.tick()` | Ticks since the game started |
| `ctx.position3d(id)`, `ctx.set_position3d(id, at)`, `ctx.translate3d(id, delta)` | A 3D object's position (`FxVec3`, relative to its parent; setting adds a `Transform3D`) |
| `ctx.world_position3d(id)`, `ctx.distance3d(a, b)` | Where a 3D object is in the world; how far apart two are |
| `ctx.rotation3d(id)`, `ctx.set_rotation3d(id, degrees)`, `ctx.rotate3d(id, delta)` | A 3D object's angles in degrees, kept in (-180, 180] |
| `ctx.forward3d(id)`, `ctx.right3d(id)`, `ctx.up3d(id)` | Which way it faces (-z), its right and up, one unit long in the world |
| `ctx.look_at3d(id, point)` | Turn it to face a world point (no roll) |
| `ctx.raycast3d(origin, direction, max_distance, mask, include_triggers)` | Nearest 3D collider entered: `Option<RaycastHit3D>` (`object`, world `point`/`normal`, `distance`); direction is normalized and shapes containing the origin are ignored |
| `ctx.move_and_slide3d(id, velocity)` | One tick of world-space movement, slides on solids; returns `MoveResult3D { velocity, grounded }`, adds no gravity |
| `ctx.play_animation3d(id, "Run", fade_seconds)` | Crossfade an `Animator3D` to a clip (safe every tick); `"AnimationFinished"` arrives when a clip that doesn't loop ends |
| `ctx.set_anim_param3d(id, "Speed", n)`, `ctx.set_anim_trigger3d(id, "Jump")`, `ctx.anim_param3d(id, name)`, `ctx.anim_state3d(id)` | Drive an `Animator3D`'s controller and read its state |
| `Fx::sin_deg`, `cos_deg`, `Fx::atan2_deg(y, x)`, `sqrt`; `FxVec3::dot`, `cross`, `length`, `normalize`, `lerp` | Deterministic maths: never use `f32` in game state |

Animation events arrive in `on_message` as messages named after the
frame's event (`msg.body.is("step")`), and `"AnimationFinished"` when a clip
that doesn't loop ends.

Physics events arrive in `on_message` as `Message::CollisionEnter(other)`,
`CollisionExit`, `TriggerEnter` and `TriggerExit`. One of the two objects
needs a non-static `Rigidbody` (2D) or `Rigidbody3D` (3D); a collider with
`is_trigger: true` overlaps instead of blocking. The two physics worlds do not
collide with each other.

For 3D physics, put `Rigidbody3D` and `BoxCollider3D` (`size: FxVec3`),
`SphereCollider3D` (`radius: Fx`) or `CapsuleCollider3D` (`radius`, total `height`,
`axis: X/Y/Z`) on the same object as `Transform3D`. A collider alone is static.
Colliders have local `offset`, `is_trigger`, `layer`, `mask`, and percentage
`friction`/`bounciness`. The body has `body_type`, `mass`, `gravity_scale`, `drag`,
world `velocity` and read-only `grounded`. 3D gravity pulls in **negative y**
(9.81 units/s²). Rotations are frozen; colliders on children do not join an
ancestor's body. Fractional motion survives rollback and saving.
For `move_and_slide3d` characters, use a Kinematic body with stored velocity zero
and keep the returned velocity/grounded in your script. The helper adds no gravity;
setting a moving body's velocity as well causes a second move in the physics stage.

### Rules

- **No floats** in components: use `Fx` (`Fx::from_px(120)`), `FxVec2` and `FxVec3`.
  No `HashMap` or `HashSet`: use `Vec` or `BTreeMap`. Everything a script
  remembers lives in its component's fields.
- **Speeds are per second.** One tick's worth is `speed / TICKS_PER_SECOND`.
- **2D up is negative y.** A 2D jump is `velocity.y = -jump_speed`.
  **3D up is positive y**; a 3D jump uses positive y velocity.
- Derive exactly `Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize,
  Component`, add `#[serde(default)]` and implement `Default`.
- Renaming a component or a field breaks scenes that use it. Update the
  scene files in the same change.
- To move something with physics, set its `Rigidbody`'s `velocity`; don't
  `translate` it, or it will pass through walls.

## Input

`assets/input.ron` holds up to 12 named actions with `keys`, `mouse`
buttons (`"Left"`, `"Right"`, `"Middle"`, `"Back"`, `"Forward"`) and `pad`
buttons. Without the file, the defaults are Left, Right, Up, Down, Jump,
Attack, Dash, Parry, Interact and Pause. `--describe` prints the ones in use.

## Before you say it's done

1. `--check` reports `"ok": true`.
2. `--simulate` shows the behaviour you meant (the player moved, landed,
   picked the thing up), not only that nothing crashed.
3. You say what you could not check without the window: how it looks and
   how it feels to play.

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
