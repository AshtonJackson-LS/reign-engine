//! Animator controllers (`*.controller.ron`): the state machine an
//! `Animator3D` plays a rigged model's clips with, like Unity's Animator
//! Controller.
//!
//! A controller has **parameters** (whole numbers scripts set: a bool is 0
//! or 1, a trigger is set to 1 and used up by the transition it fires),
//! **states** (each plays one of the model's clips) and **transitions**
//! between them. Each tick the playing state's transitions are checked in
//! the order they're written, transitions from any state (`from: ""`)
//! first; the first whose conditions all hold (and whose exit time, if it
//! has one, has passed) crossfades to its state over `fade_ms`.
//!
//! ```ron
//! (
//!     parameters: [
//!         (name: "Speed", kind: Int),
//!         (name: "Jump", kind: Trigger),
//!     ],
//!     states: [
//!         (name: "Idle", clip: "Idle"),
//!         (name: "Run", clip: "Run"),
//!         (name: "Jump", clip: "Jump", looping: false),
//!     ],
//!     transitions: [
//!         (from: "Idle", to: "Run", conditions: [(parameter: "Speed", test: Greater(0))], fade_ms: 150),
//!         (from: "Run", to: "Idle", conditions: [(parameter: "Speed", test: Equals(0))], fade_ms: 150),
//!         (from: "", to: "Jump", conditions: [(parameter: "Jump", test: True)], fade_ms: 100),
//!         (from: "Jump", to: "Idle", exit_percent: Some(100), fade_ms: 200),
//!     ],
//! )
//! ```
//!
//! A state can **blend** clips by a parameter instead of playing one (a 1D
//! blend tree, like walk to run by speed), and send **events**: messages to
//! the object's scripts when its clip is a given percent through.
//!
//! ```ron
//! (
//!     name: "Move",
//!     blend: Some((parameter: "Speed", clips: [(clip: "Walk", at: 0), (clip: "Run", at: 100)])),
//!     events: [(percent: 25, message: "Footstep"), (percent: 75, message: "Footstep")],
//! )
//! ```
//!
//! It decides what the game does next, so it's simulation data: integers
//! only, and the same choice on every machine.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::{Asset, AssetError, AssetKind, Meta};

/// What Project > Create > Animator Controller writes: one state, and the
/// rest of the format in comments.
pub const STARTER: &str = r#"// An Animator3D state machine. Set it as an Animator3D's `controller`;
// scripts set parameters with ctx.set_anim_param3d / ctx.set_anim_trigger3d.
(
    // Whole numbers scripts set. kind: Int, Bool (0 or 1) or Trigger (used up
    // by the transition it fires).
    parameters: [
        // (name: "Speed", kind: Int),
        // (name: "Jump", kind: Trigger),
    ],
    // Each plays one of the model's clips (empty: its first). speed is a
    // percent; looping: false holds the last pose. blend mixes clips by a
    // parameter instead (here Walk at Speed 0, Run at 100, half of each at
    // 50). events send a message to the object's scripts (on_message) when
    // the clip is that percent through.
    states: [
        (name: "Idle", clip: ""),
        // (name: "Move", blend: Some((parameter: "Speed", clips: [(clip: "Walk", at: 0), (clip: "Run", at: 100)]))),
        // (name: "Jump", clip: "Jump", looping: false, events: [(percent: 100, message: "Landed")]),
    ],
    // Checked every tick, from-any-state ones (from: "") first. Tests: True,
    // False, Equals(n), NotEquals(n), Greater(n), Less(n). exit_percent waits
    // for that much of the clip; fade_ms is the crossfade.
    transitions: [
        // (from: "Idle", to: "Run", conditions: [(parameter: "Speed", test: Greater(0))], fade_ms: 150),
        // (from: "", to: "Jump", conditions: [(parameter: "Jump", test: True)], fade_ms: 100),
        // (from: "Jump", to: "Idle", exit_percent: Some(100), fade_ms: 200),
    ],
)
"#;

/// What a parameter holds.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ParameterKind {
    /// Any whole number.
    #[default]
    Int,
    /// 0 (false) or 1 (true).
    Bool,
    /// Set to 1 by a script, back to 0 when a transition uses it.
    Trigger,
}

/// A value scripts set, which transitions test.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(default)]
pub struct Parameter {
    pub name: String,
    pub kind: ParameterKind,
    /// Its value before any script sets it.
    pub default: i32,
}

