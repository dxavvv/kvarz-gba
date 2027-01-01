//! Link cable over TCP: two Kvarz instances in lockstep (one frame = one exchange).
//!
//! The core ([`gba_core::link`]) does not know about networks; here are the packets, the socket and the logic
//! of who delivers what to whom. The exchange happens on a frame boundary, so the slave's answer arrives after
//! about one frame (16.7 ms), unlike on hardware (~1 ms). Games with loose time limits (most
//! multiplayer modes) tolerate this; those with strict timing may fail to connect.
//! The protocol is designed as untrusted: packets have a fixed size of 16 bytes and are
//! validated (magic, version, mode).

use std::io::{self, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream, ToSocketAddrs};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::mpsc::{self, Receiver};
use std::time::Duration;

use gba_core::link::{LinkMode, LinkModeArmed, LinkSnapshot, LinkTransfer};
use gba_core::sysbus::SysBus;

pub const DEFAULT_PORT: u16 = 5555;
/// How long we wait for the partner's packet before we consider the link broken (a pause on the other side
/// breaks it too).
const TIMEOUT: Duration = Duration::from_secs(10);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
const MAGIC: u16 = 0x4B4C; // "LK"
const VERSION: u8 = 1;
const PACKET_LEN: usize = 16;

/// The packet exchanged every frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Packet {
    /// The transfer started in this frame.
    pub started: Option<LinkTransfer>,
    /// State of the data registers (the response for the master).
    pub snap: LinkSnapshot,
}

impl Packet {
    pub fn encode(&self) -> [u8; PACKET_LEN] {
        let mut b = [0u8; PACKET_LEN];
        b[0..2].copy_from_slice(&MAGIC.to_le_bytes());
        b[2] = VERSION;
        let armed = match self.snap.armed_normal {
            None => 0u8,
            Some(LinkModeArmed::Normal8) => 1,
            Some(LinkModeArmed::Normal32) => 2,
        };
        b[3] = u8::from(self.started.is_some()) | armed << 1;
        b[4] = self.started.map_or(0, |t| t.mode.code());
        b[6..8].copy_from_slice(&self.snap.data16.to_le_bytes());
        b[8..12].copy_from_slice(&self.started.map_or(0, |t| t.data).to_le_bytes());
        b[12..16].copy_from_slice(&self.snap.data32.to_le_bytes());
        b
    }

    pub fn decode(b: &[u8; PACKET_LEN]) -> Option<Self> {
        if u16::from_le_bytes([b[0], b[1]]) != MAGIC || b[2] != VERSION || b[3] > 0b111 {
            return None;
        }
        let started = if b[3] & 1 != 0 {
            Some(LinkTransfer {
                mode: LinkMode::from_code(b[4])?,
                data: u32::from_le_bytes([b[8], b[9], b[10], b[11]]),
            })
        } else {
            None
        };
        let armed_normal = match b[3] >> 1 {
            0 => None,
            1 => Some(LinkModeArmed::Normal8),
            2 => Some(LinkModeArmed::Normal32),
            _ => return None,
        };
        Some(Self {
            started,
            snap: LinkSnapshot {
                data32: u32::from_le_bytes([b[12], b[13], b[14], b[15]]),
                data16: u16::from_le_bytes([b[6], b[7]]),
                armed_normal,
            },
        })
    }
}

/// Collects what this console has to say after a finished frame.
pub fn collect(bus: &mut SysBus) -> Packet {
    let started = bus.link_take_started();
    Packet {
        started,
        snap: bus.link_snapshot(),
    }
}

/// Applies the partner's packet: completes our own transfer with the response and/or delivers the partner's.
/// On a simultaneous start the host wins; the client's transfer ends with all ones.
pub fn resolve(bus: &mut SysBus, mine: Option<LinkTransfer>, peer: &Packet, is_host: bool) {
    let both = mine.is_some() && peer.started.is_some();
    if let Some(t) = mine {
        let reply = if both && !is_host {
            None
        } else {
            peer.snap.reply_for(t.mode)
        };
        bus.link_complete_master(reply);
    }
    if let Some(t) = peer.started
        && !(both && is_host)
    {
        bus.link_receive_as_slave(t);
    }
}

/// An open connection with the other console.
pub struct Link {
    stream: TcpStream,
    pub is_host: bool,
    pub peer: SocketAddr,
}

