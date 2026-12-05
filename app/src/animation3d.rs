//! What one fixed tick does to an [`Animator3D`]: runs its clocks (the
//! clip's and, mid-crossfade, the one fading out), stops a clip that
//! doesn't loop at its end, and lets its controller (an
//! [`AnimatorController`]) move it to another state, blend its clips by a
//! parameter and send its events.
//!
//! All of it is integer game state, so it replays exactly. The only thing
//! read from the model is each clip's length, rounded to hundredths of a
//! tick the same way everywhere.

use std::collections::BTreeMap;

use reign::assets::animator::{Blend, Progress, State, WEIGHT_ONE};
use reign::assets::{AnimatorController, Mesh};
use reign::core::{Fx, TICK_HZ};

use crate::scene3d::{Animator3D, Blended};

/// A clip's length in hundredths of a tick, if the model has it (empty
/// names its first clip).
pub fn clip_length(mesh: &Mesh, clip: &str) -> Option<u32> {
    let c = if clip.is_empty() {
        mesh.animations.first()
    } else {
        mesh.animations.iter().find(|c| c.name == clip)
    }?;
    let hundredths = (c.duration * TICK_HZ as f32 * 100.0).round();
    (hundredths.is_finite() && hundredths >= 0.0).then_some(hundredths.min(u32::MAX as f32) as u32)
}

/// A fade in seconds as hundredths of a tick.
pub fn fade_from_seconds(seconds: Fx) -> u32 {
    let raw = i64::from(seconds.raw().max(0));
    (raw * i64::from(TICK_HZ) * 100 / i64::from(Fx::ONE.raw())) as u32
}

/// A fade in milliseconds as hundredths of a tick.
fn fade_from_ms(ms: u16) -> u32 {
    u32::from(ms) * TICK_HZ / 10
}

/// What a tick did that scripts hear about.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Ticked {
    /// A clip that doesn't loop reached its end.
    pub finished: bool,
    /// The state's events passed, in order.
    pub events: Vec<String>,
}

/// `value` scaled by `num / den`, exactly; `value` if `den` is zero.
fn scaled(value: u32, num: u32, den: u32) -> u32 {
    if den == 0 {
        return value;
    }
    (u64::from(value) * u64::from(num) / u64::from(den)).min(u64::from(u32::MAX)) as u32
}

/// How far through a clip of `len` a clock at `time` is, in the clip's own
/// time: wrapped on a loop, held at the end otherwise.
fn phase(time: u32, len: u32, looping: bool) -> u32 {
    match (len, looping) {
        (0, _) => time,
        (_, true) => time % len,
        (_, false) => time.min(len),
    }
}

/// Runs one clock a tick at `speed`. With a second clip blended in, the pair
/// plays as one clip of their weighted length, the second kept in step.
/// Returns the clock before, and the clip's length if known.
fn run_clock(
    time: &mut u32,
    clip: &str,
    speed: u16,
    looping: bool,
    blend: Option<&mut Blended>,
    length: &impl Fn(&str) -> Option<u32>,
) -> (u32, Option<u32>) {
    let before = *time;
    let own = length(clip);
    let mut step = u32::from(speed);
    if let (Some(b), Some(la)) = (blend.as_deref(), own)
        && let Some(lb) = length(&b.clip)
    {
        let w = u64::from(b.weight.min(WEIGHT_ONE));
        let one = u64::from(WEIGHT_ONE);
        let both = (u64::from(la) * (one - w) + u64::from(lb) * w) / one;
        step = scaled(step, la, both.min(u64::from(u32::MAX)) as u32);
    }
    *time = time.saturating_add(step);
    if !looping && let Some(end) = own {
        *time = (*time).min(end);
    }
    if let Some(b) = blend {
        b.time = match (own, length(&b.clip)) {
            (Some(la), Some(lb)) if la > 0 => scaled(phase(*time, la, looping), lb, la),
            _ => *time,
        };
    }
    (before, own)
}

