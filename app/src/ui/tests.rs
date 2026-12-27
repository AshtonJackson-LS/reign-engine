//! Layout, the UI tick and the host's pointer.

use reign::core::{Fx, FxVec2, Pointer};
use reign::scene::{ObjectId, Scene};

use super::host::{PointerHost, screen_fx};
use super::layout::{Rect, layout, place, unplace};
use super::system::Nav;
use super::*;
use crate::runtime::Message;

fn cells(_: Handle<Font>) -> [u32; 2] {
    [6, 8]
}

fn half() -> Fx {
    Fx::from_subpx(0, 128)
}

fn at(scene: &Scene, id: ObjectId, w: i32, h: i32) -> [i32; 4] {
    let l = layout(scene, (Fx::from_px(w), Fx::from_px(h)), &cells);
    let r = l.get(id).expect("laid out").rect;
    [r.x, r.y, r.w, r.h].map(|v| v.round_px())
}

/// A canvas with a child placed by `rt`.
fn canvas_with(rt: RectTransform) -> (Scene, ObjectId, ObjectId) {
    let mut scene = Scene::new();
    let canvas = scene.spawn("Canvas");
    scene.insert(canvas, Canvas::default());
    let child = scene.spawn_child(canvas, "Child");
    scene.insert(child, rt);
    scene.insert(child, UiImage::default());
    (scene, canvas, child)
}

#[test]
fn anchors_keep_elements_on_their_corners_at_any_window_size() {
    // Bottom-right, 8 pixels in.
    let one = Fx::ONE;
    let rt = RectTransform {
        anchor_min: FxVec2::new(one, one),
        anchor_max: FxVec2::new(one, one),
        pivot: FxVec2::new(one, one),
        position: FxVec2::from_px(-8, -8),
        size: FxVec2::from_px(40, 10),
    };
    let (scene, _, child) = canvas_with(rt);
    // At the reference size, canvas pixels are screen pixels.
    assert_eq!(at(&scene, child, 640, 360), [592, 342, 40, 10]);
    // Twice the size: everything twice as big, still in the corner.
    assert_eq!(at(&scene, child, 1280, 720), [1184, 684, 80, 20]);
    // Tall and narrow: the blend would be 2, but 640 canvas pixels at 2
    // are wider than the window, so it fits the width at 1; the corner
    // moves with the window.
    assert_eq!(at(&scene, child, 800, 1000), [752, 982, 40, 10]);
}

#[test]
fn ultrawide_screens_keep_the_hud_at_their_edges_and_menus_on_screen() {
    let (zero, one) = (Fx::ZERO, Fx::ONE);
    let corner = |a: Fx| RectTransform {
        anchor_min: FxVec2::new(a, a),
        anchor_max: FxVec2::new(a, a),
        pivot: FxVec2::new(a, a),
        position: FxVec2::ZERO,
        size: FxVec2::from_px(60, 30),
    };
    let mut scene = Scene::new();
    let canvas = scene.spawn("Canvas");
    scene.insert(canvas, Canvas::default());
    let add = |scene: &mut Scene, rt: RectTransform| {
        let id = scene.spawn_child(canvas, "Child");
        scene.insert(id, rt);
        scene.insert(id, UiImage::default());
        id
    };
    let top_left = add(&mut scene, corner(zero));
    let bottom_right = add(&mut scene, corner(one));
    // A menu designed to nearly fill the reference's 360 pixels of height.
    let menu = add(
        &mut scene,
        RectTransform {
            anchor_min: FxVec2::new(half(), half()),
            anchor_max: FxVec2::new(half(), half()),
            pivot: FxVec2::new(half(), half()),
            position: FxVec2::ZERO,
            size: FxVec2::from_px(200, 340),
        },
    );
    // 21:9 (2560x1080, 3440x1440) and 32:9 (5120x1440): scale by the
    // height, corners at the screen's corners, the menu whole and centred.
    for (w, h, s) in [(2560, 1080, 3), (3440, 1440, 4), (5120, 1440, 4)] {
        assert_eq!(at(&scene, top_left, w, h), [0, 0, 60 * s, 30 * s], "{w}x{h}");
        let br = [w - 60 * s, h - 30 * s, 60 * s, 30 * s];
        assert_eq!(at(&scene, bottom_right, w, h), br, "{w}x{h}");
        let m = at(&scene, menu, w, h);
        assert_eq!([m[2], m[3]], [200 * s, 340 * s], "{w}x{h}");
        assert!(m[1] >= 0 && m[1] + m[3] <= h, "the menu fits {w}x{h}: {m:?}");
        assert_eq!(m[0] * 2 + m[2], w, "centred across {w}x{h}");
    }
    // Without fitting, 32:9's half-and-half blend (6) runs the menu off
    // the top and bottom: what `fit_reference` is for.
    scene.get_mut::<Canvas>(canvas).unwrap().fit_reference = false;
    let m = at(&scene, menu, 5120, 1440);
    assert!(m[1] < 0 && m[1] + m[3] > 1440, "{m:?}");
}

