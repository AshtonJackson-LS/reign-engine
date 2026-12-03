//! glTF 2.0 (`.gltf` and `.glb`) import into a [`Mesh`].
//!
//! The scene's node tree is flattened: every mesh a node uses is baked into
//! one [`Mesh`] with the node's world transform applied, and each triangle
//! primitive becomes a [`SubMesh`] (runs of the same material are merged).
//! The file's materials become [`Material`]s, with their textures as
//! handles to texture assets or as decoded embedded images. A skinned
//! model's first skin becomes a [`Skeleton`] (skinned vertices stay in
//! bind space, the rest are bound rigidly to a joint) and its animations
//! [`Animation`]s. See the [`crate::mesh`] docs for the rules.

use std::borrow::Cow;

use gltf::material::AlphaMode;
use gltf::mesh::Mode;

use gltf::animation::util::ReadOutputs;

use crate::mesh::{Files, MaterialImages, Mesh, SubMesh, add, cross, normalize, smooth_normals};
use crate::skeleton::{Channel, Interpolation, Property, affine_inverse};
use crate::{Animation, Joint, Skeleton, Transform3};
use crate::{
    AssetError, Handle, Material, MaterialShader, MetallicChannels, RgbaImage, Surface, Texture,
    decode_image_to_rgba,
};

/// How deep a node tree may go: deeper means a cycle (which glTF forbids)
/// or a file not worth importing.
const MAX_DEPTH: usize = 256;

/// A column-major 4x4 matrix, as glTF stores them: `m[column][row]`.
type Mat4 = [[f32; 4]; 4];

const IDENTITY: Mat4 =
    [[1.0, 0.0, 0.0, 0.0], [0.0, 1.0, 0.0, 0.0], [0.0, 0.0, 1.0, 0.0], [0.0, 0.0, 0.0, 1.0]];

/// Whether `bytes` look like glTF: a binary `.glb` (magic `glTF`) or JSON
/// (an object, so it can't be an OBJ file).
pub(crate) fn is_gltf(bytes: &[u8]) -> bool {
    let text = bytes.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(bytes);
    bytes.starts_with(b"glTF") || text.iter().find(|b| !b.is_ascii_whitespace()) == Some(&b'{')
}

/// Imports a `.gltf` or `.glb`. `files` reads external buffers and looks
/// up external textures by their path relative to the glTF file (already
/// percent-decoded).
pub(crate) fn import(bytes: &[u8], files: &mut dyn Files) -> Result<Mesh, AssetError> {
    let gltf::Gltf { document: gltf, blob } =
        gltf::Gltf::from_slice(bytes).map_err(|e| AssetError(format!("glTF: {e}")))?;
    let mut blob = blob.map(Cow::Owned);
    let mut buffers: Vec<Cow<'static, [u8]>> = Vec::new();
    for buffer in gltf.buffers() {
        let data = match buffer.source() {
            gltf::buffer::Source::Bin => blob.take().ok_or_else(|| {
                AssetError(format!(
                    "buffer {} uses the GLB binary chunk, but there is none",
                    buffer.index()
                ))
            })?,
            gltf::buffer::Source::Uri(uri) => match uri.strip_prefix("data:") {
                Some(data) => Cow::Owned(
                    data_uri(data)
                        .map_err(|e| AssetError(format!("buffer {}: {e}", buffer.index())))?,
                ),
                None => files.read(&relative_uri(uri, "buffer")?)?,
            },
        };
        if data.len() < buffer.length() {
            return Err(AssetError(format!(
                "buffer {} has {} bytes, but the file says {}",
                buffer.index(),
                data.len(),
                buffer.length()
            )));
        }
        buffers.push(data);
    }

    let mut textures = Textures {
        buffers: &buffers,
        files,
        images: Vec::new(),
        seen: vec![None; gltf.images().len()],
    };
    let mut mesh = Mesh::default();
    for material in gltf.materials() {
        let (material, images) = textures.material(&material);
        mesh.materials.push(material);
        mesh.material_images.push(images);
    }
    mesh.images = textures.images;

    let roots: Vec<gltf::Node> = match gltf.default_scene().or_else(|| gltf.scenes().next()) {
        Some(scene) => scene.nodes().collect(),
        None => {
            // No scene: every node that isn't another's child.
            let mut child = vec![false; gltf.nodes().len()];
            for node in gltf.nodes() {
                for c in node.children() {
                    child[c.index()] = true;
                }
            }
            gltf.nodes().filter(|n| !child[n.index()]).collect()
        }
    };
    let rig = Rig::new(&gltf, &roots, &buffers)?;
    let mut out = Builder { mesh, buffers: &buffers, rig, warned_joints: false };
    for node in roots {
        out.node(&node, &IDENTITY, 0)?;
    }
    let mut mesh = out.mesh;
    match out.rig {
        Some(rig) => {
            mesh.animations = animations(&gltf, &rig, &buffers);
            mesh.skeleton = Some(rig.skeleton);
        }
        None if gltf.animations().len() > 0 => {
            log::warn!("glTF: ignoring the animations: only skinned models' animations import");
        }
        None => {}
    }
    Ok(mesh)
}

/// The skeleton of the skin a model is bound to, and how its nodes map to
/// joints.
struct Rig {
    skeleton: Skeleton,
    /// The glTF skin.
    skin: usize,
    /// Per glTF node: its joint, if it is one.
    node_joint: Vec<Option<usize>>,
    /// Per joint of the glTF skin (the numbers in `JOINTS_0`): its joint.
    skin_joints: Vec<usize>,
    /// Per glTF node: its parent.
    parents: Vec<Option<usize>>,
    /// Each joint's skin matrix at the rest pose.
    rest_skin: Vec<Mat4>,
    /// The joint for unskinned vertices outside the skeleton, once made.
    static_joint: Option<usize>,
}