/// Points the clip of `a` (and the one blended over it) at what `blend`
/// picks for the parameters now, keeping how far through it is.
fn pick_blend(
    a: &mut Animator3D,
    blend: &Blend,
    parameters: &BTreeMap<String, i32>,
    length: &impl Fn(&str) -> Option<u32>,
) {
    let value = parameters.get(&blend.parameter).copied().unwrap_or(0);
    let Some((main, second)) = blend.pick(value) else { return };
    if a.clip != main {
        if let (Some(old), Some(new)) = (length(&a.clip), length(main)) {
            a.time = scaled(phase(a.time, old, a.looping), new, old);
        }
        a.clip = main.to_owned();
    }
    a.blend = second.map(|(clip, weight)| {
        let time = a.blend.as_ref().filter(|b| b.clip == clip).map_or(0, |b| b.time);
        Blended { clip: clip.to_owned(), weight, time }
    });
}

/// Crossfades `a` into `state` over `fade` hundredths of a tick.
fn enter(a: &mut Animator3D, state: &State, fade: u32, length: &impl Fn(&str) -> Option<u32>) {
    a.state = state.name.clone();
    a.crossfade(&state.clip, state.looping, state.speed, fade);
    if let Some(blend) = &state.blend {
        let parameters = std::mem::take(&mut a.parameters);
        pick_blend(a, blend, &parameters, length);
        a.parameters = parameters;
    }
}

/// The events of `state` that a clock going from `before` to `after` (on a
/// clip of `len`) passed: each point counts once per time round, from where
/// the clock was up to just before where it is; reaching the end of a clip
/// that doesn't loop counts its 100% ones too.
fn passed(state: &State, before: u32, after: u32, len: u32, looping: bool, out: &mut Vec<String>) {
    if len == 0 || after <= before {
        return;
    }
    // (when, percent, message): at the same moment, the end of one time
    // round before the start of the next.
    let mut hits: Vec<(u64, u8, &str)> = Vec::new();
    for e in &state.events {
        let point = u64::from(len) * u64::from(e.percent.min(100)) / 100;
        if looping {
            // The first time round the clock is at `point` at or after
            // `before`, then every time round until `after`. 100% is the
            // end of a time round, not the start of the first.
            let (len, before, after) = (i64::from(len), i64::from(before), i64::from(after));
            let mut at = before - before % len + point as i64 - len;
            // Never before the first time round.
            while at < before || at < point as i64 {
                at += len;
            }
            while at < after {
                hits.push((at as u64, e.percent, &e.message));
                at += len;
            }
        } else {
            let (b, a) = (u64::from(before), u64::from(after));
            // A clip that doesn't loop stops at its end, so 100% counts
            // when the clock gets there.
            if (b <= point && point < a) || (point == u64::from(len) && a == point) {
                hits.push((point, e.percent, &e.message));
            }
        }
    }
    hits.sort_by_key(|&(at, percent, _)| (at, std::cmp::Reverse(percent)));
    out.extend(hits.into_iter().map(|(_, _, m)| m.to_owned()));
}

/// One tick of `a`. `length` gives a clip's length (`None` while the model
/// isn't loaded).
pub fn advance(
    a: &mut Animator3D,
    controller: Option<&AnimatorController>,
    length: impl Fn(&str) -> Option<u32>,
) -> Ticked {
    let mut ticked = Ticked::default();
    if let Some(c) = controller
        && c.state(&a.state).is_none()
        && let Some(start) = c.start_state()
    {
        // Entering the controller: its first state, parameters a script
        // hasn't set yet at their defaults.
        for (name, value) in c.defaults() {
            a.parameters.entry(name).or_insert(value);
        }
        enter(a, start, 0, &length);
    }
    let state = controller.and_then(|c| c.state(&a.state));
    if let Some(blend) = state.and_then(|s| s.blend.as_ref()) {
        let parameters = std::mem::take(&mut a.parameters);
        pick_blend(a, blend, &parameters, &length);
        a.parameters = parameters;
    }

    if a.playing {
        let (before, len) =
            run_clock(&mut a.time, &a.clip, a.speed, a.looping, a.blend.as_mut(), &length);
        if !a.looping
            && let Some(end) = len
        {
            ticked.finished = before < end && a.time >= end;
        }
        if let (Some(s), Some(len)) = (state, len) {
            passed(s, before, a.time, len, a.looping, &mut ticked.events);
        }
    }
    if let Some(f) = &mut a.fading {
        run_clock(&mut f.time, &f.clip, f.speed, f.looping, f.blend.as_mut(), &length);
        f.elapsed = f.elapsed.saturating_add(100);
        if f.elapsed >= f.length {
            a.fading = None;
        }
    }

    if let Some(c) = controller {
        let progress = length(&a.clip).map(|len| Progress {
            time: if a.looping && len > 0 { a.time % len } else { a.time },
            length: len,
        });
        if let Some(t) = c.choose(&a.state, &a.parameters, progress) {
            c.consume(t, &mut a.parameters);
            if let Some(to) = c.state(&t.to) {
                enter(a, to, fade_from_ms(t.fade_ms), &length);
            }
        }
    }
    ticked
}