/// One state: a clip of the model (or a blend of several), played on a
/// loop or once.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(default)]
pub struct State {
    pub name: String,
    /// The animation's name in the model; empty for its first.
    pub clip: String,
    /// Percent of the clip's own speed.
    pub speed: u16,
    /// Starts again at the end; otherwise holds the last pose.
    pub looping: bool,
    /// Blends clips by a parameter instead of playing `clip`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub blend: Option<Blend>,
    /// Messages to send as the clip passes points in it.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub events: Vec<AnimEvent>,
}

impl Default for State {
    fn default() -> Self {
        State {
            name: String::new(),
            clip: String::new(),
            speed: 100,
            looping: true,
            blend: None,
            events: Vec::new(),
        }
    }
}

/// A 1D blend tree: clips placed along a parameter. Between two clips'
/// places both play, in step (each the same fraction of the way through),
/// weighted by how near the parameter is to each.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(default)]
pub struct Blend {
    pub parameter: String,
    /// In order of `at`, lowest first.
    pub clips: Vec<BlendClip>,
}

/// One clip of a [`Blend`] and the parameter value where it plays alone.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(default)]
pub struct BlendClip {
    pub clip: String,
    pub at: i32,
}

/// Parts in a whole for blend weights.
pub const WEIGHT_ONE: u16 = 1000;

impl Blend {
    /// The clips to play for `value`: the one at or below it, and the one
    /// above with its weight out of [`WEIGHT_ONE`] (`None` when only one
    /// counts). `None` overall without clips.
    pub fn pick(&self, value: i32) -> Option<(&str, Option<(&str, u16)>)> {
        let first = self.clips.first()?;
        if value <= first.at {
            return Some((&first.clip, None));
        }
        for pair in self.clips.windows(2) {
            let (a, b) = (&pair[0], &pair[1]);
            if value < b.at {
                let span = i64::from(b.at) - i64::from(a.at);
                let into = i64::from(value) - i64::from(a.at);
                let weight = (into * i64::from(WEIGHT_ONE) / span.max(1)) as u16;
                return Some((&a.clip, (weight > 0).then_some((b.clip.as_str(), weight))));
            }
        }
        Some((&self.clips.last()?.clip, None))
    }
}

/// A message an animation sends to its object's scripts (`on_message`,
/// with the number 0) when its clip passes `percent` of the way through:
/// every time round on a loop. 0 is its start, 100 its end.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(default)]
pub struct AnimEvent {
    pub percent: u8,
    pub message: String,
}

/// How a condition tests its parameter.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Test {
    /// Not zero: a bool that's true, a trigger that's set.
    #[default]
    True,
    /// Zero.
    False,
    Equals(i32),
    NotEquals(i32),
    Greater(i32),
    Less(i32),
}

impl Test {
    pub fn holds(self, value: i32) -> bool {
        match self {
            Test::True => value != 0,
            Test::False => value == 0,
            Test::Equals(v) => value == v,
            Test::NotEquals(v) => value != v,
            Test::Greater(v) => value > v,
            Test::Less(v) => value < v,
        }
    }
}

/// One test of one parameter.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(default)]
pub struct Condition {
    pub parameter: String,
    pub test: Test,
}

/// A way from one state to another.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(default)]
pub struct Transition {
    /// The state it leaves; empty for any state (but never from `to`
    /// itself).
    pub from: String,
    pub to: String,
    /// All of them must hold. None: only the exit time counts.
    pub conditions: Vec<Condition>,
    /// Only once the state's clip is this far through, in percent (100 is
    /// its end; a looping clip counts each time round). `None` any time.
    pub exit_percent: Option<u16>,
    /// How long the crossfade to `to` takes, in milliseconds; 0 cuts.
    pub fade_ms: u16,
}

/// A state machine for an `Animator3D`. See the [module](self) docs.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(default)]
pub struct AnimatorController {
    pub parameters: Vec<Parameter>,
    pub states: Vec<State>,
    /// The state it starts in; empty for the first.
    pub start: String,
    pub transitions: Vec<Transition>,
}

/// How far the playing state's clip is: ticks in (hundredths) and its
/// length in the same units, when the model is loaded.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Progress {
    pub time: u32,
    pub length: u32,
}

impl AnimatorController {
    pub fn state(&self, name: &str) -> Option<&State> {
        self.states.iter().find(|s| s.name == name)
    }

    /// The state it starts in.
    pub fn start_state(&self) -> Option<&State> {
        if self.start.is_empty() { self.states.first() } else { self.state(&self.start) }
    }

    /// The parameters' starting values.
    pub fn defaults(&self) -> BTreeMap<String, i32> {
        self.parameters.iter().map(|p| (p.name.clone(), p.default)).collect()
    }