impl Rig {
    /// The rig of the first skin a mesh in the scene uses, if any.
    fn new(
        gltf: &gltf::Document,
        roots: &[gltf::Node],
        buffers: &[Cow<'static, [u8]>],
    ) -> Result<Option<Rig>, AssetError> {
        // The skins used by the meshes of the nodes the scene reaches.
        let mut used = Vec::new();
        let mut stack: Vec<(gltf::Node, usize)> = roots.iter().map(|n| (n.clone(), 0)).collect();
        while let Some((node, depth)) = stack.pop() {
            if depth > MAX_DEPTH {
                continue;
            }
            if let (Some(skin), Some(_)) = (node.skin(), node.mesh()) {
                used.push(skin.index());
            }
            stack.extend(node.children().map(|c| (c, depth + 1)));
        }
        used.sort_unstable();
        used.dedup();
        let Some(&skin_index) = used.first() else { return Ok(None) };
        if used.len() > 1 {
            log::warn!(
                "glTF: the model uses {} skins; only the first is imported (meshes bound to \
                 the others are imported unskinned, in their bind pose)",
                used.len()
            );
        }
        let Some(skin) = gltf.skins().nth(skin_index) else { return Ok(None) };

        let nodes: Vec<gltf::Node> = gltf.nodes().collect();
        let mut parents = vec![None; nodes.len()];
        for node in &nodes {
            for child in node.children() {
                parents[child.index()] = Some(node.index());
            }
        }
        let locals: Vec<Mat4> = nodes.iter().map(|n| n.transform().matrix()).collect();
        let chain = |node: usize| -> Result<Vec<usize>, AssetError> {
            let mut chain = vec![node];
            while let Some(p) = parents[*chain.last().unwrap_or(&node)] {
                if chain.len() > MAX_DEPTH {
                    return Err(AssetError(format!(
                        "the node tree is deeper than {MAX_DEPTH} (a cycle?)"
                    )));
                }
                chain.push(p);
            }
            chain.reverse();
            Ok(chain)
        };
        let world = |node: usize| -> Result<Mat4, AssetError> {
            Ok(chain(node)?.iter().fold(IDENTITY, |m, &n| mul(&m, &locals[n])))
        };

        // The skin's joints and every node between them and their common
        // root, so every joint's parent is a joint.
        let skin_nodes: Vec<usize> = skin.joints().map(|j| j.index()).collect();
        if skin_nodes.is_empty() {
            log::warn!("glTF: skin {skin_index} has no joints; importing the model unskinned");
            return Ok(None);
        }
        let chains = skin_nodes.iter().map(|&n| chain(n)).collect::<Result<Vec<_>, _>>()?;
        let mut common = chains[0].len();
        for c in &chains[1..] {
            common = common.min(c.iter().zip(&chains[0]).take_while(|(a, b)| a == b).count());
        }
        // The lowest common ancestor is the root if it is a joint, else
        // its children on the way to the joints are.
        let start = match common {
            0 => 0,
            n if skin_nodes.contains(&chains[0][n - 1]) => n - 1,
            n => n,
        };
        let above = start.checked_sub(1).map(|i| chains[0][i]);
        let mut include = vec![false; nodes.len()];
        for c in &chains {
            for &n in &c[start..] {
                include[n] = true;
            }
        }
        let root_transform = match above {
            Some(n) => world(n)?,
            None => IDENTITY,
        };

        // Parents first, in the file's child order.
        let mut order = Vec::new();
        let mut stack: Vec<usize> = match above {
            Some(n) => nodes[n].children().map(|c| c.index()).collect(),
            None => (0..nodes.len()).filter(|&n| parents[n].is_none()).collect(),
        };
        stack.retain(|&n| include[n]);
        stack.reverse();
        while let Some(n) = stack.pop() {
            if order.contains(&n) {
                continue;
            }
            order.push(n);
            let mut children: Vec<usize> =
                nodes[n].children().map(|c| c.index()).filter(|&c| include[c]).collect();
            children.reverse();
            stack.extend(children);
        }
        if order.len() > usize::from(u16::MAX) {
            return Err(AssetError(format!("the skeleton has {} joints, too many", order.len())));
        }
        let mut node_joint = vec![None; nodes.len()];
        for (i, &n) in order.iter().enumerate() {
            node_joint[n] = Some(i);
        }

        let mut inverse_binds: Vec<Option<Mat4>> = vec![None; nodes.len()];
        let reader = skin.reader(|b| buffers.get(b.index()).map(|d| &d[..]));
        match reader.read_inverse_bind_matrices() {
            Some(matrices) => {
                for (&n, m) in skin_nodes.iter().zip(matrices) {
                    inverse_binds[n] = Some(m);
                }
            }
            // The spec's default: identity, the joints' bind pose is the
            // mesh's space.
            None => skin_nodes.iter().for_each(|&n| inverse_binds[n] = Some(IDENTITY)),
        }
        let joints = order
            .iter()
            .map(|&n| {
                let node = &nodes[n];
                let (translation, rotation, scale) = node.transform().decomposed();
                Ok(Joint {
                    name: node.name().map_or_else(|| format!("node {n}"), str::to_owned),
                    parent: parents[n].and_then(|p| node_joint[p]),
                    rest: Transform3 { translation, rotation, scale },
                    // Not in the skin: still where it rests.
                    inverse_bind: match inverse_binds[n] {
                        Some(m) => m,
                        None => affine_inverse(&world(n)?),
                    },
                })
            })
            .collect::<Result<Vec<_>, AssetError>>()?;
        let skeleton = Skeleton { joints, root_transform };
        let rest_skin = skeleton.skin_matrices(&skeleton.rest_pose());
        let skin_joints = skin_nodes.iter().map(|&n| node_joint[n].unwrap_or(0)).collect();
        Ok(Some(Rig {
            skeleton,
            skin: skin_index,
            node_joint,
            skin_joints,
            parents,
            rest_skin,
            static_joint: None,
        }))
    }

    /// The joint an unskinned mesh on `node` moves with: the nearest joint
    /// at or above it, else a joint that never moves.
    fn rigid_joint(&mut self, node: usize) -> usize {
        let mut at = Some(node);
        for _ in 0..=MAX_DEPTH {
            let Some(n) = at else { break };
            if let Some(joint) = self.node_joint[n] {
                return joint;
            }
            at = self.parents[n];
        }
        *self.static_joint.get_or_insert_with(|| {
            let skeleton = &mut self.skeleton;
            skeleton.joints.push(Joint {
                name: STATIC_JOINT.to_owned(),
                parent: None,
                rest: Transform3::IDENTITY,
                inverse_bind: affine_inverse(&skeleton.root_transform),
            });
            self.rest_skin.push(IDENTITY);
            skeleton.joints.len() - 1
        })
    }
}

/// The name of the joint unskinned meshes outside the skeleton are bound
/// to in a skinned model.
const STATIC_JOINT: &str = "(static)";

/// The model's animations, keeping the channels that move the rig's joints.
fn animations(gltf: &gltf::Document, rig: &Rig, buffers: &[Cow<'static, [u8]>]) -> Vec<Animation> {
    let mut out = Vec::new();
    for animation in gltf.animations() {
        let name = animation
            .name()
            .map_or_else(|| format!("Animation {}", animation.index()), str::to_owned);
        let (mut morphs, mut elsewhere) = (0, 0);
        let mut channels = Vec::new();
        for channel in animation.channels() {
            let target = channel.target();
            let property = match target.property() {
                gltf::animation::Property::Translation => Property::Translation,
                gltf::animation::Property::Rotation => Property::Rotation,
                gltf::animation::Property::Scale => Property::Scale,
                gltf::animation::Property::MorphTargetWeights => {
                    morphs += 1;
                    continue;
                }
            };
            let Some(joint) = rig.node_joint.get(target.node().index()).copied().flatten() else {
                elsewhere += 1;
                continue;
            };
            let interpolation = match channel.sampler().interpolation() {
                gltf::animation::Interpolation::Step => Interpolation::Step,
                gltf::animation::Interpolation::Linear => Interpolation::Linear,
                gltf::animation::Interpolation::CubicSpline => Interpolation::CubicSpline,
            };
            let reader = channel.reader(|b| buffers.get(b.index()).map(|d| &d[..]));
            let times: Vec<f32> = reader.read_inputs().map(Iterator::collect).unwrap_or_default();
            let xyz = |v: [f32; 3]| [v[0], v[1], v[2], 0.0];
            let values: Vec<[f32; 4]> = match reader.read_outputs() {
                Some(ReadOutputs::Translations(v)) => v.map(xyz).collect(),
                Some(ReadOutputs::Scales(v)) => v.map(xyz).collect(),
                Some(ReadOutputs::Rotations(v)) => v.into_f32().collect(),
                _ => Vec::new(),
            };
            let per_key = if interpolation == Interpolation::CubicSpline { 3 } else { 1 };
            let sorted = times.windows(2).all(|w| w[0] <= w[1]);
            if times.is_empty()
                || values.len() != times.len() * per_key
                || !sorted
                || times.iter().any(|t| !t.is_finite())
            {
                log::warn!(
                    "glTF animation `{name}`: skipping channel {}: its keys are unreadable",
                    channel.index()
                );
                continue;
            }
            channels.push(Channel { joint, property, interpolation, times, values });
        }
        if morphs > 0 {
            log::warn!("glTF animation `{name}`: ignoring {morphs} morph target weight channels");
        }
        if elsewhere > 0 {
            log::warn!(
                "glTF animation `{name}`: ignoring {elsewhere} channels on nodes that aren't joints"
            );
        }
        if channels.is_empty() {
            log::warn!("glTF animation `{name}`: skipped: it moves no joint");
            continue;
        }
        let duration =
            channels.iter().filter_map(|c| c.times.last()).fold(0.0f32, |a, &b| a.max(b));
        out.push(Animation { name, duration, channels });
    }
    out
}

struct Builder<'b> {
    mesh: Mesh,
    buffers: &'b [Cow<'static, [u8]>],
    rig: Option<Rig>,
    /// Whether a joint number outside the skin has been warned about.
    warned_joints: bool,
}