#[test]
fn stretched_anchors_follow_the_parent_and_insets_stay() {
    let (scene, _, child) = canvas_with(RectTransform::stretched(10));
    assert_eq!(at(&scene, child, 640, 360), [10, 10, 620, 340]);
    // A 4:3 window at scale 1 (the blend of 1.25 and 1.33, rounded down).
    assert_eq!(at(&scene, child, 800, 600), [10, 10, 780, 580]);
}

#[test]
fn the_pivot_is_what_position_places_and_unplace_inverts_place() {
    let rt = RectTransform {
        anchor_min: FxVec2::new(Fx::ZERO, half()),
        anchor_max: FxVec2::new(Fx::ONE, half()),
        pivot: FxVec2::new(half(), Fx::ONE),
        position: FxVec2::from_px(5, 20),
        size: FxVec2::from_px(-40, 30),
    };
    let area = Rect::px(0, 0, 200, 100);
    let r = place(&rt, area);
    // 160 wide (200 - 40), its bottom-centre 5 right of and 20 below the
    // middle of the anchors' line.
    assert_eq!([r.x, r.y, r.w, r.h].map(|v| v.round_px()), [25, 40, 160, 30]);
    let moved = Rect::px(30, 10, 100, 50);
    let back = unplace(&rt, area, moved);
    assert_eq!(place(&back, area), moved);
    assert_eq!((back.anchor_min, back.pivot), (rt.anchor_min, rt.pivot));
}

#[test]
fn canvas_scale_matches_width_height_or_a_blend() {
    let mut c =
        Canvas { pixel_perfect: false, match_height: 0, fit_reference: false, ..Canvas::default() };
    let (w, h) = (Fx::from_px(1280), Fx::from_px(1440));
    assert_eq!(c.scale_for(w, h), Fx::from_px(2));
    c.match_height = 100;
    assert_eq!(c.scale_for(w, h), Fx::from_px(4));
    c.match_height = 50;
    assert_eq!(c.scale_for(w, h), Fx::from_px(3));
    // Fitting keeps the 640 reference pixels inside the 1280 width.
    c.fit_reference = true;
    assert_eq!(c.scale_for(w, h), Fx::from_px(2));
    c.fit_reference = false;
    c.pixel_perfect = true;
    assert_eq!(c.scale_for(Fx::from_px(1000), Fx::from_px(700)), Fx::from_px(1));
    c.scale_mode = ScaleMode::ConstantPixelSize;
    c.scale_percent = 150;
    assert_eq!(c.scale_for(w, h), Fx::from_px(1));
    c.pixel_perfect = false;
    assert_eq!(c.scale_for(w, h), Fx::from_subpx(1, 128));
}

