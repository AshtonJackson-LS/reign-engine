//! FBX (`.fbx`) import into a [`Mesh`]: binary files (7.x, with zlib
//! compressed arrays) and ASCII files (7.x), read by the small parser
//! below. See the [`crate::mesh`] docs for what is imported and how.
//!
//! The parser turns either form into the same tree of [`Node`]s (a name,
//! properties and children). The importer then reads the `Objects` (models,
//! geometry, materials, textures, skin deformers, animation curves) and the
//! `Connections` between them, and builds one [`Mesh`] the way
//! [`crate::gltf_import`] does: geometry baked into the model's space,
//! one [`SubMesh`] per material, a [`Skeleton`] and [`Animation`]s for a
//! rigged or animated model.
//!
//! Maths here is `f64` (FBX stores doubles, often in centimetres) and is
//! only made `f32` at the end.

use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet, HashMap};

use crate::mesh::{Files, MaterialImages, Mesh, SubMesh, smooth_normals};
use crate::skeleton::{Channel, Interpolation, Property};
use crate::{
    Animation, AssetError, Handle, Joint, Material, RgbaImage, Skeleton, Surface, Texture,
    Transform3, decode_image_to_rgba,
};

/// The start of a binary FBX file (then `\x1a\0` and the version).
const BINARY_MAGIC: &[u8] = b"Kaydara FBX Binary  \0";

/// FBX time units (`KTime`) in one second.
pub const KTIME_PER_SECOND: f64 = 46_186_158_000.0;

/// How deep the node tree or the model hierarchy may go.
const MAX_DEPTH: usize = 256;

/// The most elements an array may claim (a bad file can't ask for more).
const MAX_ARRAY: usize = 1 << 28;

/// Animations are sampled this many times a second (plus at every key).
const SAMPLE_RATE: f64 = 30.0;

/// The name of the joint unanimated meshes outside the skeleton are bound
/// to, as for glTF.
const STATIC_JOINT: &str = "(static)";

/// Whether `bytes` look like an FBX file: binary (by its magic) or ASCII
/// (a `; FBX` comment first, or an `FBXHeaderExtension` near the start).
pub(crate) fn is_fbx(bytes: &[u8]) -> bool {
    if bytes.starts_with(BINARY_MAGIC) {
        return true;
    }
    let head = String::from_utf8_lossy(&bytes[..bytes.len().min(4096)]);
    let head = head.trim_start_matches('\u{feff}').trim_start();
    head.starts_with("; FBX") || head.contains("FBXHeaderExtension:")
}

// ---------------------------------------------------------------------------
// The node tree, binary and ASCII.

/// One property of a node.
#[derive(Clone, Debug, PartialEq)]
enum Prop {
    /// Any integer, and booleans (`C`, ASCII `T`/`Y` is 1, `F`/`N` 0).
    Int(i64),
    Float(f64),
    Str(String),
    Bytes(Vec<u8>),
    Ints(Vec<i64>),
    Floats(Vec<f64>),
}

impl Prop {
    fn as_i64(&self) -> Option<i64> {
        match self {
            Prop::Int(i) => Some(*i),
            Prop::Float(f) => Some(*f as i64),
            _ => None,
        }
    }

    fn as_f64(&self) -> Option<f64> {
        match self {
            Prop::Int(i) => Some(*i as f64),
            Prop::Float(f) => Some(*f),
            _ => None,
        }
    }

    fn as_str(&self) -> Option<&str> {
        match self {
            Prop::Str(s) => Some(s),
            _ => None,
        }
    }

    fn floats(&self) -> Option<Cow<'_, [f64]>> {
        match self {
            Prop::Floats(v) => Some(Cow::Borrowed(v)),
            Prop::Ints(v) => Some(Cow::Owned(v.iter().map(|&i| i as f64).collect())),
            Prop::Int(_) | Prop::Float(_) => Some(Cow::Owned(vec![self.as_f64()?])),
            _ => None,
        }
    }

    fn ints(&self) -> Option<Cow<'_, [i64]>> {
        match self {
            Prop::Ints(v) => Some(Cow::Borrowed(v)),
            Prop::Floats(v) => Some(Cow::Owned(v.iter().map(|&f| f.round() as i64).collect())),
            Prop::Int(_) | Prop::Float(_) => Some(Cow::Owned(vec![self.as_i64()?])),
            _ => None,
        }
    }
}

/// A node record: `Name: props... { children }`.
#[derive(Clone, Debug, Default, PartialEq)]
struct Node {
    name: String,
    props: Vec<Prop>,
    children: Vec<Node>,
}

impl Node {
    fn child(&self, name: &str) -> Option<&Node> {
        self.children.iter().find(|c| c.name == name)
    }

    fn children_named<'a>(&'a self, name: &'a str) -> impl Iterator<Item = &'a Node> + 'a {
        self.children.iter().filter(move |c| c.name == name)
    }

    /// The array that is the first property of child `name`.
    fn floats(&self, name: &str) -> Option<Cow<'_, [f64]>> {
        self.child(name)?.props.first()?.floats()
    }

    fn ints(&self, name: &str) -> Option<Cow<'_, [i64]>> {
        self.child(name)?.props.first()?.ints()
    }

    /// The string that is the first property of child `name`.
    fn string(&self, name: &str) -> Option<&str> {
        self.child(name)?.props.first()?.as_str()
    }

    /// A `Properties70` entry: `P: "name", "type", "label", "flags", values…`.
    fn p(&self, name: &str) -> Option<&Node> {
        self.child("Properties70")?
            .children_named("P")
            .find(|p| p.props.first().and_then(Prop::as_str) == Some(name))
    }

    fn p_f64(&self, name: &str) -> Option<f64> {
        self.p(name)?.props.get(4)?.as_f64()
    }

    fn p_i64(&self, name: &str) -> Option<i64> {
        self.p(name)?.props.get(4)?.as_i64()
    }

    fn p_vec3(&self, name: &str) -> Option<[f64; 3]> {
        let p = self.p(name)?;
        let v = |i: usize| p.props.get(i).and_then(Prop::as_f64);
        Some([v(4)?, v(5)?, v(6)?])
    }
}

/// Parses a binary or ASCII FBX file: its version and top-level nodes.
fn parse(bytes: &[u8]) -> Result<(u32, Vec<Node>), String> {
    if bytes.starts_with(BINARY_MAGIC) {
        return parse_binary(bytes);
    }
    let text = std::str::from_utf8(bytes)
        .map_err(|e| format!("not a binary FBX file, and not ASCII FBX text: {e}"))?;
    let nodes = parse_ascii(text)?;
    let version = nodes
        .iter()
        .find(|n| n.name == "FBXHeaderExtension")
        .and_then(|h| h.child("FBXVersion")?.props.first()?.as_i64())
        .unwrap_or(0);
    Ok((u32::try_from(version).unwrap_or(0), nodes))
}

fn parse_binary(bytes: &[u8]) -> Result<(u32, Vec<Node>), String> {
    const HEADER: usize = BINARY_MAGIC.len() + 2 + 4;
    let Some(version) = bytes.get(HEADER - 4..HEADER) else {
        return Err("too short to be an FBX file".to_owned());
    };
    let version = u32::from_le_bytes(version.try_into().expect("four bytes"));
    let wide = version >= 7500;
    let null_record = if wide { 25 } else { 13 };
    let mut reader = Binary { bytes, pos: HEADER, wide };
    let mut nodes = Vec::new();
    // The top-level records end with a null record, then a footer.
    loop {
        if reader.pos + null_record > bytes.len() {
            return Err("the file ends early: its last node record is missing".to_owned());
        }
        match reader.node(0)? {
            Some(node) => nodes.push(node),
            None => return Ok((version, nodes)),
        }
    }
}

/// Reads binary node records.
struct Binary<'a> {
    bytes: &'a [u8],
    pos: usize,
    /// 7.5 and later use 64-bit offsets.
    wide: bool,
}

