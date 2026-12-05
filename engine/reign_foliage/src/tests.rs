use super::*;

const FRAME: f32 = 1.0 / 60.0;

fn strip() -> Grass {
    Grass::new(0.0, 100.0, 320.0)
}

fn run(grass: &mut Grass, seconds: f32) {
    for _ in 0..(seconds / FRAME).round() as usize {
        grass.step(FRAME);
    }
}

/// The average lean of the blades rooted between `from` and `to`.
fn lean(grass: &Grass, from: f32, to: f32) -> f32 {
    let leans: Vec<f32> =
        grass.blades().filter(|b| b.x >= from && b.x <= to).map(|b| b.lean).collect();
    leans.iter().sum::<f32>() / leans.len().max(1) as f32
}

#[test]
fn blades_spread_along_the_strip_back_to_front() {
    let grass = strip();
    let blades: Vec<BladeInfo> = grass.blades().collect();
    assert_eq!(blades.len(), 140, "7 blades every 16 pixels");
    assert!(blades.iter().all(|b| (0.0..=320.0).contains(&b.x)));
    assert!(blades.windows(2).all(|w| w[0].base <= w[1].base), "drawn back to front");
    let front = blades.iter().filter(|b| b.front).count();
    assert!((25..=60).contains(&front), "about 30% in front: {front}");
    assert!(blades.iter().filter(|b| b.front).all(|b| b.base >= 100.0));
    assert!(blades.iter().filter(|b| !b.front).all(|b| b.base <= 100.0));
    // Every 32 pixels has some.
    for start in (0..320).step_by(32) {
        let x = start as f32;
        assert!(blades.iter().any(|b| b.x >= x && b.x < x + 32.0), "a bald patch at {x}");
    }
}

#[test]
fn the_same_seed_grows_the_same_grass() {
    let a: Vec<BladeInfo> = strip().with_seed(7).blades().collect();
    let b: Vec<BladeInfo> = strip().with_seed(7).blades().collect();
    let c: Vec<BladeInfo> = strip().with_seed(8).blades().collect();
    assert_eq!(a, b);
    assert_ne!(a, c);
}

#[test]
fn a_spring_overshoots_then_settles_on_its_target() {
    let mut s = Spring::default();
    s.step(0.0, 0.4, FRAME);
    assert!(s.settled() && s.lean == 0.0, "the first step jumps there");
    let mut most = 0.0f32;
    for _ in 0..30 {
        s.step(0.5, 0.4, FRAME);
        most = most.max(s.lean);
    }
    assert!(most > 0.55, "it overshoots: {most}");
    for _ in 0..240 {
        s.step(0.5, 0.4, FRAME);
    }
    assert!((s.lean - 0.5).abs() < 0.01 && s.speed.abs() < 0.05, "and settles: {s:?}");
    // A long hitch jumps straight to the target, never blowing up.
    s.step(-0.3, 0.4, 0.5);
    assert_eq!(s.lean, -0.3);
}

#[test]
fn a_stiffer_spring_swings_back_faster() {
    let quarter = |stiffness: f32| {
        let mut s = Spring::default();
        s.step(0.0, stiffness, FRAME);
        let mut ticks = 0;
        while s.lean < 0.5 && ticks < 1000 {
            s.step(1.0, stiffness, 1.0 / 120.0);
            ticks += 1;
        }
        ticks
    };
    assert!(quarter(1.0) < quarter(0.0));
}

#[test]
fn the_wind_leans_grass_its_way_and_still_air_leaves_it_upright() {
    let mut grass = strip();
    grass.set_wind(1.5);
    run(&mut grass, 2.0);
    let right = lean(&grass, 0.0, 320.0);
    assert!(right > 0.05, "a wind to the right leans it right: {right}");
    grass.set_wind(-1.5);
    run(&mut grass, 2.0);
    assert!(lean(&grass, 0.0, 320.0) < -0.05);
    grass.set_wind(0.0);
    run(&mut grass, 3.0);
    assert!(grass.blades().all(|b| b.lean.abs() < 0.01), "still air: upright");
}

#[test]
fn the_wind_sways_it_over_time() {
    let mut grass = strip();
    run(&mut grass, 1.0);
    let before: Vec<f32> = grass.blades().map(|b| b.lean).collect();
    run(&mut grass, 0.4);
    let after: Vec<f32> = grass.blades().map(|b| b.lean).collect();
    let moved = before.iter().zip(&after).filter(|(a, b)| (*a - *b).abs() > 0.005).count();
    assert!(moved > before.len() / 2, "most blades moved: {moved}");
}