#[test]
fn layout_groups_stack_rows_and_fill_cells() {
    let mut scene = Scene::new();
    let canvas = scene.spawn("Canvas");
    scene.insert(canvas, Canvas::default());
    let column = scene.spawn_child(canvas, "Column");
    scene.insert(column, RectTransform::sized(100, 200));
    scene.insert(column, VerticalLayout::default());
    let a = scene.spawn_child(column, "A");
    scene.insert(a, RectTransform::sized(10, 20));
    let b = scene.spawn_child(column, "B");
    scene.insert(b, RectTransform::sized(10, 30));
    // Column at (270, 80); padding 4, spacing 4, full width.
    assert_eq!(at(&scene, a, 640, 360), [274, 84, 92, 20]);
    assert_eq!(at(&scene, b, 640, 360), [274, 108, 92, 30]);

    // A fitter shrinks the column to its rows.
    scene.insert(column, ContentSizeFitter { vertical: FitMode::Preferred, ..Default::default() });
    // 4 + 20 + 4 + 30 + 4 = 62 tall, centred.
    assert_eq!(at(&scene, column, 640, 360), [270, 149, 100, 62]);

    // A row: side by side in their own widths, left aligned.
    scene.remove::<VerticalLayout>(column);
    scene.remove::<ContentSizeFitter>(column);
    scene.insert(column, HorizontalLayout { fill_height: false, ..HorizontalLayout::default() });
    // Centred in the 192 pixels between the paddings.
    assert_eq!(at(&scene, a, 640, 360)[..3], [274, 84 + (192 - 20) / 2, 10]);
    assert_eq!(at(&scene, b, 640, 360)[0], 274 + 10 + 4);

    // A grid of 40x20 cells, two to a row.
    scene.remove::<HorizontalLayout>(column);
    scene.insert(column, GridLayout { cell: [40, 20], columns: 2, ..GridLayout::default() });
    let c = scene.spawn_child(column, "C");
    assert_eq!(at(&scene, a, 640, 360), [274, 84, 40, 20]);
    assert_eq!(at(&scene, b, 640, 360), [318, 84, 40, 20]);
    assert_eq!(at(&scene, c, 640, 360), [274, 108, 40, 20]);
}

#[test]
fn text_wraps_at_spaces() {
    let t = UiText { text: "one two three\nfour".into(), wrap: true, ..UiText::default() };
    assert_eq!(t.lines(Some(8)), ["one two", "three", "four"]);
    assert_eq!(t.lines(None), ["one two three", "four"]);
}

/// A canvas with a button (with a label), a toggle with a check and a
/// slider with a fill, stacked in a column, all sending to `menu`.
struct Menu {
    scene: Scene,
    button: ObjectId,
    label: ObjectId,
    toggle: ObjectId,
    slider: ObjectId,
    menu: ObjectId,
}

fn menu() -> Menu {
    let mut scene = Scene::new();
    let menu = scene.spawn("Menu");
    let canvas = scene.spawn("Canvas");
    scene.insert(canvas, Canvas { navigation: true, ..Canvas::default() });
    let column = scene.spawn_child(canvas, "Column");
    scene.insert(column, RectTransform::sized(200, 120));
    scene.insert(column, VerticalLayout::default());
    let button = scene.spawn_child(column, "Button");
    scene.insert(button, RectTransform::sized(0, 30));
    scene.insert(button, UiImage::default());
    scene.insert(button, UiButton { target: Some(menu), ..UiButton::default() });
    let label = scene.spawn_child(button, "Label");
    scene.insert(label, UiText::default());
    let toggle = scene.spawn_child(column, "Toggle");
    scene.insert(toggle, RectTransform::sized(0, 20));
    scene.insert(toggle, UiImage::default());
    let check = scene.spawn_child(toggle, "Check");
    scene.insert(check, UiImage::default());
    scene.insert(
        toggle,
        UiToggle { on: false, check: Some(check), target: Some(menu), ..UiToggle::default() },
    );
    let slider = scene.spawn_child(column, "Slider");
    scene.insert(slider, RectTransform::sized(0, 20));
    scene.insert(slider, UiImage::default());
    let fill = scene.spawn_child(slider, "Fill");
    scene.insert(fill, UiImage::default());
    scene.insert(
        slider,
        UiSlider {
            value: 0,
            step: 10,
            fill: Some(fill),
            target: Some(menu),
            ..UiSlider::default()
        },
    );
    Menu { scene, button, label, toggle, slider, menu }
}