impl<'a> Binary<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8], String> {
        let end = self.pos.checked_add(n).filter(|&e| e <= self.bytes.len()).ok_or_else(|| {
            format!("the file ends early (reading {n} bytes at byte {})", self.pos)
        })?;
        let out = &self.bytes[self.pos..end];
        self.pos = end;
        Ok(out)
    }

    fn array<const N: usize>(&mut self) -> Result<[u8; N], String> {
        Ok(self.take(N)?.try_into().expect("N bytes"))
    }

    fn u32(&mut self) -> Result<u32, String> {
        Ok(u32::from_le_bytes(self.array()?))
    }

    fn offset(&mut self) -> Result<usize, String> {
        let v = if self.wide { u64::from_le_bytes(self.array()?) } else { u64::from(self.u32()?) };
        usize::try_from(v).map_err(|_| format!("offset {v} is too large"))
    }

    /// A node record, or `None` for the null record that ends a list.
    fn node(&mut self, depth: usize) -> Result<Option<Node>, String> {
        if depth > MAX_DEPTH {
            return Err(format!("the nodes nest deeper than {MAX_DEPTH}"));
        }
        let start = self.pos;
        let end = self.offset()?;
        let count = self.offset()?;
        let list_len = self.offset()?;
        let name_len = usize::from(self.array::<1>()?[0]);
        if end == 0 {
            return Ok(None);
        }
        if end > self.bytes.len() || end <= start {
            return Err(format!("the node at byte {start} ends at {end}, outside the file"));
        }
        let name = String::from_utf8_lossy(self.take(name_len)?).into_owned();
        let props_start = self.pos;
        let mut props = Vec::with_capacity(count.min(64));
        for _ in 0..count {
            props.push(self.prop().map_err(|e| format!("node `{name}`: {e}"))?);
        }
        let props_end = props_start.saturating_add(list_len);
        if props_end > end {
            return Err(format!("node `{name}`'s properties run past its end"));
        }
        self.pos = props_end;
        let mut children = Vec::new();
        while self.pos < end {
            match self.node(depth + 1)? {
                Some(child) => children.push(child),
                None => break,
            }
        }
        self.pos = end;
        Ok(Some(Node { name, props, children }))
    }

    fn prop(&mut self) -> Result<Prop, String> {
        let code = self.array::<1>()?[0];
        Ok(match code {
            b'Y' => Prop::Int(i16::from_le_bytes(self.array()?).into()),
            b'C' => Prop::Int(self.array::<1>()?[0].into()),
            b'I' => Prop::Int(i32::from_le_bytes(self.array()?).into()),
            b'L' => Prop::Int(i64::from_le_bytes(self.array()?)),
            b'F' => Prop::Float(f32::from_le_bytes(self.array()?).into()),
            b'D' => Prop::Float(f64::from_le_bytes(self.array()?)),
            b'S' => {
                let n = self.u32()? as usize;
                Prop::Str(String::from_utf8_lossy(self.take(n)?).into_owned())
            }
            b'R' => {
                let n = self.u32()? as usize;
                Prop::Bytes(self.take(n)?.to_vec())
            }
            b'f' | b'd' | b'l' | b'i' | b'b' => self.array_prop(code)?,
            c => {
                return Err(format!("unknown property type {c:#04x} at byte {}", self.pos - 1));
            }
        })
    }

    fn array_prop(&mut self, code: u8) -> Result<Prop, String> {
        let len = self.u32()? as usize;
        let encoding = self.u32()?;
        let stored = self.u32()? as usize;
        if len > MAX_ARRAY {
            return Err(format!("an array of {len} elements is too long"));
        }
        let size = match code {
            b'f' | b'i' => 4,
            b'd' | b'l' => 8,
            _ => 1,
        };
        let raw = self.take(stored)?;
        let data: Cow<'_, [u8]> = match encoding {
            0 => Cow::Borrowed(raw),
            1 => Cow::Owned(
                miniz_oxide::inflate::decompress_to_vec_zlib_with_limit(raw, len * size)
                    .map_err(|e| format!("a compressed array won't inflate ({:?})", e.status))?,
            ),
            e => return Err(format!("unknown array encoding {e}")),
        };
        let Some(data) = data.get(..len * size) else {
            return Err(format!("an array of {len} elements has only {} bytes", data.len()));
        };
        Ok(match code {
            b'f' => Prop::Floats(
                data.as_chunks::<4>().0.iter().map(|c| f32::from_le_bytes(*c).into()).collect(),
            ),
            b'd' => Prop::Floats(
                data.as_chunks::<8>().0.iter().map(|c| f64::from_le_bytes(*c)).collect(),
            ),
            b'i' => Prop::Ints(
                data.as_chunks::<4>().0.iter().map(|c| i32::from_le_bytes(*c).into()).collect(),
            ),
            b'l' => {
                Prop::Ints(data.as_chunks::<8>().0.iter().map(|c| i64::from_le_bytes(*c)).collect())
            }
            _ => Prop::Ints(data.iter().map(|&b| i64::from(b)).collect()),
        })
    }
}

/// A token of ASCII FBX.
#[derive(Clone, Debug, PartialEq)]
enum Token {
    Word(String),
    Str(String),
    Num(String),
    /// `*N`: the length of the array that follows in `{ a: … }`.
    Star,
    Colon,
    Comma,
    Open,
    Close,
    Newline,
}

fn tokens(text: &str) -> Vec<Token> {
    let mut out = Vec::new();
    let mut chars = text.chars().peekable();
    let special = |c: char| c.is_whitespace() || matches!(c, ':' | ',' | '{' | '}' | '"' | ';');
    while let Some(c) = chars.next() {
        match c {
            ';' => {
                while chars.peek().is_some_and(|&c| c != '\n') {
                    chars.next();
                }
            }
            '\n' => out.push(Token::Newline),
            c if c.is_whitespace() => {}
            ':' => out.push(Token::Colon),
            ',' => out.push(Token::Comma),
            '{' => out.push(Token::Open),
            '}' => out.push(Token::Close),
            '*' => {
                out.push(Token::Star);
                while chars.peek().is_some_and(char::is_ascii_digit) {
                    chars.next();
                }
            }
            '"' => {
                let mut s = String::new();
                for c in chars.by_ref() {
                    if c == '"' {
                        break;
                    }
                    s.push(c);
                }
                out.push(Token::Str(s.replace("&quot;", "\"")));
            }
            c => {
                let mut s = String::from(c);
                while let Some(&c) = chars.peek() {
                    if special(c) {
                        break;
                    }
                    s.push(c);
                    chars.next();
                }
                let numeric = c.is_ascii_digit() || matches!(c, '-' | '+' | '.');
                out.push(if numeric { Token::Num(s) } else { Token::Word(s) });
            }
        }
    }
    out
}

fn parse_ascii(text: &str) -> Result<Vec<Node>, String> {
    let mut parser = Ascii { tokens: tokens(text), pos: 0 };
    parser.nodes(0, false)
}

struct Ascii {
    tokens: Vec<Token>,
    pos: usize,
}

impl Ascii {
    fn peek(&self) -> Option<&Token> {
        self.tokens.get(self.pos)
    }

    fn skip_newlines(&mut self) {
        while self.peek() == Some(&Token::Newline) {
            self.pos += 1;
        }
    }

    fn nodes(&mut self, depth: usize, in_braces: bool) -> Result<Vec<Node>, String> {
        if depth > MAX_DEPTH {
            return Err(format!("the nodes nest deeper than {MAX_DEPTH}"));
        }
        let mut out = Vec::new();
        loop {
            match self.peek().cloned() {
                None if in_braces => return Err("a `{` is never closed".to_owned()),
                None => return Ok(out),
                Some(Token::Newline | Token::Comma) => self.pos += 1,
                Some(Token::Close) if in_braces => {
                    self.pos += 1;
                    return Ok(out);
                }
                Some(Token::Word(name)) => {
                    self.pos += 1;
                    if self.peek() != Some(&Token::Colon) {
                        return Err(format!("`{name}` isn't followed by `:`"));
                    }
                    self.pos += 1;
                    out.push(self.node(name, depth)?);
                }
                Some(t) => return Err(format!("unexpected {t:?}")),
            }
        }
    }

    fn node(&mut self, name: String, depth: usize) -> Result<Node, String> {
        let mut props = Vec::new();
        let mut array = false;
        loop {
            let prop = match self.peek() {
                None | Some(Token::Newline | Token::Open | Token::Close) => break,
                Some(Token::Comma) => {
                    // A list may go on over the next line.
                    self.pos += 1;
                    self.skip_newlines();
                    continue;
                }
                Some(Token::Star) => {
                    array = true;
                    self.pos += 1;
                    continue;
                }
                Some(Token::Colon) => return Err(format!("`{name}`: an unexpected `:`")),
                Some(Token::Str(s)) => Prop::Str(s.clone()),
                Some(Token::Num(n)) => number(n)?,
                Some(Token::Word(w)) => match w.as_str() {
                    "T" | "Y" => Prop::Int(1),
                    "F" | "N" => Prop::Int(0),
                    _ => Prop::Str(w.clone()),
                },
            };
            props.push(prop);
            self.pos += 1;
        }
        let save = self.pos;
        self.skip_newlines();
        let mut children = if self.peek() == Some(&Token::Open) {
            self.pos += 1;
            self.nodes(depth + 1, true)?
        } else {
            self.pos = save;
            Vec::new()
        };
        if array && let Some(a) = children.iter().find(|c| c.name == "a") {
            let ints = a.props.iter().all(|p| matches!(p, Prop::Int(_)));
            props = vec![if ints {
                Prop::Ints(a.props.iter().filter_map(Prop::as_i64).collect())
            } else {
                Prop::Floats(a.props.iter().filter_map(Prop::as_f64).collect())
            }];
            children.clear();
        }
        Ok(Node { name, props, children })
    }
}

fn number(text: &str) -> Result<Prop, String> {
    let float = text.contains(['.', 'e', 'E']);
    if !float && let Ok(i) = text.parse::<i64>() {
        return Ok(Prop::Int(i));
    }
    text.parse::<f64>().map(Prop::Float).map_err(|_| format!("`{text}` isn't a number"))
}

// ---------------------------------------------------------------------------
// Matrices (f64, column-major as in `skeleton`: `m[column][row]`).

type M = [[f64; 4]; 4];

const ID: M =
    [[1.0, 0.0, 0.0, 0.0], [0.0, 1.0, 0.0, 0.0], [0.0, 0.0, 1.0, 0.0], [0.0, 0.0, 0.0, 1.0]];

fn mul(a: &M, b: &M) -> M {
    let mut out = [[0.0; 4]; 4];
    for (c, column) in out.iter_mut().enumerate() {
        for (r, value) in column.iter_mut().enumerate() {
            *value = (0..4).map(|k| a[k][r] * b[c][k]).sum();
        }
    }
    out
}

fn chain(ms: &[M]) -> M {
    ms.iter().fold(ID, |acc, m| mul(&acc, m))
}

fn translate(v: [f64; 3]) -> M {
    let mut m = ID;
    m[3] = [v[0], v[1], v[2], 1.0];
    m
}

fn scale(v: [f64; 3]) -> M {
    let mut m = ID;
    for i in 0..3 {
        m[i][i] = v[i];
    }
    m
}

