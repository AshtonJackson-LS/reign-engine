//! BC7-compressed copies of the textures 3D materials use, made once and
//! kept on disk, so a scene opens without decoding, shrinking and
//! compressing its textures again.
//!
//! A copy is named by a hash of the texture file, its import settings and
//! whether it's colour or data, so editing any of those makes a new one.
//! They live in the project's `target/reign-cache/textures` folder
//! (ignored by version control and emptied by `cargo clean`); an exported
//! game, with no project folder, compresses as it loads instead.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, OnceLock};

use reign::assets::bc7::Bc7Image;
use reign::assets::{Asset, AssetDb, Guid, Handle, Importer, Texture};

/// A texture and whether it's colour (sRGB) rather than data.
pub type Key = (Guid, bool);

/// Made ahead (by [`prepare`]) and not yet uploaded: by texture, with the
/// asset's version it was made from. `None`: it can't be compressed.
type Ready = HashMap<Key, (u32, Option<Arc<Bc7Image>>)>;

fn ready() -> &'static Mutex<Ready> {
    static READY: OnceLock<Mutex<Ready>> = OnceLock::new();
    READY.get_or_init(Mutex::default)
}

/// Whether the texture asks to be compressed on models (its import
/// setting, on by default).
pub fn wants_compression(db: &AssetDb, guid: Guid) -> bool {
    match db.meta(guid).map(|m| m.importer) {
        Some(Importer::Texture(settings)) => settings.compress,
        _ => false,
    }
}

/// The compressed texture: made ahead by [`prepare`], or made now.
/// `None` if it can't be (it doesn't load, or its sides aren't
/// multiples of 4).
pub fn get(db: &AssetDb, handle: Handle<Texture>, srgb: bool) -> Option<Arc<Bc7Image>> {
    let key = (handle.guid, srgb);
    let version = db.version(handle.guid);
    let made = ready().lock().unwrap_or_else(|e| e.into_inner()).remove(&key);
    match made {
        Some((v, image)) if v == version => image,
        _ => make(db, handle, srgb).map(Arc::new),
    }
}

/// Makes the compressed textures for `wanted` on several threads at once,
/// for [`get`] to hand over. Ones already waiting are skipped.
pub fn prepare(db: &AssetDb, wanted: &[(Handle<Texture>, bool)]) {
    let mut todo: Vec<(Handle<Texture>, bool)> = {
        let ready = ready().lock().unwrap_or_else(|e| e.into_inner());
        wanted
            .iter()
            .copied()
            .filter(|(h, srgb)| {
                !h.is_none()
                    && ready.get(&(h.guid, *srgb)).is_none_or(|(v, _)| *v != db.version(h.guid))
            })
            .collect()
    };
    todo.sort_by_key(|(h, srgb)| (h.guid, *srgb));
    todo.dedup_by_key(|(h, srgb)| (h.guid, *srgb));
    let threads = std::thread::available_parallelism().map_or(4, |n| n.get()).min(todo.len());
    let next = std::sync::atomic::AtomicUsize::new(0);
    let work = || {
        loop {
            let i = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let Some(&(handle, srgb)) = todo.get(i) else { break };
            let version = db.version(handle.guid);
            let image = make(db, handle, srgb).map(Arc::new);
            ready()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert((handle.guid, srgb), (version, image));
        }
    };
    std::thread::scope(|s| {
        for _ in 1..threads {
            s.spawn(work);
        }
        work();
    });
}

/// Reads the compressed texture from the cache, or decodes, shrinks and
/// compresses it and saves it there.
fn make(db: &AssetDb, handle: Handle<Texture>, srgb: bool) -> Option<Bc7Image> {
    let guid = handle.guid;
    let meta = db.meta(guid)?;
    let bytes = db.bytes(guid).ok()?;
    let file = cache_dir(db).map(|dir| {
        let settings = match &meta.importer {
            Importer::Texture(s) => u64::from(s.max_size),
            _ => 0,
        };
        let key = fnv(&bytes) ^ settings.rotate_left(48) ^ u64::from(srgb);
        dir.join(format!("{key:016x}.bc7"))
    });
    if let Some(cached) = file.as_ref().and_then(|f| std::fs::read(f).ok()) {
        match Bc7Image::from_bytes(&cached) {
            Some(image) if image.srgb == srgb => return Some(image),
            _ => log::warn!("texture cache: {} is damaged; making it again", guid),
        }
    }
    // Decoded straight from the file, not through the database, so the
    // full RGBA image isn't kept once compressed.
    let texture = match Texture::load(&bytes, &meta) {
        Ok(t) => t,
        Err(e) => {
            log::warn!("texture {guid}: {e}");
            return None;
        }
    };
    let image = Bc7Image::compress(&texture.image, srgb)?;
    if let Some(file) = file {
        save(&file, &image.to_bytes());
    }
    Some(image)
}

/// The project's cache folder for compressed textures; `None` for a
/// packed (exported) game.
fn cache_dir(db: &AssetDb) -> Option<PathBuf> {
    let assets = db.root()?;
    Some(assets.parent()?.join("target").join("reign-cache").join("textures"))
}

/// Writes `bytes` to `file` through a temporary file, so a crash or two
/// writers never leave half a file behind.
fn save(file: &std::path::Path, bytes: &[u8]) {
    let Some(dir) = file.parent() else { return };
    let temp = file.with_extension(format!("{}.tmp", std::process::id()));
    let written = std::fs::create_dir_all(dir)
        .and_then(|()| std::fs::write(&temp, bytes))
        .and_then(|()| std::fs::rename(&temp, file));
    if let Err(e) = written {
        let _ = std::fs::remove_file(&temp);
        log::debug!("texture cache: couldn't save {}: {e}", file.display());
    }
}

/// 64-bit FNV-1a: stable between runs and builds, unlike the standard
/// library's hasher.
fn fnv(bytes: &[u8]) -> u64 {
    bytes
        .iter()
        .fold(0xcbf2_9ce4_8422_2325, |h, &b| (h ^ u64::from(b)).wrapping_mul(0x100_0000_01b3))
}
