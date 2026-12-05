//! The Material editor: a `*.material.ron`'s settings on the left, like
//! Unity's material Inspector for URP Lit, and a live preview of it on a
//! sphere or cube on the right (see [`crate::material_preview`]). Drag the
//! preview to swing its light round. Edits show at once; Save writes the
//! file, and everything using the material picks it up as it reloads.

use egui::{Color32, RichText, Sense, Ui, Vec2};
use reign_assets::{
    AssetDb, AssetKind, Guid, Handle, Material, MaterialShader, MetallicChannels, Surface, Texture,
};

use crate::assets_ui::AssetDrag;
use crate::material_preview::{self, PreviewMaps, PreviewSetup, PreviewShape};
use crate::undo::Edits;

/// The preview's width and height in pixels.
const PREVIEW_SIZE: u32 = 200;

#[derive(Default)]
pub struct MaterialEditor {
    open: Option<OpenMaterial>,
    status: Option<String>,
    setup: PreviewSetup,
    preview: Option<egui::TextureHandle>,
    /// What the preview was last drawn from, to draw it again only when
    /// something changes: the material, the setup and its maps' versions.
    drawn: Option<(Material, PreviewSetup, [u32; 5])>,
    /// The game renderer's preview, once the shell has drawn one: a 16:9
    /// frame whose middle square is shown.
    pub gpu_preview: Option<egui::TextureId>,
    /// What the GPU preview was last drawn from.
    gpu_drawn: Option<(Material, PreviewSetup, [u32; 5])>,
    /// The tab was shown this frame, so its preview is worth drawing.
    shown: bool,
}

struct OpenMaterial {
    guid: Guid,
    path: String,
    material: Material,
    saved: Material,
    edits: Edits<Material>,
}

impl MaterialEditor {
    pub fn open(&mut self, db: &AssetDb, guid: Guid) {
        let Some(path) = db.path(guid) else { return };
        match db.load(Handle::<Material>::new(guid)) {
            Ok(material) => {
                let material = (*material).clone();
                self.open = Some(OpenMaterial {
                    guid,
                    path: path.clone(),
                    edits: Edits::new(&material),
                    saved: material.clone(),
                    material,
                });
                self.drawn = None;
                self.status = Some(format!("Opened {path}"));
            }
            Err(e) => self.status = Some(format!("Couldn't open {path}: {e}")),
        }
    }

    /// The material being edited, and whether it has unsaved changes.
    pub fn editing(&self) -> Option<(Guid, bool)> {
        self.open.as_ref().map(|o| (o.guid, o.material != o.saved))
    }

    /// The file changed on disk: take it up, unless there are unsaved edits.
    /// A texture it uses changing redraws the preview.
    pub fn reloaded(&mut self, db: &AssetDb, guid: Guid) {
        if let Some(open) = &self.open
            && open.guid == guid
            && open.material == open.saved
            && db.load(Handle::<Material>::new(guid)).is_ok_and(|m| *m != open.saved)
        {
            self.open(db, guid);
            self.status = Some("Reloaded from disk".into());
        }
        self.drawn = None;
    }

    pub fn undo(&mut self) -> bool {
        self.open.as_mut().is_some_and(|o| o.edits.undo(&mut o.material))
    }

    pub fn redo(&mut self) -> bool {
        self.open.as_mut().is_some_and(|o| o.edits.redo(&mut o.material))
    }

    /// What the shell should draw the GPU preview of now, if the tab was
    /// shown this frame and anything changed since it last did (the
    /// material, the setup, its maps' versions). Each call starts a frame
    /// afresh.
    pub fn gpu_request(&mut self, db: &AssetDb) -> Option<(Material, PreviewSetup)> {
        let shown = std::mem::take(&mut self.shown);
        let open = self.open.as_ref().filter(|_| shown)?;
        let key = (open.material.clone(), self.setup.clone(), versions(db, &open.material));
        if self.gpu_drawn.as_ref() == Some(&key) && self.gpu_preview.is_some() {
            return None;
        }
        self.gpu_drawn = Some(key);
        Some((open.material.clone(), self.setup.clone()))
    }

