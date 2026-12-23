//! Scene edits from the command line: `--spawn`, `--set` and `--remove`,
//! so tools and AI agents can change a scene without hand-writing ids.
//!
//! ```text
//! --spawn Coin
//! --set Coin.position=(120, 40)
//! --set Coin.SpriteRenderer.sprite=sprites/coin.png
//! --set Player.Rigidbody.gravity_scale=2
//! --set "Main Camera.Camera.follow=Player"
//! --remove Enemy.Rigidbody
//! --remove Enemy
//! ```
//!
//! A target is an object's name, then a component's registered name and a
//! path of fields (list items by number), all joined by dots. An object can
//! also be named by its index (`#3`) when two share a name. Setting a field
//! of a component the object doesn't have adds that component first;
//! `Obj.Component=()` just adds it. The object's own `name`, `tag`,
//! `active`, `parent` and its `Transform` fields (`position`, `z`,
//! `flip_x`, `flip_y`, `rotation`, `scale`) are set the same way.
//!
//! Values are written as in a scene file, with some leeway: numbers needn't
//! be quoted, a vector is `(x, y)`, a colour `(r, g, b)` / `(r, g, b, a)` or
//! `#rrggbb`, an asset is its path under `assets/` (or `None`), an enum its
//! variant's name, a layer its name from Project Settings, and a struct
//! either `(a, b)` in field order or `(name: value, ...)`.
//!
//! Every change goes through the same reflection as the Inspector, so a
//! value is checked against its field's type before anything is written.

use std::collections::BTreeMap;

use reign::assets::{AssetDb, Guid};
use reign::core::{Fx, FxVec2};
use reign::scene::{ComponentRegistry, FieldHint, Mut, ObjectId, Reflect, Rgba8, Scene};

/// One edit, in the order given on the command line.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Edit {
    /// A new object at the top level, at the origin.
    Spawn(String),
    /// `TARGET=VALUE`.
    Set { target: String, value: String },
    /// An object (and everything under it) or one of its components.
    Remove(String),
}

impl Edit {
    /// `--set`'s argument, split at its first `=`.
    pub fn set(arg: &str) -> Result<Edit, String> {
        let (target, value) =
            arg.split_once('=').ok_or_else(|| format!("--set needs TARGET=VALUE, not {arg:?}"))?;
        Ok(Edit::Set { target: target.trim().to_owned(), value: value.trim().to_owned() })
    }
}

/// What edits can look things up in.
pub struct Context<'a> {
    pub registry: &'a ComponentRegistry,
    pub db: Option<&'a AssetDb>,
    /// Collision layers' names, from Project Settings.
    pub layers: &'a BTreeMap<u8, String>,
}

/// Applies one edit to `scene`, returning what it did in words. An edit
/// that fails leaves the scene as it was.
pub fn apply(scene: &mut Scene, edit: &Edit, cx: &Context) -> Result<String, String> {
    let mut draft = scene.clone();
    let said = apply_to(&mut draft, edit, cx)?;
    *scene = draft;
    Ok(said)
}

fn apply_to(scene: &mut Scene, edit: &Edit, cx: &Context) -> Result<String, String> {
    match edit {
        Edit::Spawn(name) => {
            let name = name.trim();
            if name.is_empty() {
                return Err("--spawn needs a name".into());
            }
            if name.contains('.') {
                return Err(format!("{name:?}: names made here can't have dots in them"));
            }
            if scene.ids().any(|id| scene.name(id) == Some(name)) {
                return Err(format!("there's already an object called {name:?}"));
            }
            let id = scene.spawn(name);
            Ok(format!("spawned {name:?} as #{}", id.index))
        }
        Edit::Remove(target) => {
            let (id, rest) = find_object(scene, target)?;
            let name = scene.name(id).unwrap_or_default().to_owned();
            match rest.as_slice() {
                [] => {
                    scene.despawn(id);
                    Ok(format!("removed {name:?} and everything under it"))
                }
                [component] if scene.remove_component(id, component) => {
                    Ok(format!("removed {name:?}'s {component}"))
                }
                [component] => Err(format!("{name:?} has no {component} to remove")),
                _ => Err(format!("{target:?}: remove an object or one of its components")),
            }
        }
        Edit::Set { target, value } => set(scene, target, value, cx),
    }
}

