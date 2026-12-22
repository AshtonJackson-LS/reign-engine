# Roadmap

What's done, what's next and why, most important first. Tick items off here
as they land; add what you find along the way.

## Done

- Export Game: a standalone player, `.app` bundles, Scripts → Export Game.
- Collision events: collision and trigger enter/exit, layers and masks,
  `ctx.touching`.
- Tilemaps in physics: solid tiles, one-way platforms, collision events.
- Input actions and gamepads: `input.ron`, the Input Actions dialog,
  `ctx.action("Jump")`. Mouse buttons bind too, and the dialog listens for
  the next key, pad input or mouse click and swaps bindings between actions.
- Messages: physics events and name-and-number messages through `on_message`.
- Open-source prep: MPL-2.0, CI, CONTRIBUTING.
- Windows: new projects get engine paths Cargo can read; script reload can
  replace the running editor's `.exe`.
- Headless commands for tools and AI agents: `--check`, `--describe` and
  `--simulate` (see [AGENTS.md](../AGENTS.md)); every project gets its own
  `AGENTS.md`.

## 1. Usable by AI agents

An agent can't click the editor, so everything a person does there needs a
text or command-line way in, and a way to see the result.

- [x] `--check`: validate scenes, prefabs, input and asset references.
- [x] `--describe`: every component with its fields, defaults and ranges,
  the input actions, scenes and assets, as JSON.
- [x] `--simulate`: run a scene for N ticks with scripted input and print
  where everything ended up.
- [x] `AGENTS.md` in the engine and in every project.
- [x] `--screenshot FILE`: the game's frame as a PNG without a window, alone
  (the scene as it starts) or after `--simulate`; `--size WxH`.
- [ ] Screenshots of the editor's own panels, as the hub has with
  `REIGN_HUB_SNAPSHOTS`.
- [x] `reign-hub new PATH [--name NAME] [--code]`: make a project from the
  command line, printing JSON.
- [ ] Project templates (`--template platformer`) once there's a sample
  project to start from.
- [x] Scene edits from the command line: `--spawn`, `--set
  Player.Rigidbody.gravity_scale=2`, `--remove`, `--dry-run`; through the
  Inspector's reflection, all or nothing.
- [x] Build errors as JSON: `--check-code` runs `cargo check` and lists each
  error and warning with its file, line, column, code and message.
- [ ] An MCP server over the same commands, once they've settled.

## 2. Things people reach for early

- [x] **Animator**: plays an `AnimationClip` on a `SpriteRenderer`;
  `ctx.play_animation(me, "run")`, frame events and `"AnimationFinished"`
  as messages, speed in percent.
- [x] **Sound**: `ctx.play_sound`, `ctx.play_music`, `ctx.stop_music`, the
  `AudioSource` component; `--simulate` lists the sounds played.
- [x] **Text**: the `Text` component and a built-in 5x7 pixel font in every
  project; world or screen space; `ctx.set_text`.
- [x] **Change scene** from a script: `ctx.load_scene("scenes/level2.scene.ron")`.
- [x] **Particles**: `*.particles.ron` effects with Unity's modules, the
  Particles tab with a live preview, the `ParticleSystem` component and
  `ctx.play_particles` / `ctx.stop_particles`.
- [x] **Trail Renderer**: the `TrailRenderer` component draws a fading, tapering
  ribbon behind a moving object, with its points kept in the scene so it
  replays exactly; `ctx.clear_trail`. `Renderer::line` and
  `Renderer::parallelogram` draw it.
- [x] **Lighting maps**: normal maps and light masks for sprites. The Lighting
  tab makes them from a texture's colours (four presets, every strength and
  threshold, per-sprite generation), edits them (wand, pencil, marquee,
  directions, brightness) and previews them; `SpriteSheet` links them; a
  material pass and a per-pixel light shader use them in the game; `Light2D`
  and `AmbientLight` place lights. Still to do: cast shadows (the mask is
  artistic, not occlusion), normal-mapped tilemaps and images, and map pickers
  in the Sprites tab.
