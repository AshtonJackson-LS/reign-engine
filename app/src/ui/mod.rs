//! Game UI, after Unity's Canvas (uGUI): a [`Canvas`] at the root, elements
//! under it placed by [`RectTransform`]s (anchors, pivot, position and
//! size), images, text, buttons, toggles and sliders, and layout groups that
//! arrange their children.
//!
//! - [`layout`] works out every element's rectangle from the scene and the
//!   screen's size, in fixed point, so the simulation can use it too.
//! - [`system`] is the tick: what the pointer and the navigation actions did,
//!   and the messages (`"Click"`, `"Toggled"`, `"ValueChanged"`) it sends.
//! - [`host`] turns the cursor into the input frame's [`Pointer`]: the host
//!   hit-tests the UI at its own window size, so replays and peers see the
//!   same clicks whatever their windows are.
//! - [`draw`] draws it all: overlay canvases across the whole window, world
//!   canvases in the world.
//! - Menu flow: a canvas's children with a [`UiScreen`] are screens, shown
//!   one at a time from a stack the tick keeps; a [`UiButton`]'s `action`
//!   opens a screen, goes back, loads a scene or quits.
//!
//! [`Pointer`]: reign::core::Pointer

pub mod draw;
pub mod edit;
pub mod host;
pub mod layout;
pub mod system;
#[cfg(test)]
mod tests;

use reign::assets::{Font, Handle, SceneAsset, SpriteSheet};
use reign::core::{Fx, FxVec2};
use reign::scene::{Component, ComponentRegistry, ObjectId, Reflect, Rgba8, Scene};
use serde::{Deserialize, Serialize};

use crate::components::TextEffect;

pub use layout::{Rect, UiLayout};
pub use system::EventSystem;

/// Where a [`Canvas`] is drawn.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize, Reflect)]
pub enum RenderMode {
    /// Over everything, across the whole window: menus and HUD.
    #[default]
    ScreenOverlay,
    /// In the world, `reference` world pixels big, its top-left at the
    /// canvas object's position: signs, health bars over heads.
    World,
}

/// How a screen-overlay [`Canvas`] grows with the window.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize, Reflect)]
pub enum ScaleMode {
    /// One canvas pixel is `scale_percent` hundredths of a screen pixel,
    /// whatever the window: more window shows more room.
    ConstantPixelSize,
    /// Scaled so the `reference` resolution fills the window, matching its
    /// width, its height or a blend of the two (`match_height`).
    #[default]
    ScaleWithScreenSize,
}

/// The root of a piece of game UI, like Unity's Canvas. Elements are the
/// objects under it, each placed by a [`RectTransform`].
///
/// A screen overlay canvas covers the whole window and lays its elements
/// out in canvas pixels: with `ScaleWithScreenSize`, `reference` (640x360,
/// the game's view) is what fills the window, so at 1920x1080 a canvas pixel
/// is three screen pixels. Anchors keep elements on the edges and corners
/// they belong to when the window has another shape: on an ultrawide, a
/// HUD anchored to the left and right edges sits at the screen's edges,
/// and `fit_reference` keeps what's designed for the reference on screen.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Component)]
#[serde(default)]
pub struct Canvas {
    pub render_mode: RenderMode,
    pub scale_mode: ScaleMode,
    /// The resolution the UI is designed at, in canvas pixels. A world
    /// canvas is this big in world pixels.
    pub reference: [u16; 2],
    /// With `ScaleWithScreenSize`: 0 scales by the window's width, 100 by
    /// its height, in between blends the two.
    #[reflect(range(0, 100))]
    pub match_height: u8,
    /// With `ScaleWithScreenSize`: never scales so far that the whole
    /// `reference` stops fitting the window, so on an ultrawide (21:9,
    /// 32:9) or a 4:3 screen a panel designed to fit the reference stays
    /// on screen and the extra room goes to the sides (or top and bottom).
    /// Changes nothing on a window of the reference's shape.
    pub fit_reference: bool,
    /// With `ConstantPixelSize`: screen pixels per canvas pixel, in percent.
    #[reflect(range(10, 1000))]
    pub scale_percent: u16,
    /// Rounds the scale down to a whole number (when it's at least 1), so
    /// pixel art and the pixel font stay crisp.
    pub pixel_perfect: bool,
    /// Canvases with a higher order draw over those with a lower one.
    pub sort_order: i16,
    /// The Up, Down, Left and Right actions move between this canvas's
    /// buttons, toggles and sliders, and `submit_action` presses the
    /// selected one: on for menus, off for a HUD so its buttons don't take
    /// the game's controls.
    pub navigation: bool,
    /// The input action that presses the selected element.
    pub submit_action: String,
    /// The element navigation starts from; `None` is the first one.
    pub first_selected: Option<ObjectId>,
    /// The screen shown when the scene starts, of this canvas's children
    /// with a [`UiScreen`]; `None` is the first of them.
    pub start_screen: Option<ObjectId>,
    /// An input action that goes back a screen, like a Back button: empty
    /// for none.
    pub back_action: String,
}