    pub fn ui(&mut self, ui: &mut Ui, db: &AssetDb) {
        self.shown = true;
        if self.open.is_none() {
            ui.weak(
                "Open a material: double-click one in the Project panel, or make one with \
                 + Create > Material.",
            );
            if let Some(status) = &self.status {
                ui.weak(status);
            }
            return;
        }
        self.toolbar(ui, db);
        egui::Panel::left("material settings").resizable(true).default_size(300.0).show(ui, |ui| {
            egui::ScrollArea::vertical().show(ui, |ui| {
                if let Some(open) = &mut self.open {
                    settings(ui, db, &mut open.material);
                }
            });
        });
        self.preview(ui, db);
        let holding = ui.input(|i| i.pointer.any_down());
        if let Some(open) = &mut self.open {
            open.edits.track(&open.material, holding);
        }
    }

    fn toolbar(&mut self, ui: &mut Ui, db: &AssetDb) {
        let Some(open) = &mut self.open else { return };
        let dirty = open.material != open.saved;
        ui.horizontal_wrapped(|ui| {
            ui.label(
                RichText::new(format!("{}{}", open.path, if dirty { "*" } else { "" })).monospace(),
            );
            ui.separator();
            if ui.add_enabled(open.edits.can_undo(), egui::Button::new("Undo")).clicked() {
                open.edits.undo(&mut open.material);
            }
            if ui.add_enabled(open.edits.can_redo(), egui::Button::new("Redo")).clicked() {
                open.edits.redo(&mut open.material);
            }
            let can_save = dirty && db.root().is_some();
            if ui.add_enabled(can_save, egui::Button::new("Save")).clicked() {
                self.status = Some(match db.write(open.guid, open.material.to_ron().as_bytes()) {
                    Ok(()) => {
                        open.saved = open.material.clone();
                        format!("Saved {}", open.path)
                    }
                    Err(e) => format!("Couldn't save: {e}"),
                });
            }
            if ui.add_enabled(dirty, egui::Button::new("Revert")).clicked() {
                open.material = open.saved.clone();
            }
            if let Some(status) = &self.status {
                ui.weak(status);
            }
        });
        ui.separator();
    }

    fn preview(&mut self, ui: &mut Ui, db: &AssetDb) {
        let Some(open) = &self.open else { return };
        ui.horizontal(|ui| {
            ui.selectable_value(&mut self.setup.shape, PreviewShape::Sphere, "Sphere");
            ui.selectable_value(&mut self.setup.shape, PreviewShape::Cube, "Cube");
            ui.weak("Drag the preview to move its light");
        });
        let image = |handle: Handle<Texture>| {
            if handle.is_none() {
                return (None, 0);
            }
            let version = db.version(handle.guid);
            (db.load(handle).ok(), version)
        };
        let m = &open.material;
        let (base, v0) = image(m.base_map);
        let (normal, v1) = image(m.normal_map);
        let (metallic, v2) = image(m.metallic_map);
        let (occlusion, v3) = image(m.occlusion_map);
        let (emission, v4) = image(m.emission_map);
        let key = (m.clone(), self.setup.clone(), [v0, v1, v2, v3, v4]);
        if let Some(id) = self.gpu_preview {
            // The game's own drawing, 16:9: its middle square.
            let side = ui.available_width().min(ui.available_height()).clamp(64.0, 512.0);
            let inset = (1.0 - 9.0 / 16.0) / 2.0;
            let uv = egui::Rect::from_min_max(egui::pos2(inset, 0.0), egui::pos2(1.0 - inset, 1.0));
            let image = egui::Image::new((id, Vec2::splat(side))).uv(uv).sense(Sense::drag());
            let response = ui.add(image);
            if response.dragged() {
                self.setup.light_yaw += response.drag_delta().x * 0.02;
            }
            ui.weak("Drawn by the game's renderer, alone under its sky and sun.");
            return;
        }
        if self.drawn.as_ref() != Some(&key) || self.preview.is_none() {
            let maps = PreviewMaps {
                base: base.as_deref().map(|t| &t.image),
                normal: normal.as_deref().map(|t| &t.image),
                metallic: metallic.as_deref().map(|t| &t.image),
                occlusion: occlusion.as_deref().map(|t| &t.image),
                emission: emission.as_deref().map(|t| &t.image),
            };
            let rgba = material_preview::render(m, maps, &self.setup, PREVIEW_SIZE);
            let size = [PREVIEW_SIZE as usize; 2];
            let picture = egui::ColorImage::from_rgba_unmultiplied(size, &rgba);
            match &mut self.preview {
                Some(texture) => texture.set(picture, egui::TextureOptions::LINEAR),
                None => {
                    self.preview = Some(ui.ctx().load_texture(
                        "material preview",
                        picture,
                        egui::TextureOptions::LINEAR,
                    ))
                }
            }
            self.drawn = Some(key);
        }
        if let Some(texture) = &self.preview {
            let side = ui.available_width().min(ui.available_height()).clamp(64.0, 512.0);
            let response =
                ui.add(egui::Image::new((texture.id(), Vec2::splat(side))).sense(Sense::drag()));
            if response.dragged() {
                self.setup.light_yaw += response.drag_delta().x * 0.02;
            }
        }
        ui.weak("An approximation: the game adds shadows, other lights, fog and post effects.");
    }
}