/// Ticks the event system with a pointer and navigation, returning the
/// messages as (to, name, value).
fn tick(
    es: &mut EventSystem,
    scene: &mut Scene,
    p: Pointer,
    nav: Nav,
    submit: bool,
) -> Vec<(ObjectId, String, i64)> {
    es.tick(scene, p, nav, &|_| submit, &cells)
        .into_iter()
        .map(|(to, m)| match m {
            Message::Custom { name, value } => (to, name, value),
            other => panic!("{other:?}"),
        })
        .collect()
}

/// The pointer a host would send for the cursor at `at` (screen pixels).
fn point(host: &mut PointerHost, scene: &Scene, at: Option<(f32, f32)>, down: bool) -> Pointer {
    host.pointer(scene, (640, 360), at, down, &cells)
}

fn centre(scene: &Scene, id: ObjectId) -> (f32, f32) {
    let l = layout(scene, screen_fx((640, 360)), &cells);
    let [x, y, w, h] = l.get(id).unwrap().rect.to_f32();
    (x + w / 2.0, y + h / 2.0)
}

#[test]
fn a_click_on_a_buttons_label_clicks_the_button_on_release() {
    let Menu { mut scene, button, label, menu, .. } = menu();
    let (mut es, mut host) = (EventSystem::default(), PointerHost::default());
    let on = centre(&scene, label);
    let p = point(&mut host, &scene, Some(on), false);
    assert_eq!(p.index(), Some(button.index), "the label's click belongs to its button");
    assert!(tick(&mut es, &mut scene, p, Nav::default(), false).is_empty());
    assert_eq!(scene.get::<UiButton>(button).unwrap().state, UiState::Hover);
    assert!(es.over_ui);

    let p = point(&mut host, &scene, Some(on), true);
    assert!(tick(&mut es, &mut scene, p, Nav::default(), false).is_empty());
    assert_eq!(scene.get::<UiButton>(button).unwrap().state, UiState::Pressed);

    let p = point(&mut host, &scene, Some(on), false);
    let sent = tick(&mut es, &mut scene, p, Nav::default(), false);
    // Its target hears it, and so does its canvas.
    let canvas = scene.parent(scene.parent(button).unwrap()).unwrap();
    let click = |to| (to, "Click".to_owned(), i64::from(button.index));
    assert_eq!(sent, [click(menu), click(canvas)]);
    assert_eq!(es.clicked, [button]);
    assert_eq!(es.events, [(button, "Click".to_owned(), i64::from(button.index))]);
}

#[test]
fn letting_go_off_the_button_cancels_the_click_and_disabled_buttons_do_nothing() {
    let Menu { mut scene, button, .. } = menu();
    let (mut es, mut host) = (EventSystem::default(), PointerHost::default());
    let on = centre(&scene, button);
    let p = point(&mut host, &scene, Some(on), true);
    tick(&mut es, &mut scene, p, Nav::default(), false);
    // Dragged off and let go in empty space.
    let p = point(&mut host, &scene, Some((5.0, 5.0)), true);
    assert_eq!(p.index(), Some(button.index), "the button keeps the pointer while held");
    tick(&mut es, &mut scene, p, Nav::default(), false);
    let p = point(&mut host, &scene, Some((5.0, 5.0)), false);
    assert_eq!(p.index(), None);
    assert!(tick(&mut es, &mut scene, p, Nav::default(), false).is_empty());
    assert!(!es.over_ui);

    scene.get_mut::<UiButton>(button).unwrap().interactable = false;
    for down in [true, false] {
        let p = point(&mut host, &scene, Some(on), down);
        assert!(tick(&mut es, &mut scene, p, Nav::default(), false).is_empty());
    }
    assert_eq!(scene.get::<UiButton>(button).unwrap().state, UiState::Disabled);
}

