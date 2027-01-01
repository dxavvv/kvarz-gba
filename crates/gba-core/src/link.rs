//! Link cable (SIO) between two consoles: the part of the core that does not depend on the transport.
//!
//! The core knows nothing about networks: when the link is on ([`SysBus::link_enable`]), a transfer started
//! as master does not finish by itself. Instead the core reports it ([`SysBus::link_take_started`]),
//! and the frontend, after exchanging data with the other console, either completes it
//! ([`SysBus::link_complete_master`]) or delivers it to the slave console
//! ([`SysBus::link_receive_as_slave`]). The exchange takes place on frame boundaries, so both
//! emulators must run in lockstep (one frame per exchange).
//!
//! Registers: GBATEK "GBA Communication Ports": SIODATA32/SIOMULTI0–3 (0x120), SIOMULTI_SEND /
//! SIODATA8 (0x12A), SIOCNT (0x128).
//! Supported modes: Normal 8-bit, Normal 32-bit and Multi-Player (2 consoles). Not UART or JOY BUS.

use crate::sysbus::{IRQ_SERIAL, SysBus};

/// Transfer mode (bits 12–13 of SIOCNT).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LinkMode {
    Normal8,
    Normal32,
    Multi,
}

impl LinkMode {
    pub fn from_bits(bits: u16) -> Option<Self> {
        match bits & 3 {
            0 => Some(Self::Normal8),
            1 => Some(Self::Normal32),
            2 => Some(Self::Multi),
            _ => None, // UART / JOY BUS
        }
    }

    pub fn code(self) -> u8 {
        self as u8
    }

    pub fn from_code(c: u8) -> Option<Self> {
        Self::from_bits(u16::from(c))
    }
}

/// A transfer started by this console as master.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LinkTransfer {
    pub mode: LinkMode,
    /// Data sent: 8 bits (Normal8), 32 bits (Normal32) or 16 bits (Multi).
    pub data: u32,
}

/// State of this console's data registers, which is the response for the master.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LinkSnapshot {
    /// SIODATA32 (0x120).
    pub data32: u32,
    /// SIODATA8 / SIOMULTI_SEND (0x12A).
    pub data16: u16,
    /// (Armed = Start bit set and external clock.)
    /// Which Normal mode the slave has armed (`None` = none).
    pub armed_normal: Option<LinkModeArmed>,
}

/// Armed slave: mode Normal8 or Normal32.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LinkModeArmed {
    Normal8,
    Normal32,
}

impl LinkSnapshot {
    /// Response for a master that sent a transfer in mode `mode`; `None` = nobody answers.
    pub fn reply_for(&self, mode: LinkMode) -> Option<u32> {
        match (mode, self.armed_normal) {
            (LinkMode::Normal8, Some(LinkModeArmed::Normal8)) => {
                Some(u32::from(self.data16 & 0xFF))
            }
            (LinkMode::Normal32, Some(LinkModeArmed::Normal32)) => Some(self.data32),
            (LinkMode::Multi, _) => Some(u32::from(self.data16)),
            _ => None,
        }
    }
}

impl SysBus {
    /// Turns the link on or off (also "refreshes" it after a reset or loading a state: drops
    /// the transfer in progress). Off = a lone console, whose transfers finish by themselves.
    pub fn link_enable(&mut self, on: bool) {
        self.link_on = on;
        self.link_tx = None;
        if self.link_waiting {
            self.link_waiting = false;
            self.link_finish(true); // aborted transfer: Start is cleared, no interrupt
        }
    }

    /// Sets the role on the cable: `child = false` for the host (parent), `true` for the client (child).
    pub fn link_set_child(&mut self, child: bool) {
        self.link_child = child;
    }

    pub fn link_enabled(&self) -> bool {
        self.link_on
    }

    /// The transfer started in this frame (if any); each is reported only once.
    pub fn link_take_started(&mut self) -> Option<LinkTransfer> {
        self.link_tx.take()
    }

    /// This console's data to send back to the master.
    pub fn link_snapshot(&self) -> LinkSnapshot {
        let cnt = self.link_sio_cnt();
        let armed = cnt & 0x80 != 0 && cnt & 1 == 0;
        LinkSnapshot {
            data32: u32::from_le_bytes([
                self.io[0x120],
                self.io[0x121],
                self.io[0x122],
                self.io[0x123],
            ]),
            data16: u16::from_le_bytes([self.io[0x12A], self.io[0x12B]]),
            armed_normal: match (armed, LinkMode::from_bits(cnt >> 12)) {
                (true, Some(LinkMode::Normal8)) => Some(LinkModeArmed::Normal8),
                (true, Some(LinkMode::Normal32)) => Some(LinkModeArmed::Normal32),
                _ => None,
            },
        }
    }