/// Every setting of a material, in the order Unity's URP Lit shows them.
fn settings(ui: &mut Ui, db: &AssetDb, m: &mut Material) {
    egui::Grid::new("material grid").num_columns(2).spacing([12.0, 6.0]).show(ui, |ui| {
        ui.label("Shader").on_hover_text("Lit is shaded by lights; Unlit shows its colour as is");
        egui::ComboBox::from_id_salt("shader")
            .selected_text(match m.shader {
                MaterialShader::Lit => "Lit",
                MaterialShader::Unlit => "Unlit",
            })
            .show_ui(ui, |ui| {
                ui.selectable_value(&mut m.shader, MaterialShader::Lit, "Lit");
                ui.selectable_value(&mut m.shader, MaterialShader::Unlit, "Unlit");
            });
        ui.end_row();

        ui.label("Surface").on_hover_text("Transparent blends by the base colour's alpha");
        egui::ComboBox::from_id_salt("surface")
            .selected_text(match m.surface {
                Surface::Opaque => "Opaque",
                Surface::Transparent => "Transparent",
            })
            .show_ui(ui, |ui| {
                ui.selectable_value(&mut m.surface, Surface::Opaque, "Opaque");
                ui.selectable_value(&mut m.surface, Surface::Transparent, "Transparent");
            });
        ui.end_row();

        ui.label("Base Map").on_hover_text("The colour texture, multiplied by the base colour");
        ui.horizontal(|ui| {
            texture_slot(ui, db, &mut m.base_map);
            let [r, g, b, a] = m.base_color;
            let mut c = Color32::from_rgba_unmultiplied(r, g, b, a);
            if ui.color_edit_button_srgba(&mut c).changed() {
                m.base_color = c.to_srgba_unmultiplied();
            }
        });
        ui.end_row();

        ui.label("Normal Map").on_hover_text("A tangent-space normal map, green up");
        texture_slot(ui, db, &mut m.normal_map);
        ui.end_row();

        let lit = m.shader == MaterialShader::Lit;
        ui.label("Metallic Map").on_hover_text(
            "Metallic and smoothness per texel, multiplying the sliders. URP layout: metallic in \
             red, smoothness in alpha. glTF layout: metallic in blue, roughness in green.",
        );
        ui.horizontal(|ui| {
            texture_slot(ui, db, &mut m.metallic_map);
            egui::ComboBox::from_id_salt("metallic channels")
                .selected_text(match m.metallic_channels {
                    MetallicChannels::Urp => "URP",
                    MetallicChannels::Gltf => "glTF",
                })
                .show_ui(ui, |ui| {
                    ui.selectable_value(&mut m.metallic_channels, MetallicChannels::Urp, "URP");
                    ui.selectable_value(&mut m.metallic_channels, MetallicChannels::Gltf, "glTF");
                });
        });
        ui.end_row();

        ui.label("Metallic").on_hover_text("0 for plastic, stone or wood; 1 for bare metal");
        ui.add_enabled(lit, egui::Slider::new(&mut m.metallic, 0.0..=1.0));
        ui.end_row();

        ui.label("Smoothness").on_hover_text("0 is rough and matte; 1 a sharp mirror");
        ui.add_enabled(lit, egui::Slider::new(&mut m.smoothness, 0.0..=1.0));
        ui.end_row();

        ui.label("Occlusion Map")
            .on_hover_text("How much ambient light and reflection reaches each texel (red)");
        ui.horizontal(|ui| {
            texture_slot(ui, db, &mut m.occlusion_map);
            ui.add_enabled(
                !m.occlusion_map.is_none(),
                egui::Slider::new(&mut m.occlusion_strength, 0.0..=1.0),
            );
        });
        ui.end_row();

        ui.label("Emission Map").on_hover_text("Multiplies the emission colour per texel");
        texture_slot(ui, db, &mut m.emission_map);
        ui.end_row();

        ui.label("Emission").on_hover_text("Light it gives off whatever lights it; above 1 blooms");
        ui.horizontal(|ui| {
            let [r, g, b] = m.emission;
            let mut c = Color32::from_rgb(r, g, b);
            if ui.color_edit_button_srgba(&mut c).changed() {
                let [r, g, b, _] = c.to_srgba_unmultiplied();
                m.emission = [r, g, b];
            }
            ui.add(
                egui::DragValue::new(&mut m.emission_intensity)
                    .range(0.0..=100.0)
                    .speed(0.05)
                    .prefix("× "),
            );
        });
        ui.end_row();

        ui.label("Alpha Clip").on_hover_text("Pixels less opaque than this aren't drawn; 0 is off");
        ui.add(egui::Slider::new(&mut m.alpha_clip, 0.0..=1.0));
        ui.end_row();

        ui.label("Tiling").on_hover_text("How many times the maps repeat across the surface");
        ui.horizontal(|ui| {
            ui.add(egui::DragValue::new(&mut m.tiling[0]).speed(0.05).prefix("x "));
            ui.add(egui::DragValue::new(&mut m.tiling[1]).speed(0.05).prefix("y "));
        });
        ui.end_row();

        ui.label("Offset");
        ui.horizontal(|ui| {
            ui.add(egui::DragValue::new(&mut m.offset[0]).speed(0.01).prefix("x "));
            ui.add(egui::DragValue::new(&mut m.offset[1]).speed(0.01).prefix("y "));
        });
        ui.end_row();

        ui.label("Double Sided").on_hover_text("Draws the backs of faces too (leaves, cloth)");
        ui.checkbox(&mut m.double_sided, "");
        ui.end_row();

        ui.label("Wind").on_hover_text(
            "Models drawn with it sway in the scene's wind about their origin (leaves, grass, \
             palms); a WindSway component on the object overrides it",
        );
        let mut sways = m.wind.is_some();
        if ui.checkbox(&mut sways, "").changed() {
            m.wind = sways.then(reign_assets::MaterialWind::default);
        }
        ui.end_row();
        if let Some(w) = &mut m.wind {
            ui.label("  Bend").on_hover_text("How far the trunk bends: 1 a tree, 2 a grass clump");
            ui.add(egui::Slider::new(&mut w.bend, 0.0..=4.0));
            ui.end_row();
            ui.label("  Flutter").on_hover_text("How much leaves and tips shiver; 0 none");
            ui.add(egui::Slider::new(&mut w.flutter, 0.0..=4.0));
            ui.end_row();
            ui.label("  Stiffness").on_hover_text("Stiffer plants rock more slowly and less far");
            ui.add(egui::Slider::new(&mut w.stiffness, 0.0..=1.0));
            ui.end_row();
            ui.label("  Mask").on_hover_text(
                "Which corners move: worked out from the shape, painted in a vertex colour \
                 channel, or the whole model rigidly",
            );
            use reign_assets::WindMask;
            egui::ComboBox::from_id_salt("material wind mask")
                .selected_text(format!("{:?}", w.mask))
                .show_ui(ui, |ui| {
                    for mask in [
                        WindMask::Auto,
                        WindMask::Red,
                        WindMask::Green,
                        WindMask::Blue,
                        WindMask::Alpha,
                        WindMask::Rigid,
                    ] {
                        ui.selectable_value(&mut w.mask, mask, format!("{mask:?}"));
                    }
                });
            ui.end_row();
            ui.label("  Height")
                .on_hover_text("How tall the plants are, in model units; 0 measures each");
            ui.add(egui::DragValue::new(&mut w.height).range(0.0..=1000.0).speed(0.05));
            ui.end_row();
            ui.label("  Interactive").on_hover_text("Pushed aside by what moves through it");
            ui.checkbox(&mut w.interactive, "");
            ui.end_row();
        }
    });
}