impl Link {
    fn new(stream: TcpStream, is_host: bool) -> io::Result<Self> {
        stream.set_nodelay(true)?;
        stream.set_read_timeout(Some(TIMEOUT))?;
        stream.set_write_timeout(Some(TIMEOUT))?;
        let peer = stream.peer_addr()?;
        Ok(Self {
            stream,
            is_host,
            peer,
        })
    }

    /// Sends our packet and waits for the partner's.
    pub fn exchange(&mut self, out: &Packet) -> io::Result<Packet> {
        self.stream.write_all(&out.encode())?;
        let mut buf = [0u8; PACKET_LEN];
        self.stream.read_exact(&mut buf)?;
        Packet::decode(&buf)
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "bad link packet"))
    }
}

/// A pending connection (the host waits for a guest or the client connects); the result comes through a channel.
pub struct Pending {
    pub result: Receiver<io::Result<Link>>,
    cancel: Arc<AtomicBool>,
    /// The port on which the host listens (0 for a client).
    pub port: u16,
}

impl Pending {
    pub fn cancel(&self) {
        self.cancel.store(true, Relaxed);
    }
}

impl Drop for Pending {
    fn drop(&mut self) {
        self.cancel();
    }
}

/// Starts listening on `port` (0 = any free one). A bind error is returned at once.
pub fn host(port: u16) -> io::Result<Pending> {
    let listener = TcpListener::bind(("0.0.0.0", port))?;
    listener.set_nonblocking(true)?;
    let port = listener.local_addr()?.port();
    let cancel = Arc::new(AtomicBool::new(false));
    let (tx, rx) = mpsc::channel();
    let flag = cancel.clone();
    std::thread::Builder::new()
        .name("kvarz-link-accept".into())
        .spawn(move || {
            while !flag.load(Relaxed) {
                match listener.accept() {
                    Ok((stream, _)) => {
                        // The socket from the listener may inherit non-blocking mode.
                        let _ = stream.set_nonblocking(false);
                        let _ = tx.send(Link::new(stream, true));
                        return;
                    }
                    Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                        std::thread::sleep(Duration::from_millis(50));
                    }
                    Err(e) => {
                        let _ = tx.send(Err(e));
                        return;
                    }
                }
            }
        })?;
    Ok(Pending {
        result: rx,
        cancel,
        port,
    })
}

/// Connects to a host at `addr` (`address:port`; without a port [`DEFAULT_PORT`] is used).
pub fn join(addr: &str) -> Pending {
    let target = normalize_addr(addr);
    let cancel = Arc::new(AtomicBool::new(false));
    let (tx, rx) = mpsc::channel();
    let flag = cancel.clone();
    let spawned = std::thread::Builder::new()
        .name("kvarz-link-connect".into())
        .spawn({
            let tx = tx.clone();
            move || {
                let outcome = connect(&target, &flag);
                let _ = tx.send(outcome);
            }
        });
    if let Err(e) = spawned {
        let _ = tx.send(Err(e));
    }
    Pending {
        result: rx,
        cancel,
        port: 0,
    }
}

fn connect(target: &str, cancel: &AtomicBool) -> io::Result<Link> {
    let mut last = io::Error::new(io::ErrorKind::NotFound, "address not found");
    for sa in target.to_socket_addrs()? {
        if cancel.load(Relaxed) {
            break;
        }
        match TcpStream::connect_timeout(&sa, CONNECT_TIMEOUT) {
            Ok(s) => return Link::new(s, false),
            Err(e) => last = e,
        }
    }
    Err(last)
}