/// A rotation of `degrees` about axis 0 (X), 1 (Y) or 2 (Z).
fn rotation(axis: usize, degrees: f64) -> M {
    let (s, c) = degrees.to_radians().sin_cos();
    let (a, b) = ((axis + 1) % 3, (axis + 2) % 3);
    let mut m = ID;
    m[a][a] = c;
    m[a][b] = s;
    m[b][a] = -s;
    m[b][b] = c;
    m
}

/// Euler angles in degrees, applied in FBX's `RotationOrder` (0 `XYZ`: X
/// first, so `Rz * Ry * Rx`; 1 `XZY`, 2 `YZX`, 3 `YXZ`, 4 `ZXY`, 5 `ZYX`;
/// 6, spheric, is taken as `XYZ`).
fn euler(r: [f64; 3], order: i64) -> M {
    let [x, y, z] = [0, 1, 2].map(|i| rotation(i, r[i]));
    match order {
        1 => chain(&[y, z, x]),
        2 => chain(&[x, z, y]),
        3 => chain(&[z, x, y]),
        4 => chain(&[y, x, z]),
        5 => chain(&[x, y, z]),
        _ => chain(&[z, y, x]),
    }
}

fn columns(m: &M) -> [[f64; 3]; 3] {
    [0, 1, 2].map(|c| [m[c][0], m[c][1], m[c][2]])
}

fn cross(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]]
}

fn dot(a: [f64; 3], b: [f64; 3]) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn length(a: [f64; 3]) -> f64 {
    dot(a, a).sqrt()
}

fn determinant(m: &M) -> f64 {
    let [a, b, c] = columns(m);
    dot(a, cross(b, c))
}

/// The inverse of an affine matrix; identity if it has none.
fn inverse(m: &M) -> M {
    let [a, b, c] = columns(m);
    let (bc, ca, ab) = (cross(b, c), cross(c, a), cross(a, b));
    let det = dot(a, bc);
    if det.abs() < 1e-300 || !det.is_finite() {
        return ID;
    }
    let rows = [bc, ca, ab].map(|r| r.map(|v| v / det));
    let t = [m[3][0], m[3][1], m[3][2]];
    let mut out = ID;
    for col in 0..3 {
        for row in 0..3 {
            out[col][row] = rows[row][col];
        }
    }
    for row in 0..3 {
        out[3][row] = -dot(rows[row], t);
    }
    out
}

fn point(m: &M, p: [f64; 3]) -> [f64; 3] {
    let row = |r: usize| m[0][r] * p[0] + m[1][r] * p[1] + m[2][r] * p[2] + m[3][r];
    [row(0), row(1), row(2)]
}

/// `n` through the inverse transpose of `m`'s upper 3x3, at unit length.
fn normal(m: &M, n: [f64; 3]) -> [f64; 3] {
    let [a, b, c] = columns(m);
    let sign = if determinant(m) < 0.0 { -1.0 } else { 1.0 };
    let v = [0, 1, 2]
        .map(|i| sign * (cross(b, c)[i] * n[0] + cross(c, a)[i] * n[1] + cross(a, b)[i] * n[2]));
    let len = length(v);
    if len > 0.0 && len.is_finite() { v.map(|x| x / len) } else { [0.0, 1.0, 0.0] }
}

fn to_f32(m: &M) -> [[f32; 4]; 4] {
    m.map(|c| c.map(|v| v as f32))
}

/// A matrix from 16 doubles as FBX stores them (translation in 12..15).
fn matrix(values: &[f64]) -> Option<M> {
    let v: &[f64; 16] = values.get(..16)?.try_into().ok()?;
    Some([0, 1, 2, 3].map(|c| [0, 1, 2, 3].map(|r| v[c * 4 + r])))
}

/// `m` as translation, rotation and scale (any shear is lost; a mirror
/// goes into the X scale).
fn decompose(m: &M) -> Transform3 {
    let [a, b, c] = columns(m);
    let mut s = [length(a), length(b), length(c)];
    if determinant(m) < 0.0 {
        s[0] = -s[0];
    }
    let unit = |v: [f64; 3], l: f64| if l != 0.0 { v.map(|x| x / l) } else { v };
    let [a, b, c] = [unit(a, s[0]), unit(b, s[1]), unit(c, s[2])];
    // r[row][col] of the rotation.
    let r = |row: usize, col: usize| [a, b, c][col][row];
    let trace = r(0, 0) + r(1, 1) + r(2, 2);
    let q = if trace > 0.0 {
        let s = (trace + 1.0).sqrt() * 2.0;
        [(r(2, 1) - r(1, 2)) / s, (r(0, 2) - r(2, 0)) / s, (r(1, 0) - r(0, 1)) / s, 0.25 * s]
    } else if r(0, 0) > r(1, 1) && r(0, 0) > r(2, 2) {
        let s = (1.0 + r(0, 0) - r(1, 1) - r(2, 2)).sqrt() * 2.0;
        [0.25 * s, (r(0, 1) + r(1, 0)) / s, (r(0, 2) + r(2, 0)) / s, (r(2, 1) - r(1, 2)) / s]
    } else if r(1, 1) > r(2, 2) {
        let s = (1.0 + r(1, 1) - r(0, 0) - r(2, 2)).sqrt() * 2.0;
        [(r(0, 1) + r(1, 0)) / s, 0.25 * s, (r(1, 2) + r(2, 1)) / s, (r(0, 2) - r(2, 0)) / s]
    } else {
        let s = (1.0 + r(2, 2) - r(0, 0) - r(1, 1)).sqrt() * 2.0;
        [(r(0, 2) + r(2, 0)) / s, (r(1, 2) + r(2, 1)) / s, 0.25 * s, (r(1, 0) - r(0, 1)) / s]
    };
    let len = q.iter().map(|v| v * v).sum::<f64>().sqrt();
    let q = if len > 0.0 && len.is_finite() { q.map(|v| v / len) } else { [0.0, 0.0, 0.0, 1.0] };
    Transform3 {
        translation: [m[3][0], m[3][1], m[3][2]].map(|v| v as f32),
        rotation: q.map(|v| v as f32),
        scale: s.map(|v| v as f32),
    }
}

// ---------------------------------------------------------------------------
// Objects and connections.

/// One entry of `Objects`.
struct Obj<'a> {
    /// The node name: `Model`, `Geometry`, `Material`, …
    class: &'a str,
    /// The object's name without its class (`Cube`, not `Model::Cube`).
    name: String,
    /// The subclass: `Mesh`, `LimbNode`, `Null`, `Skin`, `Cluster`, …
    sub: &'a str,
    node: &'a Node,
}

/// A connection's other end: the object and the property it connects to.
type Link<'a> = (i64, Option<&'a str>);

struct Doc<'a> {
    objects: BTreeMap<i64, Obj<'a>>,
    /// Object ids in file order.
    order: Vec<i64>,
    /// Per object, what is connected to it, in file order.
    children: BTreeMap<i64, Vec<Link<'a>>>,
    /// Per object, what it is connected to.
    parents: BTreeMap<i64, Vec<Link<'a>>>,
}

/// `Name\0\x01Class` (binary) or `Class::Name` (ASCII) as `Name`.
fn object_name(full: &str) -> String {
    if let Some((name, _)) = full.split_once("\0\u{1}") {
        name.to_owned()
    } else if let Some((_, name)) = full.split_once("::") {
        name.to_owned()
    } else {
        full.to_owned()
    }
}

impl<'a> Doc<'a> {
    fn new(nodes: &'a [Node]) -> Doc<'a> {
        let mut doc = Doc {
            objects: BTreeMap::new(),
            order: Vec::new(),
            children: BTreeMap::new(),
            parents: BTreeMap::new(),
        };
        for objects in nodes.iter().filter(|n| n.name == "Objects") {
            for node in &objects.children {
                let Some(id) = node.props.first().and_then(Prop::as_i64) else { continue };
                let name = node.props.get(1).and_then(Prop::as_str).map(object_name);
                let sub = node.props.get(2).and_then(Prop::as_str).unwrap_or("");
                let obj = Obj { class: &node.name, name: name.unwrap_or_default(), sub, node };
                if doc.objects.insert(id, obj).is_none() {
                    doc.order.push(id);
                }
            }
        }
        for connections in nodes.iter().filter(|n| n.name == "Connections") {
            for c in connections.children_named("C") {
                let (Some(child), Some(parent)) =
                    (c.props.get(1).and_then(Prop::as_i64), c.props.get(2).and_then(Prop::as_i64))
                else {
                    continue;
                };
                let property = c.props.get(3).and_then(Prop::as_str);
                doc.children.entry(parent).or_default().push((child, property));
                doc.parents.entry(child).or_default().push((parent, property));
            }
        }
        doc
    }

    fn get(&self, id: i64) -> Option<&Obj<'a>> {
        self.objects.get(&id)
    }

    /// The objects of `class` connected to `id`, with the property.
    fn kids(&self, id: i64, class: &'a str) -> impl Iterator<Item = (i64, Option<&'a str>)> + '_ {
        self.children
            .get(&id)
            .into_iter()
            .flatten()
            .filter(move |(c, _)| self.get(*c).is_some_and(|o| o.class == class))
            .copied()
    }

    /// The objects of `class` that `id` is connected to, with the property.
    fn ups(&self, id: i64, class: &'a str) -> impl Iterator<Item = (i64, Option<&'a str>)> + '_ {
        self.parents
            .get(&id)
            .into_iter()
            .flatten()
            .filter(move |(p, _)| self.get(*p).is_some_and(|o| o.class == class))
            .copied()
    }

    fn of_class(&self, class: &'a str) -> impl Iterator<Item = i64> + '_ {
        self.order.iter().copied().filter(move |id| self.objects[id].class == class)
    }
}

