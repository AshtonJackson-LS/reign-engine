#!/usr/bin/env python3
"""Turn ExportSynty's resolved Unity data into editable Reign scene files.

Licensed output defaults to ignored dist/synty-demo. No Unity source is modified.
"""
import argparse
import hashlib
import json
from pathlib import Path
import re


def quote(value):
    return json.dumps(value, ensure_ascii=False)


def fixed(value):
    # Quantize once to Reign's exact 24.8 representation, including rotations.
    value = round(float(value) * 256) / 256
    return quote(f"{value:.8f}".rstrip("0").rstrip(".") if value else "0")


def vector(value):
    if isinstance(value, (list, tuple)):
        value = dict(zip("xyz", value))
    return "(" + ", ".join(f"{axis}: {fixed(value[axis])}" for axis in "xyz") + ")"


def color(value):
    return "(" + ", ".join(
        f"{axis}: {round(max(0, min(1, value.get(axis, 1))) * 255)}" for axis in "rgba"
    ) + ")"


def object_ron(index, name, components, parent=-1, active=True):
    fields = [f"id: ({index}, 0)", f"name: {quote(name)}"]
    if parent >= 0:
        fields.append(f"parent: Some(({parent}, 0))")
    if not active:
        fields.append("active: false")
    fields.append("components: {" + ", ".join(quote(k) + ": " + v for k, v in components.items()) + "}")
    return "    (" + ", ".join(fields) + "),\n"


def slug(shot):
    path = Path(shot["source"])
    pack = next(p for p in path.parts if p.startswith("Polygon") or p.startswith("PNB_Tropical"))
    if pack == "PolygonNatureBiomes":
        pack = "TropicalJungle"
    return re.sub(r"[^a-z0-9]+", "-", pack.replace("Polygon", "") + "-" + path.stem,
                  flags=re.IGNORECASE).strip("-").lower()