/// A slot showing a texture by name: drop a texture from the Project panel
/// on it, or clear it.
fn texture_slot(ui: &mut Ui, db: &AssetDb, handle: &mut Handle<Texture>) {
    let name = if handle.is_none() {
        "None".to_owned()
    } else {
        db.path(handle.guid).map_or_else(
            || format!("missing {}", handle.guid),
            |p| p.rsplit('/').next().unwrap_or(&p).to_owned(),
        )
    };
    let r = ui.add(egui::Label::new(RichText::new(name).monospace()).sense(Sense::hover()));
    if let Some(drag) = r.dnd_release_payload::<AssetDrag>()
        && drag.kind == AssetKind::Texture
    {
        *handle = Handle::new(drag.guid);
    }
    r.on_hover_text("Drop a Texture here");
    if !handle.is_none() && ui.small_button("∅").on_hover_text("Clear").clicked() {
        *handle = Handle::NONE;
    }
}

/// The name a new material gets in `folder`: "New Material", then
/// "New Material 2" and so on, past the ones that exist.
/// The versions of `m`'s maps, so a re-imported texture redraws the
/// preview.
fn versions(db: &AssetDb, m: &Material) -> [u32; 5] {
    [m.base_map, m.normal_map, m.metallic_map, m.occlusion_map, m.emission_map]
        .map(|h| if h.is_none() { 0 } else { db.version(h.guid) })
}