// ---------------------------------------------------------------------------
// Models and their transforms.

/// A model's transform properties.
#[derive(Clone, Copy, Debug)]
struct Xform {
    t: [f64; 3],
    r: [f64; 3],
    s: [f64; 3],
    pre: [f64; 3],
    post: [f64; 3],
    rotation_pivot: [f64; 3],
    rotation_offset: [f64; 3],
    scaling_pivot: [f64; 3],
    scaling_offset: [f64; 3],
    order: i64,
    geometric: M,
}

impl Xform {
    fn of(node: &Node) -> Xform {
        let v = |name: &str, default: f64| node.p_vec3(name).unwrap_or([default; 3]);
        let geometric = chain(&[
            translate(v("GeometricTranslation", 0.0)),
            euler(v("GeometricRotation", 0.0), 0),
            scale(v("GeometricScaling", 1.0)),
        ]);
        Xform {
            t: v("Lcl Translation", 0.0),
            r: v("Lcl Rotation", 0.0),
            s: v("Lcl Scaling", 1.0),
            pre: v("PreRotation", 0.0),
            post: v("PostRotation", 0.0),
            rotation_pivot: v("RotationPivot", 0.0),
            rotation_offset: v("RotationOffset", 0.0),
            scaling_pivot: v("ScalingPivot", 0.0),
            scaling_offset: v("ScalingOffset", 0.0),
            order: node.p_i64("RotationOrder").unwrap_or(0),
            geometric,
        }
    }

    /// The local matrix with these translation, rotation and scaling:
    /// `T * Roff * Rp * Rpre * R * Rpost⁻¹ * Rp⁻¹ * Soff * Sp * S * Sp⁻¹`.
    fn local(&self, t: [f64; 3], r: [f64; 3], s: [f64; 3]) -> M {
        let neg = |v: [f64; 3]| v.map(|x| -x);
        chain(&[
            translate(t),
            translate(self.rotation_offset),
            translate(self.rotation_pivot),
            euler(self.pre, 0),
            euler(r, self.order),
            inverse(&euler(self.post, 0)),
            translate(neg(self.rotation_pivot)),
            translate(self.scaling_offset),
            translate(self.scaling_pivot),
            scale(s),
            translate(neg(self.scaling_pivot)),
        ])
    }

    fn rest(&self) -> M {
        self.local(self.t, self.r, self.s)
    }
}

/// The models, their hierarchy and rest transforms.
struct Models {
    /// Parents before children, in the file's child order.
    order: Vec<i64>,
    parent: BTreeMap<i64, i64>,
    xform: BTreeMap<i64, Xform>,
    /// World matrices in the file's space.
    world: BTreeMap<i64, M>,
}

impl Models {
    fn new(doc: &Doc) -> Models {
        let ids: Vec<i64> = doc.of_class("Model").collect();
        let mut parent = BTreeMap::new();
        for &id in &ids {
            if let Some((p, _)) = doc.ups(id, "Model").next() {
                parent.insert(id, p);
            }
        }
        let xform: BTreeMap<i64, Xform> =
            ids.iter().map(|&id| (id, Xform::of(doc.objects[&id].node))).collect();
        let mut order = Vec::new();
        let mut world = BTreeMap::new();
        let mut stack: Vec<(i64, M, usize)> =
            ids.iter().rev().filter(|id| !parent.contains_key(id)).map(|&id| (id, ID, 0)).collect();
        while let Some((id, above, depth)) = stack.pop() {
            if depth > MAX_DEPTH || world.contains_key(&id) {
                continue;
            }
            let w = mul(&above, &xform[&id].rest());
            world.insert(id, w);
            order.push(id);
            let kids: Vec<i64> = doc.kids(id, "Model").map(|(c, _)| c).collect();
            stack.extend(kids.into_iter().rev().map(|c| (c, w, depth + 1)));
        }
        Models { order, parent, xform, world }
    }

    fn world(&self, id: i64) -> M {
        self.world.get(&id).copied().unwrap_or(ID)
    }

    /// The models from the top of the hierarchy down to `id`.
    fn path(&self, id: i64) -> Vec<i64> {
        let mut out = vec![id];
        while let Some(&p) = self.parent.get(out.last().expect("not empty")) {
            if out.len() > MAX_DEPTH || out.contains(&p) {
                break;
            }
            out.push(p);
        }
        out.reverse();
        out
    }
}

/// The file's axes and units turned into the engine's: +Y up, +Z front,
/// metres (`UnitScaleFactor` is centimetres per file unit).
fn conversion(nodes: &[Node]) -> M {
    let settings = nodes.iter().find(|n| n.name == "GlobalSettings");
    let int = |name: &str, default: i64| settings.and_then(|s| s.p_i64(name)).unwrap_or(default);
    let sign = |name: &str| if int(name, 1) < 0 { -1.0 } else { 1.0 };
    let (coord, up, front) = (int("CoordAxis", 0), int("UpAxis", 1), int("FrontAxis", 2));
    let mut axes = [coord, up, front];
    let mut sorted = axes;
    sorted.sort_unstable();
    if sorted != [0, 1, 2] {
        log::warn!("FBX: the axis settings ({axes:?}) aren't three different axes; using Y up");
        axes = [0, 1, 2];
    }
    let signs = [sign("CoordAxisSign"), sign("UpAxisSign"), sign("FrontAxisSign")];
    let unit =
        settings.and_then(|s| s.p_f64("UnitScaleFactor")).filter(|u| *u > 0.0).unwrap_or(1.0);
    let k = unit / 100.0;
    // Row `target` takes the file's axis `axes[target]`.
    let mut m = [[0.0; 4]; 4];
    for (target, (&axis, sign)) in axes.iter().zip(signs).enumerate() {
        m[axis as usize][target] = sign * k;
    }
    m[3][3] = 1.0;
    m
}

// ---------------------------------------------------------------------------
// Animation curves.

#[derive(Clone, Copy, Debug, PartialEq)]
enum Interp {
    Constant,
    Linear,
    Cubic,
}

#[derive(Clone, Debug, Default)]
struct Curve {
    /// Seconds.
    times: Vec<f64>,
    values: Vec<f64>,
    interp: Vec<Interp>,
    /// The slope leaving each key and the slope arriving at the next, per
    /// second.
    right: Vec<f64>,
    next_left: Vec<f64>,
}

impl Curve {
    fn of(node: &Node) -> Option<Curve> {
        let times: Vec<f64> =
            node.ints("KeyTime")?.iter().map(|&t| t as f64 / KTIME_PER_SECOND).collect();
        let values: Vec<f64> = node.floats("KeyValueFloat")?.into_owned();
        let n = times.len().min(values.len());
        if n == 0 {
            return None;
        }
        let flags = node.ints("KeyAttrFlags").unwrap_or_default();
        let data = node.floats("KeyAttrDataFloat").unwrap_or_default();
        let counts = node.ints("KeyAttrRefCount").unwrap_or_default();
        let mut curve = Curve {
            times: times[..n].to_vec(),
            values: values[..n].to_vec(),
            ..Default::default()
        };
        let (mut attr, mut used) = (0usize, 0i64);
        for _ in 0..n {
            while counts.get(attr).is_some_and(|&c| used >= c) {
                attr += 1;
                used = 0;
            }
            used += 1;
            let flag = flags.get(attr).copied().unwrap_or(0x4);
            curve.interp.push(if flag & 0x2 != 0 {
                Interp::Constant
            } else if flag & 0x8 != 0 {
                Interp::Cubic
            } else {
                Interp::Linear
            });
            curve.right.push(data.get(attr * 4).copied().unwrap_or(0.0));
            curve.next_left.push(data.get(attr * 4 + 1).copied().unwrap_or(0.0));
        }
        Some(curve)
    }

    fn eval(&self, t: f64) -> f64 {
        let n = self.times.len();
        if n == 1 || t <= self.times[0] {
            return self.values[0];
        }
        if t >= self.times[n - 1] {
            return self.values[n - 1];
        }
        let k = self.times.partition_point(|&x| x <= t).saturating_sub(1).min(n - 2);
        let (t0, t1) = (self.times[k], self.times[k + 1]);
        let (v0, v1) = (self.values[k], self.values[k + 1]);
        let dt = t1 - t0;
        let u = if dt > 0.0 { ((t - t0) / dt).clamp(0.0, 1.0) } else { 0.0 };
        match self.interp[k] {
            Interp::Constant => v0,
            Interp::Linear => v0 + (v1 - v0) * u,
            Interp::Cubic => {
                let (u2, u3) = (u * u, u * u * u);
                (2.0 * u3 - 3.0 * u2 + 1.0) * v0
                    + (u3 - 2.0 * u2 + u) * dt * self.right[k]
                    + (-2.0 * u3 + 3.0 * u2) * v1
                    + (u3 - u2) * dt * self.next_left[k]
            }
        }
    }
}

/// One component of an animated property: a curve, or the curve node's
/// constant value.
enum Comp {
    Curve(Curve),
    Value(f64),
}

impl Comp {
    fn eval(&self, t: f64) -> f64 {
        match self {
            Comp::Curve(c) => c.eval(t),
            Comp::Value(v) => *v,
        }
    }
}

/// A model's animated translation, rotation and scaling in one clip.
#[derive(Default)]
struct Track {
    props: [Option<[Comp; 3]>; 3],
}

// ---------------------------------------------------------------------------
// The rig.