#[cfg(test)]
mod tests {
    use super::*;
    use reign::assets::animator::{
        AnimEvent, BlendClip, Condition, Parameter, ParameterKind, Test, Transition,
    };

    /// Every clip is a second long.
    fn second(_: &str) -> Option<u32> {
        Some(TICK_HZ * 100)
    }

    fn controller() -> AnimatorController {
        let state = |name: &str, looping| State {
            name: name.into(),
            clip: format!("{name}Clip"),
            looping,
            ..Default::default()
        };
        AnimatorController {
            parameters: vec![
                Parameter { name: "Speed".into(), kind: ParameterKind::Int, default: 0 },
                Parameter { name: "Attack".into(), kind: ParameterKind::Trigger, default: 0 },
            ],
            states: vec![state("Idle", true), state("Run", true), state("Attack", false)],
            start: String::new(),
            transitions: vec![
                Transition {
                    from: "Idle".into(),
                    to: "Run".into(),
                    conditions: vec![Condition {
                        parameter: "Speed".into(),
                        test: Test::Greater(0),
                    }],
                    exit_percent: None,
                    fade_ms: 250,
                },
                Transition {
                    from: String::new(),
                    to: "Attack".into(),
                    conditions: vec![Condition { parameter: "Attack".into(), test: Test::True }],
                    exit_percent: None,
                    fade_ms: 0,
                },
                Transition {
                    from: "Attack".into(),
                    to: "Idle".into(),
                    conditions: vec![],
                    exit_percent: Some(100),
                    fade_ms: 100,
                },
            ],
        }
    }

    #[test]
    fn a_crossfade_lasts_its_length_and_both_clips_play_on() {
        let mut a = Animator3D { clip: "Walk".into(), ..Default::default() };
        for _ in 0..10 {
            advance(&mut a, None, second);
        }
        a.crossfade("Run", true, 100, fade_from_seconds(Fx::from_subpx(0, 64)));
        // A quarter second is 30 ticks.
        assert_eq!(a.fading.as_ref().unwrap().length, 3000);
        for _ in 0..29 {
            advance(&mut a, None, second);
        }
        let f = a.fading.as_ref().unwrap();
        assert_eq!((f.clip.as_str(), f.time, f.elapsed), ("Walk", 3900, 2900));
        advance(&mut a, None, second);
        assert!(a.fading.is_none());
        assert_eq!((a.clip.as_str(), a.time), ("Run", 3000));
    }

    #[test]
    fn clips_that_dont_loop_stop_at_their_end_once() {
        let mut a = Animator3D { looping: false, ..Default::default() };
        let mut ends = 0;
        for _ in 0..300 {
            ends += u32::from(advance(&mut a, None, second).finished);
        }
        assert_eq!((ends, a.time), (1, 12000));
    }

