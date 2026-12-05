//! FBX import: binary (7.4 compressed, 7.5 with 64-bit offsets) and ASCII
//! files written by the small writer below, checked for geometry, axes and
//! units, materials and textures, skinning and animation.

use std::path::PathBuf;

use reign_assets::{
    AssetDb, AssetKind, Guid, Handle, KTIME_PER_SECOND, Mesh, Texture, fbx_texture_files,
};

/// Writes FBX files: the binary format's node records (optionally
/// zlib-compressed arrays) and the same tree as ASCII.
mod writer {
    /// A property.
    #[derive(Clone, Debug)]
    pub enum P {
        I(i32),
        L(i64),
        D(f64),
        S(String),
        /// An object name: `name\0\x01class` (binary), `class::name` (ASCII).
        Name(&'static str, String),
        R(Vec<u8>),
        Ds(Vec<f64>),
        Is(Vec<i32>),
        Ls(Vec<i64>),
        Fs(Vec<f32>),
    }

    #[derive(Clone, Debug)]
    pub struct N {
        pub name: String,
        pub props: Vec<P>,
        pub children: Vec<N>,
    }

    pub fn n(name: &str, props: Vec<P>, children: Vec<N>) -> N {
        N { name: name.to_owned(), props, children }
    }

    pub fn s(text: &str) -> P {
        P::S(text.to_owned())
    }

    /// `P: name, type, label, flags, values...` in `Properties70`.
    pub fn p(name: &str, ty: &str, values: Vec<P>) -> N {
        let mut props = vec![s(name), s(ty), s(""), s("A")];
        props.extend(values);
        n("P", props, vec![])
    }

    pub fn p3(name: &str, v: [f64; 3]) -> N {
        p(name, "Vector3D", v.iter().map(|&x| P::D(x)).collect())
    }

    pub fn pi(name: &str, v: i32) -> N {
        p(name, "int", vec![P::I(v)])
    }

    pub fn pd(name: &str, v: f64) -> N {
        p(name, "double", vec![P::D(v)])
    }

    pub fn props70(entries: Vec<N>) -> N {
        n("Properties70", vec![], entries)
    }

    pub fn binary(nodes: &[N], version: u32, compress: bool) -> Vec<u8> {
        let mut out = b"Kaydara FBX Binary  \0\x1a\0".to_vec();
        out.extend(version.to_le_bytes());
        let wide = version >= 7500;
        for node in nodes {
            node_bytes(&mut out, node, wide, compress);
        }
        out.extend(vec![0; if wide { 25 } else { 13 }]);
        // A footer, as real files have; the reader stops before it.
        out.extend([0xfa, 0xbc, 0xab, 0x09, 0xd0, 0xc8, 0xd4, 0x66]);
        out.extend(vec![0; 16]);
        out
    }

    fn offset(out: &mut Vec<u8>, v: usize, wide: bool) {
        if wide {
            out.extend((v as u64).to_le_bytes());
        } else {
            out.extend((v as u32).to_le_bytes());
        }
    }

    fn patch(out: &mut [u8], at: usize, v: usize, wide: bool) {
        if wide {
            out[at..at + 8].copy_from_slice(&(v as u64).to_le_bytes());
        } else {
            out[at..at + 4].copy_from_slice(&(v as u32).to_le_bytes());
        }
    }

    fn node_bytes(out: &mut Vec<u8>, node: &N, wide: bool, compress: bool) {
        let w = if wide { 8 } else { 4 };
        let start = out.len();
        offset(out, 0, wide);
        offset(out, node.props.len(), wide);
        offset(out, 0, wide);
        out.push(node.name.len() as u8);
        out.extend(node.name.as_bytes());
        let props = out.len();
        for prop in &node.props {
            prop_bytes(out, prop, compress);
        }
        let list = out.len() - props;
        if !node.children.is_empty() {
            for child in &node.children {
                node_bytes(out, child, wide, compress);
            }
            out.extend(vec![0; 3 * w + 1]);
        }
        let end = out.len();
        patch(out, start, end, wide);
        patch(out, start + 2 * w, list, wide);
    }

    fn array(out: &mut Vec<u8>, code: u8, count: usize, raw: Vec<u8>, compress: bool) {
        out.push(code);
        out.extend((count as u32).to_le_bytes());
        let data = if compress { miniz_oxide::deflate::compress_to_vec_zlib(&raw, 6) } else { raw };
        out.extend(u32::from(compress).to_le_bytes());
        out.extend((data.len() as u32).to_le_bytes());
        out.extend(data);
    }

