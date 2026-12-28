//! A session socket that never leaves this machine.

use std::io::{self, ErrorKind};
use std::net::{Ipv4Addr, SocketAddr, UdpSocket};

use crate::{Message, NonBlockingSocket};

/// UDP on the loopback address alone. [`crate::Udp`] listens on every network
/// the machine is on, so Windows Firewall asks about each program that opens
/// one, and a test program is a new one after most rebuilds. Messages are
/// encoded with postcard, so both ends must be a [`LocalUdp`].
pub struct LocalUdp {
    socket: UdpSocket,
}

impl LocalUdp {
    pub fn bind(port: u16) -> io::Result<Self> {
        let socket = UdpSocket::bind((Ipv4Addr::LOCALHOST, port))?;
        socket.set_nonblocking(true)?;
        Ok(LocalUdp { socket })
    }

    pub fn addr(&self) -> io::Result<SocketAddr> {
        self.socket.local_addr()
    }
}

impl NonBlockingSocket<SocketAddr> for LocalUdp {
    fn send_to(&mut self, msg: &Message, addr: &SocketAddr) {
        if let Ok(packet) = postcard::to_stdvec(msg) {
            // A lost packet is resent, as over any UDP.
            let _ = self.socket.send_to(&packet, addr);
        }
    }

    fn receive_all_messages(&mut self) -> Vec<(SocketAddr, Message)> {
        let mut messages = Vec::new();
        let mut buf = [0; 4096];
        loop {
            match self.socket.recv_from(&mut buf) {
                // Anything that isn't a ggrs message is dropped.
                Ok((len, from)) => {
                    messages.extend(postcard::from_bytes(&buf[..len]).ok().map(|m| (from, m)));
                }
                // Windows reports an earlier send to a closed port this way.
                Err(e) if e.kind() == ErrorKind::ConnectionReset => {}
                Err(_) => return messages,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn it_listens_on_this_machine_only() {
        assert!(LocalUdp::bind(0).unwrap().addr().unwrap().ip().is_loopback());
    }
}