/// Fields of the object itself rather than of a component.
const OBJECT_FIELDS: [&str; 4] = ["name", "tag", "active", "parent"];
/// [`reign::scene::Transform`]'s fields.
const TRANSFORM_FIELDS: [&str; 6] = ["position", "z", "flip_x", "flip_y", "rotation", "scale"];

fn set(scene: &mut Scene, target: &str, value: &str, cx: &Context) -> Result<String, String> {
    let (id, rest) = find_object(scene, target)?;
    let object = scene.name(id).unwrap_or_default().to_owned();
    let Some((first, path)) = rest.split_first() else {
        return Err(format!(
            "{target:?}: say what to set on {object:?}, such as {object}.position or \
             {object}.SpriteRenderer"
        ));
    };
    let done = |what: String| Ok(format!("set {object:?}'s {what} to {value}"));
    if OBJECT_FIELDS.contains(first) {
        if !path.is_empty() {
            return Err(format!("{target:?}: {first} has no fields"));
        }
        return match *first {
            "name" => {
                let name = unquote(value);
                if name.is_empty() || name.contains('.') {
                    return Err(format!("{name:?}: a name must be non-empty, without dots"));
                }
                scene.object_mut(id).expect("found").name = name;
                done("name".into())
            }
            "tag" => {
                scene.object_mut(id).expect("found").tag = unquote(value);
                done("tag".into())
            }
            "active" => {
                scene.object_mut(id).expect("found").active = parse_bool(value)?;
                done("active".into())
            }
            _ => {
                let parent = match unquote(value).as_str() {
                    "" | "None" => None,
                    name => Some(find_object(scene, name)?.0),
                };
                if !scene.set_parent(id, parent, None) {
                    return Err(format!("{object:?} can't go under {value}: it's above it"));
                }
                done("parent".into())
            }
        };
    }
    let objects = object_names(scene);
    if *first == "Transform" || TRANSFORM_FIELDS.contains(first) {
        let path = if *first == "Transform" { path } else { &rest[..] };
        let transform = scene.transform_mut(id).expect("found");
        let (field, hint) = at_path(transform, path, FieldHint::None)?;
        set_value(field, hint, value, cx, &objects)?;
        return done(path.join("."));
    }
    if !cx.registry.contains(first) {
        let mut known: Vec<&str> = cx.registry.names().collect();
        known.sort_unstable();
        return Err(format!(
            "no component or object field {first:?}: try one of {}, or {}",
            OBJECT_FIELDS.iter().chain(&TRANSFORM_FIELDS).copied().collect::<Vec<_>>().join(", "),
            known.join(", ")
        ));
    }
    let added = !scene.has_component(id, first);
    if added {
        cx.registry.insert_default(scene, id, first);
    }
    let component = scene.component_mut(id, first).expect("just added");
    if path.is_empty() && matches!(value, "" | "()") {
        return Ok(if added {
            format!("added a {first} to {object:?}")
        } else {
            format!("{object:?} already has a {first}")
        });
    }
    let (field, hint) = at_path(component, path, FieldHint::None)?;
    set_value(field, hint, value, cx, &objects)?;
    let what =
        if path.is_empty() { (*first).to_owned() } else { format!("{first}.{}", path.join(".")) };
    let mut said = format!("set {object:?}'s {what} to {value}");
    if added {
        said.push_str(&format!(" (added the {first})"));
    }
    Ok(said)
}

/// Every object's name and id, for fields that point at objects.
fn object_names(scene: &Scene) -> Vec<(String, ObjectId)> {
    scene.walk().into_iter().map(|id| (scene.name(id).unwrap_or_default().to_owned(), id)).collect()
}