/// Adds the default port if the user gave only an address.
pub fn normalize_addr(s: &str) -> String {
    let s = s.trim();
    let has_port = s.rsplit_once(':').is_some_and(|(host, p)| {
        !host.is_empty() && p.parse::<u16>().is_ok() && !host.ends_with(':')
    });
    if has_port {
        s.to_owned()
    } else {
        format!("{s}:{DEFAULT_PORT}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gba_core::bus::Bus;

    fn sample() -> Packet {
        Packet {
            started: Some(LinkTransfer {
                mode: LinkMode::Normal32,
                data: 0xDEAD_BEEF,
            }),
            snap: LinkSnapshot {
                data32: 0x0102_0304,
                data16: 0xABCD,
                armed_normal: Some(LinkModeArmed::Normal32),
            },
        }
    }

    #[test]
    fn packets_round_trip() {
        let p = sample();
        assert_eq!(Packet::decode(&p.encode()), Some(p));
        let idle = Packet {
            started: None,
            snap: LinkSnapshot::default(),
        };
        assert_eq!(Packet::decode(&idle.encode()), Some(idle));
    }

    #[test]
    fn corrupt_packets_are_rejected() {
        let good = sample().encode();
        for (i, v) in [(0, 0u8), (2, 9), (3, 0xFF), (4, 7)] {
            let mut b = good;
            b[i] = v;
            assert_eq!(Packet::decode(&b), None, "byte {i} = {v}");
        }
    }

    #[test]
    fn address_gets_the_default_port() {
        assert_eq!(normalize_addr(" 192.168.1.5 "), "192.168.1.5:5555");
        assert_eq!(normalize_addr("host.lan:6000"), "host.lan:6000");
        assert_eq!(normalize_addr("localhost"), "localhost:5555");
    }

    #[test]
    fn two_consoles_talk_over_a_real_tcp_socket() {
        let pending = host(0).unwrap();
        let join_side = join(&format!("127.0.0.1:{}", pending.port));
        let mut a = pending
            .result
            .recv_timeout(Duration::from_secs(5))
            .unwrap()
            .unwrap();
        let mut b = join_side
            .result
            .recv_timeout(Duration::from_secs(5))
            .unwrap()
            .unwrap();
        assert!(a.is_host && !b.is_host);

        // Two real buses: the master (host) sends 32 bits, the client is armed.
        let mut ma = SysBus::new(vec![0; 4], vec![]);
        let mut mb = SysBus::new(vec![0; 4], vec![]);
        ma.link_enable(true);
        mb.link_enable(true);
        mb.write32(0x0400_0120, 0x1111_2222);
        mb.write16(0x0400_0128, 0x1000 | 0x0080);
        ma.write32(0x0400_0120, 0xAAAA_BBBB);
        ma.write16(0x0400_0128, 0x1000 | 0x0080 | 1);

        let (pa, pb) = (collect(&mut ma), collect(&mut mb));
        let t = std::thread::spawn(move || {
            let got = b.exchange(&pb).unwrap();
            resolve(&mut mb, pb.started, &got, false);
            mb
        });
        let got = a.exchange(&pa).unwrap();
        resolve(&mut ma, pa.started, &got, true);
        let mut mb = t.join().unwrap();
        assert_eq!(ma.read32(0x0400_0120), 0x1111_2222);
        assert_eq!(mb.read32(0x0400_0120), 0xAAAA_BBBB);
    }

    #[test]
    fn simultaneous_start_host_wins_and_client_reads_ones() {
        let mk = || {
            let mut b = SysBus::new(vec![0; 4], vec![]);
            b.link_enable(true);
            b.write16(0x0400_012A, 0);
            b
        };
        let (mut h, mut c) = (mk(), mk());
        h.write16(0x0400_012A, 0x1111);
        c.write16(0x0400_012A, 0x2222);
        h.write16(0x0400_0128, 0x2000 | 0x0080);
        c.write16(0x0400_0128, 0x2000 | 0x0080);
        let (ph, pc) = (collect(&mut h), collect(&mut c));
        resolve(&mut h, ph.started, &pc, true);
        resolve(&mut c, pc.started, &ph, false);
        assert_eq!(h.read16(0x0400_0120), 0x1111);
        assert_eq!(h.read16(0x0400_0122), 0x2222);
        assert_eq!(
            c.read16(0x0400_0120),
            0x1111,
            "the client gets the host's transfer"
        );
    }

    // ---- end-to-end test: two real cores with ARM programs ----------------------------------

    /// A small ARM program that sets up the serial port and stores the result in IWRAM (0x0300_0000).
    /// `wide` = data through SIODATA32 (Normal 32), otherwise through SIOMULTI_SEND (Multi);
    /// `wait` = after the start waits for the end of the transfer and stores the received word.
    fn link_program(data: u32, mode: u16, start: u16, wide: bool, wait: bool) -> Vec<u8> {
        let mut code: Vec<u32> = vec![0xE3A0_0301, 0xE280_0C01]; // r0 = 0x0400_0100
        let mut pool: Vec<u32> = Vec::new();
        let mut lits: Vec<(usize, usize)> = Vec::new(); // (instruction index, index in the pool)
        let mut ldr_lit = |code: &mut Vec<u32>, rd: u32, v: u32| {
            pool.push(v);
            lits.push((code.len(), pool.len() - 1));
            code.push(0xE59F_0000 | rd << 12);
        };
        ldr_lit(&mut code, 1, data);
        code.push(if wide { 0xE580_1020 } else { 0xE1C0_12BA }); // str r1,[r0,#0x20] / strh #0x2A
        ldr_lit(&mut code, 1, u32::from(mode));
        code.push(0xE1C0_12B8); // strh r1,[r0,#0x28]  (SIOCNT)
        ldr_lit(&mut code, 1, u32::from(start));
        code.push(0xE1C0_12B8);
        if wait {
            code.push(0xE1D0_22B8); // ldrh r2,[r0,#0x28]
            code.push(0xE312_0080); // tst r2,#0x80
            code.push(0x1AFF_FFFC); // bne -> ldrh
            code.push(if wide { 0xE590_3020 } else { 0xE1D0_32B2 }); // ldr r3,[r0,#0x20] / ldrh #0x22
            ldr_lit(&mut code, 4, 0x0300_0000);
            code.push(0xE584_3000); // str r3,[r4]
        }
        code.push(0xEAFF_FFFE); // b .
        let pool_at = code.len();
        for (at, idx) in lits {
            let off = (pool_at + idx - (at + 2)) * 4;
            code[at] |= off as u32;
        }
        code.extend(pool);
        code.iter().flat_map(|w| w.to_le_bytes()).collect()
    }

    /// One side of the cable: runs the core for a few frames, exchanging packets with the other side.
    fn run_console(rom: Vec<u8>, mut link: Link, frames: u32) -> gba_core::Gba {
        let mut gba = gba_core::Gba::new(rom, None, true);
        gba.bus.link_enable(true);
        gba.bus.link_set_child(!link.is_host);
        for _ in 0..frames {
            gba.run_frame();
            let out = collect(&mut gba.bus);
            let peer = link.exchange(&out).expect("packet exchange");
            resolve(&mut gba.bus, out.started, &peer, link.is_host);
        }
        gba
    }

    fn connected_pair() -> (Link, Link) {
        let pending = host(0).unwrap();
        let join_side = join(&format!("127.0.0.1:{}", pending.port));
        let a = pending
            .result
            .recv_timeout(Duration::from_secs(5))
            .unwrap()
            .unwrap();
        let b = join_side
            .result
            .recv_timeout(Duration::from_secs(5))
            .unwrap()
            .unwrap();
        (a, b)
    }

    #[test]
    fn two_running_games_swap_normal32_words() {
        let (a, b) = connected_pair();
        // Host = master (internal clock, bit 0), client = armed slave.
        let master = link_program(0xAAAA_BBBB, 0x1000, 0x1000 | 0x80 | 1, true, true);
        let slave = link_program(0x1111_2222, 0x1000, 0x1000 | 0x80, true, true);
        let t = std::thread::spawn(move || run_console(slave, b, 6));
        let mut ga = run_console(master, a, 6);
        let mut gb = t.join().unwrap();
        assert_eq!(
            ga.bus.read32(0x0300_0000),
            0x1111_2222,
            "the master got the slave's word"
        );
        assert_eq!(
            gb.bus.read32(0x0300_0000),
            0xAAAA_BBBB,
            "the slave got the master's word"
        );
    }

    #[test]
    fn two_running_games_in_multiplayer_mode_see_each_other() {
        let (a, b) = connected_pair();
        let parent = link_program(0xCAFE, 0x2000, 0x2000 | 0x80, false, true);
        let child = link_program(0xBEEF, 0x2000, 0x2000, false, false);
        let t = std::thread::spawn(move || run_console(child, b, 6));
        let mut ga = run_console(parent, a, 6);
        let mut gb = t.join().unwrap();
        // Parent: SIOMULTI1 (the child's response) goes to IWRAM.
        assert_eq!(ga.bus.read32(0x0300_0000), 0xBEEF);
        // The child sees the same two slots and its player number = 1.
        assert_eq!(gb.bus.read16(0x0400_0120), 0xCAFE);
        assert_eq!(gb.bus.read16(0x0400_0122), 0xBEEF);
        assert_eq!((gb.bus.read16(0x0400_0128) >> 4) & 3, 1);
    }

    #[test]
    fn cancelled_host_stops_listening() {
        let p = host(0).unwrap();
        p.cancel();
        // After cancelling, the thread ends and the channel closes (without a connection).
        assert!(p.result.recv_timeout(Duration::from_secs(2)).is_err());
    }
}