impl Default for Canvas {
    fn default() -> Self {
        Canvas {
            render_mode: RenderMode::ScreenOverlay,
            scale_mode: ScaleMode::ScaleWithScreenSize,
            reference: [640, 360],
            match_height: 50,
            fit_reference: true,
            scale_percent: 100,
            pixel_perfect: true,
            sort_order: 0,
            navigation: false,
            submit_action: "Jump".to_owned(),
            first_selected: None,
            start_screen: None,
            back_action: String::new(),
        }
    }
}

impl Canvas {
    /// Screen pixels per canvas pixel for a screen `w` by `h` pixels.
    pub fn scale_for(&self, w: Fx, h: Fx) -> Fx {
        if self.render_mode == RenderMode::World {
            return Fx::ONE;
        }
        match self.scale_mode {
            ScaleMode::ConstantPixelSize => {
                let s = ratio(i32::from(self.scale_percent), 100);
                let s =
                    if self.pixel_perfect && s >= Fx::ONE { Fx::from_px(s.floor_px()) } else { s };
                s.max(Fx::from_subpx(0, 16))
            }
            ScaleMode::ScaleWithScreenSize => reign::ui::scale_with_screen_fit(
                self.reference,
                (w, h),
                self.match_height,
                self.fit_reference,
                self.pixel_perfect,
            ),
        }
    }
}

impl RectTransform {
    /// As the engine's layout maths takes it.
    pub fn anchors(&self) -> reign::ui::Anchors {
        reign::ui::Anchors {
            anchor_min: self.anchor_min,
            anchor_max: self.anchor_max,
            pivot: self.pivot,
            position: self.position,
            size: self.size,
        }
    }
}

/// Places a UI element inside its parent's rectangle, as Unity's
/// RectTransform does. Fractions are of the parent's size, y down: (0, 0)
/// is its top-left corner and (1, 1) its bottom-right.
///
/// - `anchor_min` and `anchor_max` pin the element's corners to points of
///   the parent. When they're the same point the element keeps its `size`
///   wherever the parent goes; when they differ it stretches with the
///   parent, `size` adding to (or, negative, taking from) the anchors' span.
/// - `pivot` is the point of the element itself that `position` places,
///   measured from the anchors' point (at the pivot's fraction between
///   them). Resizing grows the element around its pivot.
///
/// Sizes and positions are canvas pixels.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Component)]
#[serde(default)]
pub struct RectTransform {
    pub anchor_min: FxVec2,
    pub anchor_max: FxVec2,
    pub pivot: FxVec2,
    /// The pivot's offset from the anchors' point.
    pub position: FxVec2,
    /// The size, or with stretched anchors what's added to their span.
    pub size: FxVec2,
}

const HALF: Fx = Fx::from_subpx(0, 128);

impl Default for RectTransform {
    fn default() -> Self {
        let centre = FxVec2::new(HALF, HALF);
        RectTransform {
            anchor_min: centre,
            anchor_max: centre,
            pivot: centre,
            position: FxVec2::ZERO,
            size: FxVec2::from_px(100, 30),
        }
    }
}

