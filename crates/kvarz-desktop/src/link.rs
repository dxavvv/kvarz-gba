//! Kabel połączeniowy po TCP: dwie instancje Kvarz w lockstepie (jedna klatka = jedna wymiana).
//!
//! Rdzeń ([`gba_core::link`]) nie zna sieci – tu są pakiety, gniazdo i logika „kto komu co
//! dostarcza”. Wymiana dzieje się na granicy klatek, więc odpowiedź slave’a dociera po ok. jednej
//! klatce (16,7 ms) – inaczej niż na sprzęcie (~1 ms). Gry z luźnymi limitami czasu (większość
//! trybów wieloosobowych) to znoszą, te z ostrym taktowaniem mogą się nie połączyć.
//! Protokół jest zaprojektowany jako niezaufany: pakiety mają stały rozmiar 16 bajtów i są
//! walidowane (magia, wersja, tryb).

use std::io::{self, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream, ToSocketAddrs};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::mpsc::{self, Receiver};
use std::time::Duration;

use gba_core::link::{LinkMode, LinkModeArmed, LinkSnapshot, LinkTransfer};
use gba_core::sysbus::SysBus;

pub const DEFAULT_PORT: u16 = 5555;
/// Jak długo czekamy na pakiet partnera, zanim uznamy łącze za zerwane (pauza u drugiej strony
/// też je zrywa).
const TIMEOUT: Duration = Duration::from_secs(10);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
const MAGIC: u16 = 0x4B4C; // "LK"
const VERSION: u8 = 1;
const PACKET_LEN: usize = 16;

/// Pakiet wymieniany co klatkę.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Packet {
    /// Transfer rozpoczęty w tej klatce.
    pub started: Option<LinkTransfer>,
    /// Stan rejestrów danych (odpowiedź dla mastera).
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

/// Zbiera to, co ta konsola ma do powiedzenia po zakończonej klatce.
pub fn collect(bus: &mut SysBus) -> Packet {
    let started = bus.link_take_started();
    Packet {
        started,
        snap: bus.link_snapshot(),
    }
}

/// Stosuje pakiet partnera: kończy własny transfer odpowiedzią i/lub dostarcza transfer partnera.
/// Przy jednoczesnym starcie wygrywa host; transfer klienta kończy się „samymi jedynkami”.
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

/// Otwarte połączenie z drugą konsolą.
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

    /// Wysyła nasz pakiet i czeka na pakiet partnera.
    pub fn exchange(&mut self, out: &Packet) -> io::Result<Packet> {
        self.stream.write_all(&out.encode())?;
        let mut buf = [0u8; PACKET_LEN];
        self.stream.read_exact(&mut buf)?;
        Packet::decode(&buf)
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "bad link packet"))
    }
}

/// Oczekujące połączenie (host czeka na gościa albo klient się łączy) – wynik trafia przez kanał.
pub struct Pending {
    pub result: Receiver<io::Result<Link>>,
    cancel: Arc<AtomicBool>,
    /// Port, na którym host nasłuchuje (0 dla klienta).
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

/// Zaczyna nasłuchiwanie na `port` (0 = dowolny wolny). Błąd bindowania wraca od razu.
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
                        // Gniazdo z nasłuchu może odziedziczyć tryb nieblokujący.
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

/// Łączy się z hostem pod `addr` (`adres:port`; bez portu używany jest [`DEFAULT_PORT`]).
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

/// Dopisuje domyślny port, jeśli użytkownik podał sam adres.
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

        // Dwie prawdziwe magistrale: master (host) wysyła 32 bity, klient jest uzbrojony.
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
            "klient dostaje transfer hosta"
        );
    }

    #[test]
    fn cancelled_host_stops_listening() {
        let p = host(0).unwrap();
        p.cancel();
        // Po anulowaniu wątek kończy się i kanał się zamyka (bez połączenia).
        assert!(p.result.recv_timeout(Duration::from_secs(2)).is_err());
    }
}