struct ClusterInfo {
    bone: i64,
    indexes: Vec<i64>,
    weights: Vec<f64>,
    /// The geometry's space to the bone's, at bind time.
    transform: M,
    /// The bone's world matrix at bind time.
    link: M,
}

struct Rig {
    skeleton: Skeleton,
    joint_of: BTreeMap<i64, usize>,
    /// Each joint's skin matrix at rest, in the engine's space.
    rest_skin: Vec<M>,
    static_joint: Option<usize>,
}

impl Rig {
    /// The joint an unskinned mesh on `model` moves with: the nearest
    /// joint at or above it, else one that never moves.
    fn rigid_joint(&mut self, models: &Models, model: i64) -> usize {
        for m in models.path(model).iter().rev() {
            if let Some(&j) = self.joint_of.get(m) {
                return j;
            }
        }
        *self.static_joint.get_or_insert_with(|| {
            let skeleton = &mut self.skeleton;
            let root = skeleton.root_transform;
            skeleton.joints.push(Joint {
                name: STATIC_JOINT.to_owned(),
                parent: None,
                rest: Transform3::IDENTITY,
                inverse_bind: crate::skeleton::affine_inverse(&root),
            });
            self.rest_skin.push(ID);
            skeleton.joints.len() - 1
        })
    }
}

fn is_bone(obj: &Obj) -> bool {
    matches!(obj.sub, "LimbNode" | "Limb" | "Root" | "Skeleton")
}

// ---------------------------------------------------------------------------
// The importer.

/// Imports a binary or ASCII FBX file. `files` looks up textures by path
/// relative to the FBX file.
pub(crate) fn import(bytes: &[u8], files: &mut dyn Files) -> Result<Mesh, AssetError> {
    let (version, nodes) = parse(bytes).map_err(|e| AssetError(format!("FBX: {e}")))?;
    if version < 7000 {
        return Err(AssetError(format!(
            "FBX: version {version} is too old to import; export it again as FBX 7 \
             (2011 or later)"
        )));
    }
    let doc = Doc::new(&nodes);
    let models = Models::new(&doc);
    let c = conversion(&nodes);
    warn_unsupported(&doc);

    let mut mesh = Mesh::default();
    let mut material_index = BTreeMap::new();
    let mut textures = Textures { doc: &doc, files, images: Vec::new(), seen: BTreeMap::new() };
    for id in doc.of_class("Material") {
        let (material, images) = textures.material(id);
        material_index.insert(id, mesh.materials.len());
        mesh.materials.push(material);
        mesh.material_images.push(images);
    }
    mesh.images = textures.images;
    let material_names: Vec<String> =
        doc.of_class("Material").map(|id| doc.objects[&id].name.clone()).collect();

    let clusters = clusters(&doc, &models);
    let tracks = tracks(&doc, &models);
    let mut rig = rig(&doc, &models, &c, &clusters, &tracks)?;

    let mut buckets: Vec<(Option<usize>, Vec<u32>)> = Vec::new();
    for &model in &models.order {
        for (geometry, _) in doc.kids(model, "Geometry") {
            let obj = &doc.objects[&geometry];
            if obj.sub != "Mesh" {
                continue; // Warned about by `warn_unsupported`.
            }
            let materials: Vec<Option<usize>> =
                doc.kids(model, "Material").map(|(m, _)| material_index.get(&m).copied()).collect();
            let geo = GeometryIn {
                model,
                node: obj.node,
                name: &doc.objects[&model].name,
                materials: &materials,
                clusters: clusters.get(&geometry).map_or(&[][..], Vec::as_slice),
            };
            add_geometry(&mut mesh, &mut buckets, &geo, &models, &c, rig.as_mut())
                .map_err(|e| AssetError(format!("FBX: model `{}`: {e}", geo.name)))?;
        }
    }
    for (material, indices) in buckets {
        if indices.is_empty() {
            continue;
        }
        let start = mesh.indices.len() as u32;
        mesh.indices.extend(indices);
        mesh.submeshes.push(SubMesh {
            material: material.map_or_else(String::new, |m| material_names[m].clone()),
            start,
            count: mesh.indices.len() as u32 - start,
            material_index: material,
        });
    }
    if let Some(rig) = rig {
        mesh.animations = animations(&models, &rig, &tracks);
        mesh.skeleton = Some(rig.skeleton);
    }
    Ok(mesh)
}

/// Logs the parts of the file that aren't imported.
fn warn_unsupported(doc: &Doc) {
    let mut skipped: BTreeMap<String, usize> = BTreeMap::new();
    for obj in doc.objects.values() {
        let what = match (obj.class, obj.sub) {
            ("Geometry", "Mesh") => continue,
            ("Geometry", "Shape") => "blend shape targets".to_owned(),
            ("Geometry", sub) => format!("{sub} geometry"),
            ("NodeAttribute", "Camera") => "cameras".to_owned(),
            ("NodeAttribute", "Light") => "lights".to_owned(),
            ("Deformer", "BlendShape" | "BlendShapeChannel") => "blend shapes".to_owned(),
            _ => continue,
        };
        *skipped.entry(what).or_default() += 1;
    }
    for (what, count) in skipped {
        log::warn!("FBX: skipping {count} {what}: not imported");
    }
}

/// Per geometry, the skin clusters bound to it.
fn clusters(doc: &Doc, models: &Models) -> BTreeMap<i64, Vec<ClusterInfo>> {
    let mut out = BTreeMap::new();
    for geometry in doc.of_class("Geometry") {
        let mut list = Vec::new();
        for (skin, _) in doc.kids(geometry, "Deformer") {
            if doc.objects[&skin].sub != "Skin" {
                continue;
            }
            for (cluster, _) in doc.kids(skin, "Deformer") {
                let node = doc.objects[&cluster].node;
                let Some((bone, _)) = doc.kids(cluster, "Model").next() else { continue };
                let link = node
                    .floats("TransformLink")
                    .and_then(|v| matrix(&v))
                    .unwrap_or(models.world(bone));
                // `Transform` is the mesh model's space to the bone's (the
                // geometric transform comes on top).
                let mesh_world =
                    doc.ups(geometry, "Model").next().map_or(ID, |(m, _)| models.world(m));
                let transform = node
                    .floats("Transform")
                    .and_then(|v| matrix(&v))
                    .unwrap_or_else(|| mul(&inverse(&link), &mesh_world));
                list.push(ClusterInfo {
                    bone,
                    indexes: node.ints("Indexes").map(Cow::into_owned).unwrap_or_default(),
                    weights: node.floats("Weights").map(Cow::into_owned).unwrap_or_default(),
                    transform,
                    link,
                });
            }
        }
        if !list.is_empty() {
            out.insert(geometry, list);
        }
    }
    out
}

/// Per animation stack (in file order), its name, time range and the
/// tracks of the models it moves.
struct Stack {
    name: String,
    start: f64,
    stop: f64,
    tracks: BTreeMap<i64, Track>,
}

fn tracks(doc: &Doc, models: &Models) -> Vec<Stack> {
    let mut out = Vec::new();
    for stack in doc.of_class("AnimationStack") {
        let obj = &doc.objects[&stack];
        let layers: Vec<i64> = doc.kids(stack, "AnimationLayer").map(|(l, _)| l).collect();
        if layers.len() > 1 {
            log::warn!(
                "FBX animation `{}`: only the first of its {} layers is imported",
                obj.name,
                layers.len()
            );
        }
        let mut tracks: BTreeMap<i64, Track> = BTreeMap::new();
        let mut keys = (f64::INFINITY, f64::NEG_INFINITY);
        for &layer in layers.iter().take(1) {
            for (node_id, _) in doc.kids(layer, "AnimationCurveNode") {
                let node = doc.objects[&node_id].node;
                for (model, property) in doc.ups(node_id, "Model") {
                    let slot = match property {
                        Some("Lcl Translation") => 0,
                        Some("Lcl Rotation") => 1,
                        Some("Lcl Scaling") => 2,
                        _ => continue,
                    };
                    let Some(xform) = models.xform.get(&model) else { continue };
                    let fallback = [xform.t, xform.r, xform.s][slot];
                    let comps = [("d|X", 0), ("d|Y", 1), ("d|Z", 2)].map(|(name, i)| {
                        let curve = doc
                            .kids(node_id, "AnimationCurve")
                            .find(|(_, p)| *p == Some(name))
                            .and_then(|(c, _)| Curve::of(doc.objects[&c].node));
                        match curve {
                            Some(curve) => {
                                keys.0 = keys.0.min(curve.times[0]);
                                keys.1 = keys.1.max(curve.times[curve.times.len() - 1]);
                                Comp::Curve(curve)
                            }
                            None => Comp::Value(node.p_f64(name).unwrap_or(fallback[i])),
                        }
                    });
                    if comps.iter().all(|c| matches!(c, Comp::Value(_))) {
                        continue;
                    }
                    tracks.entry(model).or_default().props[slot] = Some(comps);
                }
            }
        }
        if tracks.is_empty() {
            continue;
        }
        let time = |name: &str| obj.node.p_i64(name).map(|t| t as f64 / KTIME_PER_SECOND);
        let start = time("LocalStart").or(time("ReferenceStart")).unwrap_or(keys.0);
        let stop = time("LocalStop").or(time("ReferenceStop")).unwrap_or(keys.1).max(start);
        out.push(Stack { name: obj.name.clone(), start, stop, tracks });
    }
    out
}