#[test]
fn a_body_parts_the_grass_around_it_and_only_there() {
    let mut grass = strip();
    grass.set_wind(0.0);
    // A body 16 wide standing on the ground at x 160.
    for _ in 0..60 {
        grass.touch(1, 152.0, 76.0, 16.0, 24.0);
        grass.step(FRAME);
    }
    assert!(lean(&grass, 144.0, 159.0) < -0.5, "left of its middle leans left");
    assert!(lean(&grass, 161.0, 176.0) > 0.5, "right of its middle leans right");
    assert!(lean(&grass, 0.0, 100.0).abs() < 0.01, "far away, untouched");
    // It leaves: the grass springs back.
    run(&mut grass, 2.0);
    assert!(grass.blades().all(|b| b.lean.abs() < 0.02));
}

#[test]
fn a_body_above_the_tips_does_not_touch_it() {
    let mut grass = strip();
    grass.set_wind(0.0);
    for _ in 0..30 {
        grass.touch(1, 152.0, 20.0, 16.0, 24.0);
        grass.step(FRAME);
    }
    assert!(grass.blades().all(|b| b.lean.abs() < 0.01));
}

#[test]
fn running_through_sweeps_it_the_way_youre_going() {
    let mut grass = strip();
    grass.set_wind(0.0);
    let mut x = 40.0;
    let mut most = 0.0f32;
    for _ in 0..40 {
        grass.touch(1, x, 76.0, 16.0, 24.0);
        grass.step(FRAME);
        x += 4.0; // 240 pixels a second.
        most = most.max(lean(&grass, x + 9.0, x + 14.0));
    }
    assert!(most > 0.6, "blades ahead lean on ahead: {most}");
}

#[test]
fn not_interactive_grass_ignores_bodies() {
    let style = GrassStyle { interactive: false, ..GrassStyle::default() };
    let mut grass = strip().with_style(style);
    grass.set_wind(0.0);
    for _ in 0..30 {
        grass.touch(1, 152.0, 76.0, 16.0, 24.0);
        grass.step(FRAME);
    }
    assert!(grass.blades().all(|b| b.lean.abs() < 0.01));
}

#[test]
fn cut_grass_drops_to_stubs_and_grows_back() {
    let mut grass = strip();
    run(&mut grass, 0.1);
    let cut = grass.cut(100.0, 80.0, 40.0, 30.0);
    let blades: Vec<BladeInfo> = grass.blades().collect();
    let inside = blades.iter().filter(|b| b.x >= 100.0 && b.x <= 140.0).count();
    assert_eq!(cut, inside, "every blade in reach is cut");
    assert!(blades.iter().filter(|b| b.x >= 100.0 && b.x <= 140.0).all(|b| !b.whole));
    assert!(blades.iter().filter(|b| b.x < 100.0 || b.x > 140.0).all(|b| b.whole));
    // A stub can't be cut again, nor grass the swing passes over.
    assert_eq!(grass.cut(100.0, 80.0, 40.0, 30.0), 0);
    assert_eq!(grass.cut(0.0, 40.0, 320.0, 20.0), 0, "a swing above the tips");
    run(&mut grass, 4.1);
    assert!(grass.blades().all(|b| b.whole), "grown back after `regrow` seconds");
}

#[test]
fn grass_that_never_regrows_stays_cut() {
    let style = GrassStyle { regrow: 0.0, ..GrassStyle::default() };
    let mut grass = strip().with_style(style);
    assert!(grass.cut(0.0, 0.0, 320.0, 200.0) > 0);
    run(&mut grass, 10.0);
    assert!(grass.blades().all(|b| !b.whole && b.height < 14.0 * 1.3 * 0.3));
}

#[test]
fn a_push_only_reaches_so_far() {
    // A blade 14 tall rooted at x 0; a body 16 wide on the ground.
    let at = |bx: f32| push(0.0, 100.0, 14.0, bx - 8.0, 76.0, 16.0, 24.0, 0.0);
    assert!(at(-4.0) > 1.0, "under the body, flat away from its middle");
    assert!(at(-12.0) > 0.1, "just beyond its edge, leaning away");
    assert_eq!(at(-30.0), 0.0, "out of reach");
    assert!(at(4.0) < -1.0);
}

#[test]
fn the_builtin_blades_taper_to_a_tip() {
    let (rgba, w, h, sprites) = builtin_pixels();
    assert_eq!((w, h, sprites.len()), (16, 16, 3));
    let solid = |row: usize, from: usize| -> usize {
        (from..from + 5).filter(|&col| rgba[(row * w as usize + col) * 4 + 3] > 0).count()
    };
    for s in &sprites {
        let cx = s[0] as usize;
        assert!(solid(0, cx) >= 1 && solid(15, cx) > solid(0, cx), "wider at the root");
    }
}