#[test]
fn toggles_flip_and_sliders_follow_the_pointer() {
    let Menu { mut scene, toggle, slider, menu, .. } = menu();
    let (mut es, mut host) = (EventSystem::default(), PointerHost::default());
    let check = scene.get::<UiToggle>(toggle).unwrap().check.unwrap();
    let hidden = |s: &Scene| layout(s, screen_fx((640, 360)), &cells).get(check).is_none();
    assert!(hidden(&scene), "an off toggle hides its check");
    let on = centre(&scene, toggle);
    for down in [true, false] {
        let p = point(&mut host, &scene, Some(on), down);
        let sent = tick(&mut es, &mut scene, p, Nav::default(), false);
        if !down {
            assert_eq!(sent, [(menu, "Toggled".to_owned(), 1)]);
        }
    }
    assert!(scene.get::<UiToggle>(toggle).unwrap().on);
    assert!(!hidden(&scene));

    // Press at 3/4 of the slider, drag past its right end.
    let l = layout(&scene, screen_fx((640, 360)), &cells);
    let [x, y, w, h] = l.get(slider).unwrap().rect.to_f32();
    let p = point(&mut host, &scene, Some((x + w * 0.75, y + h / 2.0)), true);
    let sent = tick(&mut es, &mut scene, p, Nav::default(), false);
    assert_eq!(sent, [(menu, "ValueChanged".to_owned(), 80)], "snapped to a step of 10");
    let p = point(&mut host, &scene, Some((x + w + 50.0, y - 30.0)), true);
    assert_eq!(tick(&mut es, &mut scene, p, Nav::default(), false)[0].2, 100);
    // The fill follows the value.
    let fill = scene.get::<UiSlider>(slider).unwrap().fill.unwrap();
    let l = layout(&scene, screen_fx((640, 360)), &cells);
    assert_eq!(l.get(fill).unwrap().rect.w, l.get(slider).unwrap().rect.w);
}

#[test]
fn navigation_selects_moves_adjusts_sliders_and_submits() {
    let Menu { mut scene, button, toggle, slider, menu, .. } = menu();
    let mut es = EventSystem::default();
    let none = Pointer::default();
    let down = Nav { down: true, ..Nav::default() };
    // The first press selects the first element.
    tick(&mut es, &mut scene, none, down, false);
    assert_eq!(es.selected, Some(button));
    assert_eq!(scene.get::<UiButton>(button).unwrap().state, UiState::Selected);
    tick(&mut es, &mut scene, none, down, false);
    assert_eq!(es.selected, Some(toggle));
    let sent = tick(&mut es, &mut scene, none, Nav::default(), true);
    assert_eq!(sent, [(menu, "Toggled".to_owned(), 1)]);
    tick(&mut es, &mut scene, none, down, false);
    assert_eq!(es.selected, Some(slider));
    let right = Nav { right: true, ..Nav::default() };
    assert_eq!(tick(&mut es, &mut scene, none, right, false)[0].2, 10);
    // Nothing below the slider: it stays.
    tick(&mut es, &mut scene, none, down, false);
    assert_eq!(es.selected, Some(slider));
    let up = Nav { up: true, ..Nav::default() };
    tick(&mut es, &mut scene, none, up, false);
    tick(&mut es, &mut scene, none, up, false);
    assert_eq!(es.selected, Some(button));
    let sent = tick(&mut es, &mut scene, none, Nav::default(), true);
    assert_eq!(sent[0].1, "Click");
}

#[test]
fn a_hud_without_navigation_leaves_the_games_keys_alone() {
    let Menu { mut scene, .. } = menu();
    for (_, c) in scene.iter_mut::<Canvas>() {
        c.navigation = false;
    }
    let mut es = EventSystem::default();
    let sent =
        tick(&mut es, &mut scene, Pointer::default(), Nav { down: true, ..Nav::default() }, true);
    assert!(sent.is_empty());
    assert_eq!(es.selected, None);
}

#[test]
fn the_pointer_hits_world_canvases_through_the_camera() {
    let mut scene = Scene::new();
    let camera = scene.spawn("Camera");
    scene.insert(camera, crate::components::Camera::default());
    let canvas = scene.spawn("Sign");
    scene.set_world_position(canvas, FxVec2::from_px(100, 50));
    scene.insert(
        canvas,
        Canvas { render_mode: RenderMode::World, reference: [40, 20], ..Canvas::default() },
    );
    let button = scene.spawn_child(canvas, "Button");
    scene.insert(button, UiButton::default());
    let mut host = PointerHost::default();
    let ((ox, oy), _) = crate::view::camera_view(&scene);
    // At 640x360 a world pixel is a screen pixel.
    let p = point(&mut host, &scene, Some((110.0 - ox, 55.0 - oy)), false);
    assert_eq!(p.index(), Some(button.index));
    assert_eq!(p.at, [2_500, 2_500]);
    let p = point(&mut host, &scene, Some((150.0 - ox, 55.0 - oy)), false);
    assert_eq!(p.index(), None);
}