/// The object a target starts with, and the rest of its path. The longest
/// name that matches wins, so names may have dots in them; `#3` is the
/// object at index 3.
fn find_object<'t>(scene: &Scene, target: &'t str) -> Result<(ObjectId, Vec<&'t str>), String> {
    let target = target.trim();
    if let Some(index) = target.strip_prefix('#') {
        let (number, rest) = index.split_once('.').unwrap_or((index, ""));
        let index: u32 = number.parse().map_err(|_| format!("{target:?}: # needs a number"))?;
        let id = scene
            .ids()
            .find(|id| id.index == index)
            .ok_or_else(|| format!("no object #{index}"))?;
        return Ok((id, split_path(rest)));
    }
    let mut ends: Vec<usize> = target.match_indices('.').map(|(i, _)| i).collect();
    ends.push(target.len());
    for &end in ends.iter().rev() {
        let name = &target[..end];
        let found: Vec<ObjectId> =
            scene.walk().into_iter().filter(|&id| scene.name(id) == Some(name)).collect();
        match found.as_slice() {
            [] => continue,
            [id] => return Ok((*id, split_path(target.get(end + 1..).unwrap_or("")))),
            many => {
                let which: Vec<String> = many.iter().map(|id| format!("#{}", id.index)).collect();
                return Err(format!(
                    "{} objects are called {name:?}: name one by index ({})",
                    many.len(),
                    which.join(", ")
                ));
            }
        }
    }
    let name = target.split('.').next().unwrap_or(target);
    Err(format!("no object called {name:?}"))
}

/// The object `target` starts with, if there is just one.
pub fn object_of(scene: &Scene, target: &str) -> Option<ObjectId> {
    find_object(scene, target).ok().map(|(id, _)| id)
}

fn split_path(rest: &str) -> Vec<&str> {
    rest.split('.').map(str::trim).filter(|s| !s.is_empty()).collect()
}

/// The value at `path` inside `value`, and how its field is shown. An
/// `Option` on the way is looked through (made `Some` if it was `None`).
fn at_path<'r>(
    value: &'r mut dyn Reflect,
    path: &[&str],
    hint: FieldHint,
) -> Result<(&'r mut dyn Reflect, FieldHint), String> {
    let Some((&segment, rest)) = path.split_first() else { return Ok((value, hint)) };
    match value.reflect_mut() {
        Mut::Option(o) => {
            o.set_some_default();
            at_path(o.get_mut().expect("just made Some"), path, hint)
        }
        Mut::Struct(s) => {
            let names: Vec<&str> = s.fields().iter().map(|f| f.name).collect();
            let (info, field) = s.field_by_name(segment).ok_or_else(|| {
                format!("there's no field {segment:?}: the fields are {}", names.join(", "))
            })?;
            if info.read_only {
                return Err(format!("{segment} is read-only: the game sets it"));
            }
            at_path(field, rest, info.hint)
        }
        Mut::FxVec2(v) => match segment {
            "x" => at_path(&mut v.x, rest, hint),
            "y" => at_path(&mut v.y, rest, hint),
            _ => Err(format!("a vector has x and y, not {segment:?}")),
        },
        Mut::Color(c) => match segment {
            "r" => at_path(&mut c.r, rest, hint),
            "g" => at_path(&mut c.g, rest, hint),
            "b" => at_path(&mut c.b, rest, hint),
            "a" => at_path(&mut c.a, rest, hint),
            _ => Err(format!("a colour has r, g, b and a, not {segment:?}")),
        },
        Mut::List(list) => {
            let len = list.len();
            let index: usize = segment
                .parse()
                .map_err(|_| format!("{segment:?}: pick a list's item by number"))?;
            let item =
                list.get_mut(index).ok_or_else(|| format!("no item {index}: it has {len}"))?;
            at_path(item, rest, hint)
        }
        _ => Err(format!("there are no fields to pick {segment:?} from")),
    }
}

