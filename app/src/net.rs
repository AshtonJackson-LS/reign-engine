//! Online play: two or more machines playing one [`World`] with rollback
//! netcode ([`reign::net`], ggrs over UDP).
//!
//! Every machine runs the whole simulation. Each sends only its own seat's
//! input; when a peer's input arrives late, the session rolls the world
//! back to the tick it was for, and plays the ticks since again with it.
//! That works because the world is deterministic, `Clone` (a saved tick)
//! and `Hash` (peers compare checksums to catch a desync).
//!
//! Scripts don't change for this: [`crate::seat`] routes each seat's input
//! to the objects under its [`crate::seat::PlayerSeat`].

use std::cell::RefCell;
use std::rc::Rc;

use reign::assets::AssetDb;
use reign::behaviour::{Behaviours, Schedule};
use reign::core::InputFrame;
use reign::net::{GgrsError, GgrsEvent, SessionState, Simulation};
use reign::scene::ComponentRegistry;

use crate::runtime::{self, Event, World, merge_input};

/// What runs a world's ticks: shared by every saved copy of it.
pub struct Runner {
    pub behaviours: Behaviours<World>,
    pub schedule: Schedule<World>,
    pub registry: ComponentRegistry,
    pub assets: Option<&'static AssetDb>,
}

/// The events of ticks not yet played, and the furthest tick played. A
/// rollback plays ticks again; their sounds have already been heard.
#[derive(Default)]
struct Played {
    upto: u64,
    events: Vec<Event>,
}

/// A [`World`] as a rollback session sees it.
#[derive(Clone)]
pub struct NetSim {
    pub world: World,
    /// Ticks stepped: rolled back with the world, unlike `World::tick`
    /// it never restarts with a scene.
    frame: u64,
    runner: Rc<Runner>,
    played: Rc<RefCell<Played>>,
}

impl NetSim {
    pub fn new(world: World, runner: Rc<Runner>) -> Self {
        NetSim { world, frame: 0, runner, played: Rc::default() }
    }

    /// The events of ticks stepped for the first time since the last call.
    pub fn take_events(&self) -> Vec<Event> {
        std::mem::take(&mut self.played.borrow_mut().events)
    }

    pub fn frame(&self) -> u64 {
        self.frame
    }
}

impl Simulation for NetSim {
    fn step(&mut self, inputs: &[InputFrame]) {
        let r = &*self.runner;
        let events = runtime::tick_seats(
            &mut self.world,
            inputs,
            &r.behaviours,
            &r.schedule,
            &r.registry,
            r.assets,
        );
        let mut played = self.played.borrow_mut();
        if self.frame >= played.upto {
            played.events.extend(events);
            played.upto = self.frame + 1;
        }
        self.frame += 1;
    }

    fn checksum(&self) -> u64 {
        reign::core::checksum(&self.world)
    }
}

/// How a session is going, for a HUD or a report.
#[derive(Clone, Copy, Debug, Default)]
pub struct NetStats {
    /// Ticks that had to roll back.
    pub rollbacks: u64,
    /// Ticks stepped, re-simulation included.
    pub simulated: u64,
    /// Ticks skipped to let a slower peer catch up.
    pub waited: u64,
    pub desyncs: u64,
    pub first_desync: Option<u64>,
    pub ping_ms: u128,
    pub connected: bool,
    pub disconnected: bool,
}

/// A running online session and the world it plays.
pub struct NetPlay {
    pub session: reign::net::Session<NetSim>,
    pub sim: NetSim,
    pub seat: usize,
    pub stats: NetStats,
    skip: u32,
    /// Local input the session couldn't take yet (it was too far ahead):
    /// sent with the next tick's, so no press or mouse motion is lost.
    pending: Option<InputFrame>,
}

impl NetPlay {
    pub fn new(session: reign::net::Session<NetSim>, sim: NetSim, seat: usize) -> Self {
        NetPlay { session, sim, seat, stats: NetStats::default(), skip: 0, pending: None }
    }

    pub fn world(&self) -> &World {
        &self.sim.world
    }

    /// One tick of this machine's clock with its player's input. Returns
    /// the events (sounds, scene changes) of ticks played for the first
    /// time.
    pub fn tick(&mut self, local: InputFrame) -> Vec<Event> {
        self.session.poll_remote_clients();
        for event in self.session.events() {
            match event {
                GgrsEvent::WaitRecommendation { skip_frames } => self.skip += skip_frames,
                GgrsEvent::DesyncDetected { frame, local_checksum, remote_checksum, .. } => {
                    self.stats.desyncs += 1;
                    if self.stats.first_desync.is_none() {
                        self.stats.first_desync = Some(frame as u64);
                        log::error!(
                            "desync at tick {frame}: {local_checksum:x} here, \
                             {remote_checksum:x} there"
                        );
                    }
                }
                GgrsEvent::Synchronized { .. } => {
                    self.stats.connected = true;
                    log::info!("connected");
                }
                GgrsEvent::Disconnected { addr } => {
                    self.stats.disconnected = true;
                    log::warn!("{addr} left");
                }
                _ => {}
            }
        }
        let input = match self.pending.take() {
            Some(held) => merge_input(held, local),
            None => local,
        };
        if self.session.current_state() != SessionState::Running {
            return Vec::new();
        }
        if self.skip > 0 {
            self.skip -= 1;
            self.stats.waited += 1;
            self.pending = Some(input);
            return Vec::new();
        }
        if let Err(e) = self.session.add_local_input(self.seat, input.pack()) {
            log::error!("local input: {e}");
        }
        match self.session.advance_frame() {
            Ok(requests) => {
                let n = reign::net::fulfil(&mut self.sim, requests);
                self.stats.simulated += n as u64;
                if n > 1 {
                    self.stats.rollbacks += 1;
                }
            }
            Err(GgrsError::PredictionThreshold) => self.pending = Some(input),
            Err(e) => log::error!("advancing the session: {e}"),
        }
        let other = (self.seat + 1) % self.session.num_players().max(1);
        if other != self.seat
            && let Ok(stats) = self.session.network_stats(other)
        {
            self.stats.ping_ms = stats.ping;
        }
        self.sim.take_events()
    }
}

/// Where this machine sits in an online game: `--net SEAT PORT PEER...`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NetArgs {
    pub seat: usize,
    pub port: u16,
    /// The other machines, in seat order, skipping this one.
    pub peers: Vec<std::net::SocketAddr>,
}

impl NetArgs {
    /// Every seat in order: this machine's local, the rest remote.
    pub fn seats(&self) -> Vec<reign::net::Seat> {
        let mut seats: Vec<_> = self.peers.iter().map(|a| reign::net::Seat::Remote(*a)).collect();
        seats.insert(self.seat.min(seats.len()), reign::net::Seat::Local);
        seats
    }

    /// Reads `SEAT PORT PEER[,PEER...]`.
    pub fn parse(seat: &str, port: &str, peers: &str) -> Result<NetArgs, String> {
        let seat: usize = seat.parse().map_err(|_| format!("{seat:?} isn't a seat number"))?;
        let port: u16 = port.parse().map_err(|_| format!("{port:?} isn't a UDP port"))?;
        let peers = peers
            .split(',')
            .map(|p| {
                p.trim().parse().map_err(|_| format!("{p:?} isn't an address like 127.0.0.1:7001"))
            })
            .collect::<Result<Vec<_>, _>>()?;
        if peers.is_empty() || seat > peers.len() {
            return Err(format!("seat {seat} with {} peers: seats go from 0", peers.len()));
        }
        Ok(NetArgs { seat, port, peers })
    }
}