impl RectTransform {
    /// Centred in its parent, `w` by `h` pixels.
    pub fn sized(w: i32, h: i32) -> Self {
        RectTransform { size: FxVec2::from_px(w, h), ..RectTransform::default() }
    }

    /// Filling its parent, `inset` pixels in from each edge.
    pub fn stretched(inset: i32) -> Self {
        RectTransform {
            anchor_min: FxVec2::ZERO,
            anchor_max: FxVec2::new(Fx::ONE, Fx::ONE),
            position: FxVec2::ZERO,
            size: FxVec2::from_px(-2 * inset, -2 * inset),
            ..RectTransform::default()
        }
    }

    /// Anchored (and pivoted) at the fraction `(ax, ay)` of its parent,
    /// `w` by `h`, its pivot `(x, y)` from there.
    pub fn anchored(ax: Fx, ay: Fx, x: i32, y: i32, w: i32, h: i32) -> Self {
        let a = FxVec2::new(ax, ay);
        RectTransform {
            anchor_min: a,
            anchor_max: a,
            pivot: a,
            position: FxVec2::from_px(x, y),
            size: FxVec2::from_px(w, h),
        }
    }
}

/// Where content sits in a rectangle: text in a [`UiText`], children in a
/// layout group.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize, Reflect)]
pub enum UiAlign {
    TopLeft,
    Top,
    TopRight,
    Left,
    #[default]
    Center,
    Right,
    BottomLeft,
    Bottom,
    BottomRight,
}

impl UiAlign {
    /// How far across the free space it puts content: 0, 1/2 or 1, for x
    /// and y.
    pub fn fractions(self) -> (Fx, Fx) {
        reign::ui::Align::from(self).fractions()
    }
}

impl From<UiAlign> for reign::ui::Align {
    fn from(a: UiAlign) -> Self {
        use reign::ui::Align as A;
        match a {
            UiAlign::TopLeft => A::TopLeft,
            UiAlign::Top => A::Top,
            UiAlign::TopRight => A::TopRight,
            UiAlign::Left => A::Left,
            UiAlign::Center => A::Center,
            UiAlign::Right => A::Right,
            UiAlign::BottomLeft => A::BottomLeft,
            UiAlign::Bottom => A::Bottom,
            UiAlign::BottomRight => A::BottomRight,
        }
    }
}

/// A sprite or a plain colour filling the element's rectangle: a panel, a
/// button's background, a slider's fill. With `slice` the sprite is cut
/// in nine (9-slice): the corners keep their size, the edges stretch one
/// way and the middle both, so a framed box can be any size.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Component)]
#[serde(default)]
pub struct UiImage {
    /// The sheet the sprite comes from; none draws `color` alone.
    pub sheet: Handle<SpriteSheet>,
    /// The sprite's name; empty is the sheet's first.
    pub sprite: String,
    pub color: Rgba8,
    /// The 9-slice borders in texels: left, top, right, bottom. All zero
    /// stretches the whole sprite.
    pub slice: [u16; 4],
    /// Catches the pointer: clicks on it don't reach the game, or anything
    /// under it.
    pub raycast: bool,
}

impl Default for UiImage {
    fn default() -> Self {
        UiImage {
            sheet: Handle::NONE,
            sprite: String::new(),
            color: Rgba8::WHITE,
            slice: [0; 4],
            raycast: true,
        }
    }
}

/// Text in the element's rectangle, with the built-in pixel font (or any
/// `*.font.ron`), aligned in it, and wrapped at spaces to its width with
/// `wrap`. `ctx.set_ui_text(id, "...")` changes it.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Component)]
#[serde(default)]
pub struct UiText {
    pub text: String,
    pub font: Handle<Font>,
    pub color: Rgba8,
    /// Canvas pixels per font pixel.
    #[reflect(range(1, 16))]
    pub scale: u8,
    pub align: UiAlign,
    /// Breaks lines at spaces so they fit the rectangle's width.
    pub wrap: bool,
    pub effect: TextEffect,
    pub effect_color: Rgba8,
    /// Catches the pointer, like a [`UiImage`].
    pub raycast: bool,
}