#[test]
fn ui_components_round_trip_through_scene_files() {
    let Menu { scene, .. } = menu();
    let mut registry = reign::scene::ComponentRegistry::new();
    crate::components::register_builtins(&mut registry);
    let text = scene.to_ron().expect("it saves");
    let back = Scene::from_ron(&text, &registry).expect("it loads");
    assert_eq!(back, scene);
}

#[test]
fn gameobject_ui_items_make_elements_under_a_canvas() {
    let mut scene = Scene::new();
    for item in edit::CREATE_ITEMS {
        assert!(edit::create(&mut scene, item, None).is_some(), "{item}");
    }
    // One canvas made by "UI/Canvas"; every element went under it.
    let canvases: Vec<_> = scene.iter::<Canvas>().map(|(id, _)| id).collect();
    assert_eq!(canvases.len(), 1);
    let button = scene.walk().into_iter().find(|&id| scene.has::<UiButton>(id)).unwrap();
    assert_eq!(canvas_of(&scene, button), Some(canvases[0]));
    // A button made under a panel goes in the panel.
    let panel = scene.walk().into_iter().find(|&id| scene.name(id) == Some("Panel")).unwrap();
    let inner = edit::create(&mut scene, "UI/Button", Some(panel)).unwrap();
    assert_eq!(scene.parent(inner), Some(panel));
    // Without a canvas, an element makes one.
    let mut empty = Scene::new();
    let text = edit::create(&mut empty, "UI/Text", None).unwrap();
    assert!(empty.parent(text).is_some_and(|p| empty.has::<Canvas>(p)));
    assert!(edit::create(&mut empty, "UI/Nothing", None).is_none());
}

#[test]
fn the_scene_view_moves_resizes_and_reanchors_elements_in_place() {
    let mut scene = Scene::new();
    let camera = scene.spawn("Camera");
    scene.insert(camera, crate::components::Camera::default());
    let button = edit::create(&mut scene, "UI/Button", None).unwrap();
    // A 1280x720 screen over a 640x360 view: two screen pixels a world
    // pixel, and the canvas scale is 2, so one canvas pixel a world pixel.
    let screen = (1280, 720);
    let p = edit::placed(&scene, screen, button).unwrap();
    let [x, y, w, h] = p.rect;
    assert_eq!((w, h), (120.0, 28.0));
    assert_eq!(edit::pick(&scene, screen, (x + 5.0, y + 5.0)), Some(button), "not its label");

    // Moved 10 right and 4 down, then 20 wider.
    assert!(edit::set_rect(&mut scene, screen, button, [x + 10.0, y + 4.0, w, h]));
    assert_eq!(scene.get::<RectTransform>(button).unwrap().position, FxVec2::from_px(10, 4));
    assert!(edit::set_rect(&mut scene, screen, button, [x + 10.0, y + 4.0, w + 20.0, h]));
    let rt = scene.get::<RectTransform>(button).unwrap().clone();
    assert_eq!(rt.size, FxVec2::from_px(140, 28));
    let before = edit::placed(&scene, screen, button).unwrap().rect;

    // Anchored to the top-left corner, it stays where it was.
    assert!(edit::set_anchors(&mut scene, screen, button, [0.0, 0.0], [0.0, 0.0]));
    let rt = scene.get::<RectTransform>(button).unwrap().clone();
    assert_eq!(rt.anchor_min, FxVec2::ZERO);
    assert_eq!(edit::placed(&scene, screen, button).unwrap().rect, before);
    // Stretched across, still in place.
    assert!(edit::set_anchors(&mut scene, screen, button, [0.0, 0.5], [1.0, 0.5]));
    assert_eq!(edit::placed(&scene, screen, button).unwrap().rect, before);
    // Nothing to change: no edit.
    assert!(!edit::set_rect(&mut scene, screen, button, before));
}