/// The skeleton of the skin clusters and animated models, if there are
/// any: their models plus those between them and their common root.
fn rig(
    doc: &Doc,
    models: &Models,
    c: &M,
    clusters: &BTreeMap<i64, Vec<ClusterInfo>>,
    stacks: &[Stack],
) -> Result<Option<Rig>, AssetError> {
    let mut wanted: BTreeSet<i64> = clusters.values().flatten().map(|c| c.bone).collect();
    for stack in stacks {
        for &model in stack.tracks.keys() {
            if !matches!(doc.objects[&model].sub, "Camera" | "Light") {
                wanted.insert(model);
            }
        }
    }
    wanted.retain(|m| models.world.contains_key(m));
    if wanted.is_empty() {
        return Ok(None);
    }
    let chains: Vec<Vec<i64>> = wanted.iter().map(|&m| models.path(m)).collect();
    let mut common = chains[0].len();
    for chain in &chains[1..] {
        common = common.min(chain.iter().zip(&chains[0]).take_while(|(a, b)| a == b).count());
    }
    let joint_like = |id: i64| wanted.contains(&id) || is_bone(&doc.objects[&id]);
    let mut start = match common {
        0 => 0,
        n if joint_like(chains[0][n - 1]) => n - 1,
        n => n,
    };
    // Bones above the common root are part of the skeleton too.
    while start > 0 && is_bone(&doc.objects[&chains[0][start - 1]]) {
        start -= 1;
    }
    let above = start.checked_sub(1).map(|i| chains[0][i]);
    let mut include = BTreeSet::new();
    for chain in &chains {
        include.extend(chain[start.min(chain.len())..].iter().copied());
    }
    let order: Vec<i64> = models.order.iter().copied().filter(|m| include.contains(m)).collect();
    if order.len() > usize::from(u16::MAX) {
        return Err(AssetError(format!("FBX: the skeleton has {} joints, too many", order.len())));
    }
    let joint_of: BTreeMap<i64, usize> = order.iter().enumerate().map(|(i, &m)| (m, i)).collect();

    // Inverse binds from the clusters (the first one of each bone), else
    // the bone's rest pose.
    let mut binds: BTreeMap<i64, M> = BTreeMap::new();
    for list in clusters.values() {
        let Some(first) = list.first() else { continue };
        let bind = mul(&first.link, &first.transform);
        for cluster in list {
            // The bind-space vertex (`C * bind * v`) into the bone's space.
            let ib = chain(&[cluster.transform, inverse(&bind), inverse(c)]);
            binds.entry(cluster.bone).or_insert(ib);
        }
    }
    let root_transform = mul(c, &above.map_or(ID, |a| models.world(a)));
    let joints: Vec<Joint> = order
        .iter()
        .map(|&m| Joint {
            name: doc.objects[&m].name.clone(),
            parent: models.parent.get(&m).and_then(|p| joint_of.get(p)).copied(),
            rest: decompose(&models.xform[&m].rest()),
            inverse_bind: to_f32(
                &binds.get(&m).copied().unwrap_or_else(|| inverse(&mul(c, &models.world(m)))),
            ),
        })
        .collect();
    let rest_skin = order
        .iter()
        .map(|&m| {
            let ib = binds.get(&m).copied().unwrap_or_else(|| inverse(&mul(c, &models.world(m))));
            chain(&[*c, models.world(m), ib])
        })
        .collect();
    Ok(Some(Rig {
        skeleton: Skeleton { joints, root_transform: to_f32(&root_transform) },
        joint_of,
        rest_skin,
        static_joint: None,
    }))
}

/// One model's geometry to add.
struct GeometryIn<'a> {
    model: i64,
    node: &'a Node,
    name: &'a str,
    /// The model's materials, as indices into the mesh's.
    materials: &'a [Option<usize>],
    clusters: &'a [ClusterInfo],
}

/// A layer element (`LayerElementNormal`, `LayerElementUV`): values per
/// polygon corner, control point or polygon, maybe through an index.
struct Layer<'n> {
    mapping: &'n str,
    indexed: bool,
    data: Cow<'n, [f64]>,
    index: Option<Cow<'n, [i64]>>,
    width: usize,
}

impl<'n> Layer<'n> {
    fn of(
        geometry: &'n Node,
        element: &str,
        data: &str,
        index: &str,
        width: usize,
    ) -> Option<Layer<'n>> {
        let layers: Vec<&Node> = geometry.children.iter().filter(|c| c.name == element).collect();
        // Layer 0 (the first UV set) if it says, else the first.
        let node = layers
            .iter()
            .find(|l| l.props.first().and_then(Prop::as_i64) == Some(0))
            .or(layers.first())?;
        let mapping = node.string("MappingInformationType").unwrap_or("ByPolygonVertex");
        let reference = node.string("ReferenceInformationType").unwrap_or("Direct");
        Some(Layer {
            mapping,
            indexed: matches!(reference, "IndexToDirect" | "Index"),
            data: node.floats(data)?,
            index: node.ints(index),
            width,
        })
    }

    fn get(&self, corner: usize, control_point: usize, polygon: usize) -> Option<&[f64]> {
        let key = match self.mapping {
            "ByPolygonVertex" => corner,
            "ByVertex" | "ByVertice" | "ByControlPoint" => control_point,
            "ByPolygon" => polygon,
            "AllSame" => 0,
            _ => return None,
        };
        let element =
            if self.indexed { usize::try_from(*self.index.as_ref()?.get(key)?).ok()? } else { key };
        self.data.get(element * self.width..element * self.width + self.width)
    }
}

/// Adds one model's geometry: its triangles to `buckets` (by material),
/// its vertices (and their joints, in a rigged model) to `mesh`.
fn add_geometry(
    mesh: &mut Mesh,
    buckets: &mut Vec<(Option<usize>, Vec<u32>)>,
    geo: &GeometryIn,
    models: &Models,
    c: &M,
    rig: Option<&mut Rig>,
) -> Result<(), String> {
    let node = geo.node;
    let Some(vertices) = node.floats("Vertices") else { return Ok(()) };
    let points: Vec<[f64; 3]> = vertices.as_chunks::<3>().0.to_vec();
    let Some(polygon_indices) = node.ints("PolygonVertexIndex") else { return Ok(()) };

    // Polygons as runs of corners: (control point, corner index).
    let mut polygons: Vec<Vec<(usize, usize)>> = Vec::new();
    let mut current = Vec::new();
    for (corner, &i) in polygon_indices.iter().enumerate() {
        let (point, last) = if i < 0 { (!i, true) } else { (i, false) };
        let point = usize::try_from(point).ok().filter(|&p| p < points.len()).ok_or_else(|| {
            format!("polygon corner {corner} uses vertex {point}, but there are {}", points.len())
        })?;
        current.push((point, corner));
        if last {
            polygons.push(std::mem::take(&mut current));
        }
    }
    if !current.is_empty() {
        polygons.push(current);
    }

    // Where the vertices go, and how they are skinned.
    let skinned = match &rig {
        Some(rig) => geo.clusters.iter().any(|cl| rig.joint_of.contains_key(&cl.bone)),
        None => false,
    };
    let world = mul(&models.world(geo.model), &models.xform[&geo.model].geometric);
    // Influences per control point.
    let mut influences: Vec<Vec<(u16, f64)>> =
        vec![Vec::new(); if skinned { points.len() } else { 0 }];
    if let (true, Some(rig)) = (skinned, &rig) {
        for cluster in geo.clusters {
            let Some(&joint) = rig.joint_of.get(&cluster.bone) else { continue };
            for (&i, &w) in cluster.indexes.iter().zip(&cluster.weights) {
                if let Some(list) = usize::try_from(i).ok().and_then(|i| influences.get_mut(i))
                    && w > 0.0
                    && w.is_finite()
                {
                    list.push((joint as u16, w));
                }
            }
        }
        if influences.iter().any(|l| l.len() > 4) {
            log::warn!(
                "FBX: model `{}` has vertices with more than four bone weights; the four \
                 strongest are kept",
                geo.name
            );
        }
    }
    let (to_engine, rigid) = match rig {
        Some(rig) if skinned => {
            // Vertices stay in bind space: the geometry through its
            // cluster's bind matrices. Those without weights (if any) go
            // with the model's own joint.
            let first = &geo.clusters[0];
            let bind = chain(&[first.link, first.transform, models.xform[&geo.model].geometric]);
            let unweighted = polygons.iter().flatten().any(|&(p, _)| influences[p].is_empty());
            let rigid = if unweighted { rig.rigid_joint(models, geo.model) } else { 0 };
            (mul(c, &bind), Some(rigid))
        }
        Some(rig) => {
            let joint = rig.rigid_joint(models, geo.model);
            (chain(&[inverse(&rig.rest_skin[joint]), *c, world]), Some(joint))
        }
        None => (mul(c, &world), None),
    };
    let flip = determinant(&to_engine) < 0.0;

    let normals = Layer::of(node, "LayerElementNormal", "Normals", "NormalsIndex", 3);
    let uvs = Layer::of(node, "LayerElementUV", "UV", "UVIndex", 2);
    let materials_layer = node.children_named("LayerElementMaterial").next();
    let polygon_material = |polygon: usize| -> Option<usize> {
        let local = match materials_layer {
            Some(layer) => {
                let list = layer.ints("Materials")?;
                let all_same = layer.string("MappingInformationType") == Some("AllSame");
                *list.get(if all_same { 0 } else { polygon })?
            }
            None => 0,
        };
        geo.materials.get(usize::try_from(local).ok()?).copied().flatten()
    };
    // Smooth normals per control point when the file has none.
    let smooth = if normals.is_none() {
        let positions: Vec<[f32; 3]> = points.iter().map(|p| p.map(|v| v as f32)).collect();
        let triangles: Vec<u32> = polygons
            .iter()
            .flat_map(|p| {
                (1..p.len().saturating_sub(1)).flat_map(move |i| [p[0].0, p[i].0, p[i + 1].0])
            })
            .map(|i| i as u32)
            .collect();
        smooth_normals(&positions, &triangles)
    } else {
        Vec::new()
    };

    let base = mesh.positions.len();
    let mut shared: HashMap<(usize, [u64; 3], [u64; 2]), u32> = HashMap::new();
    for (p, polygon) in polygons.iter().enumerate() {
        if polygon.len() < 3 {
            continue;
        }
        let mut corners = Vec::with_capacity(polygon.len());
        for &(point, corner) in polygon {
            let n: [f64; 3] = match &normals {
                Some(layer) => match layer.get(corner, point, p) {
                    Some(n) => [n[0], n[1], n[2]],
                    None => [0.0, 1.0, 0.0],
                },
                None => smooth[point].map(f64::from),
            };
            let uv: [f64; 2] = uvs
                .as_ref()
                .and_then(|layer| layer.get(corner, point, p))
                .map_or([0.0, 0.0], |uv| [uv[0], uv[1]]);
            let key = (point, n.map(f64::to_bits), uv.map(f64::to_bits));
            let next = (mesh.positions.len() - base) as u32;
            let index = *shared.entry(key).or_insert_with(|| {
                mesh.positions.push(point_f32(&to_engine, points[point]));
                mesh.normals.push(normal(&to_engine, n).map(|v| v as f32));
                // FBX's v goes up the texture; the engine's goes down.
                mesh.uvs.push([uv[0] as f32, (1.0 - uv[1]) as f32]);
                if let Some(rigid) = rigid {
                    let (joints, weights) = skin_slots(influences.get(point), rigid);
                    mesh.joints.push(joints);
                    mesh.weights.push(weights);
                }
                next
            });
            corners.push(base as u32 + index);
        }
        let material = polygon_material(p);
        let bucket = match buckets.iter().position(|(m, _)| *m == material) {
            Some(b) => b,
            None => {
                buckets.push((material, Vec::new()));
                buckets.len() - 1
            }
        };
        let triangles = &mut buckets[bucket].1;
        for i in 1..corners.len() - 1 {
            if flip {
                triangles.extend([corners[0], corners[i + 1], corners[i]]);
            } else {
                triangles.extend([corners[0], corners[i], corners[i + 1]]);
            }
        }
    }
    Ok(())
}