impl Default for UiText {
    fn default() -> Self {
        UiText {
            text: "Text".to_owned(),
            font: crate::font::font(),
            color: Rgba8::WHITE,
            scale: 1,
            align: UiAlign::Center,
            wrap: false,
            effect: TextEffect::None,
            effect_color: Rgba8::rgb(0, 0, 0),
            raycast: false,
        }
    }
}

impl UiText {
    /// Its lines, broken at `\n` and, with `wrap`, at spaces so none is
    /// wider than `max_chars` characters (a word longer than that keeps
    /// its own line).
    pub fn lines(&self, max_chars: Option<usize>) -> Vec<String> {
        let mut out = Vec::new();
        for line in self.text.split('\n') {
            let Some(max) = max_chars.filter(|_| self.wrap) else {
                out.push(line.to_owned());
                continue;
            };
            let mut current = String::new();
            for word in line.split(' ') {
                let len = current.chars().count();
                if len > 0 && len + 1 + word.chars().count() > max {
                    out.push(std::mem::take(&mut current));
                } else if len > 0 {
                    current.push(' ');
                }
                current.push_str(word);
            }
            out.push(current);
        }
        out
    }
}

/// What a button, toggle or slider is doing, for its tint. Kept up to date
/// by the UI tick: state, not a setting.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize, Reflect)]
pub enum UiState {
    #[default]
    Normal,
    /// The pointer is over it.
    Hover,
    /// Held down by the pointer or the submit action.
    Pressed,
    /// Chosen by navigation (or the last one clicked).
    Selected,
    /// Not `interactable`.
    Disabled,
}

/// The colours a button, toggle or slider multiplies its [`UiImage`] by in
/// each [`UiState`], like Unity's colour tint transition.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Reflect)]
#[serde(default)]
pub struct Tints {
    pub normal: Rgba8,
    pub hover: Rgba8,
    pub pressed: Rgba8,
    pub selected: Rgba8,
    pub disabled: Rgba8,
}

impl Default for Tints {
    fn default() -> Self {
        Tints {
            normal: Rgba8::WHITE,
            hover: Rgba8::rgb(225, 235, 255),
            pressed: Rgba8::rgb(170, 175, 190),
            selected: Rgba8::rgb(255, 235, 170),
            disabled: Rgba8::rgba(160, 160, 160, 128),
        }
    }
}

impl Tints {
    pub fn get(&self, state: UiState) -> Rgba8 {
        match state {
            UiState::Normal => self.normal,
            UiState::Hover => self.hover,
            UiState::Pressed => self.pressed,
            UiState::Selected => self.selected,
            UiState::Disabled => self.disabled,
        }
    }
}

/// What a [`UiButton`] does when clicked, besides sending its message: the
/// flow between menu screens.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize, Reflect)]
pub enum ButtonAction {
    /// Only the message.
    #[default]
    None,
    /// Shows its `screen` (a [`UiScreen`]) in place of the one showing,
    /// remembering that one for Back.
    OpenScreen,
    /// Goes back to the screen shown before this one.
    Back,
    /// Loads its `scene`, as `ctx.load_scene` does.
    LoadScene,
    /// Quits the game (the editor stops playing).
    Quit,
}

/// A button: click it (or select it and press the canvas's submit action)
/// and it sends `message` to `target`, or to its own object when that's
/// `None`, and to its canvas, with the button's object index as the
/// message's number; then it does its `action`. Its [`UiImage`] is tinted
/// by what it's doing. `ctx.clicked(id)` asks whether it was clicked this
/// tick.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Component)]
#[serde(default)]
pub struct UiButton {
    pub interactable: bool,
    pub tints: Tints,
    pub message: String,
    pub target: Option<ObjectId>,
    /// What else it does: open a screen, go back, load a scene, quit.
    pub action: ButtonAction,
    /// The screen `OpenScreen` shows.
    pub screen: Option<ObjectId>,
    /// The scene `LoadScene` loads.
    pub scene: Handle<SceneAsset>,
    #[serde(skip)]
    #[reflect(read_only)]
    pub state: UiState,
}