    /// Completes our own transfer with the other console's response (`None` = no response, all ones).
    pub fn link_complete_master(&mut self, reply: Option<u32>) {
        if !self.link_waiting {
            return;
        }
        self.link_waiting = false;
        let cnt = self.link_sio_cnt();
        match LinkMode::from_bits(cnt >> 12) {
            Some(LinkMode::Normal8) => self.io[0x12A] = reply.map_or(0xFF, |r| r as u8),
            Some(LinkMode::Normal32) => {
                self.io[0x120..0x124].copy_from_slice(&reply.unwrap_or(u32::MAX).to_le_bytes());
            }
            Some(LinkMode::Multi) => {
                // SIOMULTI0 = own data (master), SIOMULTI1 = the slave's response.
                let own = [self.io[0x12A], self.io[0x12B]];
                self.io[0x120..0x122].copy_from_slice(&own);
                let theirs = reply.map_or(0xFFFF, |r| r as u16);
                self.io[0x122..0x124].copy_from_slice(&theirs.to_le_bytes());
                self.io[0x124..0x128].fill(0xFF);
                self.io[0x128] &= !0x30; // player number = 0
            }
            None => {}
        }
        self.link_finish(false);
    }

    /// Delivers the master's transfer to this console as the slave. Returns `true` if it was
    /// accepted (in Normal mode the slave must be armed, in Multi the same mode is enough).
    pub fn link_receive_as_slave(&mut self, t: LinkTransfer) -> bool {
        let cnt = self.link_sio_cnt();
        if LinkMode::from_bits(cnt >> 12) != Some(t.mode) {
            return false;
        }
        match t.mode {
            LinkMode::Normal8 | LinkMode::Normal32 => {
                if cnt & 0x80 == 0 || cnt & 1 != 0 {
                    return false; // not armed, or internal clock (also a master)
                }
                if t.mode == LinkMode::Normal8 {
                    self.io[0x12A] = t.data as u8;
                } else {
                    self.io[0x120..0x124].copy_from_slice(&t.data.to_le_bytes());
                }
            }
            LinkMode::Multi => {
                let own = [self.io[0x12A], self.io[0x12B]];
                self.io[0x120..0x122].copy_from_slice(&(t.data as u16).to_le_bytes());
                self.io[0x122..0x124].copy_from_slice(&own);
                self.io[0x124..0x128].fill(0xFF);
                self.io[0x128] = (self.io[0x128] & !0x30) | 0x10; // player number = 1
            }
        }
        self.link_finish(false);
        true
    }

    fn link_sio_cnt(&self) -> u16 {
        u16::from_le_bytes([self.io[0x128], self.io[0x129]])
    }