fn point_f32(m: &M, p: [f64; 3]) -> [f32; 3] {
    point(m, p).map(|v| v as f32)
}

/// A vertex's four joints and weights (summing to 1): its strongest
/// influences, or all of it on `rigid` if it has none.
fn skin_slots(influences: Option<&Vec<(u16, f64)>>, rigid: usize) -> ([u16; 4], [f32; 4]) {
    let mut list = influences.cloned().unwrap_or_default();
    list.sort_by(|a, b| b.1.total_cmp(&a.1));
    list.truncate(4);
    let sum: f64 = list.iter().map(|(_, w)| w).sum();
    if list.is_empty() || sum <= 0.0 {
        return ([rigid as u16, 0, 0, 0], [1.0, 0.0, 0.0, 0.0]);
    }
    let (mut joints, mut weights) = ([0u16; 4], [0f32; 4]);
    for (i, (j, w)) in list.into_iter().enumerate() {
        joints[i] = j;
        weights[i] = (w / sum) as f32;
    }
    (joints, weights)
}

/// The clips: every stack that moves a joint, sampled at
/// [`SAMPLE_RATE`] and at its keys.
fn animations(models: &Models, rig: &Rig, stacks: &[Stack]) -> Vec<Animation> {
    let mut out = Vec::new();
    for stack in stacks {
        let mut times: Vec<f64> = Vec::new();
        let steps = ((stack.stop - stack.start) * SAMPLE_RATE).ceil().clamp(0.0, 1e6) as usize;
        times.extend((0..=steps).map(|i| (stack.start + i as f64 / SAMPLE_RATE).min(stack.stop)));
        for track in stack.tracks.values() {
            for comps in track.props.iter().flatten() {
                for comp in comps {
                    if let Comp::Curve(curve) = comp {
                        times.extend(
                            curve.times.iter().filter(|&&t| t >= stack.start && t <= stack.stop),
                        );
                    }
                }
            }
        }
        times.sort_by(f64::total_cmp);
        times.dedup_by(|a, b| (*a - *b).abs() < 1e-6);
        let mut channels = Vec::new();
        for (model, track) in &stack.tracks {
            let Some(&joint) = rig.joint_of.get(model) else { continue };
            let xform = &models.xform[model];
            let mut t_values = Vec::with_capacity(times.len());
            let mut r_values = Vec::with_capacity(times.len());
            let mut s_values = Vec::with_capacity(times.len());
            for &t in &times {
                let value = |slot: usize, fallback: [f64; 3]| match &track.props[slot] {
                    Some(comps) => [comps[0].eval(t), comps[1].eval(t), comps[2].eval(t)],
                    None => fallback,
                };
                let local = xform.local(value(0, xform.t), value(1, xform.r), value(2, xform.s));
                let pose = decompose(&local);
                t_values.push([pose.translation[0], pose.translation[1], pose.translation[2], 0.0]);
                r_values.push(pose.rotation);
                s_values.push([pose.scale[0], pose.scale[1], pose.scale[2], 0.0]);
            }
            let seconds: Vec<f32> = times.iter().map(|t| (t - stack.start) as f32).collect();
            for (property, values) in [
                (Property::Translation, t_values),
                (Property::Rotation, keep_hemisphere(r_values)),
                (Property::Scale, s_values),
            ] {
                channels.push(Channel {
                    joint,
                    property,
                    interpolation: Interpolation::Linear,
                    times: seconds.clone(),
                    values,
                });
            }
        }
        if channels.is_empty() {
            log::warn!("FBX animation `{}`: skipped: it moves no joint", stack.name);
            continue;
        }
        let duration = (stack.stop - stack.start).max(0.0) as f32;
        out.push(Animation { name: stack.name.clone(), duration, channels });
    }
    out
}

/// Quaternions with each on the same side as the one before, so blending
/// between samples goes the short way.
fn keep_hemisphere(mut q: Vec<[f32; 4]>) -> Vec<[f32; 4]> {
    for i in 1..q.len() {
        let d: f32 = (0..4).map(|k| q[i][k] * q[i - 1][k]).sum();
        if d < 0.0 {
            q[i] = q[i].map(|v| -v);
        }
    }
    q
}

// ---------------------------------------------------------------------------
// Materials and textures.

/// What a texture became.
#[derive(Clone, Copy, Debug)]
enum Map {
    None,
    Asset(Handle<Texture>),
    Image(usize),
}

struct Textures<'d, 'a, 'f> {
    doc: &'d Doc<'a>,
    files: &'f mut dyn Files,
    images: Vec<RgbaImage>,
    /// Per texture object: what it became.
    seen: BTreeMap<i64, Map>,
}

/// The material properties textures connect to, and which map they are.
fn map_slot(property: &str) -> Option<usize> {
    match property {
        "DiffuseColor"
        | "Maya|TEX_color_map"
        | "Maya|baseColor"
        | "3dsMax|Parameters|base_color_map" => Some(0),
        "NormalMap" | "Bump" | "Maya|TEX_normal_map" | "3dsMax|Parameters|bump_map" => Some(1),
        "EmissiveColor"
        | "EmissiveFactor"
        | "Maya|TEX_emissive_map"
        | "3dsMax|Parameters|emission_map" => Some(2),
        _ => None,
    }
}