- [x] **Gizmos**: lines drawn over the stopped Scene view (camera view,
  colliders, lights, particle emitters' shapes, an optional grid) and `Behaviour::gizmos` for a
  component's own, like Unity's `OnDrawGizmos`. Editor only; no runtime
  debug-draw yet.
- [x] **Canvas UI** (uGUI-style): `Canvas` (screen overlay or world, scale
  with screen or constant), `RectTransform` anchors/pivot/offsets,
  `UiImage` with 9-slice, `UiText`, `UiButton`, `UiToggle`, `UiSlider`,
  horizontal/vertical/grid layout groups and a content-size fitter; mouse
  input as a deterministic pointer in the input frame, keyboard/pad
  navigation, UI blocking game clicks; the Scene view's rect tool and anchor
  presets; `ctx` calls; `--click` in `--simulate`. Screens (`UiScreen`)
  with a Back stack, button actions (open a screen, Back, load a scene,
  quit) and the **Canvas tab**: a design view at the canvas's resolution
  and a flow view of screens and the buttons that link them. Still to do: an input
  field, scroll views and masks, slider directions other than left to right,
  dropdowns, and Unity-style `onClick` lists in the Inspector.
- [x] Dragging an `.anim.ron` into the view makes an animated sprite in one
  step (a `SpriteRenderer` on its sheet and an `Animator` playing it).
- [x] Sound volume settings (`ctx.set_volumes`) and stereo pan by position
  (`AudioSource.spatial`, `ctx.play_sound_at`); `--simulate` lists both.
- [ ] Saving players' settings (volumes, keys) between runs.
- [x] Carry objects across a scene change: `ctx.keep_across_scenes(id)`
  (Unity's `DontDestroyOnLoad`), with children, without starting again.
- [x] A drop shadow or outline on Text (`effect`, `effect_color`), for
  reading over busy backgrounds.
- [x] **Camera follow**: smooth follow with bounds; more than one camera.
- [x] **Scale and rotation** on `Transform`: `rotation` (degrees) and
  `scale` compose down the hierarchy; sprites, images and world text draw
  turned and stretched; colliders stretch; `ctx.rotation`/`set_rotation`/
  `rotate`/`scale`/`set_scale`; the Scene view's W/E/R tools work in 2D;
  `--set Obj.rotation=45`. Next: rotated box colliders (boxes stay upright
  except quarter turns), per-axis scale handles, tilemaps that turn.
- [x] **Finding and spawning**: `ctx.find("Name")` and
  `ctx.spawn("prefabs/x.prefab.ron", at)`, ready to set up on the same tick.
- [x] **Tags**: one per object, in the Inspector and scene files, from a
  prefab's root; `ctx.find_with_tag`, `find_all_with_tag`, `has_tag`,
  `set_tag`; `--describe` lists the tags in use. A project tag list in
  Project Settings; the Inspector's New tag… adds to it; `--check` warns
  about tags not on it.
- [x] **Scripting conveniences**: `CircleCollider`, friction and
  bounciness on every surface (max combine), colliders on child objects
  belonging to the nearest ancestor body.
- [x] **2D physics broad phase**: a grid of 64-pixel cells
  (`app/src/physics_broad.rs`) finds what each moving body could reach in a
  tick and what each collider could touch, so crowded scenes scale with how
  close things are rather than with object count (2,000 boxes: 80 ms →
  4.5 ms a tick). Results are identical to testing everything; a test
  checks this on random crowded scenes.
- [ ] Kinematic platforms that carry riders; other slope angles.

## 2½. 3D

The goal is a 3D pipeline like Unity's URP, inside the 2D world. It grows
in the renderer first, then into scenes and the editor.

- [x] **3D drawing**: `Renderer::load_mesh`, `draw_mesh`, a `Camera3D`
  (perspective or orthographic), `Mat4`/`Vec3` maths (with `inverse`,
  `rotation_about`, `euler_angles`) and cube, plane and sphere `MeshData`
  with UVs and tangents. Meshes land in the HDR world in draw order with the
  2D, so fog, 2D lights, bloom and grading apply; meshes queued together
  share a depth buffer (`new_mesh_run` starts another).
- [x] **Materials**: `MeshMaterial` like URP's Lit and Unlit: base colour and
  map, normal map, metallic, smoothness (GGX specular), emission, alpha
  clip, tiling and offset, double-sided, transparent (sorted back to front),
  pixelated sampling. `load_data_texture` for normal maps.
- [x] **Lights**: the `Sun` plus up to 1024 point and spot `PointLight3D`s a
  frame, with URP's windowed inverse-square falloff, shaded through
  clustered lighting (Forward+: 16 x 9 tiles by 32 log depth slices, built
  on the CPU) for the main camera and per-object lists (nearest eight) for
  probe captures and other cameras.
- [x] **Instancing**: same mesh and material at one `z` draw as one
  instanced call (`Renderer::draw_mesh_instances`, `mesh_stats`).
- [x] **LODs**: `LodGroup` by screen share, with simplified copies made by
  vertex clustering (`MeshData::simplified`) or a level's own mesh, and
  culling below the last level.
- [x] **Foliage**: `Foliage` scatters instanced meshes (the built-in
  `Grass` tuft) with seed, scale, turn and shade variation, wind sway in the
  vertex shader, draw distance and ground snapping on 3D colliders.
- [x] **3D particles**: `ParticleSystem3D` plays `*.particles.ron` effects
  as instanced billboards (shapes, rate and bursts, gravity, drag, wind,
  colour and size over life, additive glow); additive mesh materials.
- [x] **Textures**: 16x anisotropic filtering; `max_size` on import.
- [x] **3D audio**: `AudioSource3D` (rolloff curves, spatial blend, stereo
  pan, behind cue, doppler on loops), `AudioListener3D`, voice handles in
  the mixer (`VoiceId`, `set_voice`, `stop_voice`). Next: distance low-pass,
  reverb zones.
- [x] **Navigation**: deterministic `NavMeshSurface` baking (slope,
  headroom, radius, step, sea level, cached and re-baked on change), A* with
  line-of-sight smoothing, `NavAgent3D` with avoidance, script calls and
  messages. Next: several floors, off-mesh links, area costs, a Scene-view
  gizmo.
- [x] **FBX import** (binary and ASCII 7.x): geometry, hierarchy with pivots
  and pre-rotation, unit and axis conversion, materials and textures,
  skinning, sampled animation stacks; dropping files brings their textures;
  dragging any model into the Scene view makes a `MeshRenderer` (+
  `Animator3D`). Next: blend shapes, additive layers, ear-clipped polygons.
- [x] **Lamps in fog and water, ocean spray**: shadowed spot and point lights
  in volumetric fog, lamp glow in height fog, lights on and under the ocean,
  wind and shore spray (`OceanSpray`), multi-scale lingering foam.
- [x] **Underwater and wakes**: Snell's window, absorption fog, caustics,
  light shafts, a waterline meniscus; Kelvin wakes, foam trails, bow foam and
  spray (64 pieces nearest the camera).
- [x] **Ocean**: deterministic Gerstner waves shared by the simulation and the
  renderer, a camera-centred grid with distance LOD, Fresnel reflection,
  subsurface glow, refraction and depth absorption, foam, `Buoyancy3D` and
  splashes. Next: point lights on the water, underwater view, the ocean in
  reflection probes, wakes.
- [x] **3D create menu**: Terrain, Grass, Sky > Day and Night, Physics >
  Crate/Ball/Floor, Effects > Particle System/Wind Zone/Fog Volume/Post
  Process (`scene3d::create_more`).
- [x] **3D fog**: exact height fog, and volumetric fog (a half- or
  quarter-resolution march with shadowed sun shafts and clustered lights, a
  depth-aware blur and composite), `FogVolume3D` boxes that drift with the
  wind and part round moving bodies. Next: spot-light shadows in fog,
  building up across frames, fog volumes in probe captures.
- [x] **Day/night and clouds**: a deterministic `DayNightCycle` clock (sun
  and moon arc, sky palettes, stars, Sunrise/Sunset messages,
  `ctx.time_of_day`), procedural `Clouds` with wind drift and ground
  shadows. Next: moon phases.
- [x] **Volumetric clouds**: baked Perlin-Worley, Worley and weather noise, a
  half-resolution jittered march with a depth-aware upsample, Beer-Lambert,
  powder, two-lobe phase and multiple scattering, matching ground shadows,
  flat versions in probes and the ocean. Next: temporal accumulation for
  sharper near clouds, softer sunset rims.
- [x] **Wind and interactive foliage**: `WindZone` (directional or spherical,
  turbulence, rolling gusts) for foliage, its shadows and 3D particles;
  grass bends away from moving bodies and `FoliageBender`s with short trails
  (64 benders, 8 zones a frame).
- [x] **Camera post-processing** (`PostProcess`, 2D and 3D): half-resolution
  depth of field from mesh and sprite depths (Gaussian or Bokeh, focus on an
  object, 2D by layer), tonemapping modes, white balance, chromatic
  aberration, lens distortion, bloom tint. Next: depth from particles and
  rectangles; bloom scatter; motion blur.
- [x] **Terrain**: `Terrain3D` from a heightmap or seeded fractal noise,
  slope tint, cached mesh, fixed-point heightfield collision and raycasts
  (boxes by 26 sample points), foliage on it, `ctx.terrain_height3d`. Next:
  painting and sculpting in the editor, texture splatting, holes.
- [x] **Ambient occlusion**: screen-space, from each mesh run's depth (12
  samples, depth-aware blur), with MSAA and pixelated meshes, not in probe
  captures; `Environment3D::ambient_occlusion`, `ao_intensity`, `ao_radius`.
  Next: on indirect light only (URP's Direct Lighting Strength) after a
  depth prepass; a half-resolution option.
- [ ] Next for 3D lighting and scale: SSAO, baked lightmaps and light
  probes, GPU-driven culling, foliage painting on terrain, impostors for
  far LODs, texture compression (BC7/ASTC), 3D particle collision.
- [x] **Main-light shadows**: up to 4 cascades of 2048² (practical split,
  a stable texel-snapped sphere per slice, blended at the seams), 3x3 PCF,
  depth and normal bias in texels, per-draw cast/receive
  (`draw_mesh_with`, `MeshFlags`).
- [x] **Antialiasing**: 4x MSAA for mesh edges (on by default), that leaves
  2D exactly as drawn; `Renderer::set_mesh_antialiasing`,
  `Camera3D::antialiasing`.
- [x] **Mipmaps**: made on the GPU for every texture a mesh material uses,
  sampled trilinear with 8x anisotropy (nearest for pixelated materials).
- [x] **Pixelated 3D**: meshes drawn one texel per world pixel and laid over
  the world in hard blocks, to sit with 1x pixel art;
  `Renderer::set_mesh_pixelated`, `Camera3D::pixelated`.
- [x] **Environment**: a gradient sky (sky, horizon, ground, sun disc) or
  an equirectangular panorama, drawn by `Renderer::sky`, lighting meshes in
  place of the flat ambient (the panorama through a heavily blurred mip)
  and reflected by smooth surfaces (rougher ones see blurrier mips).
- [x] **Light shadows**: spot and point lights share 16 shadow maps of
  1024² a frame (a spot takes one, a point light six cube faces), 3x3 PCF
  and distance-scaled normal bias (`PointLight3D::shadows`,
  `Light3D::shadows`).
- [x] **Frustum culling**: instances out of their camera's view are
  skipped in the main pass (by a bounding sphere per mesh) but still cast
  shadows.
- [x] **Assets**: `.obj`, `.gltf` and `.glb` meshes (`reign_assets::Mesh`,
  with submeshes by `usemtl` or glTF material; glTF node transforms baked
  in, separate `.bin` buffers found loose and packed, hot reloaded) and
  `*.material.ron` materials (`reign_assets::Material`).
- [x] **Scene side**: `FxVec3`, and the `Transform3D` (parented),
  `MeshRenderer` (shape or `.obj`, material, cast/receive shadows),
  `Camera3D`, `DirectionalLight` (with shadow settings), `Light3D` (point or
  spot) and `Environment3D` components; GameObject > 3D Object.
- [x] **Editor**: a 2D / 3D switch on the Scene view; in 3D an orbit camera,
  clicking 3D objects to select them by their mesh, Focus, a ground grid,
  camera pyramids, light ranges and cones, Move (W), Rotate (E) and Scale
  (R) handles, Global/Local (X) and Ctrl/Cmd snapping.
- [x] **Script calls for 3D**: `ctx.position3d`, `translate3d`,
  `rotation3d`, `rotate3d`, `forward3d`/`right3d`/`up3d`, `look_at3d`,
  `distance3d`, on deterministic fixed-point trigonometry
  (`Fx::sin_deg`, `cos_deg`, `atan2_deg`, `sqrt`, `FxVec3` maths).
- [x] One material per submesh: `MeshData::submeshes`,
  `Renderer::draw_submesh`, `MeshRenderer::materials` (an `.obj`'s `usemtl`
  parts, in order).
- [x] **Models' own materials**: a glTF's PBR materials (factors,
  textures beside it or inside it as PNG, blend/mask, double-sided, unlit,
  emissive strength, texture transform) and an `.obj`'s `.mtl` materials,
  used for each part unless the `MeshRenderer` says otherwise.
- [x] **Distance fog**: linear, exponential or exponential-squared, in the
  environment (`DistanceFog`, `Environment3D::fog`).
- [x] **URP Lit's other maps**: metallic (URP or glTF channel layout),
  occlusion and emission maps, in materials, glTF and `.mtl` import, the
  Lit shader, the Material tab and its preview.
- [x] **JPEG textures**: `.jpg`/`.jpeg` textures, and JPEGs inside or
  beside glTF models and named by `.mtl` files.
- [x] **Skinned animation**: glTF skeletons, joints and weights, and clips
  (step, linear, cubic spline); GPU skinning in every pass; `Animator3D`
  on the fixed clock.
- [x] **Crossfades and animator controllers**: `ctx.play_animation3d`
  crossfades (both clips play on, poses blended per joint), and
  `*.controller.ron` state machines (int/bool/trigger parameters, states,
  transitions with conditions, exit times and fades, from any state) drive
  an `Animator3D` on the fixed clock; `ctx.set_anim_param3d`,
  `set_anim_trigger3d`, `anim_state3d`; `"AnimationFinished"`;
  Project > Create > Animator Controller; `--check` validates them.
- [x] **1D blend trees and animation events**: a state's `blend` mixes
  clips placed along a parameter (the two nearest, in step, by weight, also
  while fading out); its `events` send messages at percents of the clip,
  every time round a loop.
- [ ] Animation: a graph editor for controllers, 2D blend trees, layers and
  masks, root motion.
- [x] **Reflection probes**: up to 4 cube maps of 128² faces (sky and
  lit opaque meshes) with mipmaps, captured when new or changed (or every
  frame, realtime; on every 3D change in the editor), box projection and
  edge blending (`ReflectionProbe`, `ReflectionProbe3D`).
- [x] **Prefiltered reflections**: panoramas and probes keep GGX-prefiltered
  mip chains (importance sampled, with filtered importance sampling), one
  level per roughness, as URP does.
- [x] **Probe blending**: the two probes that count most at a point blend,
  the second filling what the first leaves.
- [x] **Thumbnails**: materials as their preview sphere and meshes as a
  shaded silhouette in the Project panel (CPU-drawn, cached per version).
- [x] **Material editor**: the Material tab, every URP Lit setting,
  textures by drag and drop, Undo/Redo/Save/Revert, and a live CPU-shaded
  preview on a sphere or cube; + Create > Material.
- [x] A GPU material preview that matches the game exactly: the Material
  tab draws through a second renderer on the same GPU (sphere or cube, its
  sky and sun), falling back to the CPU preview.
- [ ] GPU thumbnails for materials and meshes in the Project panel.
- [x] **3D physics**: deterministic fixed-point `Rigidbody3D`, rotated box,
  sphere and capsule colliders; mass, gravity, drag, friction and restitution;
  dynamic/kinematic/static bodies, layers, masks and trigger/collision events;
  `ctx.raycast3d`, `ctx.move_and_slide3d`, and Scene-view collider wireframes.
  Fractional motion is serialized and included in rollback state. Translation
  only: rotation stays frozen.
- [x] **3D angular dynamics**: fixed-point quaternion orientation, inertia
  from shape, contact manifolds (box clipping, round and terrain points),
  friction torque, sleeping, buoyancy torque, `add_torque3d`/`add_force_at3d`.
- [x] **Character controllers**: `CharacterController3D` (steps, slope limit,
  ground snapping, platform carry, pushing bodies, deterministic) and
  `PlayerController3D` (third/first person, coyote time, jump buffering, a
  camera that follows and avoids walls), a Third Person Player preset. Next:
  mouse look, carrying on turning platforms, a capsule `Shape`.
- [x] **Decals**: screen-space `Decal3D` (lit, MSAA and pixelated, culled and
  batched, up to 4096), `ctx.spawn_decal3d` with lifetimes, a menu preset.
  Next: decal layers (receivers opting in or out), a Scene-view gizmo.
- [x] **3D joints** (`Joint3D`): Fixed, Hinge (limits, motor, spring), Ball,
  Spring and Distance, solved fixed-point in the contact passes, with
  breaking, `enable_collision`, gizmos and a Hinged Door preset.
- [ ] Several joints per object, a Ball twist limit, compound inertia over several colliders, mesh colliders, warm
  starting, angular position correction, full continuous collision detection.
- [ ] Script reload restarts the editor and loses undo history.
- [ ] Slow first build: every project compiles the whole engine into its own
  `target/`. Share one target folder between projects.
- [ ] Projects find the engine by an absolute path. Depend on the GitHub repo
  by git URL (with a local override) so anyone can build them.
- [x] Tilemaps: 45° slopes (`/`, `\`), dropping through one-way platforms
  (`ctx.drop_through`, `BoxCollider.one_way`).
- [ ] Tilemaps: resizing maps in the painter.
- [ ] Export: an app icon, notarization, other platforms.
- [ ] Recompile with nothing changed still restarts the editor on Windows
  (the moved-aside `.exe` makes cargo relink).

## 4. Polish before people use it

- [ ] A sample project: a small finished platformer.
- [ ] CI's first green run on Linux, Windows and the license check.
- [ ] On-screen testing of everything above.

## Found along the way

- [x] Two Hierarchy tests panicked on every platform (egui's texture
  updates were dropped unhandled), which kept CI red.
- [x] Hierarchy search.
- [x] New scenes from the editor (Scene → New Scene, Project → Create →
  Scene, `--new-scene`), double-click to open a scene, and "Save changes?"
  before switching scenes (opening another used to drop unsaved edits).
- [x] The Tilemap tab opens the scene's tilemap.
- [x] Drag and drop files from the system's file manager into the Project
  panel.
- [x] Project Settings: the game's name, start scene, window size and
  fullscreen, background colour, version and author, and collision layer
  names (`ProjectSettings.ron`), beside its icon.
- [x] The hub opened a project's last-built editor and left rebuilding to
  the engine's own app, so a game with its own `EditorApp` (Exreign) kept
  running an old engine. The hub now runs `cargo build` before every open.
- [ ] Drops land in the folder the Project panel shows, not the folder
  tile under the pointer: Windows doesn't report the pointer during an
  OS drag.
- [ ] Linux under Wayland: winit doesn't deliver file drops yet.
- [ ] `peers_agree_over_a_lossy_jittery_link` fails now and then on macOS
  CI: it compares ticks a peer has confirmed but not yet simulated. Fix
  stashed as `net-test-fix`.

- [ ] The README's hub section only describes macOS
  (`scripts/bundle-macos.sh`, `~/Library/...`); Windows and Linux need the
  same.
- [x] `Camera` zoom (percent; screen text keeps its size).
- [x] A camera's own `background` overrides the project's colour.
- [x] Editor tabs close, reopen from the Window menu (with Reset Layout)
  and are remembered per project in `.reign/editor-layout.ron`; the
  default layout is just Game, Hierarchy, Inspector, Project and Console.
- [x] Separate **Scene** and **Game** tabs, as in Unity: Scene always
  through the editor camera (live while playing, with gizmos, selection
  and moves), Game always through the game camera (the starting frame
  while stopped), with aspect/window choices, Scale, Maximize on Play,
  stats and a play/pause outline. Play focuses Game, Stop puts back the
  front tab, and each view is drawn only while shown.
- [x] Prefab Mode draws the prefab with the real renderer in the Scene tab
  (gizmos, selection, moves, 3D handles, Focus, 2D/3D) through its own
  editor camera, framed on the prefab, with the scene's camera put back on
  leaving; a bar over it has `< Scene`, Save and Auto Save. It replaces
  the flat outline canvas.
- [ ] Only player 0 has input (`World::input`); local multiplayer needs more.
- [x] `ctx.touching` allocates a `Vec` on every call: `ctx.is_touching` and
  `ctx.touches_anything` don't.
- [ ] Prefab variants and per-frame hurtboxes (see ENGINE.md's known
  limitations).
- [x] A big 3D game (9,000 objects) ran at 35 to 70 FPS in the editor's
  Play. The editor drew every Hierarchy row, checksummed the scene twice a
  frame and, by touching each object, had the mesh list made again. Rows
  out of sight are skipped, scenes are compared, and the mesh list, the 3D
  colliders and foliage's ground follow what changed. `--profile` says
  where a frame's time goes, in the real window.
- [x] `Camera3D.render_scale` draws the world smaller and enlarges it.
- [ ] What's left of a frame of that game is mostly wgpu's submit (1 ms),
  queueing every mesh each frame (0.6 ms) though few change, and the
  shadow pass (1.6 ms of GPU). Mesh instances kept on the GPU would cut the
  first two.
- [ ] Tests in `reign_render` can hang NVIDIA's Windows driver unless run
  with `--test-threads 1`: each makes its own device.