    /// Completes a transfer: clears the Start bit and raises an interrupt if enabled (bit 14).
    fn link_finish(&mut self, silent: bool) {
        self.io[0x128] &= !0x80;
        if !silent && self.link_sio_cnt() & 0x4000 != 0 {
            self.raise_irq(IRQ_SERIAL);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bus::Bus;

    fn console() -> SysBus {
        let mut b = SysBus::new(vec![0; 4], vec![]);
        b.link_enable(true);
        b
    }

    const IF: u32 = 0x0400_0202;
    const SIOCNT: u32 = 0x0400_0128;
    const SIODATA32: u32 = 0x0400_0120;
    const SIOSEND: u32 = 0x0400_012A;

    /// Collects a transfer from one console and answers it with the other (like the frontend every frame).
    fn exchange(master: &mut SysBus, slave: &mut SysBus) {
        let snap = slave.link_snapshot();
        if let Some(t) = master.link_take_started() {
            slave.link_receive_as_slave(t);
            master.link_complete_master(snap.reply_for(t.mode));
        }
    }

    #[test]
    fn normal32_swaps_data_and_raises_irq_on_both() {
        let (mut m, mut s) = (console(), console());
        s.write32(SIODATA32, 0x1111_2222);
        s.write16(SIOCNT, 0x4000 | 0x1000 | 0x0080); // 32 bit, external clock, IRQ, Start
        m.write32(SIODATA32, 0xAAAA_BBBB);
        m.write16(SIOCNT, 0x4000 | 0x1000 | 0x0080 | 1); // internal clock
        exchange(&mut m, &mut s);
        assert_eq!(m.read32(SIODATA32), 0x1111_2222);
        assert_eq!(s.read32(SIODATA32), 0xAAAA_BBBB);
        assert_eq!(m.read16(SIOCNT) & 0x80, 0, "Start bit cleared");
        assert_eq!(s.read16(SIOCNT) & 0x80, 0);
        assert_ne!(m.read16(IF) & IRQ_SERIAL, 0);
        assert_ne!(s.read16(IF) & IRQ_SERIAL, 0);
    }

    #[test]
    fn normal8_without_an_armed_slave_reads_ones() {
        let (mut m, mut s) = (console(), console());
        m.write16(SIOSEND, 0x5A);
        m.write16(SIOCNT, 0x0080 | 1);
        exchange(&mut m, &mut s);
        assert_eq!(m.read16(SIOSEND) & 0xFF, 0xFF);
        assert_eq!(
            s.read16(IF) & IRQ_SERIAL,
            0,
            "an unarmed slave receives nothing"
        );
    }

    #[test]
    fn normal8_exchange_between_armed_slave_and_master() {
        let (mut m, mut s) = (console(), console());
        s.write16(SIOSEND, 0x3C);
        s.write16(SIOCNT, 0x0080);
        m.write16(SIOSEND, 0x5A);
        m.write16(SIOCNT, 0x0080 | 1);
        exchange(&mut m, &mut s);
        assert_eq!(m.read16(SIOSEND) & 0xFF, 0x3C);
        assert_eq!(s.read16(SIOSEND) & 0xFF, 0x5A);
    }

    #[test]
    fn multiplayer_fills_both_slots_and_player_ids() {
        let (mut m, mut s) = (console(), console());
        s.write16(SIOCNT, 0x2000); // Multi mode
        s.write16(SIOSEND, 0xBEEF);
        m.write16(SIOSEND, 0xCAFE);
        m.write16(SIOCNT, 0x2000 | 0x0080);
        exchange(&mut m, &mut s);
        for (con, id) in [(&mut m, 0u16), (&mut s, 1u16)] {
            assert_eq!(con.read16(0x0400_0120), 0xCAFE, "slot 0 = master");
            assert_eq!(con.read16(0x0400_0122), 0xBEEF, "slot 1 = slave");
            assert_eq!(con.read16(0x0400_0124), 0xFFFF);
            assert_eq!((con.read16(SIOCNT) >> 4) & 3, id);
        }
    }

    #[test]
    fn multiplayer_terminals_tell_parent_from_child() {
        let (mut m, mut s) = (console(), console());
        s.link_set_child(true);
        m.write16(SIOCNT, 0x2000);
        s.write16(SIOCNT, 0x2000);
        // SD (bit 3) = "all consoles ready", SI (bit 2) = 0 parent / 1 child.
        assert_eq!(m.read16(SIOCNT) & 0xC, 0x8);
        assert_eq!(s.read16(SIOCNT) & 0xC, 0xC);
        // In Normal mode and without a cable these are ordinary writable bits.
        s.write16(SIOCNT, 0x0000);
        assert_eq!(s.read16(SIOCNT) & 0xC, 0);
        s.link_enable(false);
        s.write16(SIOCNT, 0x2000);
        assert_eq!(s.read16(SIOCNT) & 0xC, 0);
    }

    #[test]
    fn a_child_cannot_start_a_multiplayer_transfer() {
        let mut s = console();
        s.link_set_child(true);
        s.write16(SIOCNT, 0x2000 | 0x0080);
        assert_eq!(s.link_take_started(), None);
        assert_eq!(s.read16(SIOCNT) & 0x80, 0, "the child's Start is ignored");
    }

    #[test]
    fn a_started_transfer_is_reported_once_and_waits_for_the_peer() {
        let mut m = console();
        m.write32(SIODATA32, 7);
        m.write16(SIOCNT, 0x1000 | 0x0080 | 1);
        assert_eq!(
            m.link_take_started(),
            Some(LinkTransfer {
                mode: LinkMode::Normal32,
                data: 7
            })
        );
        assert_eq!(m.link_take_started(), None);
        m.advance_sio_for_test(1_000_000);
        assert_ne!(
            m.read16(SIOCNT) & 0x80,
            0,
            "without a response the transfer does not finish by itself"
        );
    }

    #[test]
    fn disabling_the_link_releases_a_waiting_transfer() {
        let mut m = console();
        m.write16(SIOCNT, 0x0080 | 1);
        m.link_enable(false);
        assert_eq!(m.read16(SIOCNT) & 0x80, 0);
    }

    #[test]
    fn mismatched_modes_are_rejected() {
        let (mut m, mut s) = (console(), console());
        s.write16(SIOCNT, 0x1000 | 0x0080); // slave: Normal32
        m.write16(SIOCNT, 0x0080 | 1); // master: Normal8
        let t = m.link_take_started().unwrap();
        assert!(!s.link_receive_as_slave(t));
    }

    #[test]
    fn mode_codes_round_trip() {
        for m in [LinkMode::Normal8, LinkMode::Normal32, LinkMode::Multi] {
            assert_eq!(LinkMode::from_code(m.code()), Some(m));
        }
        assert_eq!(LinkMode::from_code(3), None);
    }
}