def build(output):
    manifest = json.loads((output / "unity-export.json").read_text())
    scene_dir = output / "assets/scenes"
    scene_dir.mkdir(parents=True, exist_ok=True)
    report = []
    for shot in manifest["scenes"]:
        name = slug(shot)
        objects = []
        for obj in shot["objects"]:
            components = {"Transform3D": "(position: " + vector(obj["position"]) + ", rotation: " +
                          vector(obj["rotation"]) + ", scale: " + vector(obj["scale"]) + ")"}
            if obj.get("mesh"):
                components["MeshRenderer"] = "(mesh: " + quote(obj["mesh"]) + ", materials: [" + ", ".join(
                    quote(m) for m in obj["materials"]) + "], cast_shadows: " + str(obj["castShadows"]).lower() + ", receive_shadows: " + str(obj["receiveShadows"]).lower() + ")"
                if obj["name"] in {"SM_Env_Water_Plane_02", "SM_Env_Water_Whirlpool_02"} and "overview" not in name:
                    del components["MeshRenderer"]
                    components["Ocean3D"] = '(amplitude: "0.18", wavelength: "22", waves: 4, steepness: 25, '
                    components["Ocean3D"] += 'foam_amount: 12, shore_foam: "0.8", clarity: "8", ripples: 25, '
                    components["Ocean3D"] += 'deep_color: (r: 22, g: 95, b: 128, a: 255), shallow_color: (r: 55, g: 186, b: 172, a: 255))'
            objects.append(object_ron(obj["id"], obj["name"], components, obj["parent"], obj["active"]))
        # Named cameras allow inspection through the normal Reign hierarchy.
        next_id = max(o["id"] for o in shot["objects"]) + 1
        center = shot["center"]
        span = max(shot["size"]["x"], shot["size"]["z"], 20)
        eye = [center["x"] + span * 0.62, center["y"] + span * 0.58, center["z"] + span * 0.75]
        target = center
        if shot["hasCamera"] and "overview" not in name:
            eye = shot["cameraPosition"]
            target = shot["cameraTarget"]
        objects.append(object_ron(next_id, "Demo Focus", {"Transform3D": "(position: " + vector(target) + ")"}))
        objects.append(object_ron(next_id + 1, "Demo Camera", {
            "Transform3D": "(position: " + vector(eye) + ")",
            "Camera3D": '(look_at: "Demo Focus", fov: "55", far: "3000", near: "0.1")',
            "Camera": "()",
        }))
        objects.append(object_ron(next_id + 2, "Reign Sun", {"DirectionalLight": "(direction: " + vector(shot["sunDirection"]) +
            ", color: " + color(shot["sunColor"]) + ", intensity: " + fixed(max(0.7, min(2, shot["sunIntensity"]))) +
            ', shadow_distance: "180", shadow_strength: "0.75")'}))
        objects.append(object_ron(next_id + 3, "Reign Environment", {"Environment3D":
            '(sky: (r: 100, g: 160, b: 218, a: 255), horizon: (r: 205, g: 221, b: 226, a: 255), '
            'ground: (r: 96, g: 108, b: 108, a: 255), intensity: "1", reflections: "0.25", '
            'ambient_occlusion: true, ao_intensity: "0.65", ao_radius: "1.2")'}))
        contents = "// Converted from " + shot["source"] + "\n(version: 1, objects: [\n" + "".join(objects) + "])\n"
        path = scene_dir / f"{name}.scene.ron"
        path.write_text(contents)
        guid = hashlib.md5(("synty-demo:" + name).encode()).hexdigest()
        Path(str(path) + ".meta").write_text(f"(guid: {quote(guid)}, importer: Scene)\n")
        report.append({"scene": name, "source": shot["source"], "objects": len(objects),
                       **{k: shot.get(k, 0) for k in ["renderers", "omittedLods", "missingMeshes", "bakedSkins", "particles", "terrains", "terrainTrees"]}})
    start = next((r["scene"] for r in report if r["scene"] == "piraterealm-demo-island-01"), report[0]["scene"])
    (output / "ReignProject.ron").write_text('(name: "Sail — Synty Environments in Reign", engine_version: "0.2.2")\n')
    (output / "ProjectSettings.ron").write_text(f'(start_scene: "scenes/{start}.scene.ron", window: (width: 1280, height: 720), background: (100,160,218))\n')
    (output / "port-report.json").write_text(json.dumps({"scenes": report, "material_approximations": len(manifest["approximatedMaterials"]), "warnings": manifest["warnings"]}, indent=2) + "\n")
    engine = Path(__file__).resolve().parents[2]
    launcher = output / "Open Demo.command"
    launcher.write_text('#!/bin/bash\nset -e\ncd ' + shell_quote(str(engine)) + '\n'
                        'cargo build -p reign_engine\nexec target/debug/reign-engine ' + shell_quote(str(output.resolve())) + ' "$@"\n')
    launcher.chmod(0o755)
    rows = "\n".join(f'| `{r["scene"]}` | {r["renderers"]:,} | {r["terrains"]} |' for r in report)
    (output / "README.md").write_text(f'''# Sail Synty showcase for Reign

Open `Open Demo.command` to build the current local engine and open the island.
Switch the Scene view to **3D**, then orbit/pan/zoom to explore. Use the Game view
for the saved demo camera. Double-click another scene under Project → scenes.
Every mesh instance remains a named, editable object in its original hierarchy.

| Scene | Mesh instances | Terrains |
| --- | ---: | ---: |
{rows}

To open a particular scene directly:

```sh
"./Open Demo.command" --scene scenes/piraterealm-demo-island-01.scene.ron
```

This is a visual environment proof of concept, not a port of Sail gameplay.
Unity resolves original prefab variants, nested transforms, model import settings,
and material assignments before export. Mesh coordinates and winding are converted
to Reign's right-handed space. Scene transforms are quantized to Reign's 1/256 unit.
The highest-detail LOD is retained. Terrain heights are sampled up to 257×257;
painted diffuse layers are baked to 1024×1024. Source textures import at max 1024.
The main sea planes use Reign's animated Ocean3D, with modest waves and shore foam.
The older Pirates pack has a generated gallery because Sail contains no demo scene
for it. Alternate BIRP copies of the same demos are omitted.

Custom Shader Graph effects are approximated by Reign Lit materials. The Synty
foliage blue-channel mask is converted to separate leaf/trunk material groups;
other vertex masks, triplanar blending, animated foliage and shader animation are omitted.
Skinned meshes are static poses. Particle systems, terrain detail grass/trees,
baked lightmaps, Unity scripts, colliders, navigation and gameplay are not ported.
Lighting uses a Reign sky, sun and ambient occlusion; it is not a pixel match to Unity.
See `port-report.json` for per-scene counts and `unity-export.json` for provenance.

These are your local licensed Synty assets. The generated project is under the
engine's ignored `dist/` directory; it is not part of the engine source distribution.
''')
    print(json.dumps(report, indent=2))


def shell_quote(value):
    return "'" + value.replace("'", "'\\''") + "'"


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("output", type=Path, nargs="?", default=Path("dist/synty-demo"))
    build(parser.parse_args().output)