impl Default for UiButton {
    fn default() -> Self {
        UiButton {
            interactable: true,
            tints: Tints::default(),
            message: "Click".to_owned(),
            target: None,
            action: ButtonAction::None,
            screen: None,
            scene: Handle::NONE,
            state: UiState::Normal,
        }
    }
}

/// A menu screen: a child of a [`Canvas`] shown one at a time with the
/// canvas's other screens. The canvas's `start_screen` shows first;
/// buttons with `OpenScreen` and `Back` actions move between them, and
/// `ctx.show_screen` / `ctx.screen_back` do the same from a script. While
/// the game runs, the UI tick sets each screen's `active`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize, Component)]
#[serde(default)]
pub struct UiScreen {
    /// The control navigation selects when the screen opens; `None` is
    /// its first button, toggle or slider.
    pub first_selected: Option<ObjectId>,
}

/// A checkbox: clicking it flips `on`, shows or hides its `check` object,
/// and sends `message` (number 1 for on, 0 for off) to `target` or itself.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Component)]
#[serde(default)]
pub struct UiToggle {
    pub interactable: bool,
    pub on: bool,
    pub tints: Tints,
    /// Shown while it's on: the tick sets this object's `active`.
    pub check: Option<ObjectId>,
    pub message: String,
    pub target: Option<ObjectId>,
    #[serde(skip)]
    #[reflect(read_only)]
    pub state: UiState,
}

impl Default for UiToggle {
    fn default() -> Self {
        UiToggle {
            interactable: true,
            on: true,
            tints: Tints::default(),
            check: None,
            message: "Toggled".to_owned(),
            target: None,
            state: UiState::Normal,
        }
    }
}

/// A horizontal slider of whole numbers from `min` to `max`: drag along it,
/// or select it and press Left and Right (`step` at a time). Each change
/// sends `message` with the new value to `target` or itself. Its `fill`
/// object is stretched from the left to the value, and its `handle`
/// object anchored at it.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Component)]
#[serde(default)]
pub struct UiSlider {
    pub interactable: bool,
    pub min: i32,
    pub max: i32,
    pub value: i32,
    /// What Left and Right add or take away, and what dragged values round
    /// to.
    #[reflect(range(1, 1000))]
    pub step: i32,
    pub tints: Tints,
    pub fill: Option<ObjectId>,
    pub handle: Option<ObjectId>,
    pub message: String,
    pub target: Option<ObjectId>,
    #[serde(skip)]
    #[reflect(read_only)]
    pub state: UiState,
}

impl Default for UiSlider {
    fn default() -> Self {
        UiSlider {
            interactable: true,
            min: 0,
            max: 100,
            value: 50,
            step: 1,
            tints: Tints::default(),
            fill: None,
            handle: None,
            message: "ValueChanged".to_owned(),
            target: None,
            state: UiState::Normal,
        }
    }
}

impl UiSlider {
    /// `value` clamped and on a step from `min`.
    pub fn snapped(&self, value: i32) -> i32 {
        let (lo, hi) = (self.min.min(self.max), self.max.max(self.min));
        let step = self.step.max(1);
        let v = value.clamp(lo, hi) - lo;
        (lo + (v + step / 2) / step * step).clamp(lo, hi)
    }

    /// How far along it the value is, from 0 to 1.
    pub fn fraction(&self) -> Fx {
        let span = self.max - self.min;
        if span == 0 {
            return Fx::ZERO;
        }
        let v =
            (self.value.clamp(self.min.min(self.max), self.max.max(self.min)) - self.min) as i64;
        Fx::from_raw((v * i64::from(Fx::ONE.raw()) / span as i64) as i32)
    }
}

