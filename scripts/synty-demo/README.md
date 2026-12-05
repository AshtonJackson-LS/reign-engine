# Synty environment proof of concept

These tools turn the locally licensed Synty packs in a Sail Unity project into a
separate Reign project. They contain no Synty artwork. Generated output belongs in
ignored `dist/synty-demo`, not in an engine commit or release package.

Unity is used only for authoring-time resolution of nested prefabs, prefab variants,
FBX import settings, materials and terrain. The generated demo runs in Reign without
Unity. Sail's original project is read-only throughout.

## Rebuild

Use an installed Unity editor matching the source project's version. Set `UNITY`
to its executable path. From the engine checkout:

```sh
python3 scripts/synty-demo/prepare_project.py /path/to/Project_Sail /tmp/reign-synty-staging
mkdir -p dist/synty-demo
REIGN_SYNTY_OUTPUT="$PWD/dist/synty-demo" "$UNITY" \
  -batchmode -nographics -projectPath /tmp/reign-synty-staging \
  -executeMethod ExportSynty.Run -quit -logFile /tmp/reign-synty-export.log
python3 scripts/synty-demo/build_demo.py dist/synty-demo
cargo run -p reign_engine -- dist/synty-demo --check
cargo run -p reign_engine -- dist/synty-demo
```

The staging folder must be new. It contains only copied art and the exporter;
third-party scripts and shader packages are deliberately not executed. Unity needs
its usual local license and package-manager services even in batch mode.
Do not run the exporter in the original project: it adjusts texture readability in
the disposable copy to bake terrain textures and convert TGA images.

`unity-export.json` records the source scene and resolved object hierarchy.
`port-report.json` counts meshes, omitted lower LODs, static skinned poses, omitted
particle systems and terrain trees. The generated README lists scenes and controls.

## Conversion boundary

- Native Reign objects preserve names, active flags, hierarchy, mesh instances,
  submesh material assignments, and local TRS. Z and winding are reflected into
  right-handed space; rotations use the same Z-X-Y order. Values are quantized to
  Reign's fixed-point precision.
- Main sea planes become native animated `Ocean3D` surfaces. River and fountain
  meshes remain static material approximations. Whirlpool shapes are not recreated.
- Static mesh geometry uses OBJ, with explicit Reign material overrides. Original
  atlas UVs and normals are retained. Lower LOD renderers are excluded.
- Materials map saved Unity properties to Reign Lit colour, base/normal/metallic/
  occlusion/emission maps, smoothness, UV scale/offset and alpha cutoff. Texture
  import size is capped at 1024. Custom Shader Graph programs are approximated,
  not translated. Synty's foliage blue-channel mask is split into leaf/trunk material
  groups. Other triplanar and vertex-colour blending, wind, Unity foam,
  transparency effects and animated shader properties are not reproduced.
- Terrain geometry is sampled up to 257×257. Painted diffuse terrain layers are
  baked into a 1024×1024 texture. Detail grass and terrain tree instances are not
  exported. Unity lightmaps and local lights are not transferred.
- Skinned renderers are baked to static poses. Scripts, colliders, animation
  controllers, particles, gameplay and navigation are outside this visual demo.
- Non-BIRP authored scenes are exported once. The older Polygon Pirates pack,
  which has no authored scene in this Sail installation, gets a prefab gallery.

Validate with `--check`, repeat `--simulate` to compare state hashes, and use
`--screenshot` on a machine with a GPU to inspect the actual Reign rendering.