impl Builder<'_> {
    fn node(&mut self, node: &gltf::Node, parent: &Mat4, depth: usize) -> Result<(), AssetError> {
        if depth > MAX_DEPTH {
            return Err(AssetError(format!("the node tree is deeper than {MAX_DEPTH} (a cycle?)")));
        }
        let world = mul(parent, &node.transform().matrix());
        if let Some(mesh) = node.mesh() {
            for primitive in mesh.primitives() {
                self.primitive(node, &mesh, &primitive, &world)?;
            }
        }
        for child in node.children() {
            self.node(&child, &world, depth + 1)?;
        }
        Ok(())
    }

    fn primitive(
        &mut self,
        node: &gltf::Node,
        mesh: &gltf::Mesh,
        primitive: &gltf::Primitive,
        world: &Mat4,
    ) -> Result<(), AssetError> {
        let name = || mesh.name().map_or_else(|| format!("mesh {}", mesh.index()), str::to_owned);
        let mode = primitive.mode();
        if !matches!(mode, Mode::Triangles | Mode::TriangleStrip | Mode::TriangleFan) {
            log::warn!(
                "glTF: skipping primitive {} of {}: {mode:?} isn't triangles",
                primitive.index(),
                name()
            );
            return Ok(());
        }
        let buffers = self.buffers;
        let reader = primitive.reader(|b| buffers.get(b.index()).map(|d| &d[..]));
        let Some(positions) = reader.read_positions() else {
            log::warn!(
                "glTF: skipping primitive {} of {}: no positions",
                primitive.index(),
                name()
            );
            return Ok(());
        };
        // In a skinned model, skinned vertices stay in bind space (the
        // joints place them; their node's transform is ignored) and the
        // others are bound to one joint, placed so the rest pose leaves
        // them where their node puts them.
        let skin = match &mut self.rig {
            Some(rig)
                if node.skin().map(|s| s.index()) == Some(rig.skin)
                    && reader.read_joints(0).is_some()
                    && reader.read_weights(0).is_some() =>
            {
                Some(None)
            }
            Some(rig) => {
                let joint = rig.rigid_joint(node.index());
                Some(Some((joint, mul(&affine_inverse(&rig.rest_skin[joint]), world))))
            }
            None => None,
        };
        let world = &match skin {
            Some(None) => IDENTITY,
            Some(Some((_, m))) => m,
            None => *world,
        };
        let positions: Vec<[f32; 3]> = positions.map(|p| transform_point(world, p)).collect();
        let count = positions.len() as u32;
        let corners: Vec<u32> = match reader.read_indices() {
            Some(indices) => indices.into_u32().collect(),
            None => (0..count).collect(),
        };
        if let Some(&bad) = corners.iter().find(|&&i| i >= count) {
            return Err(AssetError(format!(
                "primitive {} of {} has index {bad}, but only {count} vertices",
                primitive.index(),
                name()
            )));
        }
        let mut triangles = triangulate(mode, &corners);
        if determinant3(world) < 0.0 {
            // A mirroring transform turns the faces inside out; flip them
            // back to counter-clockwise.
            for t in triangles.as_chunks_mut::<3>().0 {
                t.swap(1, 2);
            }
        }
        let normals: Vec<[f32; 3]> = match reader.read_normals() {
            Some(normals) => normals.map(|n| transform_normal(world, n)).collect(),
            None => smooth_normals(&positions, &triangles),
        };
        let uvs: Vec<[f32; 2]> = match reader.read_tex_coords(0) {
            Some(uvs) => uvs.into_f32().collect(),
            None => Vec::new(),
        };

        let base = self.mesh.positions.len() as u32;
        let vertex_count = positions.len();
        match skin {
            Some(None) => self.skin_vertices(primitive, &reader, vertex_count, &name),
            Some(Some((joint, _))) => {
                let joint = joint as u16;
                self.mesh.joints.extend(std::iter::repeat_n([joint, 0, 0, 0], vertex_count));
                self.mesh.weights.extend(std::iter::repeat_n([1.0, 0.0, 0.0, 0.0], vertex_count));
            }
            None => {}
        }
        self.mesh.positions.extend(positions);
        self.mesh.normals.extend(normals);
        self.mesh.normals.resize(self.mesh.positions.len(), [0.0, 1.0, 0.0]);
        let uv_start = self.mesh.uvs.len();
        self.mesh.uvs.extend(uvs.into_iter().take(vertex_count));
        self.mesh.uvs.resize(uv_start + vertex_count, [0.0, 0.0]);
        let start = self.mesh.indices.len() as u32;
        self.mesh.indices.extend(triangles.iter().map(|i| base + i));
        let added = self.mesh.indices.len() as u32 - start;
        if added == 0 {
            return Ok(());
        }

        let material = primitive.material();
        let material_index = material.index();
        let material = match (material_index, material.name()) {
            (Some(_), Some(name)) => name.to_owned(),
            (Some(i), None) => format!("material {i}"),
            (None, _) => String::new(),
        };
        match self.mesh.submeshes.last_mut() {
            Some(last)
                if last.material_index == material_index
                    && last.material == material
                    && last.start + last.count == start =>
            {
                last.count += added;
            }
            _ => {
                self.mesh.submeshes.push(SubMesh { material, start, count: added, material_index })
            }
        }
        Ok(())
    }
}