pub fn new_material_path(folder: &str, exists: impl Fn(&str) -> bool) -> String {
    (1..)
        .map(|n| if n == 1 { "New Material".to_owned() } else { format!("New Material {n}") })
        .map(|name| {
            if folder.is_empty() {
                format!("{name}.material.ron")
            } else {
                format!("{folder}/{name}.material.ron")
            }
        })
        .find(|path| !exists(path))
        .expect("some number is free")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn new_materials_get_free_names() {
        assert_eq!(new_material_path("", |_| false), "New Material.material.ron");
        let taken = ["mats/New Material.material.ron"];
        assert_eq!(
            new_material_path("mats", |p| taken.contains(&p)),
            "mats/New Material 2.material.ron"
        );
    }

    #[test]
    fn editing_saving_and_undo_follow_the_file() {
        let dir =
            std::env::temp_dir().join(format!("reign-material-editor-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let db = AssetDb::loose(&dir).expect("an asset folder");
        let guid = db.create("red.material.ron", Material::default().to_ron().as_bytes()).unwrap();
        let mut editor = MaterialEditor::default();
        editor.open(&db, guid);
        assert_eq!(editor.editing(), Some((guid, false)));
        let open = editor.open.as_mut().unwrap();
        open.material.base_color = [200, 0, 0, 255];
        open.edits.track(&open.material, false);
        assert_eq!(editor.editing(), Some((guid, true)));
        assert!(editor.undo());
        assert_eq!(editor.editing(), Some((guid, false)));
        assert!(editor.redo());
        let open = editor.open.as_mut().unwrap();
        db.write(guid, open.material.to_ron().as_bytes()).unwrap();
        open.saved = open.material.clone();
        let loaded = db.load(Handle::<Material>::new(guid)).unwrap();
        assert_eq!(loaded.base_color, [200, 0, 0, 255]);
        let _ = std::fs::remove_dir_all(dir);
    }
}