    fn is_trigger(&self, name: &str) -> bool {
        self.parameters.iter().any(|p| p.name == name && p.kind == ParameterKind::Trigger)
    }

    /// The transition to take from `state` now, if any: from-any-state
    /// ones first, then the state's own, each in written order.
    /// `progress` is `None` when the clip's length isn't known; then
    /// transitions with an exit time wait.
    pub fn choose(
        &self,
        state: &str,
        parameters: &BTreeMap<String, i32>,
        progress: Option<Progress>,
    ) -> Option<&Transition> {
        let ready = |t: &Transition| {
            let exit = match t.exit_percent {
                None => true,
                Some(percent) => progress.is_some_and(|p| {
                    let need = p.length as u64 * u64::from(percent) / 100;
                    p.length > 0 && p.time as u64 >= need
                }),
            };
            exit && t
                .conditions
                .iter()
                .all(|c| c.test.holds(parameters.get(&c.parameter).copied().unwrap_or(0)))
        };
        let any = self.transitions.iter().filter(|t| t.from.is_empty() && t.to != state);
        let own = self.transitions.iter().filter(|t| t.from == state);
        any.chain(own).find(|t| ready(t))
    }

    /// Uses up the triggers `transition` tested.
    pub fn consume(&self, transition: &Transition, parameters: &mut BTreeMap<String, i32>) {
        for c in &transition.conditions {
            if self.is_trigger(&c.parameter)
                && let Some(v) = parameters.get_mut(&c.parameter)
            {
                *v = 0;
            }
        }
    }

    /// What's wrong with it: names that aren't there or appear twice.
    pub fn problems(&self) -> Vec<String> {
        let mut out = Vec::new();
        for (i, s) in self.states.iter().enumerate() {
            if self.states[..i].iter().any(|o| o.name == s.name) {
                out.push(format!("two states are called {:?}", s.name));
            }
        }
        if !self.start.is_empty() && self.state(&self.start).is_none() {
            out.push(format!("no state {:?} to start in", self.start));
        }
        let has = |name: &str| self.parameters.iter().any(|p| p.name == name);
        for s in &self.states {
            if let Some(b) = &s.blend {
                if !has(&b.parameter) {
                    out.push(format!(
                        "state {:?} blends by a parameter {:?} that isn't there",
                        s.name, b.parameter
                    ));
                }
                if b.clips.is_empty() {
                    out.push(format!("state {:?} blends no clips", s.name));
                }
                if b.clips.windows(2).any(|w| w[0].at >= w[1].at) {
                    out.push(format!(
                        "state {:?}'s blend clips must go up in `at`, each above the last",
                        s.name
                    ));
                }
            }
            for e in &s.events {
                if e.percent > 100 {
                    out.push(format!(
                        "state {:?} has an event at {}%: 0 to 100 only",
                        s.name, e.percent
                    ));
                }
            }
        }
        for t in &self.transitions {
            for name in [&t.from, &t.to] {
                if !name.is_empty() && self.state(name).is_none() {
                    out.push(format!("a transition names a state {name:?} that isn't there"));
                }
            }
            if t.to.is_empty() {
                out.push("a transition has no `to` state".into());
            }
            for c in &t.conditions {
                if !has(&c.parameter) {
                    out.push(format!(
                        "a transition tests a parameter {:?} that isn't there",
                        c.parameter
                    ));
                }
            }
        }
        out
    }
}