    fn prop_bytes(out: &mut Vec<u8>, prop: &P, compress: bool) {
        let string = |out: &mut Vec<u8>, code: u8, bytes: &[u8]| {
            out.push(code);
            out.extend((bytes.len() as u32).to_le_bytes());
            out.extend(bytes);
        };
        match prop {
            P::I(v) => {
                out.push(b'I');
                out.extend(v.to_le_bytes());
            }
            P::L(v) => {
                out.push(b'L');
                out.extend(v.to_le_bytes());
            }
            P::D(v) => {
                out.push(b'D');
                out.extend(v.to_le_bytes());
            }
            P::S(t) => string(out, b'S', t.as_bytes()),
            P::Name(class, name) => string(out, b'S', format!("{name}\0\x01{class}").as_bytes()),
            P::R(b) => string(out, b'R', b),
            P::Ds(v) => array(
                out,
                b'd',
                v.len(),
                v.iter().flat_map(|x| x.to_le_bytes()).collect(),
                compress,
            ),
            P::Fs(v) => array(
                out,
                b'f',
                v.len(),
                v.iter().flat_map(|x| x.to_le_bytes()).collect(),
                compress,
            ),
            P::Is(v) => array(
                out,
                b'i',
                v.len(),
                v.iter().flat_map(|x| x.to_le_bytes()).collect(),
                compress,
            ),
            P::Ls(v) => array(
                out,
                b'l',
                v.len(),
                v.iter().flat_map(|x| x.to_le_bytes()).collect(),
                compress,
            ),
        }
    }

    pub fn ascii(nodes: &[N]) -> String {
        let mut out = String::from("; FBX 7.4.0 project file\n; written by the Reign tests\n\n");
        for node in nodes {
            node_text(&mut out, node, 0);
        }
        out
    }

    fn list<T: std::fmt::Debug>(v: &[T]) -> (usize, String) {
        (v.len(), v.iter().map(|x| format!("{x:?}")).collect::<Vec<_>>().join(","))
    }

    fn node_text(out: &mut String, node: &N, depth: usize) {
        let tab = "\t".repeat(depth);
        let array = node.props.iter().find_map(|p| match p {
            P::Ds(v) => Some(list(v)),
            P::Fs(v) => Some(list(v)),
            P::Is(v) => Some(list(v)),
            P::Ls(v) => Some(list(v)),
            _ => None,
        });
        if let Some((count, values)) = array {
            out.push_str(&format!(
                "{tab}{}: *{count} {{\n{tab}\ta: {values}\n{tab}}}\n",
                node.name
            ));
            return;
        }
        let props: Vec<String> = node
            .props
            .iter()
            .map(|p| match p {
                P::I(v) => v.to_string(),
                P::L(v) => v.to_string(),
                P::D(v) => format!("{v:?}"),
                P::S(t) => format!("\"{t}\""),
                P::Name(class, name) => format!("\"{class}::{name}\""),
                P::R(_) => "\"\"".to_owned(),
                _ => unreachable!(),
            })
            .collect();
        out.push_str(&format!("{tab}{}: {}", node.name, props.join(", ")));
        if node.children.is_empty() {
            out.push('\n');
        } else {
            out.push_str(" {\n");
            for child in &node.children {
                node_text(out, child, depth + 1);
            }
            out.push_str(&format!("{tab}}}\n"));
        }
    }
}

use writer::{N, P, n, p, p3, pd, pi, props70, s};

/// A whole file: header, axes and units, objects and connections.
struct Scene {
    /// `UpAxis`, `UpAxisSign`, `FrontAxis`, `FrontAxisSign`, `CoordAxis`,
    /// `CoordAxisSign`.
    axes: [i32; 6],
    /// Centimetres per unit.
    unit: f64,
    objects: Vec<N>,
    connections: Vec<N>,
}

const Y_UP: [i32; 6] = [1, 1, 2, 1, 0, 1];
/// 3ds Max's: Z up, -Y front.
const Z_UP: [i32; 6] = [2, 1, 1, -1, 0, 1];

impl Scene {
    fn new(axes: [i32; 6], unit: f64) -> Scene {
        Scene { axes, unit, objects: Vec::new(), connections: Vec::new() }
    }

    fn nodes(&self) -> Vec<N> {
        let [up, up_sign, front, front_sign, coord, coord_sign] = self.axes;
        vec![
            n(
                "FBXHeaderExtension",
                vec![],
                vec![
                    n("FBXHeaderVersion", vec![P::I(1003)], vec![]),
                    n("FBXVersion", vec![P::I(7400)], vec![]),
                ],
            ),
            n(
                "GlobalSettings",
                vec![],
                vec![
                    n("Version", vec![P::I(1000)], vec![]),
                    props70(vec![
                        pi("UpAxis", up),
                        pi("UpAxisSign", up_sign),
                        pi("FrontAxis", front),
                        pi("FrontAxisSign", front_sign),
                        pi("CoordAxis", coord),
                        pi("CoordAxisSign", coord_sign),
                        pd("UnitScaleFactor", self.unit),
                    ]),
                ],
            ),
            n("Objects", vec![], self.objects.clone()),
            n("Connections", vec![], self.connections.clone()),
        ]
    }

    fn binary(&self) -> Vec<u8> {
        writer::binary(&self.nodes(), 7400, true)
    }

    fn oo(&mut self, child: i64, parent: i64) {
        self.connections.push(n("C", vec![s("OO"), P::L(child), P::L(parent)], vec![]));
    }

