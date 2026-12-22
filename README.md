# Reign Engine

A deterministic 2D (and 3D) game engine in Rust, with a Unity-style editor.
Everything runs on a fixed 120 Hz tick in fixed-point maths, so the same
input always plays out the same way: replays, rollback netcode and tests
just work.

## Download

| Platform | File |
| --- | --- |
| Windows | [ReignSetup.exe](https://github.com/AshtonJackson-LS/reign-engine/releases/latest/download/ReignSetup.exe) ([ARM64](https://github.com/AshtonJackson-LS/reign-engine/releases/latest/download/ReignSetup-arm64.exe)) |
| macOS | [reign-macos.zip](https://github.com/AshtonJackson-LS/reign-engine/releases/latest/download/reign-macos.zip) |
| Linux | [x64](https://github.com/AshtonJackson-LS/reign-engine/releases/latest/download/reign-linux-x64.tar.gz), [ARM64](https://github.com/AshtonJackson-LS/reign-engine/releases/latest/download/reign-linux-arm64.tar.gz) |

- **Windows:** if SmartScreen complains, click **More info → Run anyway**.
- **macOS:** move Reign Hub to Applications, then right-click → **Open** the first time.
- **Linux:** unpack and run `./reign-hub`.

Reign Hub is the launcher: it makes, lists and opens projects, and keeps
itself up to date. Writing your own components needs [Rust](https://rustup.rs).

## Quick start

Open Reign Hub, make a new project, and open it. Or run the editor straight
from this checkout:

```bash
cargo run --release -- ~/ReignProjects/MyGame
```

A project is a folder with `ReignProject.ron` and an `assets/` directory.
Scenes live in `assets/scenes/`; `main.scene.ron` opens first.

## Writing a component

**Scripts → New Component…** writes `src/components/<name>.rs` and opens it.
The first time, it also turns the project into a Rust crate. Each file in
`src/components/` is registered automatically.

```rust
use reign_engine::prelude::*;

#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Component)]
#[serde(default)]
pub struct Coin {
    pub value: i32,
}

impl Default for Coin {
    fn default() -> Self { Coin { value: 1 } }
}

impl Behaviour<World> for Coin {
    fn on_message(ctx: &mut Ctx, me: ObjectId, msg: &Envelope<Message>) {
        if let Message::TriggerEnter(other) = msg.body {
            let value = ctx.get::<Coin>(me).map_or(0, |c| c.value);
            ctx.send(other, Message::with("Score", value as i64));
            ctx.commands.despawn(me);
        }
    }
}
```

Objects turn and stretch, and their children with them:
`ctx.rotation(id)`, `ctx.set_rotation(id, degrees)` and `ctx.rotate(id,
delta)` work in world degrees, clockwise on screen; `ctx.scale(id)` and
`ctx.set_scale(id, scale)` are the object's own scale (`(1, 1)` is its own
size, a negative axis mirrors it). Colliders grow with the scale, but boxes
stay upright.

Public fields show up in the Inspector. Behaviours get `start`,
`fixed_update` (120 Hz), `late_update`, `on_message` and `gizmos`. The rules:
no floats (use `Fx`, `FxVec2`, `FxVec3`), no `HashMap` (use `BTreeMap`), and
`ctx.rng()` is the only source of randomness.

When code changes, the editor rebuilds in the background and reloads the
scene (Ctrl/Cmd+R does it by hand). The first build compiles the engine and
takes a few minutes; after that it's seconds.

## Command line

Every command prints one JSON document, so scripts, CI and AI agents can
work on a project without a window. A project with code runs these through
its own editor: `cargo run --bin <crate>-editor -- . --check`.

```bash
reign-engine PROJECT --check          # do all scenes and prefabs load?
reign-engine PROJECT --describe       # components, fields, inputs, tags, assets
reign-engine PROJECT --check-code     # does the code compile?
reign-engine PROJECT --simulate 240 --input "Right,Jump@30-45" --watch Player
reign-engine PROJECT --simulate 240 --screenshot shot.png
reign-engine PROJECT --play --profile frames.json --ticks 600-1800   # where each frame's time goes
reign-engine PROJECT --spawn Coin --set "Coin.position=(120, 40)"
reign-engine PROJECT --export OUT_DIR
```

Details for each flag are in [docs/CLI.md](docs/CLI.md).

## Exporting

**Scripts → Export Game…** builds a standalone game (a `.app` on macOS, a
folder with an executable elsewhere) with its assets packed into
`assets.rpak`. Name, version, window size, start scene and icon come from
**Project → Project Settings…**.

## Docs

| Doc | What's in it |
| --- | --- |
| [docs/FEATURES.md](docs/FEATURES.md) | Every built-in component and script call: physics, UI, audio, particles, lighting, 3D |
| [docs/ENGINE.md](docs/ENGINE.md) | How the engine works: scenes, components, Behaviours, assets, prefabs |
| [docs/CLI.md](docs/CLI.md) | Headless commands, project settings, icons, export |
| [docs/HUB.md](docs/HUB.md) | Reign Hub: installing, updates, engine versions, building projects |
| [docs/ROADMAP.md](docs/ROADMAP.md) | What's done and what's next |
| [RELEASING.md](RELEASING.md) | Making releases |
| [AGENTS.md](AGENTS.md) | Working on the engine itself |

## Repository layout

| Path | What it is |
| --- | --- |
| `engine/reign` | The facade crate: one dependency that re-exports the rest |
| `engine/reign_core` | Fixed-point maths, input, clock, RNG |
| `engine/reign_scene`, `reign_derive` | Scenes, objects, components, reflection |
| `engine/reign_behaviour` | Scripts, stages and messages |
| `engine/reign_assets` | GUIDs, `.meta` files, prefabs, hot reload, packing |
| `engine/reign_render` | wgpu renderer (640x360 target, integer upscale) |
| `engine/reign_particles` | Particle effects |
| `engine/reign_app` | Window, event loop, fixed tick, gamepads |
| `engine/reign_physics`, `reign_combat`, `reign_audio`, `reign_net` | Physics, frame-data combat, audio, rollback netcode |
| `engine/reign_editor` | The editor (egui) |
| `engine/reign_build` | Project tooling: component registration, templates |
| `app` | `reign-engine`, the standalone editor |
| `hub` | `reign-hub`, the launcher, and `reign-release` |
| `installer` | `ReignSetup.exe` for Windows |

## License

[MPL-2.0](LICENSE). If you change engine files and ship them, share those
changes. Your game's code and assets are yours under any license. The hub's
fonts (Bebas Neue, Inter) are SIL Open Font License; see `hub/assets/fonts/`.