/// Side by side, how a layout group fits its children.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Reflect)]
#[serde(default)]
pub struct Padding {
    pub left: i16,
    pub top: i16,
    pub right: i16,
    pub bottom: i16,
}

impl Default for Padding {
    fn default() -> Self {
        Padding { left: 4, top: 4, right: 4, bottom: 4 }
    }
}

/// Lays its active children out in a row, left to right, in their own
/// sizes (or sharing the width with `fill_width`), like Unity's Horizontal
/// Layout Group. The children's anchors and positions are ignored.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Component)]
#[serde(default)]
pub struct HorizontalLayout {
    pub padding: Padding,
    pub spacing: i16,
    /// Where the row sits when it doesn't fill the rectangle.
    pub align: UiAlign,
    /// The children share the width between them.
    pub fill_width: bool,
    /// Each child is as tall as the rectangle (less padding).
    pub fill_height: bool,
}

impl Default for HorizontalLayout {
    fn default() -> Self {
        HorizontalLayout {
            padding: Padding::default(),
            spacing: 4,
            align: UiAlign::Left,
            fill_width: false,
            fill_height: true,
        }
    }
}

/// Lays its active children out in a column, top to bottom, like Unity's
/// Vertical Layout Group: the same as [`HorizontalLayout`] turned on its
/// side.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Component)]
#[serde(default)]
pub struct VerticalLayout {
    pub padding: Padding,
    pub spacing: i16,
    pub align: UiAlign,
    /// Each child is as wide as the rectangle (less padding).
    pub fill_width: bool,
    /// The children share the height between them.
    pub fill_height: bool,
}

impl Default for VerticalLayout {
    fn default() -> Self {
        VerticalLayout {
            padding: Padding::default(),
            spacing: 4,
            align: UiAlign::Top,
            fill_width: true,
            fill_height: false,
        }
    }
}

/// Lays its active children out in a grid of `cell`-sized cells, row by
/// row, like Unity's Grid Layout Group.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Component)]
#[serde(default)]
pub struct GridLayout {
    pub padding: Padding,
    pub cell: [u16; 2],
    pub spacing: [i16; 2],
    /// Cells in a row; 0 fits as many as the width takes.
    pub columns: u16,
    pub align: UiAlign,
}

impl Default for GridLayout {
    fn default() -> Self {
        GridLayout {
            padding: Padding::default(),
            cell: [32, 32],
            spacing: [4, 4],
            columns: 0,
            align: UiAlign::TopLeft,
        }
    }
}

/// How a [`ContentSizeFitter`] sizes one axis.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize, Reflect)]
pub enum FitMode {
    /// Left as the RectTransform says.
    #[default]
    Unconstrained,
    /// As big as the content wants: its text, or its layout group's
    /// children.
    Preferred,
}

/// Sizes the element to its content, like Unity's Content Size Fitter: a
/// label that grows with its text, a list that grows with its items. Use
/// it with anchors that meet (not stretched) on the axes it fits.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize, Component)]
#[serde(default)]
pub struct ContentSizeFitter {
    pub horizontal: FitMode,
    pub vertical: FitMode,
}

/// Registers the UI components.
pub fn register(r: &mut ComponentRegistry) {
    r.register::<Canvas>()
        .register::<RectTransform>()
        .register::<UiImage>()
        .register::<UiText>()
        .register::<UiButton>()
        .register::<UiScreen>()
        .register::<UiToggle>()
        .register::<UiSlider>()
        .register::<HorizontalLayout>()
        .register::<VerticalLayout>()
        .register::<GridLayout>()
        .register::<ContentSizeFitter>();
}

/// The [`Canvas`] object above `id` (or `id` itself), if it's UI.
pub fn canvas_of(scene: &Scene, id: ObjectId) -> Option<ObjectId> {
    let mut at = Some(id);
    while let Some(o) = at {
        if scene.has::<Canvas>(o) {
            return Some(o);
        }
        at = scene.parent(o);
    }
    None
}