/// Sets `value` from `text`, as its type reads it.
fn set_value(
    value: &mut dyn Reflect,
    hint: FieldHint,
    text: &str,
    cx: &Context,
    objects: &[(String, ObjectId)],
) -> Result<(), String> {
    let text = text.trim();
    match value.reflect_mut() {
        Mut::Bool(b) => *b = parse_bool(text)?,
        Mut::Int(mut int) => {
            let n = match hint {
                FieldHint::Layer => parse_layer(text, cx.layers)?.into(),
                FieldHint::LayerMask => parse_layer_mask(text, cx.layers)?.into(),
                _ => parse_int(text)?,
            };
            let (min, max) = int.bounds();
            if !(min..=max).contains(&n) {
                return Err(format!("{n} is out of range: {min} to {max}"));
            }
            int.set(n);
        }
        Mut::Fx(f) => *f = parse_fx(text)?,
        Mut::FxVec2(v) => {
            let [x, y] = items::<2>(text, ["x", "y"])?;
            *v = FxVec2::new(parse_fx(x)?, parse_fx(y)?);
        }
        Mut::Color(c) => *c = parse_color(text)?,
        Mut::String(s) => *s = unquote(text),
        Mut::Object(o) => {
            let name = unquote(text);
            *o = objects
                .iter()
                .find(|(n, _)| *n == name)
                .map(|(_, id)| *id)
                .ok_or_else(|| format!("no object called {name:?}"))?;
        }
        Mut::Asset(handle) => {
            let path = unquote(text);
            let guid = if matches!(path.as_str(), "" | "None") {
                0
            } else if let Ok(guid) = path.parse::<Guid>() {
                guid.0
            } else {
                let db = cx.db.ok_or("no assets to look the path up in")?;
                let guid = db.guid(&path).ok_or_else(|| format!("no asset {path:?}"))?;
                let want = handle.asset_kind();
                if let Some(kind) = db.kind(guid)
                    && kind.name() != want
                {
                    return Err(format!("{path:?} is a {}, and this wants a {want}", kind.name()));
                }
                guid.0
            };
            handle.set_guid(guid);
        }
        Mut::Enum(e) => {
            let name = unquote(text);
            let index = e
                .variants()
                .iter()
                .position(|v| v.eq_ignore_ascii_case(&name))
                .ok_or_else(|| format!("{name:?} isn't one of {}", e.variants().join(", ")))?;
            e.set_variant_index(index);
        }
        Mut::Option(o) => {
            if text == "None" {
                o.set_none();
            } else {
                let inner =
                    text.strip_prefix("Some(").and_then(|t| t.strip_suffix(')')).unwrap_or(text);
                o.set_some_default();
                set_value(o.get_mut().expect("just made Some"), hint, inner, cx, objects)?;
            }
        }
        Mut::List(list) => {
            // [a, b], or (a, b) for a fixed-size one like a size.
            let inner = (text.strip_prefix('[').and_then(|t| t.strip_suffix(']')))
                .or_else(|| text.strip_prefix('(').and_then(|t| t.strip_suffix(')')))
                .ok_or_else(|| format!("a list is written [a, b, ...], not {text:?}"))?;
            let parts = split_top(inner);
            if list.resizable() {
                while list.len() > parts.len() {
                    list.remove(list.len() - 1);
                }
                while list.len() < parts.len() {
                    list.push_default();
                }
            } else if list.len() != parts.len() {
                return Err(format!("this list has exactly {} items", list.len()));
            }
            for (i, part) in parts.iter().enumerate() {
                let item = list.get_mut(i).expect("sized above");
                set_value(item, hint, part, cx, objects)?;
            }
        }
        Mut::Struct(s) => {
            let inner =
                text.strip_prefix('(').and_then(|t| t.strip_suffix(')')).ok_or_else(|| {
                    format!("a struct is written (a, b) or (name: value), not {text:?}")
                })?;
            let parts = split_top(inner);
            let names: Vec<&str> = s.fields().iter().map(|f| f.name).collect();
            let positional = parts.iter().all(|p| named(p).is_none());
            if positional {
                let editable: Vec<usize> =
                    (0..names.len()).filter(|&i| !s.fields()[i].read_only).collect();
                if parts.len() > editable.len() {
                    return Err(format!("too many values: the fields are {}", names.join(", ")));
                }
                for (part, &i) in parts.iter().zip(&editable) {
                    let hint = s.fields()[i].hint;
                    set_value(s.field_mut(i).expect("listed"), hint, part, cx, objects)?;
                }
            } else {
                for part in &parts {
                    let (name, v) = named(part)
                        .ok_or_else(|| format!("{part:?}: name every value, or none of them"))?;
                    let (info, field) = s.field_by_name(name).ok_or_else(|| {
                        format!("no field {name:?}: the fields are {}", names.join(", "))
                    })?;
                    if info.read_only {
                        return Err(format!("{name} is read-only: the game sets it"));
                    }
                    set_value(field, info.hint, v, cx, objects)?;
                }
            }
        }
    }
    Ok(())
}

