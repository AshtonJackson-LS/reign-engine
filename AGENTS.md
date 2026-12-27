# Working on Reign Engine (for AI agents)

Reign is a deterministic 2D engine in Rust with a Unity-style editor. This
file is for agents changing **the engine**. A game project made with Reign
has its own `AGENTS.md` (written from
`engine/reign_build/templates/AGENTS.md`) about making a game.

Read [README.md](README.md) for what the engine does,
[docs/ENGINE.md](docs/ENGINE.md) for the scene/component/asset model and
[docs/ROADMAP.md](docs/ROADMAP.md) for what's done and what's next.

## Commands

```bash
cargo build                                   # the editor (app) and the hub
cargo test --workspace --all-features         # everything CI runs
cargo clippy --workspace --all-targets --all-features -- -D warnings
cargo fmt --all
cargo test -p reign_engine --lib headless     # one module's tests
```

CI fails on clippy warnings and on unformatted code. Run both before you
finish.

## Seeing what you changed without a window

The editor is a GUI, so use the headless commands to check your work. Each
prints one JSON document on stdout; logs go to stderr.

```bash
cargo run -p reign_engine -- PROJECT_DIR --check
cargo run -p reign_engine -- PROJECT_DIR --describe
cargo run -p reign_engine -- PROJECT_DIR --check-code
cargo run -p reign_engine -- PROJECT_DIR --simulate 240 --input "Right,Jump@30-45" --watch Player
cargo run -p reign_engine -- PROJECT_DIR --new-scene scenes/level2.scene.ron
cargo run -p reign_engine -- PROJECT_DIR --simulate 240 --screenshot shot.png --size 640x360
cargo run -p reign_engine -- PROJECT_DIR --spawn Coin --set "Coin.position=(120, 40)" --set Coin.BoxCollider.is_trigger=true
```

- `--check` loads every scene and prefab as the game would. Exit code 1
  and an `errors` list if anything fails.