/// Whether `id` is something the pointer and navigation can work: a
/// button, toggle or slider.
pub fn is_selectable(scene: &Scene, id: ObjectId) -> bool {
    scene.has::<UiButton>(id) || scene.has::<UiToggle>(id) || scene.has::<UiSlider>(id)
}

/// Whether a selectable is `interactable`.
pub fn interactable(scene: &Scene, id: ObjectId) -> bool {
    scene
        .get::<UiButton>(id)
        .map(|b| b.interactable)
        .or_else(|| scene.get::<UiToggle>(id).map(|t| t.interactable))
        .or_else(|| scene.get::<UiSlider>(id).map(|s| s.interactable))
        .unwrap_or(false)
}

/// The nearest selectable at or above `id`, below its canvas: what a click
/// on a button's label belongs to.
pub fn selectable_at(scene: &Scene, id: ObjectId) -> Option<ObjectId> {
    let mut at = Some(id);
    while let Some(o) = at {
        if is_selectable(scene, o) {
            return Some(o);
        }
        if scene.has::<Canvas>(o) {
            return None;
        }
        at = scene.parent(o);
    }
    None
}

/// The screens of `canvas`: its children with a [`UiScreen`], in order.
pub fn screens_of(scene: &Scene, canvas: ObjectId) -> Vec<ObjectId> {
    if !scene.has::<Canvas>(canvas) {
        return Vec::new();
    }
    scene.children(canvas).iter().copied().filter(|&c| scene.has::<UiScreen>(c)).collect()
}

/// The screen `id` is on (or is), and its canvas: the nearest
/// [`UiScreen`] at or above it whose parent is a canvas.
pub fn screen_of(scene: &Scene, id: ObjectId) -> Option<(ObjectId, ObjectId)> {
    let mut at = Some(id);
    while let Some(o) = at {
        let parent = scene.parent(o);
        if scene.has::<UiScreen>(o)
            && let Some(p) = parent.filter(|&p| scene.has::<Canvas>(p))
        {
            return Some((o, p));
        }
        at = parent;
    }
    None
}

/// The screen a canvas starts on: its `start_screen` if that's one of its
/// screens, else the first.
pub fn start_screen(scene: &Scene, canvas: ObjectId) -> Option<ObjectId> {
    let screens = screens_of(scene, canvas);
    let wanted = scene.get::<Canvas>(canvas).and_then(|c| c.start_screen);
    wanted.filter(|s| screens.contains(s)).or_else(|| screens.first().copied())
}

/// The object whose index is `index`, if one is alive.
pub fn by_index(scene: &Scene, index: u32) -> Option<ObjectId> {
    scene.ids().find(|id| id.index == index)
}

/// Whether the component named `name` is one of the UI's.
pub fn is_ui_component(name: &str) -> bool {
    matches!(
        name,
        "Canvas"
            | "RectTransform"
            | "UiImage"
            | "UiText"
            | "UiButton"
            | "UiScreen"
            | "UiToggle"
            | "UiSlider"
            | "HorizontalLayout"
            | "VerticalLayout"
            | "GridLayout"
            | "ContentSizeFitter"
    )
}

/// The state's colour for a selectable, if `id` is one.
pub fn tint_of(scene: &Scene, id: ObjectId) -> Option<Rgba8> {
    if let Some(b) = scene.get::<UiButton>(id) {
        return Some(b.tints.get(b.state));
    }
    if let Some(t) = scene.get::<UiToggle>(id) {
        return Some(t.tints.get(t.state));
    }
    scene.get::<UiSlider>(id).map(|s| s.tints.get(s.state))
}

/// Multiplies two colours, channel by channel.
pub fn multiply(a: Rgba8, b: Rgba8) -> Rgba8 {
    let m = |x: u8, y: u8| ((u16::from(x) * u16::from(y) + 127) / 255) as u8;
    Rgba8::rgba(m(a.r, b.r), m(a.g, b.g), m(a.b, b.b), m(a.a, b.a))
}

pub use reign::ui::{div, ratio};