fn parse_bool(text: &str) -> Result<bool, String> {
    match text.trim() {
        "true" => Ok(true),
        "false" => Ok(false),
        other => Err(format!("{other:?} isn't true or false")),
    }
}

fn parse_int(text: &str) -> Result<i128, String> {
    unquote(text).parse().map_err(|_| format!("{text:?} isn't a whole number"))
}

fn parse_fx(text: &str) -> Result<Fx, String> {
    let text = unquote(text);
    Fx::parse_decimal(&text).map_err(|e| format!("{text:?} isn't a number: {e}"))
}

fn parse_layer(text: &str, layers: &BTreeMap<u8, String>) -> Result<u8, String> {
    let name = unquote(text);
    if let Ok(n) = name.parse::<u8>() {
        return if n < 32 { Ok(n) } else { Err(format!("layer {n}: layers are 0 to 31")) };
    }
    layers
        .iter()
        .find(|(_, n)| **n == name)
        .map(|(i, _)| *i)
        .ok_or_else(|| format!("no layer called {name:?} in Project Settings"))
}

fn parse_layer_mask(text: &str, layers: &BTreeMap<u8, String>) -> Result<u32, String> {
    let text = text.trim();
    let Some(inner) = text.strip_prefix('[').and_then(|t| t.strip_suffix(']')) else {
        return match text {
            "All" | "Everything" => Ok(u32::MAX),
            "None" | "Nothing" => Ok(0),
            n => n
                .parse()
                .map_err(|_| format!("{n:?}: a mask is a number, All, None, or [layer names]")),
        };
    };
    let mut mask = 0;
    for layer in split_top(inner) {
        mask |= 1 << parse_layer(layer, layers)?;
    }
    Ok(mask)
}

fn parse_color(text: &str) -> Result<Rgba8, String> {
    let text = unquote(text);
    if let Some(hex) = text.strip_prefix('#') {
        let byte = |i: usize| {
            hex.get(i..i + 2)
                .and_then(|h| u8::from_str_radix(h, 16).ok())
                .ok_or_else(|| format!("{text:?} isn't #rrggbb or #rrggbbaa"))
        };
        return match hex.len() {
            6 => Ok(Rgba8::rgb(byte(0)?, byte(2)?, byte(4)?)),
            8 => Ok(Rgba8::rgba(byte(0)?, byte(2)?, byte(4)?, byte(6)?)),
            _ => Err(format!("{text:?} isn't #rrggbb or #rrggbbaa")),
        };
    }
    let channel = |t: &str| t.trim().parse::<u8>().map_err(|_| format!("{t:?} isn't 0 to 255"));
    let inner = text
        .strip_prefix('(')
        .and_then(|t| t.strip_suffix(')'))
        .ok_or_else(|| format!("a colour is (r, g, b), (r, g, b, a) or #rrggbb, not {text:?}"))?;
    let parts = split_top(inner);
    let mut c = Rgba8::WHITE;
    for (i, part) in parts.iter().enumerate() {
        let (slot, v) = match named(part) {
            Some((name, v)) => (["r", "g", "b", "a"].iter().position(|n| *n == name), v),
            None => (Some(i), *part),
        };
        let v = channel(v)?;
        match slot {
            Some(0) => c.r = v,
            Some(1) => c.g = v,
            Some(2) => c.b = v,
            Some(3) => c.a = v,
            _ => return Err(format!("{part:?}: a colour has r, g, b and a")),
        }
    }
    if !(3..=4).contains(&parts.len()) {
        return Err(format!("a colour has 3 or 4 channels, not {}", parts.len()));
    }
    Ok(c)
}

