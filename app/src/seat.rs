//! Seats: more than one player in the same simulation.
//!
//! Every player is a seat, numbered from 0. A [`PlayerSeat`] on an object
//! says that it and everything under it belong to that seat:
//!
//! - **Input**: `ctx.action`, `ctx.axis_x`, `ctx.mouse_delta` and the rest,
//!   called from a Behaviour on an object of seat 1, read seat 1's input.
//!   Objects belonging to no seat read seat 0's, as before.
//! - **Finding**: `ctx.find` and `ctx.find_with_tag`, called from an object of
//!   a seat, look among that seat's objects first. So one player's rig
//!   ("Player", "Main Camera", "Viewmodel", its HUD...) can be copied for
//!   each seat with the same names, and its scripts find their own parts.
//! - **Drawing**: each machine draws for its own local seat
//!   ([`set_local_seat`]). Cameras and audio listeners of other seats are
//!   never used, and a [`SeatView`] hides an object (and what's under it)
//!   from its owner or from everyone else, or draws it only as a shadow for
//!   its owner (a body seen from inside). That is presentation only: the
//!   simulation, and so rollback, is the same on every machine.

use std::sync::atomic::{AtomicU8, Ordering};

use reign::scene::{Component, ObjectId, Reflect, Scene};
use serde::{Deserialize, Serialize};

/// The seat (player number, from 0) this object and everything under it
/// belong to.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize, Component)]
#[serde(default)]
pub struct PlayerSeat {
    pub seat: u8,
}

/// Who sees an object of a seat (and everything under it).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize, Reflect)]
pub enum SeatShow {
    /// Only its own player: a viewmodel, a HUD.
    #[default]
    OwnerOnly,
    /// Everyone but its own player.
    OthersOnly,
    /// Its own player sees only its shadow; everyone else sees it: a body
    /// seen from inside.
    ShadowForOwner,
}

/// Draws this object (and what's under it) only for some players. Needs a
/// [`PlayerSeat`] on it or above it; without one it's always drawn.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize, Component)]
#[serde(default)]
pub struct SeatView {
    pub show: SeatShow,
}

static LOCAL_SEAT: AtomicU8 = AtomicU8::new(0);

/// The seat this machine plays and draws for. Presentation only.
pub fn set_local_seat(seat: u8) {
    LOCAL_SEAT.store(seat, Ordering::Relaxed);
}

/// The seat this machine draws for (0 unless a networked host said otherwise).
pub fn local_seat() -> u8 {
    LOCAL_SEAT.load(Ordering::Relaxed)
}

/// The object with the [`PlayerSeat`] that `id` belongs to: itself or its
/// nearest ancestor with one.
pub fn seat_root(scene: &Scene, id: ObjectId) -> Option<ObjectId> {
    let mut at = Some(id);
    while let Some(o) = at {
        if scene.get::<PlayerSeat>(o).is_some() {
            return Some(o);
        }
        at = scene.parent(o);
    }
    None
}

/// The seat `id` belongs to, if any.
pub fn seat_of(scene: &Scene, id: ObjectId) -> Option<u8> {
    seat_root(scene, id).and_then(|o| scene.get::<PlayerSeat>(o)).map(|s| s.seat)
}

/// Whether `id` is `root` or under it.
pub fn is_under(scene: &Scene, id: ObjectId, root: ObjectId) -> bool {
    let mut at = Some(id);
    while let Some(o) = at {
        if o == root {
            return true;
        }
        at = scene.parent(o);
    }
    false
}

/// How this machine draws an object.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Look {
    Draw,
    Shadow,
    Hide,
}

/// How this machine draws `id`: its nearest [`SeatView`] (on it or above it)
/// against the seat it belongs to and [`local_seat`]. A camera of another
/// seat is hidden too.
pub fn look(scene: &Scene, id: ObjectId) -> Look {
    let mut view = None;
    let mut seat = None;
    let mut at = Some(id);
    while let Some(o) = at {
        if view.is_none() {
            view = scene.get::<SeatView>(o).map(|v| v.show);
        }
        if let Some(s) = scene.get::<PlayerSeat>(o) {
            seat = Some(s.seat);
            break;
        }
        at = scene.parent(o);
    }
    let (Some(seat), Some(view)) = (seat, view) else { return Look::Draw };
    let owner = seat == local_seat();
    match (view, owner) {
        (SeatShow::OwnerOnly, true)
        | (SeatShow::OthersOnly, false)
        | (SeatShow::ShadowForOwner, false) => Look::Draw,
        (SeatShow::ShadowForOwner, true) => Look::Shadow,
        _ => Look::Hide,
    }
}

/// Whether this machine may view the world through (or listen from) `id`:
/// it belongs to no seat, or to the local one.
pub fn is_local_view(scene: &Scene, id: ObjectId) -> bool {
    seat_of(scene, id).is_none_or(|s| s == local_seat())
}