impl Asset for AnimatorController {
    const KIND: AssetKind = AssetKind::AnimatorController;
    fn load(bytes: &[u8], _: &Meta) -> Result<Self, AssetError> {
        let text = std::str::from_utf8(bytes).map_err(|e| AssetError(e.to_string()))?;
        let controller: AnimatorController =
            ron::from_str(text).map_err(|e| AssetError(e.to_string()))?;
        match controller.problems().into_iter().next() {
            Some(problem) => Err(AssetError(problem)),
            None => Ok(controller),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const EXAMPLE: &str = r#"(
        parameters: [
            (name: "Speed", kind: Int),
            (name: "Jump", kind: Trigger),
        ],
        states: [
            (name: "Idle", clip: "Idle"),
            (name: "Run", clip: "Run"),
            (name: "Jump", clip: "Jump", looping: false),
        ],
        transitions: [
            (from: "Idle", to: "Run", conditions: [(parameter: "Speed", test: Greater(0))], fade_ms: 150),
            (from: "Run", to: "Idle", conditions: [(parameter: "Speed", test: Equals(0))], fade_ms: 150),
            (from: "", to: "Jump", conditions: [(parameter: "Jump", test: True)], fade_ms: 100),
            (from: "Jump", to: "Idle", exit_percent: Some(100), fade_ms: 200),
        ],
    )"#;

    fn example() -> AnimatorController {
        AnimatorController::load(EXAMPLE.as_bytes(), &Meta::new_for("a.controller.ron")).unwrap()
    }

    #[test]
    fn the_docs_example_loads() {
        let c = example();
        assert_eq!(c.start_state().unwrap().name, "Idle");
        assert!(!c.state("Jump").unwrap().looping);
        assert_eq!(c.defaults().get("Speed"), Some(&0));
    }

    #[test]
    fn transitions_follow_parameters_and_exit_times() {
        let c = example();
        let mut p = c.defaults();
        assert!(c.choose("Idle", &p, None).is_none());
        p.insert("Speed".into(), 3);
        assert_eq!(c.choose("Idle", &p, None).unwrap().to, "Run");
        // A trigger from any state wins, and is used up.
        p.insert("Jump".into(), 1);
        let t = c.choose("Run", &p, None).unwrap();
        assert_eq!(t.to, "Jump");
        c.consume(t, &mut p);
        assert_eq!(p["Jump"], 0);
        // Jump waits for its clip's end, and needs to know how long it is.
        assert!(c.choose("Jump", &p, None).is_none());
        let half = Progress { time: 50, length: 100 };
        assert!(c.choose("Jump", &p, Some(half)).is_none());
        let end = Progress { time: 100, length: 100 };
        assert_eq!(c.choose("Jump", &p, Some(end)).unwrap().to, "Idle");
    }

    #[test]
    fn the_starter_loads() {
        let c = AnimatorController::load(STARTER.as_bytes(), &Meta::new_for("a.controller.ron"));
        assert_eq!(c.unwrap().start_state().unwrap().name, "Idle");
    }

    #[test]
    fn blends_pick_the_two_nearest_clips() {
        let b = Blend {
            parameter: "Speed".into(),
            clips: vec![
                BlendClip { clip: "Idle".into(), at: 0 },
                BlendClip { clip: "Walk".into(), at: 100 },
                BlendClip { clip: "Run".into(), at: 300 },
            ],
        };
        assert_eq!(b.pick(-5), Some(("Idle", None)));
        assert_eq!(b.pick(0), Some(("Idle", None)));
        assert_eq!(b.pick(25), Some(("Idle", Some(("Walk", 250)))));
        assert_eq!(b.pick(100), Some(("Walk", None)));
        assert_eq!(b.pick(200), Some(("Walk", Some(("Run", 500)))));
        assert_eq!(b.pick(i32::MAX), Some(("Run", None)));
        assert_eq!(Blend::default().pick(3), None);
    }

    #[test]
    fn blends_and_events_load_and_are_checked() {
        let good = r#"(
            parameters: [(name: "Speed")],
            states: [(name: "Move", blend: Some((parameter: "Speed", clips: [(clip: "Walk", at: 0), (clip: "Run", at: 100)])),
                      events: [(percent: 50, message: "Step")])],
        )"#;
        let c =
            AnimatorController::load(good.as_bytes(), &Meta::new_for("a.controller.ron")).unwrap();
        let s = c.state("Move").unwrap();
        assert_eq!(s.blend.as_ref().unwrap().clips[1].clip, "Run");
        assert_eq!(s.events[0].message, "Step");
        for bad in [
            r#"(states: [(name: "M", blend: Some((parameter: "X", clips: [(clip: "A")])))])"#,
            r#"(parameters: [(name: "X")], states: [(name: "M", blend: Some((parameter: "X")))])"#,
            r#"(parameters: [(name: "X")], states: [(name: "M", blend: Some((parameter: "X", clips: [(clip: "A", at: 5), (clip: "B", at: 5)])))])"#,
            r#"(states: [(name: "M", events: [(percent: 101, message: "Late")])])"#,
        ] {
            assert!(
                AnimatorController::load(bad.as_bytes(), &Meta::new_for("a.controller.ron"))
                    .is_err(),
                "{bad}"
            );
        }
    }

    #[test]
    fn mistakes_are_reported() {
        let bad = r#"(states: [(name: "A")], transitions: [(from: "A", to: "B", conditions: [(parameter: "X")])])"#;
        let err = AnimatorController::load(bad.as_bytes(), &Meta::new_for("a.controller.ron"))
            .unwrap_err();
        assert!(err.0.contains("\"B\""), "{err}");
    }
}