/// `(a, b)` or `(x: a, y: b)` as exactly `N` values in `names`' order.
fn items<'t, const N: usize>(text: &'t str, names: [&str; N]) -> Result<[&'t str; N], String> {
    let inner = text
        .strip_prefix('(')
        .and_then(|t| t.strip_suffix(')'))
        .ok_or_else(|| format!("write it ({}), not {text:?}", names.join(", ")))?;
    let parts = split_top(inner);
    if parts.len() != N {
        return Err(format!("{text:?}: needs {N} values ({})", names.join(", ")));
    }
    let mut out = [""; N];
    for (i, part) in parts.iter().enumerate() {
        match named(part) {
            Some((name, v)) => {
                let slot = names
                    .iter()
                    .position(|n| *n == name)
                    .ok_or_else(|| format!("{name:?}: the values are {}", names.join(", ")))?;
                out[slot] = v;
            }
            None => out[i] = part,
        }
    }
    Ok(out)
}

/// Splits at commas outside brackets and quotes; empty pieces are dropped.
fn split_top(text: &str) -> Vec<&str> {
    let (mut depth, mut quoted, mut escaped, mut start) = (0i32, false, false, 0);
    let mut out = Vec::new();
    for (i, c) in text.char_indices() {
        match c {
            _ if escaped => escaped = false,
            '\\' if quoted => escaped = true,
            '"' => quoted = !quoted,
            '(' | '[' | '{' if !quoted => depth += 1,
            ')' | ']' | '}' if !quoted => depth -= 1,
            ',' if !quoted && depth == 0 => {
                out.push(text[start..i].trim());
                start = i + 1;
            }
            _ => {}
        }
    }
    out.push(text[start..].trim());
    out.retain(|s| !s.is_empty());
    out
}

/// `name: value` (a name before any bracket or quote), split.
fn named(part: &str) -> Option<(&str, &str)> {
    let colon = part.find(':')?;
    let name = part[..colon].trim();
    let is_name = !name.is_empty() && name.chars().all(|c| c.is_alphanumeric() || c == '_');
    is_name.then(|| (name, part[colon + 1..].trim()))
}

