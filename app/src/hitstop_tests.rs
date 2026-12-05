//! `ctx.hitstop`: the game freezes for a few ticks, and input given
//! during the freeze isn't lost.

use reign::behaviour::{Behaviours, Game as _};
use reign::core::{Button, InputFrame};

use crate::prelude::*;
use crate::runtime::schedule;

/// Counts its updates, notes the ticks Attack went down on, adds up the
/// mouse motion it sees, and asks for a freeze on tick `freeze_on`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize, Component)]
#[serde(default)]
struct Clock {
    freeze_on: u64,
    freeze_ticks: u16,
    updates: u32,
    presses: Vec<u64>,
    look_x: i32,
}

impl Behaviour<World> for Clock {
    fn fixed_update(ctx: &mut Ctx, me: ObjectId) {
        let tick = ctx.tick();
        let pressed = ctx.pressed(Button::Attack);
        let look = ctx.mouse_delta().x.raw() / 256;
        let Some(clock) = ctx.get_mut::<Clock>(me) else { return };
        clock.updates += 1;
        clock.look_x += look;
        if pressed {
            clock.presses.push(tick);
        }
        let (freeze_on, ticks) = (clock.freeze_on, clock.freeze_ticks);
        if tick == freeze_on {
            ctx.hitstop(ticks);
        }
    }
}

fn frame(attack: bool, look_x: i32) -> InputFrame {
    let mut frame = InputFrame::default();
    frame.set(Button::Attack, attack);
    frame.set_look(look_x, 0);
    frame
}

#[test]
fn hitstop_freezes_updates_and_keeps_input() {
    let mut scene = Scene::new();
    let id = scene.spawn("Clock");
    scene.insert(id, Clock { freeze_on: 2, freeze_ticks: 5, ..Default::default() });
    let mut world = World::new(scene);
    let mut behaviours = Behaviours::new();
    behaviours.behaviour::<Clock>();
    let schedule = schedule();

    // Ticks 0-2 run; tick 2 asks for 5 frozen ticks (3-7); 8 and 9 run.
    // Attack is tapped on frozen tick 4 only, and the mouse moves 3 counts
    // on every frozen tick.
    for tick in 0..10u64 {
        let frozen = (3..=7).contains(&tick);
        let input = frame(tick == 4, if frozen { 3 } else { 0 });
        assert_eq!(world.hitstop() > 0, frozen, "tick {tick}");
        world.step_with(input, &behaviours, &schedule, None);
    }

    let clock = world.scene.get::<Clock>(id).unwrap();
    assert_eq!(clock.updates, 5, "five ticks ran, five were frozen");
    assert_eq!(clock.presses, vec![8], "the tap during the freeze lands on the first tick after");
    assert_eq!(clock.look_x, 15, "mouse motion during the freeze arrives after it");
    assert_eq!(world.tick(), 10, "the tick count moves on through a freeze");
}

#[test]
fn the_longer_of_two_hitstops_wins() {
    let mut scene = Scene::new();
    for ticks in [6, 2] {
        let id = scene.spawn("Clock");
        scene.insert(id, Clock { freeze_on: 0, freeze_ticks: ticks, ..Default::default() });
    }
    let mut world = World::new(scene);
    let mut behaviours = Behaviours::new();
    behaviours.behaviour::<Clock>();
    world.step_with(InputFrame::default(), &behaviours, &schedule(), None);
    assert_eq!(world.hitstop(), 6, "the shorter ask, made later, doesn't cut it short");
}