#[test]
fn the_example_menu_loads_and_its_corners_stay_put() {
    let text = include_str!("../../../examples/ui-menu/assets/scenes/main.scene.ron");
    let mut registry = reign::scene::ComponentRegistry::new();
    crate::components::register_builtins(&mut registry);
    let scene = Scene::from_ron(text, &registry).expect("the example loads");
    let find = |name: &str| {
        scene.ids().find(|&id| scene.name(id) == Some(name)).unwrap_or_else(|| panic!("{name}"))
    };
    let (clicks, hint, play) = (find("Clicks"), find("Hint"), find("Play"));
    assert!(scene.get::<UiButton>(play).is_some());
    for (w, h) in [(1280, 720), (1920, 1080), (800, 1000)] {
        let [cx, cy, ..] = at(&scene, clicks, w, h);
        let [hx, hy, hw, hh] = at(&scene, hint, w, h);
        assert!(cx < w / 8 && cy < h / 8, "Clicks stays top-left at {w}x{h}");
        assert!(hx + hw > w * 7 / 8 && hy + hh > h * 7 / 8, "Hint stays bottom-right at {w}x{h}");
    }
}

/// A title screen (Start loads a scene, Settings opens a screen) and a
/// settings screen with a Back button.
struct Flow {
    scene: Scene,
    canvas: ObjectId,
    title: ObjectId,
    settings: ObjectId,
    start: ObjectId,
    open_settings: ObjectId,
    back: ObjectId,
    level: Handle<SceneAsset>,
}

fn flow() -> Flow {
    let mut scene = Scene::new();
    let canvas = scene.spawn("Canvas");
    scene.insert(canvas, Canvas::default());
    let screen = |scene: &mut Scene, name: &str| {
        let s = scene.spawn_child(canvas, name);
        scene.insert(s, RectTransform::stretched(0));
        scene.insert(s, UiScreen::default());
        s
    };
    let title = screen(&mut scene, "Title");
    let settings = screen(&mut scene, "Settings");
    let button = |scene: &mut Scene, on: ObjectId, name: &str, y: i32, b: UiButton| {
        let id = scene.spawn_child(on, name);
        scene.insert(
            id,
            RectTransform { position: FxVec2::from_px(0, y), ..RectTransform::sized(120, 30) },
        );
        scene.insert(id, UiImage::default());
        scene.insert(id, b);
        id
    };
    let level = Handle::new(reign::assets::Guid::new());
    let start = button(
        &mut scene,
        title,
        "Start",
        -40,
        UiButton { action: ButtonAction::LoadScene, scene: level, ..UiButton::default() },
    );
    let open_settings = button(
        &mut scene,
        title,
        "Settings Button",
        40,
        UiButton {
            action: ButtonAction::OpenScreen,
            screen: Some(settings),
            ..UiButton::default()
        },
    );
    let back = button(
        &mut scene,
        settings,
        "Back",
        0,
        UiButton { action: ButtonAction::Back, ..UiButton::default() },
    );
    Flow { scene, canvas, title, settings, start, open_settings, back, level }
}

/// Clicks `id` with the pointer: down on it, then up.
fn click(es: &mut EventSystem, scene: &mut Scene, id: ObjectId) {
    let mut host = PointerHost::default();
    let on = centre(scene, id);
    for down in [true, false] {
        let p = point(&mut host, scene, Some(on), down);
        tick(es, scene, p, Nav::default(), false);
    }
}

#[test]
fn the_first_screen_shows_alone_until_a_button_opens_another() {
    let Flow { mut scene, canvas, title, settings, open_settings, .. } = flow();
    let mut es = EventSystem::default();
    es.sync_screens(&mut scene);
    assert_eq!(es.current_screen(canvas), Some(title));
    assert!(scene.is_active(title) && !scene.is_active(settings));

    click(&mut es, &mut scene, open_settings);
    assert_eq!(es.current_screen(canvas), Some(settings));
    assert!(!scene.is_active(title) && scene.is_active(settings));
    assert!(es.events.contains(&(settings, "ScreenShown".to_owned(), i64::from(settings.index))));
}