impl<'b> Builder<'b> {
    /// Appends a skinned primitive's joints (as skeleton joints) and
    /// normalised weights, one per vertex.
    fn skin_vertices<'a, 's, F>(
        &mut self,
        primitive: &gltf::Primitive,
        reader: &gltf::mesh::Reader<'a, 's, F>,
        vertex_count: usize,
        name: &dyn Fn() -> String,
    ) where
        F: Clone + Fn(gltf::Buffer<'a>) -> Option<&'s [u8]>,
    {
        let Some(rig) = &self.rig else { return };
        if reader.read_joints(1).is_some() {
            log::warn!(
                "glTF: primitive {} of {} has more than four joints per vertex; only the \
                 first four (JOINTS_0) are used",
                primitive.index(),
                name()
            );
        }
        let joints: Vec<[u16; 4]> =
            reader.read_joints(0).map(|j| j.into_u16().collect()).unwrap_or_default();
        let weights: Vec<[f32; 4]> =
            reader.read_weights(0).map(|w| w.into_f32().collect()).unwrap_or_default();
        for v in 0..vertex_count {
            let slots = joints.get(v).copied().unwrap_or_default();
            let mut w = weights.get(v).copied().unwrap_or_default();
            let mut out = [0u16; 4];
            for i in 0..4 {
                match rig.skin_joints.get(usize::from(slots[i])) {
                    Some(&joint) => out[i] = joint as u16,
                    None => {
                        if w[i] != 0.0 && !self.warned_joints {
                            self.warned_joints = true;
                            log::warn!(
                                "glTF: primitive {} of {} uses joint {} of a skin with {}; \
                                 its weight is dropped",
                                primitive.index(),
                                name(),
                                slots[i],
                                rig.skin_joints.len()
                            );
                        }
                        w[i] = 0.0;
                    }
                }
                if !w[i].is_finite() || w[i] < 0.0 {
                    w[i] = 0.0;
                }
            }
            let sum: f32 = w.iter().sum();
            let w = if sum > 0.0 { w.map(|x| x / sum) } else { [1.0, 0.0, 0.0, 0.0] };
            // Unused slots (and a vertex with no weight) point at joint 0.
            for i in 0..4 {
                if w[i] == 0.0 || sum <= 0.0 {
                    out[i] = 0;
                }
            }
            self.mesh.joints.push(out);
            self.mesh.weights.push(w);
        }
    }
}

/// What a glTF texture became.
#[derive(Clone, Copy, Debug)]
enum Map {
    /// Nothing usable: a warning was logged.
    None,
    /// A texture asset next to the model.
    Asset(Handle<Texture>),
    /// An embedded image, decoded into [`Mesh::images`] at this index.
    Image(usize),
}

/// Turns glTF materials into [`Material`]s, finding or decoding their
/// textures, each image once.
struct Textures<'a, 'f> {
    buffers: &'a [Cow<'static, [u8]>],
    files: &'f mut dyn Files,
    /// The embedded images decoded so far.
    images: Vec<RgbaImage>,
    /// Per glTF image: what it became, once looked at.
    seen: Vec<Option<Map>>,
}

impl Textures<'_, '_> {
    fn material(&mut self, m: &gltf::Material) -> (Material, MaterialImages) {
        let label = m.name().map_or_else(
            || format!("material {}", m.index().unwrap_or_default()),
            |n| format!("material `{n}`"),
        );
        let pbr = m.pbr_metallic_roughness();
        let [r, g, b, a] = pbr.base_color_factor();
        let mut out = Material {
            shader: if m.unlit() { MaterialShader::Unlit } else { MaterialShader::Lit },
            surface: match m.alpha_mode() {
                AlphaMode::Blend => Surface::Transparent,
                AlphaMode::Opaque | AlphaMode::Mask => Surface::Opaque,
            },
            base_color: [srgb_byte(r), srgb_byte(g), srgb_byte(b), unit_byte(a)],
            metallic: pbr.metallic_factor().clamp(0.0, 1.0),
            smoothness: 1.0 - pbr.roughness_factor().clamp(0.0, 1.0),
            emission: m.emissive_factor().map(srgb_byte),
            emission_intensity: m.emissive_strength().unwrap_or(1.0).max(0.0),
            alpha_clip: match m.alpha_mode() {
                AlphaMode::Mask => m.alpha_cutoff().unwrap_or(0.5).clamp(0.0, 1.0),
                _ => 0.0,
            },
            double_sided: m.double_sided(),
            ..Material::default()
        };
        let mut images = MaterialImages::default();
        if let Some(info) = pbr.base_color_texture() {
            uv_set(&label, "base colour", info.tex_coord());
            let map = self.map(&info.texture(), &label);
            set(map, &mut out.base_map, &mut images.base_map);
            if let Some(transform) = info.texture_transform() {
                out.tiling = transform.scale();
                out.offset = transform.offset();
                if transform.rotation() != 0.0 {
                    log::warn!("glTF {label}: ignoring the base colour texture's rotation");
                }
            }
        }
        if let Some(normal) = m.normal_texture() {
            uv_set(&label, "normal", normal.tex_coord());
            let map = self.map(&normal.texture(), &label);
            set(map, &mut out.normal_map, &mut images.normal_map);
        }
        if let Some(info) = pbr.metallic_roughness_texture() {
            uv_set(&label, "metallic-roughness", info.tex_coord());
            // The factors stay multipliers: metallic × B, roughness
            // (1 - smoothness) × G.
            out.metallic_channels = MetallicChannels::Gltf;
            let map = self.map(&info.texture(), &label);
            set(map, &mut out.metallic_map, &mut images.metallic_map);
        }
        if let Some(occlusion) = m.occlusion_texture() {
            uv_set(&label, "occlusion", occlusion.tex_coord());
            out.occlusion_strength = occlusion.strength().clamp(0.0, 1.0);
            let map = self.map(&occlusion.texture(), &label);
            set(map, &mut out.occlusion_map, &mut images.occlusion_map);
        }
        if let Some(info) = m.emissive_texture() {
            uv_set(&label, "emissive", info.tex_coord());
            let map = self.map(&info.texture(), &label);
            set(map, &mut out.emission_map, &mut images.emission_map);
        }
        (out, images)
    }

    /// The texture's image, found or decoded once.
    fn map(&mut self, texture: &gltf::Texture, material: &str) -> Map {
        let image = texture.source();
        let index = image.index();
        if let Some(Some(map)) = self.seen.get(index) {
            return *map;
        }
        let map = self.image(&image, material);
        if let Some(seen) = self.seen.get_mut(index) {
            *seen = Some(map);
        }
        map
    }