    #[test]
    fn the_controller_moves_between_states() {
        let c = controller();
        let mut a = Animator3D::default();
        advance(&mut a, Some(&c), second);
        assert_eq!((a.state.as_str(), a.clip.as_str()), ("Idle", "IdleClip"));
        a.parameters.insert("Speed".into(), 2);
        advance(&mut a, Some(&c), second);
        assert_eq!(a.state, "Run");
        // 250 ms is 30 ticks of fade.
        assert_eq!(
            a.fading.as_ref().map(|f| (f.clip.as_str(), f.length)),
            Some(("IdleClip", 3000))
        );
        // The trigger cuts to Attack from any state and is used up.
        a.parameters.insert("Attack".into(), 1);
        advance(&mut a, Some(&c), second);
        assert_eq!(a.state, "Attack");
        assert!(a.fading.is_none(), "a cut");
        assert_eq!(a.parameters["Attack"], 0);
        // Attack plays out its second, then fades back to Idle.
        for _ in 0..119 {
            advance(&mut a, Some(&c), second);
            assert_eq!(a.state, "Attack");
        }
        assert!(advance(&mut a, Some(&c), second).finished, "the attack finished");
        assert_eq!(a.state, "Idle");
        // Speed is still 2, so on to Run again next tick.
        advance(&mut a, Some(&c), second);
        assert_eq!(a.state, "Run");
    }

    fn one_state(state: State) -> AnimatorController {
        AnimatorController {
            parameters: vec![Parameter {
                name: "Speed".into(),
                kind: ParameterKind::Int,
                default: 0,
            }],
            states: vec![state],
            ..Default::default()
        }
    }

    fn events(list: &[(u8, &str)]) -> Vec<AnimEvent> {
        list.iter().map(|&(percent, m)| AnimEvent { percent, message: m.into() }).collect()
    }

    #[test]
    fn events_fire_every_time_round_a_loop() {
        let c = one_state(State {
            name: "Walk".into(),
            clip: "Walk".into(),
            events: events(&[(0, "Start"), (50, "Half"), (100, "End")]),
            ..Default::default()
        });
        let mut a = Animator3D::default();
        let mut heard = Vec::new();
        for tick in 0..240 {
            for e in advance(&mut a, Some(&c), second).events {
                heard.push((tick, e));
            }
        }
        // A second is 120 ticks; the clock reaches a point on the tick
        // after the one that ends just short of it.
        let want = [(0, "Start"), (60, "Half"), (120, "End"), (120, "Start"), (180, "Half")];
        let want: Vec<(i32, String)> = want.iter().map(|&(t, m)| (t, m.to_owned())).collect();
        assert_eq!(heard, want);
    }

    #[test]
    fn a_clip_that_doesnt_loop_sends_its_end_event_once() {
        let c = one_state(State {
            name: "Swing".into(),
            clip: "Swing".into(),
            looping: false,
            events: events(&[(0, "Start"), (100, "Hit")]),
            ..Default::default()
        });
        let mut a = Animator3D::default();
        let mut heard = Vec::new();
        for tick in 0..300 {
            let t = advance(&mut a, Some(&c), second);
            for e in t.events {
                heard.push((tick, e, t.finished));
            }
        }
        assert_eq!(heard, [(0, "Start".into(), false), (119, "Hit".into(), true)]);
    }

    #[test]
    fn blends_mix_two_clips_in_step_by_a_parameter() {
        // Walk takes a second, Run half of one.
        let length = |clip: &str| match clip {
            "Walk" => Some(TICK_HZ * 100),
            "Run" => Some(TICK_HZ * 50),
            _ => None,
        };
        let c = one_state(State {
            name: "Move".into(),
            blend: Some(Blend {
                parameter: "Speed".into(),
                clips: vec![
                    BlendClip { clip: "Walk".into(), at: 0 },
                    BlendClip { clip: "Run".into(), at: 100 },
                ],
            }),
            ..Default::default()
        });
        let mut a = Animator3D::default();
        advance(&mut a, Some(&c), length);
        assert_eq!((a.clip.as_str(), a.blend.as_ref()), ("Walk", None), "Speed 0 walks");

        a.parameters.insert("Speed".into(), 50);
        a.time = 0;
        for _ in 0..45 {
            advance(&mut a, Some(&c), length);
        }
        // Half of each: the pair takes 0.75 s, so Walk's clock runs 4/3 as
        // fast, and Run is always the same fraction through as Walk.
        let b = a.blend.clone().unwrap();
        assert_eq!((b.clip.as_str(), b.weight), ("Run", 500));
        assert_eq!(a.time, 45 * 133);
        assert_eq!(b.time, a.time / 2);

        // Speed 100 is all Run, keeping how far through it was.
        let fraction = a.time * 1000 / (TICK_HZ * 100);
        a.parameters.insert("Speed".into(), 100);
        advance(&mut a, Some(&c), length);
        assert_eq!((a.clip.as_str(), a.blend.as_ref()), ("Run", None));
        assert_eq!((a.time - 100) * 1000 / (TICK_HZ * 50), fraction);
    }