#[test]
fn back_returns_to_the_screen_before_and_stops_at_the_first() {
    let Flow { mut scene, canvas, title, settings, open_settings, back, .. } = flow();
    let mut es = EventSystem::default();
    click(&mut es, &mut scene, open_settings);
    click(&mut es, &mut scene, back);
    assert_eq!(es.current_screen(canvas), Some(title));
    assert!(scene.is_active(title) && !scene.is_active(settings));
    // Nothing before the first screen.
    assert!(!es.back(&mut scene, canvas));
    assert_eq!(es.screens, [(canvas, vec![title])]);
    // Opening a screen already on the stack goes back to it.
    es.open(&mut scene, settings);
    es.open(&mut scene, title);
    assert_eq!(es.screens, [(canvas, vec![title])]);
}

#[test]
fn a_start_screen_and_a_back_action_override_the_defaults() {
    let Flow { mut scene, canvas, title, settings, .. } = flow();
    scene.get_mut::<Canvas>(canvas).unwrap().start_screen = Some(settings);
    scene.get_mut::<Canvas>(canvas).unwrap().back_action = "Cancel".to_owned();
    let mut es = EventSystem::default();
    es.sync_screens(&mut scene);
    assert_eq!(es.current_screen(canvas), Some(settings));
    es.open(&mut scene, title);
    let p = Pointer::default();
    es.tick(&mut scene, p, Nav::default(), &|a| a == "Cancel", &cells);
    assert_eq!(es.current_screen(canvas), Some(settings), "the canvas's back action went back");
}

#[test]
fn load_scene_and_quit_buttons_ask_the_runtime() {
    let Flow { mut scene, start, level, .. } = flow();
    let mut es = EventSystem::default();
    click(&mut es, &mut scene, start);
    assert_eq!(es.requests, [super::system::FlowRequest::LoadScene(level)]);
    assert!(es.events.contains(&(start, "LoadScene".to_owned(), 0)));

    scene.get_mut::<UiButton>(start).unwrap().action = ButtonAction::Quit;
    click(&mut es, &mut scene, start);
    assert_eq!(es.requests, [super::system::FlowRequest::Quit]);
}

#[test]
fn a_buttons_message_reaches_its_canvas_too() {
    let Flow { mut scene, canvas, open_settings, .. } = flow();
    let mut es = EventSystem::default();
    let mut host = PointerHost::default();
    let on = centre(&scene, open_settings);
    let p = point(&mut host, &scene, Some(on), true);
    tick(&mut es, &mut scene, p, Nav::default(), false);
    let p = point(&mut host, &scene, Some(on), false);
    let sent = tick(&mut es, &mut scene, p, Nav::default(), false);
    let index = i64::from(open_settings.index);
    assert_eq!(
        sent,
        [(open_settings, "Click".to_owned(), index), (canvas, "Click".to_owned(), index)]
    );
    assert_eq!(es.events.iter().filter(|e| e.1 == "Click").count(), 1);
}

#[test]
fn selectables_are_the_active_controls_on_canvases_in_hierarchy_order() {
    let mut scene = Scene::new();
    let canvas = scene.spawn("Canvas");
    scene.insert(canvas, Canvas::default());
    let low = scene.spawn_child(canvas, "Low");
    let slider = scene.spawn_child(low, "Slider");
    let button = scene.spawn_child(canvas, "Button");
    let toggle = scene.spawn("Toggle");
    // Made last, but moved under the first child.
    assert!(scene.set_parent(toggle, Some(low), None));
    let stray = scene.spawn("Off any canvas");
    let hidden = scene.spawn_child(canvas, "Hidden");
    scene.insert(button, UiButton::default());
    scene.insert(slider, UiSlider::default());
    scene.insert(toggle, UiToggle::default());
    scene.insert(stray, UiButton::default());
    scene.insert(hidden, UiButton::default());
    scene.object_mut(hidden).unwrap().active = false;
    // As walking the whole scene finds them.
    let walked: Vec<ObjectId> = scene
        .walk()
        .into_iter()
        .filter(|&id| {
            is_selectable(&scene, id) && scene.is_active(id) && canvas_of(&scene, id).is_some()
        })
        .collect();
    assert_eq!(super::system::selectables(&scene), walked);
    assert_eq!(walked, [slider, toggle, button]);
}