    fn image(&mut self, image: &gltf::Image, material: &str) -> Map {
        let label = image.name().map_or_else(
            || format!("image {}", image.index()),
            |n| format!("image {} (`{n}`)", image.index()),
        );
        let skip = |why: String| {
            log::warn!("glTF {material}: skipping {label}: {why}");
            Map::None
        };
        let buffers = self.buffers;
        let bytes: Cow<'_, [u8]> = match image.source() {
            gltf::image::Source::View { view, .. } => {
                let range = view.offset()..view.offset() + view.length();
                match buffers.get(view.buffer().index()).and_then(|b| b.get(range)) {
                    Some(bytes) => Cow::Borrowed(bytes),
                    None => return skip("its buffer view is out of range".to_owned()),
                }
            }
            gltf::image::Source::Uri { uri, .. } => match uri.strip_prefix("data:") {
                Some(data) => match data_uri(data) {
                    Ok(bytes) => Cow::Owned(bytes),
                    Err(e) => return skip(e),
                },
                None => {
                    let path = match relative_uri(uri, "image") {
                        Ok(path) => path,
                        Err(e) => return skip(e.0),
                    };
                    return match self.files.texture(&path) {
                        Ok(handle) => Map::Asset(handle),
                        Err(e) => skip(e.0),
                    };
                }
            },
        };
        // PNG or JPEG, told apart by their bytes (a `mimeType` can be wrong).
        match decode_image_to_rgba(&bytes) {
            Ok(decoded) => {
                self.images.push(decoded);
                Map::Image(self.images.len() - 1)
            }
            Err(e) => skip(e.to_string()),
        }
    }
}

/// Puts what a texture became in the material's handle or its embedded
/// image index.
fn set(map: Map, handle: &mut Handle<Texture>, image: &mut Option<usize>) {
    match map {
        Map::Asset(h) => *handle = h,
        Map::Image(i) => *image = Some(i),
        Map::None => {}
    }
}

/// Warns about a texture on a UV set other than the first, which isn't
/// imported (it is drawn with the first).
fn uv_set(material: &str, map: &str, set: u32) {
    if set != 0 {
        log::warn!("glTF {material}: the {map} texture uses TEXCOORD_{set}; using TEXCOORD_0");
    }
}

/// A linear colour channel (0 to 1) as an sRGB byte.
fn srgb_byte(linear: f32) -> u8 {
    let c = linear.clamp(0.0, 1.0);
    let s = if c <= 0.003_130_8 { c * 12.92 } else { 1.055 * c.powf(1.0 / 2.4) - 0.055 };
    unit_byte(s)
}

/// 0 to 1 as 0 to 255.
fn unit_byte(v: f32) -> u8 {
    (v.clamp(0.0, 1.0) * 255.0).round() as u8
}

/// A primitive's corners as a triangle list, counter-clockwise as written.
fn triangulate(mode: Mode, corners: &[u32]) -> Vec<u32> {
    match mode {
        Mode::TriangleStrip => (0..corners.len().saturating_sub(2))
            .flat_map(|i| {
                // Every other triangle of a strip is wound the other way.
                if i % 2 == 0 {
                    [corners[i], corners[i + 1], corners[i + 2]]
                } else {
                    [corners[i + 1], corners[i], corners[i + 2]]
                }
            })
            .collect(),
        Mode::TriangleFan => (1..corners.len().saturating_sub(1))
            .flat_map(|i| [corners[0], corners[i], corners[i + 1]])
            .collect(),
        _ => corners[..corners.len() / 3 * 3].to_vec(),
    }
}

/// `a * b`.
fn mul(a: &Mat4, b: &Mat4) -> Mat4 {
    let mut out = [[0.0; 4]; 4];
    for (c, column) in out.iter_mut().enumerate() {
        for (r, value) in column.iter_mut().enumerate() {
            *value = (0..4).map(|k| a[k][r] * b[c][k]).sum();
        }
    }
    out
}

fn transform_point(m: &Mat4, p: [f32; 3]) -> [f32; 3] {
    let row = |r: usize| m[0][r] * p[0] + m[1][r] * p[1] + m[2][r] * p[2] + m[3][r];
    [row(0), row(1), row(2)]
}

/// The upper 3x3's columns.
fn columns(m: &Mat4) -> [[f32; 3]; 3] {
    [0, 1, 2].map(|c| [m[c][0], m[c][1], m[c][2]])
}

fn determinant3(m: &Mat4) -> f32 {
    let [a, b, c] = columns(m);
    let n = cross(b, c);
    a[0] * n[0] + a[1] * n[1] + a[2] * n[2]
}

/// `n` through the inverse transpose of `m`'s upper 3x3, at unit length.
///
/// The inverse transpose's columns are `b × c`, `c × a` and `a × b` (for
/// columns `a`, `b`, `c`) over the determinant; only its sign matters once
/// the result is normalised.
fn transform_normal(m: &Mat4, n: [f32; 3]) -> [f32; 3] {
    let [a, b, c] = columns(m);
    let scale = |v: [f32; 3], s: f32| [v[0] * s, v[1] * s, v[2] * s];
    let out =
        add(add(scale(cross(b, c), n[0]), scale(cross(c, a), n[1])), scale(cross(a, b), n[2]));
    let sign = if determinant3(m) < 0.0 { -1.0 } else { 1.0 };
    normalize(scale(out, sign))
}

/// The bytes of a `data:` URI (after `data:`): base64 only, as glTF
/// writers use.
fn data_uri(data: &str) -> Result<Vec<u8>, String> {
    let (header, payload) = data.split_once(',').ok_or("a data URI needs a comma")?;
    if !header.ends_with(";base64") {
        return Err("only base64 data URIs are supported".to_owned());
    }
    base64(payload)
}

/// Standard base64, padding optional, whitespace ignored.
fn base64(text: &str) -> Result<Vec<u8>, String> {
    let mut out = Vec::with_capacity(text.len() / 4 * 3);
    let (mut bits, mut have) = (0u32, 0u32);
    for c in text.bytes() {
        let v = match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' | b'-' => 62,
            b'/' | b'_' => 63,
            b'=' => break,
            c if c.is_ascii_whitespace() => continue,
            c => return Err(format!("`{}` isn't base64", c as char)),
        };
        bits = (bits << 6) | u32::from(v);
        have += 6;
        if have >= 8 {
            have -= 8;
            out.push((bits >> have) as u8);
        }
    }
    Ok(out)
}