/// The text inside double quotes (with `\"` and `\\` undone), or the text
/// itself.
fn unquote(text: &str) -> String {
    let text = text.trim();
    match text.strip_prefix('"').and_then(|t| t.strip_suffix('"')) {
        Some(inner) => inner.replace("\\\"", "\"").replace("\\\\", "\\"),
        None => text.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::components::{Camera, SpriteRenderer};
    use crate::physics::{BodyType, BoxCollider, Rigidbody};

    fn registry() -> ComponentRegistry {
        crate::player::registry(&crate::runtime::Scripts::none())
    }

    fn run(scene: &mut Scene, edits: &[Edit]) -> Result<Vec<String>, String> {
        let registry = registry();
        let layers = BTreeMap::from([(0, "Default".to_owned()), (3, "Enemy".to_owned())]);
        let cx = Context { registry: &registry, db: None, layers: &layers };
        edits.iter().map(|e| apply(scene, e, &cx)).collect()
    }

    fn set(arg: &str) -> Edit {
        Edit::set(arg).unwrap()
    }

    #[test]
    fn spawns_and_sets_fields_adding_components() {
        let mut scene = Scene::new();
        let said = run(
            &mut scene,
            &[
                Edit::Spawn("Player".into()),
                set("Player.position=(120, -8.5)"),
                set("Player.z=3"),
                set("Player.tag=\"Player\""),
                set("Player.Rigidbody.gravity_scale=2"),
                set("Player.Rigidbody.body_type=Kinematic"),
                set("Player.BoxCollider.size=(16, 24)"),
                set("Player.BoxCollider.mask=[Default, Enemy]"),
                set("Player.SpriteRenderer.color=#ff8000"),
            ],
        )
        .unwrap();
        assert!(said[4].contains("added the Rigidbody"), "{said:?}");
        let id = scene.ids().next().unwrap();
        let t = scene.transform(id).unwrap();
        assert_eq!((t.position, t.z), (FxVec2::new(Fx::from_px(120), Fx::from_subpx(-9, 128)), 3));
        assert_eq!(scene.object(id).unwrap().tag, "Player");
        let body = scene.get::<Rigidbody>(id).unwrap();
        assert_eq!((body.gravity_scale, body.body_type), (Fx::from_px(2), BodyType::Kinematic));
        let collider = scene.get::<BoxCollider>(id).unwrap();
        assert_eq!(collider.mask, 0b1001);
        assert_eq!(scene.get::<SpriteRenderer>(id).unwrap().color, Rgba8::rgb(255, 128, 0));
    }

    #[test]
    fn sets_rotation_and_scale() {
        let mut scene = Scene::new();
        run(
            &mut scene,
            &[
                Edit::Spawn("Player".into()),
                set("Player.rotation=45"),
                set("Player.scale=(2, -1.5)"),
            ],
        )
        .unwrap();
        let t = scene.transform(scene.ids().next().unwrap()).unwrap();
        assert_eq!(t.rotation, Fx::from_px(45));
        assert_eq!(t.scale, FxVec2::new(Fx::from_px(2), Fx::from_subpx(-2, 128)));
    }

    #[test]
    fn names_may_have_spaces_and_dots_and_parents_are_set_by_name() {
        let mut scene = Scene::new();
        let camera = scene.spawn("Main Camera");
        scene.insert(camera, Camera::default());
        let odd = scene.spawn("v1.2");
        run(
            &mut scene,
            &[
                set("Main Camera.Camera.follow=Player"),
                set("v1.2.active=false"),
                set("v1.2.parent=Main Camera"),
            ],
        )
        .unwrap();
        assert_eq!(scene.get::<Camera>(camera).unwrap().follow, "Player");
        assert!(!scene.object(odd).unwrap().active);
        assert_eq!(scene.parent(odd), Some(camera));
        run(&mut scene, &[set("v1.2.parent=None")]).unwrap();
        assert_eq!(scene.parent(odd), None);
    }

    #[test]
    fn mistakes_are_explained_and_change_nothing() {
        let mut scene = Scene::new();
        let a = scene.spawn("Twin");
        scene.spawn("Twin");
        scene.insert(a, Rigidbody::default());
        let before = scene.clone();
        for (edit, says) in [
            (set("Nobody.position=(0, 0)"), "no object called \"Nobody\""),
            (set("Twin.z=1"), "name one by index"),
            (set("#0.Rigidbody.gravity_scale=lots"), "isn't a number"),
            (set("#0.Rigidbody.wings=2"), "no field \"wings\""),
            (set("#0.Rigidbody.body_type=Floaty"), "isn't one of"),
            (set("#0.Rigidbody.grounded=true"), "read-only"),
            (set("#0.Wings.span=3"), "no component or object field"),
            (set("#0.z=99999999999"), "out of range"),
            (set("#0.BoxCollider.layer=Ghosts"), "no layer called"),
            (Edit::Remove("#1.Rigidbody".into()), "has no Rigidbody"),
            (Edit::Spawn("Twin".into()), "already an object"),
        ] {
            let err = run(&mut scene, std::slice::from_ref(&edit)).unwrap_err();
            assert!(err.contains(says), "{edit:?}: {err}");
        }
        // Not even the BoxCollider the layer edit would have added.
        assert_eq!(scene, before);
    }

    #[test]
    fn removes_components_and_objects() {
        let mut scene = Scene::new();
        let a = scene.spawn("Enemy");
        scene.spawn_child(a, "Eye");
        scene.insert(a, Rigidbody::default());
        run(&mut scene, &[Edit::Remove("Enemy.Rigidbody".into())]).unwrap();
        assert!(!scene.has::<Rigidbody>(a));
        run(&mut scene, &[Edit::Remove("Enemy".into())]).unwrap();
        assert!(scene.is_empty(), "the child went too");
    }

    #[test]
    fn values_split_at_the_right_commas() {
        assert_eq!(split_top("1, (2, 3), \"a,b\", [4, 5]"), ["1", "(2, 3)", "\"a,b\"", "[4, 5]"]);
        assert_eq!(named("x: 2"), Some(("x", "2")));
        assert_eq!(named("\"a:b\""), None);
        assert_eq!(unquote("\"say \\\"hi\\\"\""), "say \"hi\"");
        assert_eq!(parse_color("(1, 2, 3, 4)").unwrap(), Rgba8::rgba(1, 2, 3, 4));
        assert_eq!(parse_color("(r: 9, g: 8, b: 7)").unwrap(), Rgba8::rgb(9, 8, 7));
    }
}