- `--check-code` runs `cargo check` on a project with code and lists each
  error and warning with `file`, `line`, `column`, `code` and `message`
  (read from cargo's short format by `reign_build::diagnostics`). Exit
  code 1 if it doesn't compile. Run it through `reign-engine`, which
  starts even when the project's own editor can't be built.
- `--describe` lists every component with its fields, kinds, defaults,
  ranges and doc comments, plus the Transform's fields, input actions,
  scenes, tags and assets.
- `--simulate TICKS` plays the start scene (or `--scene ASSET_PATH`) at 120
  ticks a second and prints every object's position (and world `rotation`
  and `scale` when it's turned or stretched) and component values at
  the end. `--every N` adds a snapshot every N ticks; `--watch A,B` keeps
  only those objects. `state_hash` must be identical between two runs with
  the same input: if it isn't, something broke determinism.
- `--screenshot FILE` draws the last tick of `--simulate` (or, alone, the
  scene as it starts) into a PNG through the game's own drawing, at the
  game window's size or `--size WxH`, and adds the file to the JSON. Open
  the PNG to see what you changed. It needs a GPU; particles show as they
  start, since their motion isn't game state.
- `--spawn NAME`, `--set TARGET=VALUE` and `--remove TARGET` edit the start
  scene (or `--scene`) in order and save it as the editor does; targets are
  `Object.Component.field` (or `Object.position`, `rotation`, `scale`, `name`, `tag`, `active`,
  `parent`), and a missing component is added. Any failed edit saves
  nothing; `--dry-run` never saves. See `app/src/scene_edit.rs`.
- `--profile FILE --ticks FROM-TO` opens the real window (the editor with
  `--play`, or an exported game), plays the first `FROM` ticks at once,
  measures until `TO` and quits, leaving frames a second and each part's
  time on the CPU and GPU in `FILE` as JSON. `--input` holds actions,
  `--no-vsync` stops waiting for the display, and `--fullscreen` or `--size
  WxH` sets the window. Time a part with `reign::profile::scope("name")`,
  which costs next to nothing while nobody measures. Nothing else heavy
  should be running, and the window must stay in front.
- `--new-scene ASSET_PATH` makes a scene with a Main Camera, as Scene → New
  Scene does (a bare name goes in `scenes/`), and never overwrites one.

`reign-hub new PATH [--code]` makes a project as the hub's New Project
does and prints JSON (it also adds it to the hub's list in your config
folder, so set `HOME` to a scratch folder when trying it).

`PROJECT_DIR` can be an empty folder: opening it makes a project there. Use
your scratch directory, not the repository.

A project with its own components must be run through its own editor
binary (`cargo run --bin <crate>-editor -- . --check` inside the project),
because `reign-engine` only knows the built-in components.

The hub can save PNGs of its own UI: `REIGN_HUB_SNAPSHOTS=<dir> reign-hub`.
The editor's own panels can't yet (see the roadmap). To check what a scene
looks like in a test, `Renderer::headless` (feature `hooks`) draws without a window
and `read_offscreen` returns the frame's pixels; `app/src/lighting_tests.rs`
draws scenes through `view.rs` that way (skipped where there's no GPU).

## Rules that aren't obvious from the code

- **Determinism.** Simulation state (anything in a component or `World`) has
  no floats, no `HashMap`/`HashSet`, and is `Clone + Eq + Hash`. Use `Fx`,
  `FxVec2` and `FxVec3` for positions and speeds, `Vec`/`BTreeMap` for collections.
  Floats are fine in drawing and editor code.
- **2D world y grows downwards.** Negative y velocity is up. 3D uses y up;
  its gravity pulls along negative y.
- **Don't work out per frame or per ray what the scene already knows.**
  A scene has thousands of objects: `Scene::object_stamps`,
  `content_stamp` and `changes` say which were written since you last
  looked. `object_mut` and `get_mut` count as writes, so don't call them
  just to read.
- **Presentation never feeds the simulation.** Sounds leave a tick as
  `Event`s (`ctx.emit`); the mixer is outside rollback. Animation state is
  the opposite: an `Animator`'s clock is in the component, so frames and
  their events replay exactly.
- **Every host ticks through `runtime::tick`.** The editor, the exported
  game and `--simulate` all call it, so a feature added there (like
  `ctx.load_scene`) works the same everywhere.
- **Speeds are per second.** Divide by `TICKS_PER_SECOND` (120) for one tick.
- **Component names are a file format.** Renaming a component or a field
  breaks saved scenes; add `#[serde(default)]` to structs so new fields load
  from old files.
- **Scene files are RON** with `Fx` values as quoted decimal strings
  (`"1.5"`, never `1.5`). See ENGINE.md.
- **Windows, macOS and Linux all matter.** Paths from `canonicalize()` carry
  a `\\?\` prefix on Windows that Cargo can't read; a running `.exe` can't
  be overwritten, only renamed. Both have bitten this project.
- **Tests share one GPU device.** Use `Renderer::headless` (or
  `shared_device` inside `reign_render`), never your own `wgpu::Instance`:
  making devices while test threads exit deadlocks NVIDIA's Windows driver.
- **Templates are compiled by the tests.** `engine/reign_build/templates/*.rs`
  are what users get from Scripts → New Component; change them with the
  API, and keep them readable for beginners.
- **Docs are part of the change.** A new script call goes in the README's
  "Writing components" section and in the project `AGENTS.md` template.

## Where things are

| You want to change | Look in |
| --- | --- |
| What scripts can call (`ctx.…`) | `app/src/runtime.rs` (`CtxExt`), `app/src/lib.rs` (`prelude`) |
| Built-in components | `app/src/components.rs`, `app/src/physics.rs`, `app/src/physics3d.rs` |
| The 2D physics broad phase (the cell grid, how far a body can reach in a tick) | `app/src/physics_broad.rs`; `step_checked` in `app/src/physics.rs` (with `broad` false it tests everything; `the_broad_phase_changes_nothing` compares the two) |
| 2D rotation and scale: `Transform`, world composition, sprites turned by the renderer, colliders, the Scene view's 2D Rotate/Scale tools | `Transform` in `engine/reign_scene/src/object.rs`, `Scene::world_transform` and `WorldTransform` in `scene.rs`, `FxVec2::rotated_deg`/`scaled` in `engine/reign_core/src/fixed.rs`, `Renderer::turn_sprite` and `turned` in the sprite shaders (the material pass turns normals too), `Look` in `app/src/view.rs`, `scaled_box`/`scaled_radius` in `app/src/physics.rs`, `engine/reign_editor/src/gizmo.rs` |
| Deterministic 3D physics: bodies/colliders, frozen-rotation solver, raycasts and character sliding | `app/src/physics3d.rs`; high-precision integer maths and shapes in `engine/reign_physics/src/precise.rs` and `shape3d.rs`; merged contacts in `runtime::physics_system`; collider outlines in `scene3d.rs` |
| The list of 3D colliders every ray, character, agent, bake and tick shares, and its tree of boxes | `app/src/colliders3d.rs` (a child of `physics3d`: `with`, `Colliders::near`, `ray`, `of`; the tests compare it with a new list at every use), `engine/reign_physics/src/tree3d.rs`; what it follows changes by: `Scene::changes` and `Seen` in `engine/reign_scene/src/component.rs`, `object_stamps` in `scene.rs` |
| Normal maps, light masks and the Lighting tab: the generator, edit and shading maths (pure, tested); the tab and its Modify dialog; the renderer's material pass and light shader; packing a sheet's maps for the renderer; `Light2D` / `AmbientLight` | `engine/reign_assets/src/lighting/` (`generate.rs`, `modify.rs`, `shade.rs`), `engine/reign_editor/src/lighting_editor.rs` and `lighting_modify.rs`, `engine/reign_render` (`Renderer::set_material`, the `LIGHT` and `SPRITE_MATERIAL` shaders in `shaders.rs`, `post.rs`), `app/src/view.rs` (`sheet_material`, `draw_lights`), `app/src/components.rs` |
| Gizmos: the `Gizmos` line collector, the `Behaviour::gizmos` hook, what the Scene view draws and its toggles | `engine/reign_scene/src/gizmos.rs`, `engine/reign_behaviour/src/lib.rs` (`draw_gizmos`), `app/src/gizmos.rs` (`Options`, the Gizmos menu), `draw_scene` and `scene_view_ui` in `app/src/editor.rs`, the Scene view strip in `Viewer::game` (`engine/reign_editor/src/shell.rs`) |
| Trail Renderer: the `TrailRenderer` component (points are game state), its tick (`trail_system` in `runtime.rs`), drawing | `app/src/components.rs`, `app/src/trail.rs`, `app/src/view.rs`, `Renderer::line`/`parallelogram` in `engine/reign_render/src/lib.rs` |
| 3D drawing: meshes, `MeshData` primitives, `Camera3D`, `Sun`, the mesh pass and its depth buffer, `Mat4`/`Vec3` | `engine/reign_render/src/mesh.rs`, `engine/reign_render/src/math3d.rs`, the `MESH` shader in `shaders.rs`, `render_frame` in `engine/reign_render/src/lib.rs` |
| 3D in scenes: `Transform3D`, `MeshRenderer`, `Camera3D`, `DirectionalLight`, GameObject > 3D Object; `FxVec3` | `app/src/scene3d.rs`, `draw_objects` in `app/src/view.rs`, `engine/reign_core/src/fixed.rs`, `engine/reign_scene/src/reflect.rs` |
| The Scene view's 3D mode: the orbit camera and its rays, mesh picking, its mouse controls and the 2D / 3D switch, the 3D gizmos, Move/Rotate/Scale handles, Global/Local, snapping | `Orbit` (`ray`, `pick`) in `engine/reign_editor/src/scene_view.rs`, `engine/reign_editor/src/handles3d.rs` (`Tool3D`, `HandleSpace`, `MOVE_SNAP`/`ROTATE_SNAP_DEGREES`/`SCALE_SNAP`), `Viewer::game` in `engine/reign_editor/src/shell.rs`, `EditorApp::object_3d`/`axes_3d`/`pick_3d`/`move_3d`/`rotate_3d`/`scale_3d`, `draw_gizmos`, `bounding_sphere`, `pick`/`PickMeshes`, `world_axes`, `moved`, `turned` and `scaled` in `app/src/scene3d.rs`, `draw_scene` in `app/src/editor.rs` |
| Reflection probes: capture (cube faces of the sky and lit meshes, mipmaps), sampling with box projection, `ReflectionProbe3D` | `MeshPass::plan_captures`/`capture`, `cube_views` and `ReflectionProbe` in `engine/reign_render/src/mesh.rs`, `vs_capture`, `fs_capture_sky`, `cube_at` and `probe_reflection` in the `MESH` shader, `MipMaker::generate` in `engine/reign_render/src/mips.rs`, `ReflectionProbe3D`/`render_probe` in `app/src/scene3d.rs`, the probe slots and change hash in `draw_objects` (`app/src/view.rs`) |
| Prefiltered reflections (GGX levels for panoramas and probes) | `engine/reign_render/src/prefilter.rs`, the `PREFILTER_GGX` shader, `Renderer::prefilter_panorama` and the capture step in `render_frame` (`engine/reign_render/src/lib.rs`) |
| Image decoding (PNG and JPEG, told apart by magic bytes) and which files import as textures | `decode_image_to_rgba` in `engine/reign_assets/src/image.rs` (JPEG through `zune-jpeg`), `Importer::for_path` and `Meta::upgrade` in `engine/reign_assets/src/meta.rs`, `Texture::load` in `engine/reign_assets/src/types.rs`; test JPEGs in `engine/reign_assets/tests/data/jpegs.rs` |
| Skinned models: the skeleton, joints/weights, animation clips from glTF, sampling poses and skin matrices; GPU skinning; `Animator3D` | `engine/reign_assets/src/skeleton.rs` (`Skeleton`, `Joint`, `Transform3`, `Animation::sample`, `Skeleton::skin_matrices`), the skin and animation import (`Rig`, `animations`, `skin_vertices`) in `engine/reign_assets/src/gltf_import.rs`, `Mesh::skinned_positions`; `MeshData::skin`, `Renderer::draw_skinned`/`draw_submesh_skinned`, the joints storage buffer and `skin_matrix` in the `MESH` shader (and the shadow caster); `Animator3D`, `pose` in `app/src/scene3d.rs`, `animation3d_system` in `app/src/runtime.rs` |
| 3D crossfades and animator controllers: the `*.controller.ron` format and choosing transitions; blending poses; the tick (clocks, fades, transitions, clip lengths); the script calls | `engine/reign_assets/src/animator.rs` (`AnimatorController::choose`, `STARTER`), `blend_poses` in `engine/reign_assets/src/skeleton.rs`, `app/src/animation3d.rs` (`advance`), `Animator3D::crossfade` and `pose` in `app/src/scene3d.rs`, `play_animation3d`/`set_anim_param3d` in `CtxExt` (`app/src/runtime.rs`), Create > Animator Controller in `engine/reign_editor/src/assets_ui.rs` |
| The Material tab: editing, saving and its preview (drawn by a second renderer on the same GPU: `Renderer::sibling`, `Shell::draw_material_preview`, `EditorApp::draw_material_preview`, `Sprites::draw_material_preview` in `app/src/view.rs`; the CPU-shaded fallback and the Project panel's thumbnails); + Create > Material | `engine/reign_editor/src/material_editor.rs`, `engine/reign_editor/src/material_preview.rs` (keep its shading in step with the `MESH` shader), `Open::Material` and `new_material` in `engine/reign_editor/src/assets_ui.rs`, `Tab::Material` in `engine/reign_editor/src/shell.rs` |
| Instancing (`Renderer::draw_mesh_instances`, `mesh_stats`, batching by mesh/material in `draw_objects`), LODs (`LodGroup`, `MeshData::simplified`, `Camera3D::screen_share`, `lod_mesh` in `app/src/view.rs`) | `engine/reign_render/src/lib.rs`, `engine/reign_render/src/mesh.rs`, `engine/reign_render/src/math3d.rs`, `app/src/scene3d.rs`, `app/src/view.rs` |
| The mesh list kept between frames, and which foliage patches are drawn | `Resident` (`move_entries`, `settle`) and `refresh_resident` in `app/src/view.rs`, `Ground` and `Placed` in `app/src/foliage.rs`, `Renderer::may_see` |
| Measuring frames: scopes and counts, GPU pass times, `--profile` | `engine/reign_profile`, `engine/reign_render/src/timing.rs`, `app/src/live.rs` |
| Foliage (`Foliage`, `Shape::Grass`/`MeshData::grass`, wind sway via `MeshFlags::wind` in the `MESH` shader) | `app/src/foliage.rs`, `draw_foliage` in `app/src/view.rs` |
| 3D particles (`ParticleSystem3D`, the 3D emitter, billboards, additive mesh materials) | `app/src/particles3d.rs`, `draw_particles3d` and `prewarm_particles` in `app/src/view.rs`, `MeshMaterial::additive` in `engine/reign_render/src/mesh.rs` |
| Character controllers (`CharacterController3D` move/step/slope/snap/carry, `PlayerController3D` and its camera rig, the Third Person Player preset) | `app/src/character3d.rs` (a child of `physics3d`, tests in `character3d_tests.rs`), `character_system` in `app/src/runtime.rs`, `create_player` in `app/src/scene3d.rs` |
| Decals | `engine/reign_render/src/decals.rs` (the pass, culling and ordering), the `DECAL` shader in `shaders.rs` (keep its lighting in step with `MESH`), `MeshPass::draw_decals` and `render_run` in `mesh.rs`, `Decal3D` and its lifetime system in `app/src/decal.rs`, `draw_decal` in `app/src/view.rs` |
| 3D joints: `Joint3D`, rows and solver, breaking, gizmo lines | `app/src/joints3d.rs` (a child of `physics3d`, tests in `joints3d_tests.rs`), `step_with_breaks` in `app/src/physics3d.rs`, `JointBreak` in `physics_system` (`app/src/runtime.rs`), `draw_gizmos` in `app/src/scene3d.rs`, `precise::atan2` |
| 3D rotation | `Quat` in `engine/reign_physics/src/precise.rs`; `manifold`/`Heightfield::contacts` in `shape3d.rs`; `Spin`, `solve_points`, `kick`, sleeping in `app/src/physics3d.rs` (tests in `physics3d_rotation_tests.rs`). `Rigidbody3D`'s hand-written `Hash` hashes new fields only when non-default, so frozen scenes keep their state_hash |
| 3D audio: components and maths, looping voices (`Loops`, fed by `Audio::play`), voice handles | `app/src/audio3d.rs`, `app/src/audio.rs`, `VoiceId`/`set_voice`/`stop_voice` in `engine/reign_audio`, `Event::Sound3D` and `play_sound3d`/`stop_audio` in `app/src/runtime.rs` |
| 3D navigation: `NavMeshSurface` baking and its cache, A*, smoothing, `NavAgent3D` movement and avoidance | `app/src/navmesh.rs` (tests in `navmesh_tests.rs`), `navigation_system` and the `*3d` nav calls in `app/src/runtime.rs` |
| FBX import (parser, transforms, skin, curves) | `engine/reign_assets/src/fbx_import.rs`, tests and a small FBX writer in `engine/reign_assets/tests/fbx.rs`; dropped models' textures in `import_dropped` (`engine/reign_editor/src/shell.rs`); meshes dropped in the view in `object_from_asset` (`app/src/editor.rs`) |
| Ocean spray and impact foam (presentation only); lamps in fog and water | `app/src/ocean_spray.rs` (`OceanSpray`, `Spray`), `draw_spray` in `app/src/view.rs`; `OceanDetail`/`ocean_detailed_foam` in the `OCEAN` shader (`foam_edge` must match its `edge`); `vf_lights`, `light_shadow_tap`, `lamp_inscatter`, `height_fog_lamps`, `ocean_lamps`, `ocean_lamp_glow` in `engine/reign_render/src/shaders.rs` |
| Underwater view and wakes | `underwater`, `snell_window`, `underwater_absorption`, `wake_segments` in `engine/reign_render/src/ocean.rs`; `ocean_from_below`, `fs_underwater`, `ocean_wake` in the `OCEAN` shader; `MeshPass::draw_underwater`/`grab_run` in `mesh.rs`; `Wakes` (presentation only) in `app/src/ocean.rs`, kept by `Sprites` in `view.rs` |
| Ocean and buoyancy | `app/src/ocean.rs` (`Ocean3D`, `Buoyancy3D`, fixed-point `WaveSet`, `tick`), `engine/reign_render/src/ocean.rs`, the `OCEAN` shader, `MeshPass::draw_ocean` and `render_run` in `mesh.rs`; the renderer's float waves must stay in step with `WaveSet` |
| Height fog, volumetric fog, `FogVolume3D` | `app/src/fog3d.rs`, `engine/reign_render/src/volumetric.rs` (march, blur, composite; `height_fog_optical_depth`, `phase_hg`, `stir_clearing` mirror the shaders), the `VOLUMETRIC`/`VOLUMETRIC_RESOLVE` shaders and `height_fog_depth`/`fogged` in `MESH` (`shaders.rs`), the depth shared through `Dof::begin(None)` |
| Volumetric clouds: noise bake, the march pass, its shader; shadows, probes and ocean versions | `engine/reign_render/src/clouds.rs`, `CLOUDS` and the `vc_*` functions in `shaders.rs` (`vc_coverage` must match `weather_coverage`), `cloud_shadow`/`sky_clouds`, `Clouds` in `app/src/clouds.rs` |
| Day/night and clouds | the `DayNightCycle` clock (`advance`, sim state) and palettes in `app/src/daynight.rs`; `Clouds` in `app/src/clouds.rs`; `Celestial`/`Clouds` in `engine/reign_render/src/mesh.rs`; `cloud_density`, `sky_clouds`, `cloud_shadow`, `sun_glow`, `stars`, `moon` in the `MESH` shader |
| Wind and bending foliage | `WindZone`/`FoliageBender`, gathering benders and trails in `app/src/wind.rs`; `Wind`/`WindSource`/`Bender` and the `Wind` uniform in `engine/reign_render/src/mesh.rs` (keep `Wind::at` in step with the shader); `WIND` (`sway`, `wind_at`, `gust`) in `shaders.rs`, appended to `MESH` and `SHADOW_CASTER`; `Sprites::wind` in `app/src/view.rs` |
| Camera post-processing: depth of field (frame-wide depth, the blur), tonemapping and colour/lens effects, `PostProcess` | `engine/reign_render/src/dof.rs`, the `DOF`, `DOF_MESH_DEPTH`, `SPRITE_DEPTH` and `COMPOSITE` shaders in `shaders.rs`, `CameraEffects` in `post.rs`, `render_frame` in `lib.rs`, `PostProcess`/`camera_effects`/`layer_depths` in `app/src/scene3d.rs`, `set_camera_effects`/`set_sprite_depth` calls in `app/src/view.rs` |
| Terrain: `Terrain3D`, height grids (heightmap or noise), mesh, `height_at` | `app/src/terrain.rs`; `Heightfield` (touch, raycast) in `engine/reign_physics/src/shape3d.rs`; terrain colliders in `gather`/`Collider::touch` in `app/src/physics3d.rs`; `draw_terrain` in `app/src/view.rs` |
| Screen-space ambient occlusion | `engine/reign_render/src/ssao.rs`, the `SSAO`/`SSAO_BLUR` shaders, `MeshPass::render_run` in `mesh.rs`, `Environment3D` in `app/src/scene3d.rs` |
| Clustered lighting (Forward+) and per-object light lists | `build_clusters`, `pick_lights`, `CLUSTERS_*` in `engine/reign_render/src/mesh.rs`, the cluster loop in the `MESH` shader |
| Script calls for 3D (`ctx.position3d`, `look_at3d`, …) and fixed-point trigonometry | `app/src/script3d.rs`, `CtxExt` in `app/src/runtime.rs`, `Fx::sin_deg`/`cos_deg`/`atan2_deg`/`sqrt` and `FxVec3` in `engine/reign_core/src/fixed.rs` |
| 3D shading: the Lit/Unlit shader, materials, 3D lights, shadow cascades, environment and sky, MSAA, pixelated meshes, mipmaps | `engine/reign_render/src/mesh.rs` (`MeshPass`, `shadow_views`, `Msaa`, `PixelTarget`), `engine/reign_render/src/mips.rs`, the `MESH` and `SHADOW_CASTER` shaders in `engine/reign_render/src/shaders.rs`, `Renderer::draw_mesh`/`create_material`/`light3d`/`set_environment`/`sky` |
| Mesh and material assets (`.obj`, `.gltf`/`.glb`, `*.material.ron`), and drawing them | `engine/reign_assets/src/mesh.rs`, `engine/reign_assets/src/gltf_import.rs`, `LoadContext` in `engine/reign_assets/src/db.rs`, `engine/reign_assets/src/material.rs`, the model's own materials (`Mesh::materials`, `material_images`, `images`, `SubMesh::material_index`; glTF mapping in `gltf_import.rs`, `.mtl` reading in `mesh.rs`, textures by path through `LoadContext::handle`); the metallic, occlusion and emission maps and exactly how they combine with the values (`MetallicChannels`, the "How the maps combine" section of `engine/reign_assets/src/material.rs`, which the `MESH` shader and `material_preview.rs` must follow), `Mesh::metallic_image`/`occlusion_image`/`emission_image` and `model_material` in `app/src/view.rs`, `mesh_of`/`material_of` in `app/src/view.rs`, `mesh_data`/`mesh_material` in `app/src/scene3d.rs` |
| UI layout maths on their own (rects, anchors, canvas scale, rows/columns/grids, navigation, nine-slices), for games with their own loop | `engine/reign_ui/src/lib.rs` (`reign::ui`) |
| Canvas UI: components, layout, the UI tick and `EventSystem`, the host's pointer (`Pointer` in `InputFrame`), drawing on `Layer::Screen`, the Scene view's rect tool and anchor presets, GameObject > UI, `--click` | `app/src/ui/` (`mod.rs`, `layout.rs`, `system.rs`, `host.rs`, `draw.rs`, `edit.rs`, tests in `tests.rs`), `ui_system` and the UI calls in `CtxExt` (`app/src/runtime.rs`), `Keyboard::frame_with_ui`, `Pointer` in `engine/reign_core/src/input.rs`, `Layer::Screen` in `engine/reign_render/src/lib.rs`, `engine/reign_editor/src/rect_tool.rs`, `parse_clicks` in `app/src/headless.rs` |
| UI screens and flow (`UiScreen`, `ButtonAction`, the Back stack, `FlowRequest`); the Canvas tab (design view, flow view) | `EventSystem::open`/`back`/`sync_screens` in `app/src/ui/system.rs`, `ui_system` in `app/src/runtime.rs`, `design`/`flow_links`/`set_flow` in `app/src/ui/edit.rs`, `engine/reign_editor/src/canvas_tab.rs`, `Session::draw_canvas_design` in `shell.rs`, the `ui_*` hooks on `EditorApp` |
| Animation playback, scene changes, sound events | `app/src/runtime.rs` (`animation_system`, `tick`, `Event`) |
| Sound output | `app/src/audio.rs`, `engine/reign_audio` |
| Particle effects: the `*.particles.ron` format, the simulation, drawing, the Particles tab, the `ParticleSystem` component | `engine/reign_assets/src/particles.rs`, `engine/reign_particles` (`lib.rs` runs, `draw.rs` makes quads, `render.rs` draws, `outline.rs` is the emission shape's gizmo), `engine/reign_editor/src/particle_editor.rs`, `app/src/particles.rs` (playing a scene's systems), `app/src/components.rs` |
| The built-in font | `app/src/font.rs` (installed by `app/src/starter.rs`) |
| How a frame is drawn | `app/src/view.rs`, `engine/reign_render` |
| The tick's order | `app/src/runtime.rs` (`schedule`), `engine/reign_behaviour` |
| Headless commands (`--screenshot` draws through `view.rs`; scene edits parse targets and values in `scene_edit.rs`) | `app/src/headless.rs`, `app/src/scene_edit.rs`, flags in `app/src/lib.rs` |
| New projects and component templates | `engine/reign_build/src/project.rs`, `engine/reign_build/templates/` |
| Script reload and Export Game | `app/src/code.rs`, `app/src/export.rs` |
| Editor panels | `engine/reign_editor/src/` |
| The project launcher | `hub/src/main.rs` |
| How the hub starts editors and reports one that quits with an error | `hub/src/launch.rs` |
| Download progress (bar, size, speed, cancel) and the windows that show it | `hub/src/download.rs`, `download_windows` and `download_window` in `hub/src/main.rs` |
| Editor fullscreen (F11), Fill, how keys reach the game | `engine/reign_editor/src/shell.rs` (`route_key`, `fullscreen_sync`, `game_view_scale`) |
| How projects build: features, target dir, engine version rewrite | `engine/reign_build/src/project.rs` (`build_features`, `target_dir`, `set_project_engine`) |
| Project Settings: the dialog, the settings file (start scene, game window, background, version, author, layer names, tags; the Input section only shows `assets/input.ron` and opens `app/src/input/dialog.rs`), renaming; layer fields in the Inspector (`FieldHint`, `#[reflect(layer)]`) | `app/src/project_settings.rs`, `app/src/settings.rs`, `Project::set_title` in `app/src/editor.rs`, `engine/reign_editor/src/inspector.rs` (`layer_ui`, `layer_mask_ui`) |
| Project icons: the rules, the default, resizing, the exe and macOS icon files | `app/src/icon.rs`, `app/src/exe_icon.rs` (the one place with `unsafe`: Windows' resource-update calls, also used for the exe's version details), `assets/icon/project-512.png` |
| Build progress (`x / y` in the hub's status bar and the editor's toolbar) | `engine/reign_build/src/progress.rs` (reads cargo's output), `hub/src/main.rs` (status bar), `app/src/code.rs` (toolbar) |
| Hub updates and release signing | `hub/src/update.rs`, `hub/src/signing.rs`, `.github/workflows/release.yml` |
| Engine versions per project (picker, downloads) | `hub/src/versions.rs`, `hub/src/main.rs` (`version_dialog`, `open_choice_dialog`) |
| The Windows installer, uninstall, Settings → Apps entry | `installer/` (`ReignSetup.exe`), `scripts/build-setup.ps1` |
| Release packages per platform (macOS app, Linux archive) | `scripts/bundle-macos.sh`, `scripts/package-linux.sh` |
| Making a release: betas, the Release PR, version bumps | `.github/workflows/release.yml`, `scripts/plan-release.sh`, `scripts/update-release-pr.sh`, [RELEASING.md](RELEASING.md) |
| Where projects get the engine (local path or git tag) | `engine/reign_build/src/project.rs` (`engine_source`), `engine/reign_build/src/release.rs` |

## Before you say it's done

1. `cargo test --workspace --all-features` passes.
2. `cargo clippy --workspace --all-targets --all-features -- -D warnings` is clean.
3. You ran the feature, with `--simulate` or `--check` if it has no window.
4. You say plainly what you could not check (anything that needs clicking
   in the editor).
