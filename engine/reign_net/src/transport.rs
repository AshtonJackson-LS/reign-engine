//! Carrying a session's packets some other way than UDP: a platform's
//! relays (Steam's networking, say), where peers are accounts, not
//! addresses.
//!
//! A [`Transport`] only moves bytes to and from numbered peers. [`Routed`]
//! wraps one as the socket ggrs wants, giving each peer a stand-in address
//! ([`Routed::addr`]) for [`crate::Seat::Remote`].

use std::net::{Ipv4Addr, SocketAddr};

use crate::{Message, NonBlockingSocket};

/// Moves packets between this machine and its peers, numbered from 0 in
/// seat order, skipping this machine's seat. Packets may be lost,
/// duplicated or reordered (ggrs copes, as it does over UDP), but each
/// should arrive whole.
pub trait Transport {
    /// Sends one packet to peer `peer`. Never blocks.
    fn send(&mut self, peer: usize, packet: &[u8]);
    /// Every packet that has arrived since the last call, with the peer it
    /// came from. Never blocks.
    fn receive(&mut self) -> Vec<(usize, Vec<u8>)>;
}

/// A [`Transport`] as a socket for [`crate::start`]. Messages are encoded
/// with postcard, so both ends must be a [`Routed`].
pub struct Routed {
    transport: Box<dyn Transport>,
}

impl Routed {
    pub fn new(transport: Box<dyn Transport>) -> Self {
        Routed { transport }
    }

    /// The stand-in address of peer `n`: what [`crate::Seat::Remote`]
    /// names for a session over a [`Routed`].
    pub fn addr(peer: usize) -> SocketAddr {
        SocketAddr::from((Ipv4Addr::UNSPECIFIED, peer as u16 + 1))
    }

    /// Which peer a stand-in address is, if it is one.
    pub fn peer(addr: &SocketAddr) -> Option<usize> {
        (addr.ip() == Ipv4Addr::UNSPECIFIED && addr.port() > 0).then(|| addr.port() as usize - 1)
    }
}

impl NonBlockingSocket<SocketAddr> for Routed {
    fn send_to(&mut self, msg: &Message, addr: &SocketAddr) {
        let (Some(peer), Ok(packet)) = (Self::peer(addr), postcard::to_stdvec(msg)) else {
            return;
        };
        self.transport.send(peer, &packet);
    }

    fn receive_all_messages(&mut self) -> Vec<(SocketAddr, Message)> {
        self.transport
            .receive()
            .into_iter()
            // Anything that isn't a ggrs message (a stray packet) is dropped.
            .filter_map(|(peer, packet)| {
                Some((Self::addr(peer), postcard::from_bytes(&packet).ok()?))
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{GgrsEvent, Seat, SessionState, Simulation, fulfil, start};
    use reign_core::{InputFrame, checksum};
    use std::cell::RefCell;
    use std::collections::VecDeque;
    use std::rc::Rc;
    use std::time::{Duration, Instant};

    /// Two endpoints joined by in-memory queues, one per direction.
    type Queue = Rc<RefCell<VecDeque<Vec<u8>>>>;
    struct Wire {
        out: Queue,
        inbox: Queue,
        sent: Rc<RefCell<usize>>,
    }

    impl Transport for Wire {
        fn send(&mut self, peer: usize, packet: &[u8]) {
            assert_eq!(peer, 0, "two players: the other is peer 0");
            *self.sent.borrow_mut() += 1;
            self.out.borrow_mut().push_back(packet.to_vec());
        }
        fn receive(&mut self) -> Vec<(usize, Vec<u8>)> {
            let mut got: Vec<_> = self.inbox.borrow_mut().drain(..).map(|p| (0, p)).collect();
            // A stray packet that isn't a message is ignored.
            got.push((0, vec![0xff; 3]));
            got
        }
    }

    #[derive(Clone, Hash)]
    struct Sum(Vec<i64>);
    impl Simulation for Sum {
        fn step(&mut self, inputs: &[InputFrame]) {
            for (v, f) in self.0.iter_mut().zip(inputs) {
                *v += f.axis_x() as i64 + 2;
            }
        }
        fn checksum(&self) -> u64 {
            checksum(self)
        }
    }

    #[test]
    fn stand_in_addresses_round_trip() {
        for n in [0, 1, 7] {
            assert_eq!(Routed::peer(&Routed::addr(n)), Some(n));
        }
        assert_eq!(Routed::peer(&"127.0.0.1:7400".parse().unwrap()), None);
    }

    /// Two sessions over a [`Transport`] connect and play the same ticks.
    #[test]
    fn sessions_play_over_a_transport() {
        let (a, b): (Queue, Queue) = Default::default();
        let sent = Rc::new(RefCell::new(0));
        let wires = [
            Wire { out: a.clone(), inbox: b.clone(), sent: sent.clone() },
            Wire { out: b, inbox: a, sent: sent.clone() },
        ];
        let mut peers: Vec<_> = wires
            .into_iter()
            .enumerate()
            .map(|(me, wire)| {
                let seats: Vec<_> = (0..2)
                    .map(|p| if p == me { Seat::Local } else { Seat::Remote(Routed::addr(0)) })
                    .collect();
                (start::<Sum>(Routed::new(Box::new(wire)), &seats).unwrap(), Sum(vec![0, 0]))
            })
            .collect();
        let deadline = Instant::now() + Duration::from_secs(30);
        while peers.iter().any(|p| p.0.confirmed_frame() < 60) {
            assert!(Instant::now() < deadline, "the sessions never got going");
            for (me, (session, sim)) in peers.iter_mut().enumerate() {
                session.poll_remote_clients();
                for event in session.events() {
                    assert!(!matches!(event, GgrsEvent::DesyncDetected { .. }), "desync");
                }
                if session.current_state() != SessionState::Running {
                    continue;
                }
                session.add_local_input(me, InputFrame::default().pack()).unwrap();
                if let Ok(requests) = session.advance_frame() {
                    fulfil(sim, requests);
                }
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        assert!(*sent.borrow() > 0);
    }
}