    #[test]
    fn without_the_model_exit_times_wait() {
        let c = controller();
        let mut a = Animator3D::default();
        a.parameters.insert("Attack".into(), 1);
        for _ in 0..500 {
            advance(&mut a, Some(&c), |_| None);
        }
        assert_eq!(a.state, "Attack");
    }
}

#[cfg(test)]
mod runtime_tests {
    use std::hash::{Hash, Hasher};

    use reign::assets::{AssetDb, Handle};
    use reign::behaviour::Behaviours;
    use reign::core::InputFrame;

    use crate::prelude::*;
    use crate::runtime::schedule;

    /// Runs from tick 10 on, and swings once at tick 40.
    #[derive(Clone, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize, Component)]
    #[serde(default)]
    struct Driver {
        ticks: u32,
        seen: Vec<String>,
    }

    impl Behaviour<World> for Driver {
        fn fixed_update(ctx: &mut Ctx, me: ObjectId) {
            let ticks = ctx.get::<Self>(me).unwrap().ticks;
            if ticks == 10 {
                ctx.set_anim_param3d(me, "Speed", 3);
            }
            if ticks == 40 {
                ctx.set_anim_trigger3d(me, "Attack");
            }
            let state = ctx.anim_state3d(me);
            let d = ctx.get_mut::<Self>(me).unwrap();
            d.ticks += 1;
            if d.seen.last() != Some(&state) {
                d.seen.push(state);
            }
        }
    }

    const CONTROLLER: &str = r#"(
        parameters: [(name: "Speed"), (name: "Attack", kind: Trigger)],
        states: [(name: "Idle", clip: "Idle"), (name: "Run", clip: "Run"), (name: "Attack", clip: "Swing", looping: false)],
        transitions: [
            (from: "Idle", to: "Run", conditions: [(parameter: "Speed", test: Greater(0))], fade_ms: 200),
            (from: "", to: "Attack", conditions: [(parameter: "Attack")], fade_ms: 50),
        ],
    )"#;

    #[test]
    fn scripts_drive_a_controller_through_the_runtime_and_it_replays() {
        let dir = std::env::temp_dir().join(format!("reign-animator3d-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("hero.controller.ron"), CONTROLLER).unwrap();
        let db = AssetDb::loose(&dir).unwrap();
        let controller = Handle::new(db.guid("hero.controller.ron").unwrap());

        let mut scene = Scene::new();
        let hero = scene.spawn("Hero");
        scene.insert(hero, Animator3D { controller, ..Default::default() });
        scene.insert(hero, Driver::default());
        let mut world = World::new(scene);
        let mut behaviours = Behaviours::new();
        behaviours.behaviour::<Driver>();
        let schedule = schedule();
        let mut checkpoint = None;
        for tick in 0..60 {
            if tick == 20 {
                checkpoint = Some(world.clone());
            }
            world.step_with(InputFrame::default(), &behaviours, &schedule, Some(&db));
        }
        let d = world.scene.get::<Driver>(hero).unwrap();
        // Behaviours run before the animators, so each change shows a tick
        // after the script asks for it.
        assert_eq!(d.seen, ["", "Idle", "Run", "Attack"]);
        let a = world.scene.get::<Animator3D>(hero).unwrap();
        assert_eq!((a.clip.as_str(), a.looping), ("Swing", false));
        assert_eq!(a.parameters.get("Attack"), Some(&0), "the trigger was used");

        let mut replay = checkpoint.unwrap();
        for _ in 20..60 {
            replay.step_with(InputFrame::default(), &behaviours, &schedule, Some(&db));
        }
        let hash = |w: &World| {
            let mut h = std::collections::hash_map::DefaultHasher::new();
            w.hash(&mut h);
            h.finish()
        };
        assert_eq!(hash(&world), hash(&replay));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