/// An external buffer's or image's (`what`) URI as a relative path:
/// percent-decoded, with absolute paths and other schemes refused (they
/// could point anywhere, and couldn't be packed).
fn relative_uri(uri: &str, what: &str) -> Result<String, AssetError> {
    let refuse = || {
        AssetError(format!(
            "{what} `{uri}`: only data: URIs and paths relative to the glTF file are supported"
        ))
    };
    if uri.starts_with('/') || uri.starts_with('\\') || uri.contains(':') {
        return Err(refuse());
    }
    let bytes = uri.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && let Some(hex) = uri.get(i + 1..i + 3)
            && let Ok(b) = u8::from_str_radix(hex, 16)
        {
            out.push(b);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).map_err(|_| refuse())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn close(a: [f32; 3], b: [f32; 3]) -> bool {
        a.iter().zip(b).all(|(x, y)| (x - y).abs() < 1e-5)
    }

    #[test]
    fn base64_decodes_with_and_without_padding() {
        assert_eq!(base64("aGVsbG8=").unwrap(), b"hello");
        assert_eq!(base64("aGVsbG8").unwrap(), b"hello");
        assert_eq!(base64("AAEC/w==").unwrap(), [0, 1, 2, 255]);
        assert!(base64("a*b").is_err());
        assert_eq!(data_uri("application/octet-stream;base64,AAEC").unwrap(), [0, 1, 2]);
        assert!(data_uri("text/plain,abc").is_err());
    }

    #[test]
    fn linear_colours_become_srgb_bytes() {
        assert_eq!([0.0, 0.5, 1.0, 2.0, -1.0].map(srgb_byte), [0, 188, 255, 255, 0]);
        assert_eq!(srgb_byte(0.002), 7);
        assert_eq!([0.0, 0.5, 1.0].map(unit_byte), [0, 128, 255]);
    }

    #[test]
    fn uris_are_decoded_and_must_be_relative() {
        assert_eq!(relative_uri("my%20ship.bin", "buffer").unwrap(), "my ship.bin");
        assert_eq!(relative_uri("../shared/a.bin", "buffer").unwrap(), "../shared/a.bin");
        for bad in ["/etc/a.bin", "C:/a.bin", "http://example.com/a.bin", "file:///a.bin"] {
            assert!(relative_uri(bad, "image").is_err(), "{bad}");
        }
    }

    #[test]
    fn strips_and_fans_become_triangle_lists() {
        assert_eq!(triangulate(Mode::TriangleStrip, &[0, 1, 2, 3, 4]), [0, 1, 2, 2, 1, 3, 2, 3, 4]);
        assert_eq!(triangulate(Mode::TriangleFan, &[0, 1, 2, 3]), [0, 1, 2, 0, 2, 3]);
        assert_eq!(triangulate(Mode::Triangles, &[0, 1, 2, 3]), [0, 1, 2]);
        assert!(triangulate(Mode::TriangleStrip, &[0, 1]).is_empty());
    }

    #[test]
    fn normals_follow_the_inverse_transpose() {
        // A quarter turn about +y takes +z to +x.
        let s = std::f32::consts::FRAC_1_SQRT_2;
        let node = gltf::scene::Transform::Decomposed {
            translation: [5.0, 0.0, 0.0],
            rotation: [0.0, s, 0.0, s],
            scale: [1.0, 1.0, 1.0],
        };
        let m = node.matrix();
        assert!(close(transform_normal(&m, [0.0, 0.0, 1.0]), [1.0, 0.0, 0.0]));
        assert!(close(transform_point(&m, [0.0, 0.0, 1.0]), [6.0, 0.0, 0.0]));
        // Squashing x tilts a diagonal normal towards x, not away.
        let squash = gltf::scene::Transform::Decomposed {
            translation: [0.0; 3],
            rotation: [0.0, 0.0, 0.0, 1.0],
            scale: [0.5, 1.0, 1.0],
        }
        .matrix();
        let n = transform_normal(&squash, normalize([1.0, 1.0, 0.0]));
        assert!(close(n, normalize([2.0, 1.0, 0.0])), "{n:?}");
        // A mirror keeps normals pointing out of the mirrored surface.
        let mirror = gltf::scene::Transform::Decomposed {
            translation: [0.0; 3],
            rotation: [0.0, 0.0, 0.0, 1.0],
            scale: [-1.0, 1.0, 1.0],
        }
        .matrix();
        assert!(determinant3(&mirror) < 0.0);
        assert!(close(transform_normal(&mirror, [1.0, 0.0, 0.0]), [-1.0, 0.0, 0.0]));
        assert_eq!(mul(&IDENTITY, &m), m);
    }

    #[test]
    fn strips_without_a_scene_or_normals_import_and_points_are_skipped() {
        let mut buffer = Vec::new();
        for v in [0f32, 0., 0., 1., 0., 0., 0., 1., 0., 1., 1., 0.] {
            buffer.extend(v.to_le_bytes());
        }
        let json = r#"{
  "asset": { "version": "2.0" },
  "nodes": [{ "mesh": 0, "rotation": [0, 0.70710677, 0, 0.70710677] }],
  "meshes": [{ "primitives": [
    { "attributes": { "POSITION": 0 }, "mode": 5 },
    { "attributes": { "POSITION": 0 }, "mode": 0 }
  ] }],
  "buffers": [{ "uri": "strip.bin", "byteLength": 48 }],
  "bufferViews": [{ "buffer": 0, "byteLength": 48 }],
  "accessors": [{ "bufferView": 0, "componentType": 5126, "count": 4, "type": "VEC3",
                  "min": [0, 0, 0], "max": [1, 1, 0] }]
}"#;
        assert!(is_gltf(json.as_bytes()) && !is_gltf(b"v 0 0 0\n"));
        let mut asked = Vec::new();
        let mesh = Mesh::from_gltf(json.as_bytes(), |path| {
            asked.push(path.to_owned());
            Ok(Cow::Owned(buffer.clone()))
        })
        .unwrap();
        assert_eq!(asked, ["strip.bin"]);
        assert_eq!(mesh.indices, [0, 1, 2, 2, 1, 3]);
        assert_eq!(
            mesh.submeshes,
            [SubMesh { material: String::new(), start: 0, count: 6, material_index: None }]
        );
        assert!(mesh.materials.is_empty() && mesh.images.is_empty());
        // The quarter turn about +y takes the strip's +z face to +x.
        assert!(close(mesh.positions[1], [0.0, 0.0, -1.0]), "{:?}", mesh.positions);
        assert!(mesh.normals.iter().all(|&n| close(n, [1.0, 0.0, 0.0])), "{:?}", mesh.normals);
        assert!(Mesh::from_gltf(b"{ not json", |_| unreachable!()).is_err());
    }

    /// Standard padded base64, for building test files.
    fn encode_base64(bytes: &[u8]) -> String {
        const ABC: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
        let mut out = String::new();
        for chunk in bytes.chunks(3) {
            let b = [chunk[0], *chunk.get(1).unwrap_or(&0), *chunk.get(2).unwrap_or(&0)];
            let n = u32::from(b[0]) << 16 | u32::from(b[1]) << 8 | u32::from(b[2]);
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

    fn floats(out: &mut Vec<u8>, values: &[f32]) {
        for v in values {
            out.extend(v.to_le_bytes());
        }
    }

    fn close_n(a: &[f32], b: &[f32]) -> bool {
        a.len() == b.len() && a.iter().zip(b).all(|(x, y)| (x - y).abs() < 1e-4)
    }

    /// An armature (moved back 3) holding a two-joint spine, a quad skinned
    /// to it (its node's own transform must be ignored), a triangle on the
    /// upper joint and a triangle beside the skeleton, with an animation
    /// that bends the spine 90° about +z over a second and steps the hip
    /// forward at 0.75 s.
    fn rigged() -> Mesh {
        let mut b = Vec::new();
        // 0: quad positions (lower edge on the hip, upper on the spine).
        floats(&mut b, &[-0.5, 0., -3., 0.5, 0., -3., -0.5, 2., -3., 0.5, 2., -3.]);
        // 48: JOINTS_0 (skin slots: 0 is the spine, 1 the hip).
        b.extend([1, 0, 0, 0, 1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0]);
        // 64: WEIGHTS_0: unnormalised, none at all, a blend, full.
        floats(&mut b, &[2., 0., 0., 0., 0., 0., 0., 0., 3., 1., 0., 0., 1., 0., 0., 0.]);
        // 128: inverse binds: spine at (0, 1, -3), hip at (0, 0, -3).
        floats(&mut b, &[1., 0., 0., 0., 0., 1., 0., 0., 0., 0., 1., 0., 0., -1., 3., 1.]);
        floats(&mut b, &[1., 0., 0., 0., 0., 1., 0., 0., 0., 0., 1., 0., 0., 0., 3., 1.]);
        // 256: rotation keys, 264: identity to a quarter turn about +z.
        let s = std::f32::consts::FRAC_1_SQRT_2;
        floats(&mut b, &[0., 1.]);
        floats(&mut b, &[0., 0., 0., 1., 0., 0., s, s]);
        // 296: step keys, 304: translations.
        floats(&mut b, &[0., 0.75]);
        floats(&mut b, &[0., 0., 0., 0., 0., 2.]);
        // 328: a triangle's positions.
        floats(&mut b, &[0., 0., 0., 1., 0., 0., 0., 1., 0.]);
        // 364: quad indices.
        for i in [0u16, 1, 3, 0, 3, 2] {
            b.extend(i.to_le_bytes());
        }
        assert_eq!(b.len(), 376);
        let json = format!(
            r#"{{
  "asset": {{ "version": "2.0" }},
  "scene": 0,
  "scenes": [{{ "nodes": [0] }}],
  "nodes": [
    {{ "name": "Armature", "translation": [0, 0, -3], "children": [1, 2, 4] }},
    {{ "name": "Body", "mesh": 0, "skin": 0, "translation": [100, 0, 0] }},
    {{ "name": "Hip", "children": [3] }},
    {{ "name": "Spine", "translation": [0, 1, 0], "children": [5] }},
    {{ "name": "Ground", "mesh": 1, "translation": [10, 0, 0] }},
    {{ "name": "Prop", "mesh": 1, "translation": [0, 1, 0] }}
  ],
  "skins": [{{ "joints": [3, 2], "inverseBindMatrices": 3 }}],
  "meshes": [
    {{ "primitives": [{{ "attributes": {{ "POSITION": 0, "JOINTS_0": 1, "WEIGHTS_0": 2 }},
                        "indices": 9 }}] }},
    {{ "primitives": [{{ "attributes": {{ "POSITION": 8 }} }}] }}
  ],
  "animations": [{{
    "channels": [
      {{ "sampler": 0, "target": {{ "node": 3, "path": "rotation" }} }},
      {{ "sampler": 1, "target": {{ "node": 2, "path": "translation" }} }},
      {{ "sampler": 0, "target": {{ "node": 0, "path": "rotation" }} }}
    ],
    "samplers": [
      {{ "input": 4, "output": 5 }},
      {{ "input": 6, "output": 7, "interpolation": "STEP" }}
    ]
  }}],
  "buffers": [{{ "uri": "data:application/octet-stream;base64,{}", "byteLength": 376 }}],
  "bufferViews": [
    {{ "buffer": 0, "byteOffset": 0, "byteLength": 48 }},
    {{ "buffer": 0, "byteOffset": 48, "byteLength": 16 }},
    {{ "buffer": 0, "byteOffset": 64, "byteLength": 64 }},
    {{ "buffer": 0, "byteOffset": 128, "byteLength": 128 }},
    {{ "buffer": 0, "byteOffset": 256, "byteLength": 8 }},
    {{ "buffer": 0, "byteOffset": 264, "byteLength": 32 }},
    {{ "buffer": 0, "byteOffset": 296, "byteLength": 8 }},
    {{ "buffer": 0, "byteOffset": 304, "byteLength": 24 }},
    {{ "buffer": 0, "byteOffset": 328, "byteLength": 36 }},
    {{ "buffer": 0, "byteOffset": 364, "byteLength": 12 }}
  ],
  "accessors": [
    {{ "bufferView": 0, "componentType": 5126, "count": 4, "type": "VEC3",
       "min": [-0.5, 0, -3], "max": [0.5, 2, -3] }},
    {{ "bufferView": 1, "componentType": 5121, "count": 4, "type": "VEC4" }},
    {{ "bufferView": 2, "componentType": 5126, "count": 4, "type": "VEC4" }},
    {{ "bufferView": 3, "componentType": 5126, "count": 2, "type": "MAT4" }},
    {{ "bufferView": 4, "componentType": 5126, "count": 2, "type": "SCALAR",
       "min": [0], "max": [1] }},
    {{ "bufferView": 5, "componentType": 5126, "count": 2, "type": "VEC4" }},
    {{ "bufferView": 6, "componentType": 5126, "count": 2, "type": "SCALAR",
       "min": [0], "max": [0.75] }},
    {{ "bufferView": 7, "componentType": 5126, "count": 2, "type": "VEC3" }},
    {{ "bufferView": 8, "componentType": 5126, "count": 3, "type": "VEC3",
       "min": [0, 0, 0], "max": [1, 1, 0] }},
    {{ "bufferView": 9, "componentType": 5123, "count": 6, "type": "SCALAR" }}
  ]
}}"#,
            encode_base64(&b)
        );
        Mesh::from_gltf(json.as_bytes(), |_| unreachable!()).unwrap()
    }

    #[test]
    fn skins_import_as_a_skeleton_with_per_vertex_joints() {
        let mesh = rigged();
        assert!(mesh.is_skinned());
        let skeleton = mesh.skeleton.as_ref().unwrap();
        let names: Vec<&str> = skeleton.joints.iter().map(|j| j.name.as_str()).collect();
        // The hip comes first although the skin lists the spine first; the
        // triangle beside the skeleton gets a joint that never moves.
        assert_eq!(names, ["Hip", "Spine", STATIC_JOINT]);
        let parents: Vec<Option<usize>> = skeleton.joints.iter().map(|j| j.parent).collect();
        assert_eq!(parents, [None, Some(0), None]);
        assert!(close_n(skeleton.root_transform[3].as_slice(), &[0., 0., -3., 1.]));
        assert!(close_n(skeleton.joints[0].inverse_bind[3].as_slice(), &[0., 0., 3., 1.]));
        assert!(close_n(skeleton.joints[1].inverse_bind[3].as_slice(), &[0., -1., 3., 1.]));
        assert_eq!(skeleton.joints[1].rest.translation, [0.0, 1.0, 0.0]);

        // Quad, prop triangle (on the spine), ground triangle (static).
        assert_eq!(mesh.positions.len(), 10);
        assert_eq!((mesh.joints.len(), mesh.weights.len()), (10, 10));
        // Slot 0 is the spine (joint 1), slot 1 the hip (joint 0); unused
        // slots point at joint 0.
        assert_eq!(mesh.joints[..4], [[0, 0, 0, 0], [0, 0, 0, 0], [1, 0, 0, 0], [1, 0, 0, 0]]);
        assert_eq!(mesh.weights[0], [1.0, 0.0, 0.0, 0.0]);
        assert_eq!(mesh.weights[1], [1.0, 0.0, 0.0, 0.0]);
        assert_eq!(mesh.weights[2], [0.75, 0.25, 0.0, 0.0]);
        let quad_top = 3;
        assert!(mesh.joints[4..7].iter().all(|j| *j == [1, 0, 0, 0]));
        assert!(mesh.joints[7..].iter().all(|j| *j == [2, 0, 0, 0]));
        assert!(mesh.weights.iter().all(|w| (w.iter().sum::<f32>() - 1.0).abs() < 1e-6));
        // The skinned quad ignores its node's (100, 0, 0); the triangles
        // are placed by their nodes.
        assert!(close(mesh.positions[quad_top], [0.5, 2.0, -3.0]));
        assert!(close(mesh.positions[4], [0.0, 2.0, -3.0]));
        assert!(close(mesh.positions[7], [10.0, 0.0, -3.0]));

        // At rest every skin matrix is identity: nothing moves.
        let rest = skeleton.skin_matrices(&skeleton.rest_pose());
        assert!(rest.iter().all(|m| close_n(m.as_flattened(), IDENTITY.as_flattened())));
        let moved = mesh.skinned_positions(&rest);
        assert!(mesh.positions.iter().zip(&moved).all(|(&a, &b)| close(a, b)));
    }

    #[test]
    fn animations_sample_rotations_steps_loops_and_clamps() {
        let mesh = rigged();
        let skeleton = mesh.skeleton.as_ref().unwrap();
        assert_eq!(mesh.animations.len(), 1);
        let clip = &mesh.animations[0];
        assert_eq!(clip.name, "Animation 0");
        assert_eq!(clip.duration, 1.0);
        // The armature's channel isn't on a joint.
        assert_eq!(clip.channels.len(), 2);
        assert_eq!(clip.channels[0].joint, 1);
        assert_eq!(clip.channels[0].property, Property::Rotation);
        assert_eq!(clip.channels[0].interpolation, Interpolation::Linear);
        assert_eq!(clip.channels[1].joint, 0);
        assert_eq!(clip.channels[1].interpolation, Interpolation::Step);

        let eighth = std::f32::consts::FRAC_PI_8;
        let half_way = [0.0, 0.0, eighth.sin(), eighth.cos()];
        let pose = clip.sample(skeleton, 0.5, false);
        assert!(close_n(&pose[1].rotation, &half_way), "{:?}", pose[1]);
        assert_eq!(pose[1].translation, [0.0, 1.0, 0.0]);
        // The step hasn't happened yet; it has at 0.8.
        assert_eq!(pose[0].translation, [0.0, 0.0, 0.0]);
        assert_eq!(clip.sample(skeleton, 0.8, false)[0].translation, [0.0, 0.0, 2.0]);
        // Looping wraps 1.5 to 0.5; without, 2.0 clamps to the end.
        assert!(close_n(&clip.sample(skeleton, 1.5, true)[1].rotation, &half_way));
        let s = std::f32::consts::FRAC_1_SQRT_2;
        let end = clip.sample(skeleton, 2.0, false);
        assert!(close_n(&end[1].rotation, &[0.0, 0.0, s, s]));
        assert_eq!(end[0].translation, [0.0, 0.0, 2.0]);
        assert_eq!(clip.sample(skeleton, -1.0, false), clip.sample(skeleton, 0.0, false));

        // At the end the spine (now at (0, 1, -1)) has turned a quarter
        // about +z: the quad's top corner, (0.5, 1) from it, goes to
        // (-1, 0.5) from it; the prop follows; the ground stays.
        let moved = mesh.skinned_positions(&skeleton.skin_matrices(&end));
        assert!(close(moved[3], [-1.0, 1.5, -1.0]), "{:?}", moved[3]);
        assert!(close(moved[0], [-0.5, 0.0, -1.0]), "{:?}", moved[0]);
        assert!(close(moved[4], [-1.0, 1.0, -1.0]), "{:?}", moved[4]);
        assert!(close(moved[7], mesh.positions[7]));
    }

    #[test]
    fn unskinned_models_have_no_skeleton_and_ignore_animations() {
        let mut b = Vec::new();
        floats(&mut b, &[0., 0., 0., 1., 0., 0., 0., 1., 0., 0., 1.]);
        let json = format!(
            r#"{{
  "asset": {{ "version": "2.0" }},
  "nodes": [{{ "mesh": 0, "translation": [0, 0, 5] }}],
  "meshes": [{{ "primitives": [{{ "attributes": {{ "POSITION": 0 }} }}] }}],
  "animations": [{{
    "channels": [{{ "sampler": 0, "target": {{ "node": 0, "path": "scale" }} }}],
    "samplers": [{{ "input": 1, "output": 0 }}]
  }}],
  "buffers": [{{ "uri": "data:application/octet-stream;base64,{}", "byteLength": 44 }}],
  "bufferViews": [{{ "buffer": 0, "byteLength": 36 }},
                  {{ "buffer": 0, "byteOffset": 36, "byteLength": 8 }}],
  "accessors": [
    {{ "bufferView": 0, "componentType": 5126, "count": 3, "type": "VEC3",
       "min": [0, 0, 0], "max": [1, 1, 0] }},
    {{ "bufferView": 1, "componentType": 5126, "count": 2, "type": "SCALAR",
       "min": [0], "max": [1] }}
  ]
}}"#,
            encode_base64(&b)
        );
        let mesh = Mesh::from_gltf(json.as_bytes(), |_| unreachable!()).unwrap();
        assert!(!mesh.is_skinned() && mesh.skeleton.is_none());
        assert!(mesh.joints.is_empty() && mesh.weights.is_empty() && mesh.animations.is_empty());
        assert!(close(mesh.positions[1], [1.0, 0.0, 5.0]));
    }
}