    fn op(&mut self, child: i64, parent: i64, property: &str) {
        self.connections.push(n(
            "C",
            vec![s("OP"), P::L(child), P::L(parent), s(property)],
            vec![],
        ));
    }

    fn model(&mut self, id: i64, name: &str, sub: &str, props: Vec<N>, parent: i64) {
        let node = n(
            "Model",
            vec![P::L(id), P::Name("Model", name.to_owned()), s(sub)],
            vec![n("Version", vec![P::I(232)], vec![]), props70(props)],
        );
        self.objects.push(node);
        self.oo(id, parent);
    }

    fn geometry(&mut self, id: i64, model: i64, children: Vec<N>) {
        let node =
            n("Geometry", vec![P::L(id), P::Name("Geometry", String::new()), s("Mesh")], children);
        self.objects.push(node);
        self.oo(id, model);
    }

    fn material(&mut self, id: i64, name: &str, props: Vec<N>, model: Option<i64>) {
        let node = n(
            "Material",
            vec![P::L(id), P::Name("Material", name.to_owned()), s("")],
            vec![n("ShadingModel", vec![s("phong")], vec![]), props70(props)],
        );
        self.objects.push(node);
        if let Some(model) = model {
            self.oo(id, model);
        }
    }
}

fn layer(name: &str, mapping: &str, reference: &str, mut arrays: Vec<N>) -> N {
    let mut children = vec![
        n("Version", vec![P::I(101)], vec![]),
        n("MappingInformationType", vec![s(mapping)], vec![]),
        n("ReferenceInformationType", vec![s(reference)], vec![]),
    ];
    children.append(&mut arrays);
    n(name, vec![P::I(0)], children)
}

fn array(name: &str, prop: P) -> N {
    n(name, vec![prop], vec![])
}

fn close(a: &[f32], b: &[f32], eps: f32) -> bool {
    a.len() == b.len() && a.iter().zip(b).all(|(x, y)| (x - y).abs() <= eps)
}

/// A one-unit cube (metres: `UnitScaleFactor` 100) of six quads, with
/// normals per corner and UVs through an index.
fn cube() -> Scene {
    let mut scene = Scene::new(Y_UP, 100.0);
    let v: Vec<f64> = (0..8)
        .flat_map(|i| [i & 1, (i >> 1) & 1, (i >> 2) & 1].map(|b| if b == 1 { 0.5 } else { -0.5 }))
        .collect();
    // Counter-clockwise from outside; each face with its normal.
    let faces: [([i32; 4], [f64; 3]); 6] = [
        ([0, 2, 3, 1], [0.0, 0.0, -1.0]),
        ([4, 5, 7, 6], [0.0, 0.0, 1.0]),
        ([0, 1, 5, 4], [0.0, -1.0, 0.0]),
        ([2, 6, 7, 3], [0.0, 1.0, 0.0]),
        ([0, 4, 6, 2], [-1.0, 0.0, 0.0]),
        ([1, 3, 7, 5], [1.0, 0.0, 0.0]),
    ];
    let mut indices = Vec::new();
    let mut normals = Vec::new();
    let mut uv_index = Vec::new();
    for (corners, normal) in faces {
        for (k, &c) in corners.iter().enumerate() {
            indices.push(if k == 3 { !c } else { c });
            normals.extend(normal);
            uv_index.push(k as i32);
        }
    }
    scene.model(1, "Cube", "Mesh", vec![], 0);
    scene.geometry(
        2,
        1,
        vec![
            array("Vertices", P::Ds(v)),
            array("PolygonVertexIndex", P::Is(indices)),
            layer(
                "LayerElementNormal",
                "ByPolygonVertex",
                "Direct",
                vec![array("Normals", P::Ds(normals))],
            ),
            layer(
                "LayerElementUV",
                "ByPolygonVertex",
                "IndexToDirect",
                vec![
                    array("UV", P::Ds(vec![0.0, 0.0, 1.0, 0.0, 1.0, 1.0, 0.0, 1.0])),
                    array("UVIndex", P::Is(uv_index)),
                ],
            ),
        ],
    );
    scene
}

fn check_cube(mesh: &Mesh) {
    assert_eq!(mesh.triangle_count(), 12);
    assert_eq!(mesh.positions.len(), 24, "each corner has its face's normal");
    assert_eq!(mesh.submeshes.len(), 1);
    for p in &mesh.positions {
        assert!(p.iter().all(|c| (c.abs() - 0.5).abs() < 1e-6), "{p:?}");
    }
    for t in mesh.indices.chunks(3) {
        let [a, b, c] = [0, 1, 2].map(|i| mesh.positions[t[i] as usize]);
        let e1 = [b[0] - a[0], b[1] - a[1], b[2] - a[2]];
        let e2 = [c[0] - a[0], c[1] - a[1], c[2] - a[2]];
        let face = [
            e1[1] * e2[2] - e1[2] * e2[1],
            e1[2] * e2[0] - e1[0] * e2[2],
            e1[0] * e2[1] - e1[1] * e2[0],
        ];
        let n = mesh.normals[t[0] as usize];
        let centre = [0, 1, 2].map(|k| (a[k] + b[k] + c[k]) / 3.0);
        let dot = |u: [f32; 3], v: [f32; 3]| u[0] * v[0] + u[1] * v[1] + u[2] * v[2];
        assert!(dot(face, n) > 0.0, "counter-clockwise from the front");
        assert!(dot(n, centre) > 0.0, "normals point out");
        assert!((dot(n, n) - 1.0).abs() < 1e-5);
    }
    // UV (0, 0) is the texture's bottom-left: v flips to 1.
    let first = mesh.indices[0] as usize;
    assert_eq!(mesh.uvs[first], [0.0, 1.0]);
    assert!(mesh.uvs.iter().all(|uv| uv.iter().all(|c| *c == 0.0 || *c == 1.0)));
    assert!(mesh.skeleton.is_none() && mesh.joints.is_empty() && mesh.animations.is_empty());
}

#[test]
fn a_binary_cube_imports_with_normals_uvs_and_winding() {
    let bytes = cube().binary();
    let mesh = Mesh::from_fbx(&bytes).unwrap();
    check_cube(&mesh);
    assert_eq!(mesh.submeshes[0].material_index, None);
}

#[test]
fn version_7500_uncompressed_and_ascii_files_import_the_same() {
    let scene = cube();
    let compressed = Mesh::from_fbx(&writer::binary(&scene.nodes(), 7400, true)).unwrap();
    let wide = Mesh::from_fbx(&writer::binary(&scene.nodes(), 7500, false)).unwrap();
    let text = writer::ascii(&scene.nodes());
    let ascii = Mesh::from_fbx(text.as_bytes()).unwrap();
    check_cube(&wide);
    check_cube(&ascii);
    assert_eq!(compressed, wide);
    assert_eq!(compressed, ascii);
    // Through the asset loader, told apart from OBJ and glTF by its bytes.
    let meta = reign_assets::Meta::new_for("cube.fbx");
    assert_eq!(meta.importer.kind(), AssetKind::Mesh);
    let loaded = <Mesh as reign_assets::Asset>::load(text.as_bytes(), &meta).unwrap();
    assert_eq!(loaded, compressed);
}

#[test]
fn polygon_materials_become_submeshes_with_the_models_materials() {
    let mut scene = Scene::new(Y_UP, 100.0);
    scene.model(1, "Panel", "Mesh", vec![], 0);
    // Two quads side by side, then a triangle: a pentagon would fan too.
    let v = vec![
        0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 1.0, 1.0, 0.0, 0.0, 1.0, 0.0, 2.0, 0.0, 0.0, 2.0, 1.0, 0.0,
    ];
    scene.geometry(
        2,
        1,
        vec![
            array("Vertices", P::Ds(v)),
            array("PolygonVertexIndex", P::Is(vec![0, 1, 2, !3, 1, 4, 5, !2, 0, 2, !3])),
            n(
                "LayerElementMaterial",
                vec![P::I(0)],
                vec![
                    n("MappingInformationType", vec![s("ByPolygon")], vec![]),
                    n("ReferenceInformationType", vec![s("IndexToDirect")], vec![]),
                    array("Materials", P::Is(vec![0, 1, 0])),
                ],
            ),
        ],
    );
    // An unused material comes first in the file: indices are file order.
    scene.material(9, "Unused", vec![], None);
    scene.material(
        10,
        "Red",
        vec![p3("DiffuseColor", [1.0, 0.0, 0.0]), pd("Opacity", 0.5), pd("Shininess", 25.0)],
        Some(1),
    );
    scene.material(
        11,
        "Glow",
        vec![
            p3("DiffuseColor", [0.0, 0.0, 1.0]),
            pd("DiffuseFactor", 0.5),
            p3("EmissiveColor", [0.0, 1.0, 0.0]),
            pd("EmissiveFactor", 2.0),
        ],
        Some(1),
    );
    let mesh = Mesh::from_fbx(&scene.binary()).unwrap();
    assert_eq!(mesh.triangle_count(), 5);
    assert_eq!(mesh.materials.len(), 3);
    let names: Vec<(&str, Option<usize>, u32)> =
        mesh.submeshes.iter().map(|s| (s.material.as_str(), s.material_index, s.count)).collect();
    assert_eq!(names, [("Red", Some(1), 9), ("Glow", Some(2), 6)]);
    let red = &mesh.materials[1];
    assert_eq!(red.base_color, [255, 0, 0, 128]);
    assert_eq!(red.surface, reign_assets::Surface::Transparent);
    assert!((red.smoothness - 0.5).abs() < 1e-6, "sqrt(25 / 100)");
    let glow = &mesh.materials[2];
    assert_eq!(glow.base_color, [0, 0, 128, 255]);
    assert_eq!((glow.emission, glow.emission_intensity), ([0, 255, 0], 2.0));
    assert_eq!(mesh.submesh_material(&mesh.submeshes[1]), Some(glow));
    // No normals in the file: smooth ones, all +Z for this flat panel.
    assert!(mesh.normals.iter().all(|n| close(n, &[0.0, 0.0, 1.0], 1e-6)), "{:?}", mesh.normals);
}

#[test]
fn z_up_centimetres_become_y_up_metres_through_the_hierarchy() {
    let mut scene = Scene::new(Z_UP, 1.0);
    scene.model(
        1,
        "Base",
        "Null",
        vec![p3("Lcl Translation", [100.0, 0.0, 0.0]), p3("Lcl Scaling", [2.0; 3])],
        0,
    );
    scene.model(2, "Arm", "Mesh", vec![p3("Lcl Rotation", [0.0, 0.0, 90.0])], 1);
    scene.geometry(
        3,
        2,
        vec![
            array("Vertices", P::Ds(vec![10.0, 0.0, 0.0, 0.0, 0.0, 50.0, 0.0, 10.0, 0.0])),
            array("PolygonVertexIndex", P::Is(vec![0, 1, !2])),
            layer(
                "LayerElementNormal",
                "ByControlPoint",
                "Direct",
                vec![array("Normals", P::Ds([0.0, 0.0, 1.0].repeat(3)))],
            ),
        ],
    );
    let mesh = Mesh::from_fbx(&scene.binary()).unwrap();
    // (10, 0, 0) turned 90° about Z is (0, 10, 0); doubled, moved by 100 on
    // X: (100, 20, 0) cm, Z up. Y up, -Y front becomes +Z: (1, 0, -0.2) m.
    assert!(close(&mesh.positions[0], &[1.0, 0.0, -0.2], 1e-6), "{:?}", mesh.positions);
    // (0, 0, 50) is 100 cm above the base: 1 m up.
    assert!(close(&mesh.positions[1], &[1.0, 1.0, 0.0], 1e-6), "{:?}", mesh.positions);
    assert!(mesh.normals.iter().all(|n| close(n, &[0.0, 1.0, 0.0], 1e-6)), "Z up is Y up");
}

#[test]
fn pivots_pre_rotation_and_rotation_order_are_baked_in() {
    let mut scene = Scene::new(Y_UP, 100.0);
    // Turned 90° about Z around the pivot (0, 1, 0).
    scene.model(
        1,
        "Pivoted",
        "Mesh",
        vec![p3("RotationPivot", [0.0, 1.0, 0.0]), p3("Lcl Rotation", [0.0, 0.0, 90.0])],
        0,
    );
    // Pre-rotated 90° about X; then Lcl Rotation (90, 0, 90) in ZYX order:
    // Z first, then X.
    scene.model(
        2,
        "Pre",
        "Mesh",
        vec![
            p3("PreRotation", [90.0, 0.0, 0.0]),
            p3("Lcl Rotation", [90.0, 0.0, 90.0]),
            pi("RotationOrder", 5),
        ],
        0,
    );
    let tri = |id: i64, model: i64, v: Vec<f64>| {
        (
            id,
            model,
            vec![array("Vertices", P::Ds(v)), array("PolygonVertexIndex", P::Is(vec![0, 1, !2]))],
        )
    };
    for (id, model, children) in [
        tri(3, 1, vec![1.0, 1.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 1.0]),
        tri(4, 2, vec![0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0]),
    ] {
        scene.geometry(id, model, children);
    }
    let mesh = Mesh::from_fbx(&scene.binary()).unwrap();
    let at = |i: usize| mesh.positions[i];
    // (1, 1, 0) is (1, 0, 0) from the pivot, turned to (0, 1, 0): (0, 2, 0).
    assert!(close(&at(0), &[0.0, 2.0, 0.0], 1e-6), "{:?}", at(0));
    // Pre (0, 1, 0): Z 90 takes it to (-1, 0, 0), X 90 leaves it, the
    // pre-rotation leaves it.
    let pre = mesh.positions.iter().find(|p| p[0] < -0.5).copied();
    assert!(pre.is_some_and(|p| close(&p, &[-1.0, 0.0, 0.0], 1e-6)), "{:?}", mesh.positions);
    // (1, 0, 0): Z 90 → (0, 1, 0), X 90 → (0, 0, 1), pre X 90 → (0, -1, 0).
    assert!(
        mesh.positions.iter().any(|p| close(p, &[0.0, -1.0, 0.0], 1e-6)),
        "{:?}",
        mesh.positions
    );
}

/// FBX time for `seconds`.
fn ktime(seconds: f64) -> i64 {
    (seconds * KTIME_PER_SECOND).round() as i64
}

fn translation(v: [f64; 3]) -> Vec<f64> {
    let mut m =
        vec![1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0];
    m[12..15].copy_from_slice(&v);
    m
}

/// A two-bone arm in centimetres: Shoulder at (0, 100, 0) under an
/// `Armature` null, Elbow 100 cm along X from it, skinning a strip from
/// x = 0 to 200 cm; the `Wave` clip turns the elbow 90° about Z in one
/// second.
fn arm() -> Scene {
    let mut scene = Scene::new(Y_UP, 1.0);
    scene.model(1, "Armature", "Null", vec![], 0);
    scene.model(2, "Shoulder", "LimbNode", vec![p3("Lcl Translation", [0.0, 100.0, 0.0])], 1);
    scene.model(3, "Elbow", "LimbNode", vec![p3("Lcl Translation", [100.0, 0.0, 0.0])], 2);
    scene.model(4, "Arm", "Mesh", vec![], 0);
    let mut v = Vec::new();
    for x in [0.0, 100.0, 200.0] {
        v.extend([x, 90.0, 0.0, x, 110.0, 0.0]);
    }
    scene.geometry(
        5,
        4,
        vec![
            array("Vertices", P::Ds(v)),
            array("PolygonVertexIndex", P::Is(vec![0, 2, 3, !1, 2, 4, 5, !3])),
        ],
    );
    scene.objects.push(n(
        "Deformer",
        vec![P::L(6), P::Name("Deformer", String::new()), s("Skin")],
        vec![],
    ));
    scene.oo(6, 5);
    for (id, bone, at, indexes, weights) in [
        (7, 2, [0.0, 100.0, 0.0], vec![0, 1, 2, 3], vec![1.0, 1.0, 0.5, 0.5]),
        (8, 3, [100.0, 100.0, 0.0], vec![2, 3, 4, 5], vec![0.5, 0.5, 1.0, 1.0]),
    ] {
        // `Transform` is the mesh's space in the bone's (the mesh is at
        // the origin), `TransformLink` the bone's world at bind time.
        let cluster = n(
            "Deformer",
            vec![P::L(id), P::Name("SubDeformer", String::new()), s("Cluster")],
            vec![
                array("Indexes", P::Is(indexes)),
                array("Weights", P::Ds(weights)),
                array("Transform", P::Ds(translation(at.map(|c| -c)))),
                array("TransformLink", P::Ds(translation(at))),
            ],
        );
        scene.objects.push(cluster);
        scene.oo(id, 6);
        scene.oo(bone, id);
    }
    let stack = n(
        "AnimationStack",
        vec![P::L(20), P::Name("AnimStack", "Wave".to_owned()), s("")],
        vec![props70(vec![
            p("LocalStart", "KTime", vec![P::L(0)]),
            p("LocalStop", "KTime", vec![P::L(ktime(1.0))]),
        ])],
    );
    scene.objects.push(stack);
    scene.objects.push(n(
        "AnimationLayer",
        vec![P::L(21), P::Name("AnimLayer", "Base".to_owned()), s("")],
        vec![],
    ));
    scene.oo(21, 20);
    let node = n(
        "AnimationCurveNode",
        vec![P::L(22), P::Name("AnimCurveNode", "R".to_owned()), s("")],
        vec![props70(vec![pd("d|X", 0.0), pd("d|Y", 0.0), pd("d|Z", 0.0)])],
    );
    scene.objects.push(node);
    scene.oo(22, 21);
    scene.op(22, 3, "Lcl Rotation");
    let curve = n(
        "AnimationCurve",
        vec![P::L(23), P::Name("AnimCurve", String::new()), s("")],
        vec![
            n("Default", vec![P::D(0.0)], vec![]),
            array("KeyTime", P::Ls(vec![0, ktime(1.0)])),
            array("KeyValueFloat", P::Fs(vec![0.0, 90.0])),
            array("KeyAttrFlags", P::Is(vec![0x4])),
            array("KeyAttrDataFloat", P::Fs(vec![0.0; 4])),
            array("KeyAttrRefCount", P::Is(vec![2])),
        ],
    );
    scene.objects.push(curve);
    scene.op(23, 22, "d|Z");
    scene
}

#[test]
fn a_skinned_arm_imports_its_skeleton_weights_and_inverse_binds() {
    let mesh = Mesh::from_fbx(&arm().binary()).unwrap();
    assert!(mesh.is_skinned());
    let skeleton = mesh.skeleton.as_ref().unwrap();
    let joints: Vec<(&str, Option<usize>)> =
        skeleton.joints.iter().map(|j| (j.name.as_str(), j.parent)).collect();
    assert_eq!(joints, [("Shoulder", None), ("Elbow", Some(0))]);
    // Centimetres: the root transform (the armature's, converted) scales.
    assert!(close(&skeleton.root_transform[0], &[0.01, 0.0, 0.0, 0.0], 1e-7));
    assert_eq!(skeleton.joints[1].rest.translation, [100.0, 0.0, 0.0]);
    // In bind space, in metres.
    assert_eq!(mesh.triangle_count(), 4);
    assert_eq!(mesh.positions.len(), 6);
    assert!(
        mesh.positions.iter().any(|p| close(p, &[2.0, 1.1, 0.0], 1e-6)),
        "{:?}",
        mesh.positions
    );
    // The elbow's inverse bind takes the elbow (1, 1, 0) m to its origin.
    let ib = skeleton.joints[1].inverse_bind;
    let moved = [0, 1, 2].map(|r| ib[0][r] * 2.0 + ib[1][r] * 1.0 + ib[3][r]);
    assert!(close(&moved, &[100.0, 0.0, 0.0], 1e-3), "{moved:?}");
    // At rest the skin matrices are identity.
    for m in skeleton.skin_matrices(&skeleton.rest_pose()) {
        let flat: Vec<f32> = m.iter().flatten().copied().collect();
        let id = [1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0];
        assert!(close(&flat, &id, 1e-5), "{flat:?}");
    }
    // The middle vertices are shared half and half; the ends are whole.
    for (p, (joints, weights)) in mesh.positions.iter().zip(mesh.joints.iter().zip(&mesh.weights)) {
        let expected: &[(u16, f32)] = if p[0] < 0.5 {
            &[(0, 1.0)]
        } else if p[0] < 1.5 {
            &[(0, 0.5), (1, 0.5)]
        } else {
            &[(1, 1.0)]
        };
        let mut got: Vec<(u16, f32)> =
            joints.iter().zip(weights).filter(|(_, w)| **w > 0.0).map(|(j, w)| (*j, *w)).collect();
        got.sort_by_key(|(j, _)| *j);
        assert_eq!(got, expected, "vertex {p:?}");
        assert!((weights.iter().sum::<f32>() - 1.0).abs() < 1e-6);
    }
}

#[test]
fn the_arms_animation_is_sampled_into_a_clip() {
    let mesh = Mesh::from_fbx(&arm().binary()).unwrap();
    let skeleton = mesh.skeleton.as_ref().unwrap();
    assert_eq!(mesh.animations.len(), 1);
    let clip = &mesh.animations[0];
    assert_eq!(clip.name, "Wave");
    assert!((clip.duration - 1.0).abs() < 1e-6);
    assert!(clip.channels.iter().all(|c| c.joint == 1 && c.times.len() == 31), "30 a second");
    let tip = mesh.positions.iter().position(|p| close(p, &[2.0, 1.1, 0.0], 1e-6)).unwrap();
    for (time, expected) in [(0.0, [2.0, 1.1, 0.0]), (1.0, [0.9, 2.0, 0.0]), (2.0, [0.9, 2.0, 0.0])]
    {
        let pose = clip.sample(skeleton, time, false);
        let moved = mesh.skinned_positions(&skeleton.skin_matrices(&pose));
        assert!(close(&moved[tip], &expected, 1e-4), "at {time}: {:?}", moved[tip]);
    }
    // Halfway: 45°.
    let pose = clip.sample(skeleton, 0.5, false);
    let r = pose[1].rotation;
    let half = std::f32::consts::FRAC_PI_8;
    assert!(close(&r, &[0.0, 0.0, half.sin(), half.cos()], 1e-4), "{r:?}");
}

#[test]
fn animated_models_without_a_skin_become_rigid_joints() {
    let mut scene = cube();
    scene.objects.push(n(
        "AnimationStack",
        vec![P::L(20), P::Name("AnimStack", "Spin".to_owned()), s("")],
        vec![],
    ));
    scene.objects.push(n(
        "AnimationLayer",
        vec![P::L(21), P::Name("AnimLayer", "Base".to_owned()), s("")],
        vec![],
    ));
    scene.oo(21, 20);
    scene.objects.push(n(
        "AnimationCurveNode",
        vec![P::L(22), P::Name("AnimCurveNode", "T".to_owned()), s("")],
        vec![],
    ));
    scene.oo(22, 21);
    scene.op(22, 1, "Lcl Translation");
    scene.objects.push(n(
        "AnimationCurve",
        vec![P::L(23), P::Name("AnimCurve", String::new()), s("")],
        vec![
            array("KeyTime", P::Ls(vec![0, ktime(2.0)])),
            array("KeyValueFloat", P::Fs(vec![0.0, 4.0])),
        ],
    ));
    scene.op(23, 22, "d|Y");
    let mesh = Mesh::from_fbx(&scene.binary()).unwrap();
    let skeleton = mesh.skeleton.as_ref().unwrap();
    assert_eq!(skeleton.joints.len(), 1);
    assert_eq!(skeleton.joints[0].name, "Cube");
    assert!(mesh.weights.iter().all(|w| *w == [1.0, 0.0, 0.0, 0.0]));
    let clip = &mesh.animations[0];
    assert_eq!((clip.name.as_str(), clip.duration), ("Spin", 2.0));
    let pose = clip.sample(skeleton, 1.0, false);
    let moved = mesh.skinned_positions(&skeleton.skin_matrices(&pose));
    // 2 units up in a metre file, halfway through.
    assert!(moved.iter().zip(&mesh.positions).all(|(m, p)| close(
        m,
        &[p[0], p[1] + 2.0, p[2]],
        1e-5
    )));
}

#[test]
fn unsupported_parts_are_skipped_and_bad_files_are_errors() {
    let mut scene = cube();
    scene.objects.push(n(
        "NodeAttribute",
        vec![P::L(30), P::Name("NodeAttribute", String::new()), s("Camera")],
        vec![],
    ));
    scene.objects.push(n(
        "Geometry",
        vec![P::L(31), P::Name("Geometry", "Smile".to_owned()), s("Shape")],
        vec![],
    ));
    scene.objects.push(n(
        "Geometry",
        vec![P::L(32), P::Name("Geometry", "Curve".to_owned()), s("NurbsCurve")],
        vec![],
    ));
    scene.model(33, "Camera", "Camera", vec![], 0);
    scene.oo(30, 33);
    scene.oo(32, 33);
    check_cube(&Mesh::from_fbx(&scene.binary()).unwrap());

    let bytes = scene.binary();
    for cut in [10, 30, 200, bytes.len() / 2] {
        assert!(Mesh::from_fbx(&bytes[..cut]).is_err(), "cut at {cut}");
    }
    let mut old = bytes.clone();
    old[23..27].copy_from_slice(&6100u32.to_le_bytes());
    assert!(Mesh::from_fbx(&old).unwrap_err().0.contains("too old"));
    let mut corrupt = bytes;
    let at = corrupt.len() / 3;
    corrupt[at..at + 64].fill(0xff);
    let _ = Mesh::from_fbx(&corrupt); // An error or a mesh, never a panic.
    assert!(Mesh::from_fbx(b"; FBX 7.4.0\nObjects: {\n").is_err(), "unclosed");
}

/// A fresh folder under the system temp dir, removed on drop.
struct TempDir(PathBuf);

impl TempDir {
    fn new(name: &str) -> TempDir {
        let dir = std::env::temp_dir().join(format!("reign-fbx-{name}-{}", Guid::new()));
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

fn png(shade: u8) -> Vec<u8> {
    let mut out = Vec::new();
    let mut encoder = png::Encoder::new(&mut out, 2, 2);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    encoder.write_header().unwrap().write_image_data(&[shade; 16]).unwrap();
    out
}

#[test]
fn textures_are_found_next_to_the_file_in_its_fbm_folder_or_embedded() {
    let mut scene = cube();
    scene.material(10, "Wood", vec![], Some(1));
    let texture = |id: i64, name: &str, relative: &str, absolute: &str| {
        n(
            "Texture",
            vec![P::L(id), P::Name("Texture", name.to_owned()), s("")],
            vec![
                props70(vec![p3("Scaling", [2.0, 3.0, 1.0])]),
                n("FileName", vec![s(absolute)], vec![]),
                n("RelativeFilename", vec![s(relative)], vec![]),
            ],
        )
    };
    // Relative and found; absolute, found in `ship.fbm`; embedded only.
    scene.objects.push(texture(11, "wood", "textures\\wood.png", "C:\\Art\\textures\\wood.png"));
    scene.objects.push(texture(12, "bumps", "", "C:\\Art\\bumps.png"));
    scene.objects.push(texture(13, "glow", "gone/glow.png", "/home/art/glow.png"));
    scene.objects.push(n(
        "Video",
        vec![P::L(14), P::Name("Video", "glow".to_owned()), s("Clip")],
        vec![
            n("Content", vec![P::R(png(90))], vec![]),
            n("RelativeFilename", vec![s("gone/glow.png")], vec![]),
        ],
    ));
    scene.op(11, 10, "DiffuseColor");
    scene.op(12, 10, "NormalMap");
    scene.op(13, 10, "EmissiveColor");
    scene.oo(14, 13);
    let bytes = scene.binary();
    assert_eq!(
        fbx_texture_files(&bytes),
        [
            "textures/wood.png",
            "C:/Art/textures/wood.png",
            "C:/Art/bumps.png",
            "gone/glow.png",
            "/home/art/glow.png"
        ]
    );

    let dir = TempDir::new("textures");
    dir.write("models/ship.fbx", &bytes);
    dir.write("models/textures/wood.png", &png(200));
    dir.write("models/ship.fbm/bumps.png", &png(128));
    let db = AssetDb::loose(&dir.0).unwrap();
    assert_eq!(db.kind(db.guid("models/ship.fbx").unwrap()), Some(AssetKind::Mesh));
    let mesh = db.load(db.handle::<Mesh>("models/ship.fbx").unwrap()).unwrap();
    check_cube(&mesh);
    let wood: Handle<Texture> = db.handle("models/textures/wood.png").unwrap();
    let bumps: Handle<Texture> = db.handle("models/ship.fbm/bumps.png").unwrap();
    let material = &mesh.materials[0];
    assert_eq!((material.base_map, material.normal_map), (wood, bumps));
    assert_eq!((material.tiling, material.emission), ([2.0, 3.0], [255, 255, 255]));
    assert_eq!(material.base_color, [255; 4], "a base map makes the colour white");
    assert!(material.emission_map.is_none());
    let glow = mesh.emission_image(0).unwrap();
    assert_eq!((glow.width, glow.height, glow.rgba[0]), (2, 2, 90));
    assert_eq!(mesh.submeshes[0].material_index, Some(0));
    assert_eq!(mesh.submeshes[0].material, "Wood");

    // Without the database only the embedded image is found.
    let alone = Mesh::from_fbx(&bytes).unwrap();
    assert!(alone.materials[0].base_map.is_none() && alone.emission_image(0).is_some());
}
