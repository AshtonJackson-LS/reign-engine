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
                let n = reign::net::fulfil_online(&mut self.sim, requests);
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

/// Connects an online game to peers named some other way than by UDP
/// address (`--net 1 0 steam:76561197960287930`): a platform's relays, say.
/// A project provides one with a type in `src/` (in a module `lib.rs`
/// declares) that implements it; `reign_build` finds it and puts its
/// `connect` in [`crate::Scripts::transport`].
pub trait NetTransport {
    /// Reaches `peers`, the names after `--net`'s port in seat order (this
    /// machine, `seat`, left out). Peer `n` of the [`reign::net::Transport`]
    /// is `peers[n]`.
    fn connect(seat: usize, peers: &[String]) -> Result<Box<dyn reign::net::Transport>, String>;
}

/// [`NetTransport::connect`] of the project's transport.
pub type Connect = fn(usize, &[String]) -> Result<Box<dyn reign::net::Transport>, String>;

/// Where this machine sits in an online game: `--net SEAT PORT PEER...`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NetArgs {
    pub seat: usize,
    pub port: u16,
    /// The other machines, in seat order, skipping this one. For named
    /// peers, their stand-ins ([`reign::net::Routed::addr`]).
    pub peers: Vec<std::net::SocketAddr>,
    /// The peers as named, when they aren't UDP addresses (`steam:...`):
    /// the project's [`NetTransport`] reaches them. Empty over UDP.
    pub names: Vec<String>,
}

impl NetArgs {
    /// Every seat in order: this machine's local, the rest remote.
    pub fn seats(&self) -> Vec<reign::net::Seat> {
        let mut seats: Vec<_> = self.peers.iter().map(|a| reign::net::Seat::Remote(*a)).collect();
        seats.insert(self.seat.min(seats.len()), reign::net::Seat::Local);
        seats
    }

    /// Reads `SEAT PORT PEER[,PEER...]`. Peers are all UDP addresses, or
    /// all names for a [`NetTransport`] (anything that isn't an address).
    pub fn parse(seat: &str, port: &str, peers: &str) -> Result<NetArgs, String> {
        let seat: usize = seat.parse().map_err(|_| format!("{seat:?} isn't a seat number"))?;
        let port: u16 = port.parse().map_err(|_| format!("{port:?} isn't a UDP port"))?;
        let listed: Vec<&str> = peers.split(',').map(str::trim).collect();
        let addresses: Vec<Option<std::net::SocketAddr>> =
            listed.iter().map(|p| p.parse().ok()).collect();
        let (peers, names): (Vec<std::net::SocketAddr>, Vec<String>) =
            if addresses.iter().all(Option::is_some) {
                (addresses.into_iter().flatten().collect(), Vec::new())
            } else if addresses.iter().all(Option::is_none) && listed.iter().all(|p| !p.is_empty())
            {
                let stand_ins = (0..listed.len()).map(reign::net::Routed::addr).collect();
                (stand_ins, listed.iter().map(|p| p.to_string()).collect())
            } else {
                let bad =
                    listed.iter().zip(&addresses).find(|(_, a)| a.is_none()).map_or("", |(p, _)| p);
                return Err(format!("{bad:?} isn't an address like 127.0.0.1:7001"));
            };
        if peers.is_empty() || seat > peers.len() {
            return Err(format!("seat {seat} with {} peers: seats go from 0", peers.len()));
        }
        Ok(NetArgs { seat, port, peers, names })
    }

    /// Starts this machine's session: over UDP on `port`, or through
    /// `transport` when the peers are named.
    pub fn connect(
        &self,
        transport: Option<Connect>,
    ) -> Result<reign::net::Session<NetSim>, String> {
        if self.names.is_empty() {
            return reign::net::connect::<NetSim>(self.port, &self.seats())
                .map_err(|e| e.to_string());
        }
        let connect = transport.ok_or_else(|| {
            format!("peers like {:?} need the project to implement NetTransport", self.names[0])
        })?;
        let link = connect(self.seat, &self.names)?;
        reign::net::start::<NetSim>(reign::net::Routed::new(link), &self.seats())
            .map_err(|e| e.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn udp_peers_parse_as_before() {
        let args = NetArgs::parse("1", "7001", "127.0.0.1:7000").unwrap();
        assert_eq!(args.peers, vec!["127.0.0.1:7000".parse().unwrap()]);
        assert!(args.names.is_empty());
        assert_eq!(args.seats()[1], reign::net::Seat::Local);
    }

    #[test]
    fn named_peers_get_stand_ins() {
        let args = NetArgs::parse("0", "0", "steam:5,steam:9").unwrap();
        assert_eq!(args.names, ["steam:5", "steam:9"]);
        assert_eq!(args.peers, vec![reign::net::Routed::addr(0), reign::net::Routed::addr(1)]);
        assert_eq!(args.seats()[0], reign::net::Seat::Local);
        assert_eq!(args.seats()[2], reign::net::Seat::Remote(reign::net::Routed::addr(1)));
    }

    #[test]
    fn mixed_or_empty_peers_are_refused() {
        assert!(NetArgs::parse("0", "0", "steam:5,127.0.0.1:7000").is_err());
        assert!(NetArgs::parse("0", "0", "steam:5,").is_err());
        assert!(NetArgs::parse("3", "0", "steam:5").is_err());
    }

    /// Named peers with no transport is an error, not a crash.
    #[test]
    fn named_peers_need_a_transport() {
        let args = NetArgs::parse("0", "0", "steam:5").unwrap();
        assert!(args.connect(None).err().unwrap().contains("NetTransport"));
        fn refuse(_: usize, peers: &[String]) -> Result<Box<dyn reign::net::Transport>, String> {
            Err(format!("no way to {}", peers[0]))
        }
        assert_eq!(args.connect(Some(refuse)).err().unwrap(), "no way to steam:5");
    }
}
