//! The database over real folders: metas, GUID stability, hot reload,
//! packing and the content hash.

use std::path::PathBuf;

use reign_assets::{
    AnimationClip, AssetDb, AssetKind, ClipFrame, Guid, Handle, Importer, Meta, Texture, Tilemap,
    pack_dir, scan, to_ron,
};

/// A fresh folder under the system temp dir, removed on drop.
struct TempDir(PathBuf);

impl TempDir {
    fn new(name: &str) -> TempDir {
        let dir = std::env::temp_dir().join(format!("reign-assets-{name}-{}", Guid::new()));
        std::fs::create_dir_all(&dir).unwrap();
        TempDir(dir)
    }
    fn write(&self, path: &str, bytes: &[u8]) {
        let full = self.0.join(path);
        std::fs::create_dir_all(full.parent().unwrap()).unwrap();
        std::fs::write(full, bytes).unwrap();
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn png(w: u32, h: u32, shade: u8) -> Vec<u8> {
    let mut out = Vec::new();
    let mut encoder = png::Encoder::new(&mut out, w, h);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    let pixels = vec![shade; (w * h * 4) as usize];
    encoder.write_header().unwrap().write_image_data(&pixels).unwrap();
    out
}

/// Tiny JPEGs made with `cjpeg` (see the file).
mod jpegs {
    include!("data/jpegs.rs");
}

/// Whether `image` is [`jpegs::TWO_TONE_JPEG`] decoded: 16x8, opaque,
/// (200, 60, 30) on the left and (30, 90, 220) on the right, give or take
/// JPEG's loss.
fn assert_two_tone(image: &reign_assets::RgbaImage) {
    assert_eq!((image.width, image.height, image.rgba.len()), (16, 8, 16 * 8 * 4));
    for (i, pixel) in image.rgba.chunks(4).enumerate() {
        let rgb = if i % 16 < 8 { [200, 60, 30, 255] } else { [30, 90, 220, 255] };
        assert!(pixel.iter().zip(rgb).all(|(&a, b)| a.abs_diff(b) <= 8), "pixel {i}: {pixel:?}");
    }
}

fn sample(dir: &TempDir) {
    dir.write("art/hero.png", &png(4, 2, 200));
    dir.write("levels/one.tilemap.ron", to_ron(&Tilemap::from_ascii("..C\n###\n")).as_bytes());
    let clip = AnimationClip {
        frames: vec![ClipFrame { ms: 100, ..ClipFrame::default() }; 3],
        ..AnimationClip::default()
    };
    dir.write("anims/idle.anim.ron", to_ron(&clip).as_bytes());
    dir.write("audio/hit.wav", b"RIFF....WAVE");
}

#[test]
fn opening_a_folder_writes_metas_that_round_trip() {
    let dir = TempDir::new("metas");
    sample(&dir);
    let db = AssetDb::loose(&dir.0).unwrap();
    for info in db.assets() {
        let text = std::fs::read_to_string(scan::meta_path(&dir.0.join(&info.path))).unwrap();
        let meta = Meta::from_ron(&text).unwrap();
        assert_eq!(meta.guid, info.guid, "{}", info.path);
        assert_eq!(meta.to_ron(), text, "{} is written canonically", info.path);
    }
    assert_eq!(db.kind(db.guid("art/hero.png").unwrap()), Some(AssetKind::Texture));
    assert_eq!(db.kind(db.guid("audio/hit.wav").unwrap()), Some(AssetKind::AudioClip));
    // Opening again keeps every GUID.
    let again = AssetDb::loose(&dir.0).unwrap();
    assert_eq!(again.assets(), db.assets());
    // Import settings load with the asset.
    let hero = db.guid("art/hero.png").unwrap();
    let mut meta = db.meta(hero).unwrap();
    meta.importer =
        Importer::Texture(reign_assets::TextureSettings { density: 3, ..Default::default() });
    db.write_meta(hero, &meta).unwrap();
    let texture = db.load(Handle::<Texture>::new(hero)).unwrap();
    assert_eq!((texture.density, texture.image.width, texture.image.height), (3, 4, 2));
}

#[test]
fn guids_survive_renames_and_moves() {
    let dir = TempDir::new("rename");
    sample(&dir);
    let db = AssetDb::loose(&dir.0).unwrap();
    let hero: Handle<Texture> = db.handle("art/hero.png").unwrap();
    db.rename(hero.guid, "art/characters/knight.png").unwrap();
    assert_eq!(db.path(hero.guid).as_deref(), Some("art/characters/knight.png"));
    assert!(db.load(hero).is_ok(), "the old handle still loads");
    db.rename_folder("art", "graphics").unwrap();
    assert_eq!(db.path(hero.guid).as_deref(), Some("graphics/characters/knight.png"));
    // A fresh database finds it at the new path under the same GUID.
    let reopened = AssetDb::loose(&dir.0).unwrap();
    assert_eq!(reopened.guid("graphics/characters/knight.png"), Some(hero.guid));
    assert!(reopened.load(hero).is_ok());
}

#[test]
fn copies_with_duplicate_guids_get_new_ones() {
    let dir = TempDir::new("dupe");
    sample(&dir);
    let db = AssetDb::loose(&dir.0).unwrap();
    let hero = db.guid("art/hero.png").unwrap();
    std::fs::copy(dir.0.join("art/hero.png"), dir.0.join("art/copy.png")).unwrap();
    std::fs::copy(dir.0.join("art/hero.png.meta"), dir.0.join("art/copy.png.meta")).unwrap();
    let again = AssetDb::loose(&dir.0).unwrap();
    let a = again.guid("art/hero.png").unwrap();
    let b = again.guid("art/copy.png").unwrap();
    assert_ne!(a, b);
    assert!(a == hero || b == hero);
}

#[test]
fn changes_apply_only_at_the_frame_boundary() {
    let dir = TempDir::new("reload");
    sample(&dir);
    let db = AssetDb::loose(&dir.0).unwrap();
    let hero: Handle<Texture> = db.handle("art/hero.png").unwrap();
    assert_eq!(db.load(hero).unwrap().image.rgba[0], 200);
    dir.write("art/hero.png", &png(4, 2, 50));
    db.queue_change("art/hero.png");
    // Queued, not applied: the cached texture is still served.
    assert!(db.has_pending_changes());
    assert_eq!(db.load(hero).unwrap().image.rgba[0], 200);
    assert_eq!(db.version(hero.guid), 0);
    let changes = db.apply_changes();
    assert_eq!(changes.len(), 1);
    assert_eq!((changes[0].guid, changes[0].sim_affecting()), (hero.guid, false));
    assert_eq!(db.load(hero).unwrap().image.rgba[0], 50);
    assert_eq!(db.version(hero.guid), 1);
    // A queued meta change is the asset's change; a new file gets a meta.
    dir.write("art/new.png", &png(1, 1, 9));
    db.queue_change("art/new.png");
    db.queue_change("levels/one.tilemap.ron.meta");
    let changes = db.apply_changes();
    assert_eq!(changes.len(), 2);
    assert!(changes.iter().any(|c| c.path == "levels/one.tilemap.ron" && c.sim_affecting()));
    assert!(db.guid("art/new.png").is_some());
    // Removing a file removes the asset.
    std::fs::remove_file(dir.0.join("art/new.png")).unwrap();
    db.queue_change("art/new.png");
    assert!(db.apply_changes()[0].removed);
    assert!(db.guid("art/new.png").is_none());
}

#[cfg(feature = "watch")]
#[test]
fn the_watcher_queues_changes_without_applying_them() {
    let dir = TempDir::new("watch");
    sample(&dir);
    let db = AssetDb::loose(&dir.0).unwrap();
    db.watch().unwrap();
    std::thread::sleep(std::time::Duration::from_millis(200));
    dir.write("art/hero.png", &png(4, 2, 77));
    let hero: Handle<Texture> = db.handle("art/hero.png").unwrap();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while !db.has_pending_changes() {
        assert!(std::time::Instant::now() < deadline, "the watcher saw nothing");
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    assert_eq!(db.version(hero.guid), 0, "queued only");
    // Applied once the file has been left alone for the settle time.
    std::thread::sleep(std::time::Duration::from_millis(300));
    db.apply_changes();
    assert_eq!(db.load(hero).unwrap().image.rgba[0], 77);
}

#[test]
fn changes_wait_until_the_file_settles() {
    let dir = TempDir::new("settle");
    sample(&dir);
    let db = AssetDb::loose(&dir.0).unwrap();
    db.set_settle_time(std::time::Duration::from_secs(3600));
    dir.write("art/hero.png", &png(4, 2, 9));
    db.queue_change("art/hero.png");
    assert!(db.apply_changes().is_empty(), "just written: not yet");
    assert!(db.has_pending_changes(), "still queued");
    db.set_settle_time(std::time::Duration::ZERO);
    assert_eq!(db.apply_changes().len(), 1);
}

#[test]
fn the_pack_holds_exactly_the_loose_bytes() {
    let dir = TempDir::new("pack");
    sample(&dir);
    let loose = AssetDb::loose(&dir.0).unwrap();
    let blob: &'static [u8] = Box::leak(pack_dir(&dir.0).unwrap().into_boxed_slice());
    assert_eq!(pack_dir(&dir.0).unwrap(), blob, "packing is reproducible");
    let packed = AssetDb::packed(blob).unwrap();
    assert_eq!(packed.assets(), loose.assets());
    for info in loose.assets() {
        assert_eq!(
            packed.bytes(info.guid).unwrap(),
            loose.bytes(info.guid).unwrap(),
            "{}",
            info.path
        );
        assert_eq!(packed.meta(info.guid), loose.meta(info.guid));
    }
    assert_eq!(packed.content_hash(), loose.content_hash());
    assert!(packed.write(loose.assets()[0].guid, b"x").is_err(), "packs are read-only");
}

#[test]
fn packing_refuses_assets_without_metas() {
    let dir = TempDir::new("nometa");
    dir.write("a.png", &png(1, 1, 1));
    assert!(pack_dir(&dir.0).unwrap_err().0.contains("no .meta"));
}

#[test]
fn the_content_hash_follows_sim_data_only() {
    let dir = TempDir::new("hash");
    sample(&dir);
    let db = AssetDb::loose(&dir.0).unwrap();
    let start = db.content_hash();
    dir.write("art/hero.png", &png(4, 2, 1));
    dir.write("audio/hit.wav", b"RIFF....WAVE!");
    db.queue_change("art/hero.png");
    db.queue_change("audio/hit.wav");
    db.apply_changes();
    assert_eq!(db.content_hash(), start, "textures and sounds don't change it");
    dir.write("levels/one.tilemap.ron", to_ron(&Tilemap::from_ascii("...\n###\n")).as_bytes());
    db.queue_change("levels/one.tilemap.ron");
    db.apply_changes();
    assert_ne!(db.content_hash(), start, "collision does");
}

#[test]
fn editing_creates_moves_and_deletes_with_metas() {
    let dir = TempDir::new("edit");
    sample(&dir);
    let db = AssetDb::loose(&dir.0).unwrap();
    db.create_folder("prefabs/empty").unwrap();
    assert!(db.folders().contains(&"prefabs/empty".to_string()));
    let guid =
        db.create("prefabs/one.tilemap.ron", to_ron(&Tilemap::default()).as_bytes()).unwrap();
    assert!(dir.0.join("prefabs/one.tilemap.ron.meta").exists());
    assert_eq!(db.kind(guid), Some(AssetKind::Tilemap));
    assert!(db.create("prefabs/one.tilemap.ron", b"").is_err());
    db.delete(guid).unwrap();
    assert!(!dir.0.join("prefabs/one.tilemap.ron.meta").exists());
    assert!(db.path(guid).is_none());
    db.delete_folder("prefabs/empty").unwrap();
    assert!(!db.folders().contains(&"prefabs/empty".to_string()));
}

#[test]
fn editor_writes_reload_at_once_and_are_reported_at_the_boundary() {
    let dir = TempDir::new("write");
    sample(&dir);
    let db = AssetDb::loose(&dir.0).unwrap();
    // As when watching: changes on disk wait to settle, but the editor's
    // own writes don't.
    db.set_settle_time(std::time::Duration::from_secs(60));
    let guid = db.create("maps/a.tilemap.ron", to_ron(&Tilemap::default()).as_bytes()).unwrap();
    db.apply_changes();
    let handle = Handle::<Tilemap>::new(guid);
    let edited = Tilemap { collision: vec!["#.".into()], ..Tilemap::default() };
    db.write(guid, to_ron(&edited).as_bytes()).unwrap();
    assert_eq!(*db.load(handle).unwrap(), edited, "reloaded at once");
    let changes = db.apply_changes();
    assert_eq!(changes.len(), 1);
    assert_eq!((changes[0].guid, changes[0].removed), (guid, false));
    assert!(db.apply_changes().is_empty());
    db.delete(guid).unwrap();
    let changes = db.apply_changes();
    assert_eq!((changes.len(), changes[0].removed), (1, true));
}

#[test]
fn missing_references_are_found() {
    let dir = TempDir::new("refs");
    sample(&dir);
    let db = AssetDb::loose(&dir.0).unwrap();
    let real = db.assets()[0].guid;
    let ghost = reign_assets::Guid(0x1234);
    let text = format!("(a: \"{real}\", b: \"{ghost}\", none: \"{}\")", reign_assets::Guid::NIL);
    db.create("refs.data.ron", text.as_bytes()).unwrap();
    assert_eq!(db.missing_references(), [("refs.data.ron".to_string(), ghost)]);
}

#[test]
fn meshes_and_materials_load_through_the_database_and_the_pack() {
    use reign_assets::{Material, Mesh, Surface};
    let dir = TempDir::new("3d");
    sample(&dir);
    dir.write(
        "models/tri.obj",
        b"o Tri\nv 0 0 0\nv 1 0 0\nv 0 1 0\nvt 0 0\nusemtl Paint\nf 1/1 2/1 3/1\n",
    );
    let db = AssetDb::loose(&dir.0).unwrap();
    let hero = db.guid("art/hero.png").unwrap();
    let material = Material {
        surface: Surface::Transparent,
        base_map: Handle::new(hero),
        ..Material::default()
    };
    let mat = db.create("models/tri.material.ron", material.to_ron().as_bytes()).unwrap();
    let mesh: Handle<Mesh> = db.handle("models/tri.obj").unwrap();
    assert_eq!(db.kind(mesh.guid), Some(AssetKind::Mesh));
    assert_eq!(db.kind(mat), Some(AssetKind::Material));
    assert!(db.handle::<Texture>("models/tri.obj").is_none());

    let loaded = db.load(mesh).unwrap();
    assert_eq!(loaded.indices, [0, 1, 2]);
    assert_eq!(loaded.submeshes[0].material, "Paint");
    assert!(loaded.normals.iter().all(|&n| n == [0.0, 0.0, 1.0]));
    let loaded_mat = db.load(Handle::<Material>::new(mat)).unwrap();
    assert_eq!(*loaded_mat, material);
    assert_eq!(loaded_mat.dependencies(), [hero]);
    assert!(db.missing_references().is_empty());

    // The pack carries both and loads them the same.
    let blob: &'static [u8] = Box::leak(pack_dir(&dir.0).unwrap().into_boxed_slice());
    let packed = AssetDb::packed(blob).unwrap();
    assert_eq!(*packed.load(mesh).unwrap(), *loaded);
    assert_eq!(*packed.load(Handle::<Material>::new(mat)).unwrap(), material);

    // A material whose texture is gone is a missing reference.
    db.delete(hero).unwrap();
    assert_eq!(db.missing_references(), [("models/tri.material.ron".to_string(), hero)]);

    // A broken mesh names the file and the line.
    dir.write("models/tri.obj", b"v 0 0 0\nf 1 2 3\n");
    db.queue_change("models/tri.obj");
    db.apply_changes();
    let err = db.load(mesh).unwrap_err().0;
    assert!(err.starts_with("models/tri.obj: line 2: position index 2"), "{err}");
}

/// glTF test files: a two-material quad on a root node moved +10 on x, and
/// a child node (moved +2 on z, mirrored in x) with one unindexed triangle
/// without normals, UVs or material.
mod gltf_files {
    /// Positions, normals, UVs and two u16 index runs, little-endian.
    pub fn buffer() -> Vec<u8> {
        let mut b = Vec::new();
        let f = |b: &mut Vec<u8>, v: &[f32]| v.iter().for_each(|x| b.extend(x.to_le_bytes()));
        f(&mut b, &[0., 0., 0., 1., 0., 0., 1., 1., 0., 0., 1., 0.]);
        f(&mut b, &[0., 0., 1., 0., 0., 1., 0., 0., 1., 0., 0., 1.]);
        f(&mut b, &[0., 0., 1., 0., 1., 1., 0., 1.]);
        for i in [0u16, 1, 2, 0, 2, 3] {
            b.extend(i.to_le_bytes());
        }
        assert_eq!(b.len(), 140);
        b
    }

    /// The JSON, with the buffer at `uri` (none: the GLB chunk).
    pub fn json(uri: Option<&str>) -> String {
        let uri = uri.map(|u| format!(r#""uri": "{u}", "#)).unwrap_or_default();
        format!(
            r#"{{
  "asset": {{ "version": "2.0" }},
  "scene": 0,
  "scenes": [{{ "nodes": [0] }}],
  "nodes": [
    {{ "name": "Root", "mesh": 0, "children": [1], "translation": [10, 0, 0] }},
    {{ "mesh": 1, "translation": [0, 0, 2], "scale": [-1, 1, 1] }}
  ],
  "meshes": [
    {{ "name": "Quad", "primitives": [
      {{ "attributes": {{ "POSITION": 0, "NORMAL": 1, "TEXCOORD_0": 2 }}, "indices": 3, "material": 0 }},
      {{ "attributes": {{ "POSITION": 0, "NORMAL": 1, "TEXCOORD_0": 2 }}, "indices": 4, "material": 1 }}
    ] }},
    {{ "name": "Tri", "primitives": [{{ "attributes": {{ "POSITION": 5 }} }}] }}
  ],
  "materials": [{{ "name": "Red" }}, {{}}],
  "buffers": [{{ {uri}"byteLength": 140 }}],
  "bufferViews": [
    {{ "buffer": 0, "byteOffset": 0, "byteLength": 48 }},
    {{ "buffer": 0, "byteOffset": 48, "byteLength": 48 }},
    {{ "buffer": 0, "byteOffset": 96, "byteLength": 32 }},
    {{ "buffer": 0, "byteOffset": 128, "byteLength": 12 }}
  ],
  "accessors": [
    {{ "bufferView": 0, "componentType": 5126, "count": 4, "type": "VEC3", "min": [0, 0, 0], "max": [1, 1, 0] }},
    {{ "bufferView": 1, "componentType": 5126, "count": 4, "type": "VEC3" }},
    {{ "bufferView": 2, "componentType": 5126, "count": 4, "type": "VEC2" }},
    {{ "bufferView": 3, "componentType": 5123, "count": 3, "type": "SCALAR" }},
    {{ "bufferView": 3, "byteOffset": 6, "componentType": 5123, "count": 3, "type": "SCALAR" }},
    {{ "bufferView": 0, "componentType": 5126, "count": 3, "type": "VEC3", "min": [0, 0, 0], "max": [1, 1, 0] }}
  ]
}}"#
        )
    }

    /// A `.glb`: header, JSON chunk (space padded) and BIN chunk.
    pub fn glb() -> Vec<u8> {
        let mut json = json(None).into_bytes();
        while !json.len().is_multiple_of(4) {
            json.push(b' ');
        }
        let bin = buffer();
        let mut out = Vec::new();
        out.extend(b"glTF");
        out.extend(2u32.to_le_bytes());
        out.extend(((12 + 8 + json.len() + 8 + bin.len()) as u32).to_le_bytes());
        out.extend((json.len() as u32).to_le_bytes());
        out.extend(b"JSON");
        out.extend(json);
        out.extend((bin.len() as u32).to_le_bytes());
        out.extend(b"BIN\0");
        out.extend(bin);
        out
    }

    pub fn base64(bytes: &[u8]) -> String {
        const ABC: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
        let mut out = String::new();
        for chunk in bytes.chunks(3) {
            let n =
                chunk.iter().enumerate().fold(0u32, |n, (i, &b)| n | (b as u32) << (16 - 8 * i));
            for i in 0..4 {
                if i <= chunk.len() {
                    out.push(ABC[(n >> (18 - 6 * i) & 63) as usize] as char);
                } else {
                    out.push('=');
                }
            }
        }
        out
    }

    /// Checks a mesh imported from these files.
    pub fn check(mesh: &reign_assets::Mesh) {
        use reign_assets::SubMesh;
        let close = |a: [f32; 3], b: [f32; 3]| a.iter().zip(b).all(|(x, y)| (x - y).abs() < 1e-5);
        // Each quad primitive has its own four vertices, moved +10 on x.
        let quad = [[10., 0., 0.], [11., 0., 0.], [11., 1., 0.], [10., 1., 0.]];
        assert_eq!(mesh.positions.len(), 11);
        assert_eq!(mesh.positions[..4], quad);
        assert_eq!(mesh.positions[4..8], quad);
        // The child: mirrored in x, moved +2 on z, then +10 on x.
        assert_eq!(mesh.positions[8..], [[10., 0., 2.], [9., 0., 2.], [9., 1., 2.]]);
        assert_eq!((mesh.normals.len(), mesh.uvs.len()), (11, 11));
        // The mirrored triangle is wound back to counter-clockwise, so its
        // smooth normals face +z like the quad's.
        assert!(mesh.normals.iter().all(|&n| close(n, [0., 0., 1.])), "{:?}", mesh.normals);
        assert_eq!(mesh.indices, [0, 1, 2, 4, 6, 7, 8, 10, 9]);
        // UVs as stored, not flipped; none for the triangle.
        let uvs = [[0., 0.], [1., 0.], [1., 1.], [0., 1.]];
        assert_eq!(mesh.uvs[..4], uvs);
        assert_eq!(mesh.uvs[4..8], uvs);
        assert_eq!(mesh.uvs[8..], [[0., 0.]; 3]);
        let sub = |m: &str, start, count, material_index| SubMesh {
            material: m.into(),
            start,
            count,
            material_index,
        };
        assert_eq!(
            mesh.submeshes,
            [sub("Red", 0, 3, Some(0)), sub("material 1", 3, 3, Some(1)), sub("", 6, 3, None)]
        );
    }
}

#[test]
fn gltf_files_load_as_meshes_loose_and_packed() {
    use reign_assets::Mesh;
    let dir = TempDir::new("gltf");
    let embedded = format!(
        "data:application/octet-stream;base64,{}",
        gltf_files::base64(&gltf_files::buffer())
    );
    dir.write("models/embedded.gltf", gltf_files::json(Some(&embedded)).as_bytes());
    dir.write("models/binary.glb", &gltf_files::glb());
    dir.write("models/split.gltf", gltf_files::json(Some("bin/split%20data.bin")).as_bytes());
    dir.write("models/bin/split data.bin", &gltf_files::buffer());
    let db = AssetDb::loose(&dir.0).unwrap();
    assert_eq!(db.kind(db.guid("models/bin/split data.bin").unwrap()), Some(AssetKind::Data));

    let paths = ["models/embedded.gltf", "models/binary.glb", "models/split.gltf"];
    let blob: &'static [u8] = Box::leak(pack_dir(&dir.0).unwrap().into_boxed_slice());
    let packed = AssetDb::packed(blob).unwrap();
    for path in paths {
        let handle: Handle<Mesh> = db.handle(path).unwrap();
        let loose = db.load(handle).unwrap_or_else(|e| panic!("{e}"));
        gltf_files::check(&loose);
        let from_pack = packed.load(handle).unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(*from_pack, *loose, "{path}");
    }
    // Without the database, only embedded buffers can be read.
    let meta = db.meta(db.guid("models/split.gltf").unwrap()).unwrap();
    let bytes = db.bytes_at("models/split.gltf").unwrap();
    let err = <Mesh as reign_assets::Asset>::load(&bytes, &meta).unwrap_err().0;
    assert!(err.contains("bin/split data.bin"), "{err}");
}

#[test]
fn a_changed_gltf_buffer_reloads_the_mesh() {
    use reign_assets::Mesh;
    let dir = TempDir::new("gltf-reload");
    dir.write("ship.gltf", gltf_files::json(Some("ship.bin")).as_bytes());
    dir.write("ship.bin", &gltf_files::buffer());
    let db = AssetDb::loose(&dir.0).unwrap();
    let mesh: Handle<Mesh> = db.handle("ship.gltf").unwrap();
    assert_eq!(db.load(mesh).unwrap().positions[0], [10., 0., 0.]);

    // Move the first vertex to x = 1 in the buffer.
    let mut moved = gltf_files::buffer();
    moved[..4].copy_from_slice(&1f32.to_le_bytes());
    let bin = db.guid("ship.bin").unwrap();
    db.write(bin, &moved).unwrap();
    let changes = db.apply_changes();
    let changed: Vec<&str> = changes.iter().map(|c| c.path.as_str()).collect();
    assert_eq!(changed, ["ship.bin", "ship.gltf"]);
    assert_eq!(db.version(mesh.guid), 1);
    assert_eq!(db.load(mesh).unwrap().positions[0], [11., 0., 0.]);

    // A missing buffer is an error naming it.
    db.delete(bin).unwrap();
    let err = db.load(mesh).unwrap_err().0;
    assert!(err.starts_with("ship.gltf: ship.bin"), "{err}");
}

/// glTF test files with materials, on the quad of [`gltf_files`]: its two
/// triangles are drawn with material 0 and 1.
mod material_files {
    /// The JSON: the quad's buffer (at `uri`, or the GLB chunk) of
    /// `buffer_length` bytes, the given `images` and `materials` (JSON
    /// arrays' contents) and one more buffer view, at 140, of
    /// `image_length` bytes if not 0.
    pub fn json(
        uri: Option<&str>,
        buffer_length: usize,
        images: &str,
        materials: &str,
        image_length: usize,
    ) -> String {
        let uri = uri.map(|u| format!(r#""uri": "{u}", "#)).unwrap_or_default();
        let image_view = if image_length > 0 {
            format!(r#", {{ "buffer": 0, "byteOffset": 140, "byteLength": {image_length} }}"#)
        } else {
            String::new()
        };
        let textures: Vec<String> =
            (0..images.matches("{").count()).map(|i| format!(r#"{{ "source": {i} }}"#)).collect();
        format!(
            r#"{{
  "asset": {{ "version": "2.0" }},
  "extensionsUsed": ["KHR_materials_emissive_strength", "KHR_materials_unlit", "KHR_texture_transform"],
  "nodes": [{{ "mesh": 0 }}],
  "meshes": [{{ "primitives": [
    {{ "attributes": {{ "POSITION": 0, "NORMAL": 1, "TEXCOORD_0": 2 }}, "indices": 3, "material": 0 }},
    {{ "attributes": {{ "POSITION": 0, "NORMAL": 1, "TEXCOORD_0": 2 }}, "indices": 4, "material": 1 }}
  ] }}],
  "materials": [{materials}],
  "textures": [{textures}],
  "images": [{images}],
  "buffers": [{{ {uri}"byteLength": {buffer_length} }}],
  "bufferViews": [
    {{ "buffer": 0, "byteOffset": 0, "byteLength": 48 }},
    {{ "buffer": 0, "byteOffset": 48, "byteLength": 48 }},
    {{ "buffer": 0, "byteOffset": 96, "byteLength": 32 }},
    {{ "buffer": 0, "byteOffset": 128, "byteLength": 12 }}{image_view}
  ],
  "accessors": [
    {{ "bufferView": 0, "componentType": 5126, "count": 4, "type": "VEC3", "min": [0, 0, 0], "max": [1, 1, 0] }},
    {{ "bufferView": 1, "componentType": 5126, "count": 4, "type": "VEC3" }},
    {{ "bufferView": 2, "componentType": 5126, "count": 4, "type": "VEC2" }},
    {{ "bufferView": 3, "componentType": 5123, "count": 3, "type": "SCALAR" }},
    {{ "bufferView": 3, "byteOffset": 6, "componentType": 5123, "count": 3, "type": "SCALAR" }}
  ]
}}"#,
            textures = textures.join(", ")
        )
    }

    /// Wood: textured from files next to the model, with every factor and
    /// extension set. Glass: factors only, blended, double-sided, unlit.
    pub const MATERIALS: &str = r#"
    { "name": "Wood",
      "pbrMetallicRoughness": {
        "baseColorFactor": [0.5, 0, 1, 1],
        "baseColorTexture": { "index": 0,
          "extensions": { "KHR_texture_transform": { "scale": [2, 3], "offset": [0.5, 0.25] } } },
        "metallicFactor": 0.25, "roughnessFactor": 0.75 },
      "normalTexture": { "index": 1 },
      "emissiveFactor": [1, 0.5, 0],
      "extensions": { "KHR_materials_emissive_strength": { "emissiveStrength": 3 } },
      "alphaMode": "MASK", "alphaCutoff": 0.25 },
    { "name": "Glass",
      "pbrMetallicRoughness": { "baseColorFactor": [1, 1, 1, 0.5], "metallicFactor": 0, "roughnessFactor": 0.5 },
      "extensions": { "KHR_materials_unlit": {} },
      "alphaMode": "BLEND", "doubleSided": true }"#;

    /// The sibling-file images of [`MATERIALS`].
    pub const SIBLING_IMAGES: &str =
        r#"{ "uri": "textures/wood.png" }, { "uri": "textures/wood%20normal.png" }"#;

    /// A `.glb` of `json` (made for the GLB chunk) with `bin` as its chunk.
    pub fn glb(json: &str, mut bin: Vec<u8>) -> Vec<u8> {
        let mut json = json.as_bytes().to_vec();
        while !json.len().is_multiple_of(4) {
            json.push(b' ');
        }
        while !bin.len().is_multiple_of(4) {
            bin.push(0);
        }
        let mut out = Vec::new();
        out.extend(b"glTF");
        out.extend(2u32.to_le_bytes());
        out.extend(((12 + 8 + json.len() + 8 + bin.len()) as u32).to_le_bytes());
        out.extend((json.len() as u32).to_le_bytes());
        out.extend(b"JSON");
        out.extend(json);
        out.extend((bin.len() as u32).to_le_bytes());
        out.extend(b"BIN\0");
        out.extend(bin);
        out
    }

    /// A 1x1 RGB (no alpha) PNG.
    pub fn rgb_png(rgb: [u8; 3]) -> Vec<u8> {
        let mut out = Vec::new();
        let mut encoder = png::Encoder::new(&mut out, 1, 1);
        encoder.set_color(png::ColorType::Rgb);
        encoder.set_depth(png::BitDepth::Eight);
        encoder.write_header().unwrap().write_image_data(&rgb).unwrap();
        out
    }
}

#[test]
fn gltf_materials_map_factors_and_find_sibling_textures_loose_and_packed() {
    use reign_assets::{MaterialImages, MaterialShader, Mesh, MetallicChannels, SubMesh, Surface};
    let dir = TempDir::new("gltf-materials");
    let buffer = format!(
        "data:application/octet-stream;base64,{}",
        gltf_files::base64(&gltf_files::buffer())
    );
    let json = material_files::json(
        Some(&buffer),
        140,
        material_files::SIBLING_IMAGES,
        material_files::MATERIALS,
        0,
    );
    dir.write("models/crate.gltf", json.as_bytes());
    dir.write("models/textures/wood.png", &png(2, 2, 90));
    // RGB, without alpha: textures load whatever the PNG's colour type.
    dir.write("models/textures/wood normal.png", &material_files::rgb_png([128, 128, 255]));
    let db = AssetDb::loose(&dir.0).unwrap();
    let wood: Handle<Texture> = db.handle("models/textures/wood.png").unwrap();
    let normal: Handle<Texture> = db.handle("models/textures/wood normal.png").unwrap();
    assert_eq!(db.load(normal).unwrap().image.rgba, [128, 128, 255, 255]);
    let handle: Handle<Mesh> = db.handle("models/crate.gltf").unwrap();
    let mesh = db.load(handle).unwrap_or_else(|e| panic!("{e}"));

    let sub = |m: &str, start, count, material_index| SubMesh {
        material: m.into(),
        start,
        count,
        material_index,
    };
    assert_eq!(mesh.submeshes, [sub("Wood", 0, 3, Some(0)), sub("Glass", 3, 3, Some(1))]);
    assert_eq!(mesh.materials.len(), 2);
    assert!(mesh.images.is_empty());
    assert_eq!(mesh.material_images, [MaterialImages::default(); 2]);

    let w = mesh.submesh_material(&mesh.submeshes[0]).unwrap();
    assert_eq!(w.shader, MaterialShader::Lit);
    assert_eq!(w.surface, Surface::Opaque);
    // Linear 0.5 is sRGB 188.
    assert_eq!(w.base_color, [188, 0, 255, 255]);
    assert_eq!((w.base_map, w.normal_map), (wood, normal));
    assert_eq!((w.metallic, w.smoothness), (0.25, 0.25));
    assert_eq!((w.emission, w.emission_intensity), ([255, 188, 0], 3.0));
    assert_eq!(w.alpha_clip, 0.25);
    assert_eq!((w.tiling, w.offset), ([2.0, 3.0], [0.5, 0.25]));
    assert!(!w.double_sided);
    assert_eq!(w.dependencies(), [wood.guid, normal.guid]);
    assert!(mesh.base_image(0).is_none() && mesh.normal_image(0).is_none());
    // No metallic-roughness, occlusion or emissive texture: the defaults.
    assert!(w.metallic_map.is_none() && w.occlusion_map.is_none() && w.emission_map.is_none());
    assert_eq!((w.metallic_channels, w.occlusion_strength), (MetallicChannels::Urp, 1.0));

    let g = &mesh.materials[1];
    assert_eq!((g.shader, g.surface), (MaterialShader::Unlit, Surface::Transparent));
    assert_eq!(g.base_color, [255, 255, 255, 128]);
    assert!(g.base_map.is_none() && g.normal_map.is_none() && g.double_sided);
    assert_eq!((g.metallic, g.smoothness, g.alpha_clip), (0.0, 0.5, 0.0));
    assert_eq!((g.emission, g.emission_intensity), ([0, 0, 0], 1.0));
    assert_eq!((g.tiling, g.offset), ([1.0, 1.0], [0.0, 0.0]));

    // The pack finds the same textures.
    let blob: &'static [u8] = Box::leak(pack_dir(&dir.0).unwrap().into_boxed_slice());
    let packed = AssetDb::packed(blob).unwrap();
    assert_eq!(*packed.load(handle).unwrap(), *mesh);

    // Without the database the textures can't be looked up: the mesh
    // still loads, without them.
    let meta = db.meta(handle.guid).unwrap();
    let alone = <Mesh as reign_assets::Asset>::load(json.as_bytes(), &meta).unwrap();
    assert!(alone.materials[0].base_map.is_none() && alone.materials[0].normal_map.is_none());
    assert_eq!(alone.materials[0].base_color, w.base_color);
}

#[test]
fn glb_embedded_png_images_are_decoded_into_the_mesh_loose_and_packed() {
    use reign_assets::{MaterialImages, Mesh, RgbaImage};
    let dir = TempDir::new("glb-images");
    let embedded = png(2, 1, 77);
    let mut bin = gltf_files::buffer();
    bin.extend(&embedded);
    let rgb = format!(
        "data:image/png;base64,{}",
        gltf_files::base64(&material_files::rgb_png([1, 2, 3]))
    );
    let jpeg = format!("data:image/jpeg;base64,{}", gltf_files::base64(jpegs::TWO_TONE_JPEG));
    let images = format!(
        r#"{{ "bufferView": 4, "mimeType": "image/png" }}, {{ "uri": "{rgb}" }}, {{ "uri": "{jpeg}" }}"#
    );
    // Both materials use image 0 as their base colour; Wood's normal map is
    // the RGB data URI, Glass's the JPEG data URI.
    let materials = r#"
    { "name": "Wood", "pbrMetallicRoughness": { "baseColorTexture": { "index": 0 } },
      "normalTexture": { "index": 1 } },
    { "name": "Glass", "pbrMetallicRoughness": { "baseColorTexture": { "index": 0 } },
      "normalTexture": { "index": 2 } }"#;
    let json = material_files::json(None, bin.len(), &images, materials, embedded.len());
    dir.write("models/crate.glb", &material_files::glb(&json, bin));
    let db = AssetDb::loose(&dir.0).unwrap();
    let handle: Handle<Mesh> = db.handle("models/crate.glb").unwrap();
    let mesh = db.load(handle).unwrap_or_else(|e| panic!("{e}"));

    assert_eq!(mesh.submeshes.len(), 2);
    assert_eq!(mesh.submeshes[1].material_index, Some(1));
    // Each image is decoded once, however many materials use it.
    assert_eq!(mesh.images.len(), 3);
    assert_eq!(
        mesh.images[..2],
        [
            RgbaImage { rgba: vec![77; 8], width: 2, height: 1 },
            RgbaImage { rgba: vec![1, 2, 3, 255], width: 1, height: 1 },
        ]
    );
    assert_two_tone(&mesh.images[2]);
    assert_eq!(
        mesh.material_images,
        [
            MaterialImages { base_map: Some(0), normal_map: Some(1), ..MaterialImages::default() },
            MaterialImages { base_map: Some(0), normal_map: Some(2), ..MaterialImages::default() },
        ]
    );
    assert_eq!(mesh.base_image(1), Some(&mesh.images[0]));
    assert_eq!(mesh.normal_image(0), Some(&mesh.images[1]));
    assert_eq!(mesh.normal_image(1), Some(&mesh.images[2]));
    assert!(mesh.materials.iter().all(|m| m.base_map.is_none() && m.normal_map.is_none()));
    // glTF's defaults: white, fully metallic and rough.
    let m = &mesh.materials[0];
    assert_eq!((m.base_color, m.metallic, m.smoothness), ([255; 4], 1.0, 0.0));

    let blob: &'static [u8] = Box::leak(pack_dir(&dir.0).unwrap().into_boxed_slice());
    let packed = AssetDb::packed(blob).unwrap();
    assert_eq!(*packed.load(handle).unwrap(), *mesh);
    // Everything is inside the .glb, so the database isn't needed.
    let bytes = db.bytes(handle.guid).unwrap();
    let alone = <Mesh as reign_assets::Asset>::load(&bytes, &db.meta(handle.guid).unwrap());
    assert_eq!(alone.unwrap(), *mesh);
}

/// Metal: separate metallic-roughness, occlusion and emissive textures
/// (images 0, 1 and 2) with factors. Ore: one ORM image (0) for both
/// metallic-roughness and occlusion, and an emissive texture without an
/// `emissiveFactor`, so black.
const LIT_MAPS: &str = r#"
    { "name": "Metal",
      "pbrMetallicRoughness": {
        "metallicFactor": 0.5, "roughnessFactor": 0.25,
        "metallicRoughnessTexture": { "index": 0 } },
      "occlusionTexture": { "index": 1, "strength": 0.5 },
      "emissiveTexture": { "index": 2 },
      "emissiveFactor": [1, 1, 1] },
    { "name": "Ore",
      "pbrMetallicRoughness": { "metallicRoughnessTexture": { "index": 0 } },
      "occlusionTexture": { "index": 0 },
      "emissiveTexture": { "index": 2 } }"#;

#[test]
fn gltf_metallic_roughness_occlusion_and_emissive_textures_from_sibling_files() {
    use reign_assets::{MaterialImages, Mesh, MetallicChannels};
    let dir = TempDir::new("gltf-lit-maps");
    let buffer = format!(
        "data:application/octet-stream;base64,{}",
        gltf_files::base64(&gltf_files::buffer())
    );
    let images = r#"{ "uri": "textures/orm.png" }, { "uri": "textures/ao.png" },
        { "uri": "textures/glow.png" }"#;
    let json = material_files::json(Some(&buffer), 140, images, LIT_MAPS, 0);
    dir.write("models/ore.gltf", json.as_bytes());
    dir.write("models/textures/orm.png", &material_files::rgb_png([255, 128, 64]));
    dir.write("models/textures/ao.png", &material_files::rgb_png([100, 100, 100]));
    dir.write("models/textures/glow.png", &material_files::rgb_png([0, 255, 0]));
    let db = AssetDb::loose(&dir.0).unwrap();
    let orm: Handle<Texture> = db.handle("models/textures/orm.png").unwrap();
    let ao: Handle<Texture> = db.handle("models/textures/ao.png").unwrap();
    let glow: Handle<Texture> = db.handle("models/textures/glow.png").unwrap();
    let handle: Handle<Mesh> = db.handle("models/ore.gltf").unwrap();
    let mesh = db.load(handle).unwrap_or_else(|e| panic!("{e}"));

    assert!(mesh.images.is_empty());
    assert_eq!(mesh.material_images, [MaterialImages::default(); 2]);
    let metal = &mesh.materials[0];
    assert_eq!((metal.metallic_map, metal.occlusion_map, metal.emission_map), (orm, ao, glow));
    assert_eq!(metal.metallic_channels, MetallicChannels::Gltf);
    // The factors stay: roughness is (1 - smoothness) × G = 0.25 × G.
    assert_eq!((metal.metallic, metal.smoothness), (0.5, 0.75));
    assert_eq!(metal.occlusion_strength, 0.5);
    assert_eq!((metal.emission, metal.emission_intensity), ([255; 3], 1.0));
    assert_eq!(metal.dependencies(), [orm.guid, ao.guid, glow.guid]);
    assert!(mesh.metallic_image(0).is_none() && mesh.occlusion_image(0).is_none());

    // ORM: one texture is both maps. No emissiveFactor: black, per spec.
    let ore = &mesh.materials[1];
    assert_eq!((ore.metallic_map, ore.occlusion_map, ore.emission_map), (orm, orm, glow));
    assert_eq!((ore.metallic, ore.smoothness, ore.occlusion_strength), (1.0, 0.0, 1.0));
    assert_eq!(ore.emission, [0; 3]);
    assert_eq!(ore.dependencies(), [orm.guid, orm.guid, glow.guid]);

    let blob: &'static [u8] = Box::leak(pack_dir(&dir.0).unwrap().into_boxed_slice());
    let packed = AssetDb::packed(blob).unwrap();
    assert_eq!(*packed.load(handle).unwrap(), *mesh);
    // Without the database the maps are skipped, but the channels and
    // factors are still the glTF's.
    let meta = db.meta(handle.guid).unwrap();
    let alone = <Mesh as reign_assets::Asset>::load(json.as_bytes(), &meta).unwrap();
    let a = &alone.materials[0];
    assert!(a.metallic_map.is_none() && a.occlusion_map.is_none() && a.emission_map.is_none());
    assert_eq!((a.metallic_channels, a.smoothness), (MetallicChannels::Gltf, 0.75));
}

#[test]
fn glb_metallic_roughness_occlusion_and_emissive_images_are_embedded() {
    use reign_assets::{MaterialImages, Mesh, MetallicChannels, RgbaImage};
    let dir = TempDir::new("glb-lit-maps");
    // The ORM image in the binary chunk, the others as data URIs.
    let orm = material_files::rgb_png([255, 128, 64]);
    let mut bin = gltf_files::buffer();
    bin.extend(&orm);
    let uri = |rgb| {
        format!("data:image/png;base64,{}", gltf_files::base64(&material_files::rgb_png(rgb)))
    };
    let images = format!(
        r#"{{ "bufferView": 4, "mimeType": "image/png" }}, {{ "uri": "{}" }}, {{ "uri": "{}" }}"#,
        uri([100, 100, 100]),
        uri([0, 255, 0])
    );
    let json = material_files::json(None, bin.len(), &images, LIT_MAPS, orm.len());
    dir.write("models/ore.glb", &material_files::glb(&json, bin));
    let db = AssetDb::loose(&dir.0).unwrap();
    let handle: Handle<Mesh> = db.handle("models/ore.glb").unwrap();
    let mesh = db.load(handle).unwrap_or_else(|e| panic!("{e}"));

    let rgb = |c: [u8; 3]| RgbaImage { rgba: vec![c[0], c[1], c[2], 255], width: 1, height: 1 };
    assert_eq!(mesh.images, [rgb([255, 128, 64]), rgb([100, 100, 100]), rgb([0, 255, 0])]);
    let maps = |metallic, occlusion, emission| MaterialImages {
        metallic_map: Some(metallic),
        occlusion_map: Some(occlusion),
        emission_map: Some(emission),
        ..MaterialImages::default()
    };
    assert_eq!(mesh.material_images, [maps(0, 1, 2), maps(0, 0, 2)]);
    assert_eq!(mesh.metallic_image(0), Some(&mesh.images[0]));
    assert_eq!(mesh.occlusion_image(0), Some(&mesh.images[1]));
    assert_eq!(mesh.occlusion_image(1), Some(&mesh.images[0]));
    assert_eq!(mesh.emission_image(1), Some(&mesh.images[2]));
    assert_eq!((mesh.base_image(0), mesh.normal_image(0)), (None, None));
    assert_eq!(mesh.emission_image(2), None);
    for m in &mesh.materials {
        assert!(m.dependencies().is_empty(), "{m:?}");
        assert_eq!(m.metallic_channels, MetallicChannels::Gltf);
    }
    assert_eq!(mesh.materials[0].occlusion_strength, 0.5);

    let bytes = db.bytes(handle.guid).unwrap();
    let alone = <Mesh as reign_assets::Asset>::load(&bytes, &db.meta(handle.guid).unwrap());
    assert_eq!(alone.unwrap(), *mesh);
}

#[test]
fn a_gltf_reloads_when_its_texture_comes_or_goes_but_not_when_it_is_edited() {
    use reign_assets::Mesh;
    let dir = TempDir::new("gltf-texture-reload");
    let buffer = format!(
        "data:application/octet-stream;base64,{}",
        gltf_files::base64(&gltf_files::buffer())
    );
    let json = material_files::json(
        Some(&buffer),
        140,
        material_files::SIBLING_IMAGES,
        material_files::MATERIALS,
        0,
    );
    dir.write("crate.gltf", json.as_bytes());
    dir.write("textures/wood.png", &png(1, 1, 10));
    let db = AssetDb::loose(&dir.0).unwrap();
    let mesh: Handle<Mesh> = db.handle("crate.gltf").unwrap();
    let wood: Handle<Texture> = db.handle("textures/wood.png").unwrap();
    // The normal map is missing: skipped, but the mesh loads.
    let loaded = db.load(mesh).unwrap();
    assert_eq!(loaded.materials[0].base_map, wood);
    assert!(loaded.materials[0].normal_map.is_none());

    // New pixels reload the texture; the mesh's handle is still good.
    db.write(wood.guid, &png(1, 1, 20)).unwrap();
    let changed: Vec<String> = db.apply_changes().into_iter().map(|c| c.path).collect();
    assert_eq!(changed, ["textures/wood.png"]);
    assert_eq!(db.version(mesh.guid), 0);
    assert_eq!(db.load(wood).unwrap().image.rgba, [20; 4]);

    // The missing normal map turning up reloads the mesh, which finds it.
    let normal = db.create("textures/wood normal.png", &png(1, 1, 30)).unwrap();
    let changed: Vec<String> = db.apply_changes().into_iter().map(|c| c.path).collect();
    assert_eq!(changed, ["textures/wood normal.png", "crate.gltf"]);
    assert_eq!(db.load(mesh).unwrap().materials[0].normal_map.guid, normal);

    // Renaming the base map away reloads the mesh, which loses it.
    db.rename(wood.guid, "textures/oak.png").unwrap();
    let changed: Vec<String> = db.apply_changes().into_iter().map(|c| c.path).collect();
    assert_eq!(changed, ["crate.gltf"]);
    assert!(db.load(mesh).unwrap().materials[0].base_map.is_none());
    assert_eq!(db.version(mesh.guid), 2);
}

#[test]
fn obj_files_get_the_materials_of_their_mtl_libraries() {
    use reign_assets::{Mesh, Surface};
    let dir = TempDir::new("obj-mtl");
    let obj = "\
mtllib crate.mtl
v 0 0 0
v 1 0 0
v 1 1 0
vt 0 0
usemtl Wood
f 1/1 2/1 3/1
usemtl Missing
f 1/1 3/1 2/1
";
    dir.write("models/crate.obj", obj.as_bytes());
    dir.write(
        "models/crate.mtl",
        b"# two materials\n\
newmtl Unused\nPm 1\nPr 0.25\nNs 1000\n\
newmtl Wood\nKd 1 0.5 0\nd 0.5\nNs 250\nKe 0 0 1\n\
map_Kd -bm 1 -o 0 0 0 tex/wood grain.png\nnorm tex/gone.png\n\
map_Ke tex/glow.png\nmap_Pm tex/metal.png\nmap_Pr tex/rough.png\n",
    );
    dir.write("models/tex/wood grain.png", &png(1, 1, 5));
    dir.write("models/tex/glow.png", &png(1, 1, 6));
    dir.write("models/tex/metal.png", &png(1, 1, 7));
    dir.write("models/tex/rough.png", &png(1, 1, 8));
    let db = AssetDb::loose(&dir.0).unwrap();
    let grain: Handle<Texture> = db.handle("models/tex/wood grain.png").unwrap();
    let handle: Handle<Mesh> = db.handle("models/crate.obj").unwrap();
    let mesh = db.load(handle).unwrap();

    assert_eq!(mesh.materials.len(), 2);
    let indices: Vec<Option<usize>> = mesh.submeshes.iter().map(|s| s.material_index).collect();
    assert_eq!(indices, [Some(1), None]);
    let unused = &mesh.materials[0];
    assert_eq!((unused.metallic, unused.smoothness), (1.0, 0.75));
    let wood = mesh.submesh_material(&mesh.submeshes[0]).unwrap();
    assert_eq!(wood.base_color, [255, 128, 0, 128]);
    assert_eq!(wood.surface, Surface::Transparent);
    assert_eq!((wood.smoothness, wood.emission), (0.5, [0, 0, 255]));
    assert_eq!(wood.base_map, grain);
    assert!(wood.normal_map.is_none());
    let glow: Handle<Texture> = db.handle("models/tex/glow.png").unwrap();
    let metal: Handle<Texture> = db.handle("models/tex/metal.png").unwrap();
    assert_eq!((wood.emission_map, wood.metallic_map), (glow, metal));
    assert_eq!(wood.metallic_channels, reign_assets::MetallicChannels::Urp);
    // map_Pr has no slot.
    assert!(wood.occlusion_map.is_none());
    assert_eq!(wood.dependencies(), [grain.guid, metal.guid, glow.guid]);
    assert!(unused.emission_map.is_none() && unused.metallic_map.is_none());
    assert!(mesh.images.is_empty());

    let blob: &'static [u8] = Box::leak(pack_dir(&dir.0).unwrap().into_boxed_slice());
    let packed = AssetDb::packed(blob).unwrap();
    assert_eq!(*packed.load(handle).unwrap(), *mesh);
    // Mesh::from_obj reads no .mtl.
    assert!(Mesh::from_obj(obj).unwrap().materials.is_empty());

    // Editing the .mtl reloads the mesh.
    let mtl = db.guid("models/crate.mtl").unwrap();
    db.write(mtl, b"newmtl Wood\nKd 0 0 0\n").unwrap();
    let changed: Vec<String> = db.apply_changes().into_iter().map(|c| c.path).collect();
    assert_eq!(changed, ["models/crate.mtl", "models/crate.obj"]);
    let mesh = db.load(handle).unwrap();
    assert_eq!(mesh.materials[0].base_color, [0, 0, 0, 255]);
    assert_eq!(mesh.submeshes[0].material_index, Some(0));
}

#[test]
fn jpegs_load_as_textures_loose_and_packed() {
    let dir = TempDir::new("jpeg-textures");
    dir.write("art/sky.jpg", jpegs::TWO_TONE_JPEG);
    dir.write("art/Fog.JPEG", jpegs::GREY_JPEG);
    // Made by a Reign that didn't know JPEG: a plain data asset.
    dir.write("art/old.jpg", jpegs::TWO_TONE_JPEG);
    let old_guid = Guid(0x0123);
    dir.write(
        "art/old.jpg.meta",
        Meta { guid: old_guid, importer: Importer::Data }.to_ron().as_bytes(),
    );
    // Not a JPEG inside, whatever its name says.
    dir.write("art/fake.jpg", b"GIF89a");
    let db = AssetDb::loose(&dir.0).unwrap();
    for path in ["art/sky.jpg", "art/Fog.JPEG", "art/old.jpg", "art/fake.jpg"] {
        assert_eq!(db.kind(db.guid(path).unwrap()), Some(AssetKind::Texture), "{path}");
    }
    // The old meta keeps its GUID and is rewritten as a texture's.
    assert_eq!(db.guid("art/old.jpg"), Some(old_guid));
    let text = std::fs::read_to_string(dir.0.join("art/old.jpg.meta")).unwrap();
    assert!(
        Meta::from_ron(&text).unwrap().importer == Importer::Texture(Default::default()),
        "{text}"
    );

    let sky: Handle<Texture> = db.handle("art/sky.jpg").unwrap();
    let texture = db.load(sky).unwrap();
    assert_two_tone(&texture.image);
    assert_eq!(texture.density, 1);
    let fog = db.load(db.handle::<Texture>("art/Fog.JPEG").unwrap()).unwrap();
    assert_eq!((fog.image.width, fog.image.height), (8, 8));
    assert!(fog.image.rgba.chunks(4).all(|p| p[0].abs_diff(150) <= 8 && p[3] == 255));
    let err = db.load(db.handle::<Texture>("art/fake.jpg").unwrap()).unwrap_err().0;
    assert!(err.contains("not a PNG or JPEG"), "{err}");
    // Import settings apply as to a PNG.
    let mut meta = db.meta(sky.guid).unwrap();
    meta.importer =
        Importer::Texture(reign_assets::TextureSettings { density: 2, ..Default::default() });
    db.write_meta(sky.guid, &meta).unwrap();
    assert_eq!(db.load(sky).unwrap().density, 2);

    // Packing carries the bytes as they are; the pack decodes the same.
    let blob: &'static [u8] = Box::leak(pack_dir(&dir.0).unwrap().into_boxed_slice());
    let packed = AssetDb::packed(blob).unwrap();
    assert_eq!(*packed.load(sky).unwrap(), *db.load(sky).unwrap());
    assert_eq!(packed.bytes(sky.guid).unwrap(), jpegs::TWO_TONE_JPEG);
}

#[test]
fn glb_embedded_jpegs_are_decoded_and_broken_ones_skipped() {
    use reign_assets::{MaterialImages, Mesh};
    let dir = TempDir::new("glb-jpeg");
    let mut bin = gltf_files::buffer();
    bin.extend(jpegs::TWO_TONE_JPEG);
    // A JPEG start with nothing after it: skipped with a warning.
    let broken =
        format!("data:image/jpeg;base64,{}", gltf_files::base64(&[0xFF, 0xD8, 0xFF, 0xE0]));
    let images =
        format!(r#"{{ "bufferView": 4, "mimeType": "image/jpeg" }}, {{ "uri": "{broken}" }}"#);
    let materials = r#"
    { "name": "Wood", "pbrMetallicRoughness": { "baseColorTexture": { "index": 0 } } },
    { "name": "Rust", "pbrMetallicRoughness": { "baseColorTexture": { "index": 1 } } }"#;
    let json =
        material_files::json(None, bin.len(), &images, materials, jpegs::TWO_TONE_JPEG.len());
    dir.write("models/crate.glb", &material_files::glb(&json, bin));
    let db = AssetDb::loose(&dir.0).unwrap();
    let handle: Handle<Mesh> = db.handle("models/crate.glb").unwrap();
    let mesh = db.load(handle).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(mesh.images.len(), 1);
    assert_two_tone(&mesh.images[0]);
    assert_eq!(
        mesh.material_images,
        [
            MaterialImages { base_map: Some(0), ..MaterialImages::default() },
            MaterialImages::default(),
        ]
    );
    assert!(mesh.materials.iter().all(|m| m.base_map.is_none()));
    let blob: &'static [u8] = Box::leak(pack_dir(&dir.0).unwrap().into_boxed_slice());
    assert_eq!(*AssetDb::packed(blob).unwrap().load(handle).unwrap(), *mesh);
}

#[test]
fn sibling_jpegs_are_texture_handles_for_gltf_and_mtl() {
    use reign_assets::Mesh;
    let dir = TempDir::new("sibling-jpeg");
    let buffer = format!(
        "data:application/octet-stream;base64,{}",
        gltf_files::base64(&gltf_files::buffer())
    );
    let images = r#"{ "uri": "textures/wood.jpg" }, { "uri": "textures/Wood%20Normal.JPEG" }"#;
    let json = material_files::json(Some(&buffer), 140, images, material_files::MATERIALS, 0);
    dir.write("models/crate.gltf", json.as_bytes());
    dir.write("models/textures/wood.jpg", jpegs::TWO_TONE_JPEG);
    dir.write("models/textures/Wood Normal.JPEG", jpegs::GREY_JPEG);
    dir.write(
        "models/tri.obj",
        b"mtllib tri.mtl\nv 0 0 0\nv 1 0 0\nv 0 1 0\nusemtl Paint\nf 1 2 3\n",
    );
    dir.write("models/tri.mtl", b"newmtl Paint\nmap_Kd textures/wood.jpg\n");
    let db = AssetDb::loose(&dir.0).unwrap();
    let wood: Handle<Texture> = db.handle("models/textures/wood.jpg").unwrap();
    let normal: Handle<Texture> = db.handle("models/textures/Wood Normal.JPEG").unwrap();

    let gltf = db.load(db.handle::<Mesh>("models/crate.gltf").unwrap()).unwrap();
    assert!(gltf.images.is_empty());
    assert_eq!((gltf.materials[0].base_map, gltf.materials[0].normal_map), (wood, normal));
    let obj = db.load(db.handle::<Mesh>("models/tri.obj").unwrap()).unwrap();
    assert_eq!(obj.materials.len(), 1);
    assert_eq!(obj.materials[0].base_map, wood);
    assert_two_tone(&db.load(wood).unwrap().image);
    assert!(db.missing_references().is_empty());
}