impl Textures<'_, '_, '_> {
    fn material(&mut self, id: i64) -> (Material, MaterialImages) {
        let doc = self.doc;
        let obj = &doc.objects[&id];
        let n = obj.node;
        let color = n
            .p_vec3("DiffuseColor")
            .or_else(|| n.p_vec3("Diffuse"))
            .or_else(|| n.p_vec3("Maya|baseColor"))
            .unwrap_or([0.8; 3]);
        let factor = n.p_f64("DiffuseFactor").unwrap_or(1.0);
        let alpha = match (n.p_f64("Opacity"), n.p_f64("TransparencyFactor")) {
            (Some(opacity), _) => opacity,
            (None, Some(f)) => {
                let tc = n.p_vec3("TransparentColor").unwrap_or([1.0; 3]);
                1.0 - f * (tc[0] + tc[1] + tc[2]) / 3.0
            }
            (None, None) => 1.0,
        }
        .clamp(0.0, 1.0);
        let byte = |v: f64| (v.clamp(0.0, 1.0) * 255.0).round() as u8;
        let base = color.map(|v| byte(v * factor));
        let emissive =
            n.p_vec3("EmissiveColor").or_else(|| n.p_vec3("Emissive")).unwrap_or([0.0; 3]);
        let mut out = Material {
            surface: if alpha < 1.0 { Surface::Transparent } else { Surface::Opaque },
            base_color: [base[0], base[1], base[2], byte(alpha)],
            emission: emissive.map(byte),
            emission_intensity: n.p_f64("EmissiveFactor").unwrap_or(1.0).max(0.0) as f32,
            ..Material::default()
        };
        if let Some(r) = n.p_f64("Maya|roughness") {
            out.smoothness = (1.0 - r).clamp(0.0, 1.0) as f32;
        } else if let Some(s) = n.p_f64("ShininessExponent").or_else(|| n.p_f64("Shininess")) {
            // A Phong exponent, 0 to 100 as most tools write it.
            out.smoothness = (s / 100.0).clamp(0.0, 1.0).sqrt() as f32;
        }
        if let Some(m) = n.p_f64("Maya|metallic") {
            out.metallic = m.clamp(0.0, 1.0) as f32;
        }

        let mut images = MaterialImages::default();
        let label = format!("material `{}`", obj.name);
        let textures: Vec<(i64, Option<&str>)> = doc.kids(id, "Texture").collect();
        for (texture, property) in textures {
            let Some(slot) = property.and_then(map_slot) else {
                log::debug!("FBX {label}: ignoring a texture on {property:?}");
                continue;
            };
            let map = self.texture(texture, &label);
            let (handle, image) = match slot {
                0 => (&mut out.base_map, &mut images.base_map),
                1 => (&mut out.normal_map, &mut images.normal_map),
                _ => (&mut out.emission_map, &mut images.emission_map),
            };
            if !handle.is_none() || image.is_some() {
                continue;
            }
            match map {
                Map::Asset(h) => *handle = h,
                Map::Image(i) => *image = Some(i),
                Map::None => continue,
            }
            let tex = doc.objects[&texture].node;
            if slot == 0 {
                // The texture is the colour (exporters write their default
                // grey beside it); the alpha stays.
                out.base_color = [255, 255, 255, out.base_color[3]];
                if let Some(s) = tex.p_vec3("Scaling") {
                    out.tiling = [s[0] as f32, s[1] as f32];
                }
                if let Some(t) = tex.p_vec3("Translation") {
                    out.offset = [t[0] as f32, t[1] as f32];
                }
            }
            if slot == 2 && out.emission == [0; 3] {
                // An emission map with a black colour would show nothing.
                out.emission = [255; 3];
            }
        }
        (out, images)
    }

    /// The texture's image: a texture asset found by its file name, else
    /// the image embedded in its `Video`.
    fn texture(&mut self, id: i64, material: &str) -> Map {
        if let Some(&map) = self.seen.get(&id) {
            return map;
        }
        let map = self.find(id, material);
        self.seen.insert(id, map);
        map
    }

    fn find(&mut self, id: i64, material: &str) -> Map {
        let doc = self.doc;
        let texture = &doc.objects[&id];
        let video = doc.kids(id, "Video").next().map(|(v, _)| doc.objects[&v].node);
        let mut written: Vec<String> = file_names(texture.node)
            .into_iter()
            .chain(video.map(file_names).into_iter().flatten())
            .flatten()
            .filter(|s| !s.is_empty())
            .map(|s| s.replace('\\', "/"))
            .collect();
        written.dedup();
        let candidates = texture_candidates(&written, self.files.model_path().as_deref());
        for path in &candidates {
            if let Ok(handle) = self.files.texture(path) {
                return Map::Asset(handle);
            }
        }
        let content = video.and_then(|v| match v.child("Content")?.props.first()? {
            Prop::Bytes(b) if !b.is_empty() => Some(b),
            _ => None,
        });
        if let Some(bytes) = content {
            match decode_image_to_rgba(bytes) {
                Ok(image) => {
                    self.images.push(image);
                    return Map::Image(self.images.len() - 1);
                }
                Err(e) => {
                    log::warn!(
                        "FBX {material}: skipping the embedded image of `{}`: {e}",
                        texture.name
                    );
                    return Map::None;
                }
            }
        }
        log::warn!(
            "FBX {material}: skipping texture `{}`: no image found (looked for {})",
            texture.name,
            if candidates.is_empty() { "no file name".to_owned() } else { candidates.join(", ") }
        );
        Map::None
    }
}

/// The file names a `Texture` or `Video` gives, as written.
fn file_names(n: &Node) -> [Option<&str>; 4] {
    [
        n.string("RelativeFilename"),
        n.string("FileName"),
        n.string("Filename"),
        n.p("Path").and_then(|p| p.props.get(4)?.as_str()),
    ]
}

/// Where a texture's file may be, relative to the FBX file: its relative
/// path as written, then its file name next to the model, in the model's
/// `.fbm` folder and in `textures/`.
fn texture_candidates(written: &[String], model_path: Option<&str>) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut push = |p: String| {
        if !p.is_empty() && !out.contains(&p) {
            out.push(p);
        }
    };
    let absolute = |p: &str| p.starts_with('/') || p.as_bytes().get(1) == Some(&b':');
    for path in written {
        if !absolute(path) {
            push(path.trim_start_matches("./").to_owned());
        }
    }
    let stem = model_path.and_then(|p| {
        let file = p.rsplit('/').next()?;
        Some(file.rsplit_once('.').map_or(file, |(s, _)| s).to_owned())
    });
    for path in written {
        let Some(name) = path.rsplit('/').next().filter(|n| !n.is_empty()) else { continue };
        push(name.to_owned());
        if let Some(stem) = &stem {
            push(format!("{stem}.fbm/{name}"));
        }
        push(format!("textures/{name}"));
        push(format!("Textures/{name}"));
    }
    out
}

/// The relative paths of the image files an FBX file names (its textures'
/// `RelativeFilename`s, else their file names), for copying them along
/// with it. Empty if the file can't be read.
pub fn fbx_texture_files(bytes: &[u8]) -> Vec<String> {
    let Ok((_, nodes)) = parse(bytes) else { return Vec::new() };
    let doc = Doc::new(&nodes);
    let mut out = Vec::new();
    for id in doc.of_class("Texture").chain(doc.of_class("Video")) {
        let node = doc.objects[&id].node;
        for name in ["RelativeFilename", "FileName", "Filename"] {
            if let Some(path) = node.string(name).filter(|s| !s.is_empty()) {
                let path = path.replace('\\', "/");
                if !out.contains(&path) {
                    out.push(path);
                }
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn close(a: &[f64], b: &[f64]) -> bool {
        a.len() == b.len() && a.iter().zip(b).all(|(x, y)| (x - y).abs() < 1e-6)
    }

    #[test]
    fn rotation_orders_apply_the_first_axis_first() {
        // XYZ: X by 90 then Z by 90 takes +Y to +Z, then +Z stays.
        let m = euler([90.0, 0.0, 90.0], 0);
        assert!(close(&point(&m, [0.0, 1.0, 0.0]), &[0.0, 0.0, 1.0]));
        // ZYX: Z first takes +Y to -X, then X leaves it.
        let m = euler([90.0, 0.0, 90.0], 5);
        assert!(close(&point(&m, [0.0, 1.0, 0.0]), &[-1.0, 0.0, 0.0]));
    }

    #[test]
    fn decomposing_gives_back_translation_rotation_and_scale() {
        let m = chain(&[
            translate([1.0, 2.0, 3.0]),
            euler([30.0, 45.0, 60.0], 0),
            scale([2.0, 3.0, 4.0]),
        ]);
        let t = decompose(&m);
        let back = t.matrix();
        for c in 0..4 {
            for r in 0..4 {
                assert!((f64::from(back[c][r]) - m[c][r]).abs() < 1e-5, "{back:?} vs {m:?}");
            }
        }
        assert_eq!(t.translation, [1.0, 2.0, 3.0]);
    }

    #[test]
    fn ascii_arrays_comments_and_booleans_parse() {
        let text = "; FBX 7.4.0 project file\nFBXHeaderExtension:  {\n\tFBXVersion: 7400\n}\n\
                    Objects:  {\n\tGeometry: 10, \"Geometry::Box\", \"Mesh\" {\n\
                    \t\tVertices: *6 {\n\t\t\ta: 0,0.5,1,\n2,-3e2,4\n\t\t}\n\
                    \t\tFlag: T\n\t}\n}\n";
        let (version, nodes) = parse(text.as_bytes()).unwrap();
        assert_eq!(version, 7400);
        let doc = Doc::new(&nodes);
        let geometry = &doc.objects[&10];
        assert_eq!(
            (geometry.class, geometry.name.as_str(), geometry.sub),
            ("Geometry", "Box", "Mesh")
        );
        assert_eq!(&*geometry.node.floats("Vertices").unwrap(), &[0.0, 0.5, 1.0, 2.0, -300.0, 4.0]);
        assert_eq!(geometry.node.child("Flag").unwrap().props, vec![Prop::Int(1)]);
    }

    #[test]
    fn curves_hold_interpolate_and_follow_tangents() {
        let curve = Curve {
            times: vec![0.0, 1.0, 2.0, 3.0],
            values: vec![0.0, 10.0, 20.0, 0.0],
            interp: vec![Interp::Linear, Interp::Constant, Interp::Cubic, Interp::Linear],
            right: vec![0.0, 0.0, 0.0, 0.0],
            next_left: vec![0.0, 0.0, 0.0, 0.0],
        };
        assert_eq!(curve.eval(-1.0), 0.0);
        assert_eq!(curve.eval(0.5), 5.0);
        assert_eq!(curve.eval(1.5), 10.0);
        // Flat tangents: halfway is halfway, and it eases.
        assert!((curve.eval(2.5) - 10.0).abs() < 1e-9);
        assert!(curve.eval(2.1) > 19.0);
        assert_eq!(curve.eval(9.0), 0.0);
    }

    #[test]
    fn textures_are_looked_for_next_to_the_model() {
        let written = ["C:/art/wood.png".to_owned(), "maps\\stone.jpg".replace('\\', "/")];
        let found = texture_candidates(&written, Some("models/ship.fbx"));
        assert_eq!(found[0], "maps/stone.jpg");
        assert!(found.contains(&"wood.png".to_owned()));
        assert!(found.contains(&"ship.fbm/wood.png".to_owned()));
        assert!(found.contains(&"textures/stone.jpg".to_owned()));
        assert!(!found.iter().any(|p| p.contains(':')));
    }
}
