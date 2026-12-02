//! EverQuest's session layer: UDP datagrams in, application packets out.
//!
//! The protocol (as EQEmu documents it, and as ItemCollect decoded it):
//!
//! * A datagram whose first byte is 0 is a *protocol* packet, its opcode the
//!   big-endian u16 at the start. Anything else is a bare application packet.
//! * The server's SessionResponse (0x02) carries a 32-bit key, how many CRC
//!   bytes trail every later packet (2), and a format byte: bit 0 means
//!   packets may be zlib-compressed, bit 2 that they are XOR-encoded.
//! * The CRC is CRC-32 over the key's four bytes (low first) and the packet,
//!   low 16 bits, stored big-endian at the end. Session packets carry none.
//! * After the CRC comes compression: the byte after the opcode is `Z`
//!   (0x5a) for zlib, 0xa5 for "not compressed"; both are removed.
//! * 0x03 Combined holds several protocol packets, each behind a 1-byte
//!   length. 0x09 Packet and 0x0d Fragment are sequenced (u16 BE after the
//!   opcode) and must be taken in order. The first fragment of a run also
//!   carries the total length (u32 BE); the run ends when that many bytes
//!   have arrived.
//! * The payload of a Packet or of a finished fragment run is one
//!   application packet, or 0x0019 AppCombined: several application packets
//!   each behind a 1-byte length, or 0xff then a u16 BE length.
//! * An application packet is a u16 LE opcode and its body. An opcode whose
//!   low byte is 0 is written with an extra 0 byte in front of it.
//!
//! Each direction of each conversation is decoded on its own, so nothing
//! needs to know which side is the client. A capture started mid-session
//! has no SessionResponse: that flow is still decoded, from the first
//! sequence number it shows, with the CRC stripped but not checked.

use crate::capture::Datagram;
use flate2::read::ZlibDecoder;
use std::collections::{BTreeMap, HashMap};
use std::io::Read;
use std::net::SocketAddrV4;

/// One direction of one conversation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, serde::Serialize)]
pub struct Flow {
    pub src: SocketAddrV4,
    pub dst: SocketAddrV4,
}

impl Flow {
    pub fn reverse(self) -> Flow {
        Flow {
            src: self.dst,
            dst: self.src,
        }
    }
}

impl std::fmt::Display for Flow {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} -> {}", self.src, self.dst)
    }
}

/// One application packet, reassembled.
#[derive(Debug, Clone)]
pub struct AppPacket {
    pub flow: Flow,
    /// Which session of the flow: a number for each session handshake seen
    /// (zoning starts a new one, even to the same server), 0 for a session
    /// already under way when the capture began.
    pub session: u32,
    pub ts: f64,
    pub opcode: u16,
    pub body: Vec<u8>,
}

/// Login (15900-15910) and chat (5998, 9875-9876) speak other protocols and
/// never carry items. ItemCollect skipped the same ports.
pub fn ignored_port(port: u16) -> bool {
    matches!(port, 5998 | 9875..=9876 | 15900..=15910)
}

/// Every count a decode keeps, so a capture that yields no items says why.
#[derive(Debug, Default, Clone, serde::Serialize)]
pub struct Stats {
    pub datagrams: u64,
    pub ignored_ports: u64,
    pub sessions: u64,
    pub crc_failures: u64,
    pub inflate_failures: u64,
    pub encoded: u64,
    pub out_of_order: u64,
    pub duplicates: u64,
    pub resyncs: u64,
    pub fragments_done: u64,
    pub fragments_overfilled: u64,
    pub bad_lengths: u64,
    pub app_packets: u64,
}

/// What one flow's decode holds, and what it has seen.
#[derive(Debug, Clone, Default, serde::Serialize)]
pub struct FlowInfo {
    /// Whether a SessionResponse was seen, so CRCs were checked. Stays set
    /// after the session ends (zoning ends one).
    pub keyed: bool,
    pub datagrams: u64,
    pub app_packets: u64,
    pub app_bytes: u64,
    /// Sequenced packets still waiting on an earlier one when the capture
    /// ended.
    pub pending: usize,
}

#[derive(Debug)]
struct Session {
    /// See [`AppPacket::session`].
    id: u32,
    key: Option<u32>,
    crc_bytes: usize,
    /// From the format byte; `None` until a SessionResponse says.
    compressed: Option<bool>,
    encoded: bool,
    next: Option<u16>,
    /// Sequenced packets that arrived early, whole (opcode and sequence
    /// included).
    early: BTreeMap<u16, Vec<u8>>,
    frag: Option<(usize, Vec<u8>)>,
    info: FlowInfo,
}

impl Session {
    /// A flow first met mid-conversation.
    fn adopted() -> Session {
        Session {
            id: 0,
            key: None,
            crc_bytes: 2,
            compressed: None,
            encoded: false,
            next: None,
            early: BTreeMap::new(),
            frag: None,
            info: FlowInfo::default(),
        }
    }
}

/// How far ahead a sequence number may be and still be "early" rather than
/// a stale resend from before a wrap.
const WINDOW: u16 = 0x4000;
/// How many early packets to hold before deciding the missing one is lost
/// (it was dropped by the capture, not the network: the client got it).
const HOLD: usize = 1024;
/// No single message is this large. A total past it is a misread fragment.
const MAX_MESSAGE: usize = 16 << 20;

#[derive(Default)]
pub struct Decoder {
    sessions: HashMap<Flow, Session>,
    pub stats: Stats,
}

impl Decoder {
    pub fn new() -> Decoder {
        Decoder::default()
    }

    /// Per-flow state, for a report.
    pub fn flows(&self) -> BTreeMap<Flow, FlowInfo> {
        self.sessions
            .iter()
            .map(|(f, s)| {
                let mut info = s.info.clone();
                info.pending = s.early.len();
                (*f, info)
            })
            .collect()
    }

    /// One flow's state, without copying them all as [`Decoder::flows`] does.
    pub fn flow_info(&self, flow: &Flow) -> Option<&FlowInfo> {
        self.sessions.get(flow).map(|s| &s.info)
    }

    /// Decode one datagram, appending what it completes to `out`.
    pub fn feed(&mut self, d: &Datagram, out: &mut Vec<AppPacket>) {
        self.stats.datagrams += 1;
        if ignored_port(d.src.port()) || ignored_port(d.dst.port()) {
            self.stats.ignored_ports += 1;
            return;
        }
        let flow = Flow {
            src: d.src,
            dst: d.dst,
        };
        let p = &d.payload[..];
        if p.len() < 2 {
            return;
        }
        if p[0] == 0 {
            match p[1] {
                // SessionRequest: the client starting over.
                0x01 => {
                    self.sessions.remove(&flow);
                    self.sessions.remove(&flow.reverse());
                    return;
                }
                // SessionResponse: the key and the rules, for both directions.
                0x02 => {
                    if p.len() >= 12 {
                        self.stats.sessions += 1;
                        let key = u32::from_be_bytes([p[6], p[7], p[8], p[9]]);
                        for f in [flow, flow.reverse()] {
                            let mut s = Session::adopted();
                            s.id = self.stats.sessions as u32;
                            s.key = Some(key);
                            s.crc_bytes = p[10] as usize;
                            s.compressed = Some(p[11] & 0x01 != 0);
                            s.encoded = p[11] & 0x04 != 0;
                            s.info.keyed = true;
                            self.sessions.insert(f, s);
                        }
                    }
                    return;
                }
                // SessionDisconnect. Keep the counts; forget the state.
                0x05 => {
                    for f in [flow, flow.reverse()] {
                        if let Some(s) = self.sessions.get_mut(&f) {
                            let info = std::mem::take(&mut s.info);
                            *s = Session::adopted();
                            s.info = info;
                        }
                    }
                    return;
                }
                _ => {}
            }
        }
        let stats = &mut self.stats;
        let s = self.sessions.entry(flow).or_insert_with(Session::adopted);
        s.info.datagrams += 1;
        if s.encoded {
            stats.encoded += 1;
            return;
        }
        // Everything but the session packets above and AckAfterDisconnect
        // ends in the CRC.
        let mut body = p;
        let has_crc = !(p[0] == 0 && p[1] == 0x1d);
        if has_crc && s.crc_bytes > 0 {
            if p.len() < 2 + s.crc_bytes {
                stats.bad_lengths += 1;
                return;
            }
            let (b, crc) = p.split_at(p.len() - s.crc_bytes);
            if let Some(key) = s.key {
                if s.crc_bytes == 2 && crc16(b, key) != u16::from_be_bytes([crc[0], crc[1]]) {
                    stats.crc_failures += 1;
                    return;
                }
            }
            body = b;
        }
        let Some(body) = decompress(body, s.compressed, stats) else {
            return;
        };
        let mut sink = Sink {
            flow,
            session: s.id,
            ts: d.ts,
            out,
            stats,
        };
        protocol(s, &body, &mut sink);
    }
}

/// Where application packets go, with what they need to be labelled.
struct Sink<'a> {
    flow: Flow,
    session: u32,
    ts: f64,
    out: &'a mut Vec<AppPacket>,
    stats: &'a mut Stats,
}

/// The CRC the session layer puts on a packet.
pub fn crc16(data: &[u8], key: u32) -> u16 {
    let mut c = flate2::Crc::new();
    c.update(&key.to_le_bytes());
    c.update(data);
    (c.sum() & 0xffff) as u16
}

fn decompress(p: &[u8], compressed: Option<bool>, stats: &mut Stats) -> Option<Vec<u8>> {
    let flag = if p[0] != 0 { 1 } else { 2 };
    if p.len() <= flag || compressed == Some(false) {
        return Some(p.to_vec());
    }
    match p[flag] {
        0x5a => {
            let mut out = p[..flag].to_vec();
            match ZlibDecoder::new(&p[flag + 1..]).read_to_end(&mut out) {
                Ok(_) => Some(out),
                Err(_) => {
                    stats.inflate_failures += 1;
                    None
                }
            }
        }
        0xa5 => {
            let mut out = p[..flag].to_vec();
            out.extend_from_slice(&p[flag + 1..]);
            Some(out)
        }
        _ => Some(p.to_vec()),
    }
}

fn protocol(s: &mut Session, p: &[u8], sink: &mut Sink) {
    if p.len() < 2 {
        return;
    }
    if p[0] != 0 {
        app(s, p, sink);
        return;
    }
    match p[1] {
        0x03 => {
            let mut i = 2;
            while i < p.len() {
                let n = p[i] as usize;
                i += 1;
                if i + n > p.len() {
                    sink.stats.bad_lengths += 1;
                    return;
                }
                protocol(s, &p[i..i + n], sink);
                i += n;
            }
        }
        0x09 | 0x0d if p.len() >= 4 => sequenced(s, u16::from_be_bytes([p[2], p[3]]), p, sink),
        0x19 => app_combined(s, &p[2..], sink),
        _ => {}
    }
}

fn sequenced(s: &mut Session, seq: u16, p: &[u8], sink: &mut Sink) {
    let next = *s.next.get_or_insert(seq);
    let ahead = seq.wrapping_sub(next);
    if ahead == 0 {
        in_order(s, p, sink);
        s.next = Some(next.wrapping_add(1));
        drain(s, sink);
    } else if ahead < WINDOW {
        sink.stats.out_of_order += 1;
        s.early.insert(seq, p.to_vec());
        if s.early.len() > HOLD {
            // The packet everything waits on is not in the capture. Skip
            // to the earliest held one; a fragment run spanning the gap is
            // lost with it.
            sink.stats.resyncs += 1;
            let next = s.next.unwrap_or(seq);
            let first = *s.early.keys().min_by_key(|k| k.wrapping_sub(next)).unwrap();
            s.next = Some(first);
            s.frag = None;
            drain(s, sink);
        }
    } else {
        sink.stats.duplicates += 1;
    }
}

fn drain(s: &mut Session, sink: &mut Sink) {
    while let Some(next) = s.next {
        let Some(p) = s.early.remove(&next) else {
            break;
        };
        in_order(s, &p, sink);
        s.next = Some(next.wrapping_add(1));
    }
}

fn in_order(s: &mut Session, p: &[u8], sink: &mut Sink) {
    if p[1] == 0x09 {
        payload(s, &p[4..], sink);
        return;
    }
    let done = match s.frag.as_mut() {
        None => {
            if p.len() < 8 {
                sink.stats.bad_lengths += 1;
                return;
            }
            let total = u32::from_be_bytes([p[4], p[5], p[6], p[7]]) as usize;
            if total > MAX_MESSAGE {
                sink.stats.bad_lengths += 1;
                return;
            }
            s.frag = Some((total, p[8..].to_vec()));
            s.frag.as_ref().is_some_and(|(t, b)| b.len() >= *t)
        }
        Some((total, buf)) => {
            buf.extend_from_slice(&p[4..]);
            buf.len() >= *total
        }
    };
    if done {
        let (total, buf) = s.frag.take().unwrap();
        sink.stats.fragments_done += 1;
        if buf.len() > total {
            sink.stats.fragments_overfilled += 1;
        }
        payload(s, &buf, sink);
    }
}

fn payload(s: &mut Session, d: &[u8], sink: &mut Sink) {
    if d.len() >= 2 && d[0] == 0 && d[1] == 0x19 {
        app_combined(s, &d[2..], sink);
    } else {
        app(s, d, sink);
    }
}

fn app_combined(s: &mut Session, d: &[u8], sink: &mut Sink) {
    let mut i = 0;
    while i < d.len() {
        let n = if d[i] == 0xff {
            if i + 3 > d.len() {
                sink.stats.bad_lengths += 1;
                return;
            }
            i += 3;
            u16::from_be_bytes([d[i - 2], d[i - 1]]) as usize
        } else {
            i += 1;
            d[i - 1] as usize
        };
        if i + n > d.len() {
            sink.stats.bad_lengths += 1;
            return;
        }
        app(s, &d[i..i + n], sink);
        i += n;
    }
}

fn app(s: &mut Session, d: &[u8], sink: &mut Sink) {
    if d.len() < 2 {
        return;
    }
    // An opcode with a zero low byte is written behind an extra zero.
    let (opcode, body) = if d[0] == 0 && d.len() >= 3 {
        (u16::from_le_bytes([d[1], d[2]]), &d[3..])
    } else {
        (u16::from_le_bytes([d[0], d[1]]), &d[2..])
    };
    sink.stats.app_packets += 1;
    s.info.app_packets += 1;
    s.info.app_bytes += body.len() as u64;
    sink.out.push(AppPacket {
        flow: sink.flow,
        session: sink.session,
        ts: sink.ts,
        opcode,
        body: body.to_vec(),
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use flate2::write::ZlibEncoder;
    use std::io::Write;

    const KEY: u32 = 0x1234_5678;

    fn addr(s: &str) -> SocketAddrV4 {
        s.parse().unwrap()
    }

    fn dgram(from_server: bool, payload: Vec<u8>) -> Datagram {
        let (srv, cli) = (addr("69.174.200.10:7000"), addr("192.168.1.5:50000"));
        let (src, dst) = if from_server { (srv, cli) } else { (cli, srv) };
        Datagram {
            ts: 0.0,
            src,
            dst,
            payload,
        }
    }

    fn response(format: u8) -> Vec<u8> {
        let mut p = vec![0, 0x02];
        p.extend(0xdead_beefu32.to_be_bytes());
        p.extend(KEY.to_be_bytes());
        p.extend([2, format, 0]);
        p.extend(512u32.to_be_bytes());
        p
    }

    /// Compress (when asked) and append the CRC, as the server does.
    fn wire(mut p: Vec<u8>, zlib: bool) -> Vec<u8> {
        let flag = if p[0] != 0 { 1 } else { 2 };
        let rest = p.split_off(flag);
        if zlib {
            let mut z = ZlibEncoder::new(Vec::new(), flate2::Compression::default());
            z.write_all(&rest).unwrap();
            p.push(0x5a);
            p.extend(z.finish().unwrap());
        } else {
            p.push(0xa5);
            p.extend(rest);
        }
        let crc = crc16(&p, KEY);
        p.extend(crc.to_be_bytes());
        p
    }

    fn packet(seq: u16, body: &[u8]) -> Vec<u8> {
        let mut p = vec![0, 0x09];
        p.extend(seq.to_be_bytes());
        p.extend(body);
        p
    }

    fn run(dgrams: &[Datagram]) -> (Vec<AppPacket>, Stats) {
        let mut d = Decoder::new();
        let mut out = Vec::new();
        for g in dgrams {
            d.feed(g, &mut out);
        }
        (out, d.stats)
    }

    #[test]
    fn a_compressed_packet_comes_out_whole() {
        let (out, st) = run(&[
            dgram(true, response(1)),
            dgram(true, wire(packet(0, &[0x34, 0x12, 1, 2, 3]), true)),
        ]);
        assert_eq!(st.crc_failures, 0);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].opcode, 0x1234);
        assert_eq!(out[0].body, [1, 2, 3]);
    }

    #[test]
    fn a_bad_crc_is_dropped() {
        let mut p = wire(packet(0, &[0x34, 0x12, 1]), false);
        *p.last_mut().unwrap() ^= 1;
        let (out, st) = run(&[dgram(true, response(1)), dgram(true, p)]);
        assert!(out.is_empty());
        assert_eq!(st.crc_failures, 1);
    }

    #[test]
    fn early_packets_wait_for_the_one_before() {
        let (out, st) = run(&[
            dgram(true, response(1)),
            dgram(true, wire(packet(0, &[1, 0]), false)),
            dgram(true, wire(packet(2, &[3, 0]), false)),
            dgram(true, wire(packet(1, &[2, 0]), false)),
            dgram(true, wire(packet(1, &[2, 0]), false)),
        ]);
        let ops: Vec<u16> = out.iter().map(|a| a.opcode).collect();
        assert_eq!(ops, [1, 2, 3]);
        assert_eq!(st.duplicates, 1);
    }

    #[test]
    fn fragments_inside_combined_reassemble_into_app_combined() {
        // AppCombined: two app packets, one short, one behind 0xff + u16.
        let mut msg = vec![0, 0x19, 3, 0x11, 0x00, 9];
        let long: Vec<u8> = (0..300).map(|i| i as u8).collect();
        msg.push(0xff);
        msg.extend((2 + long.len() as u16).to_be_bytes());
        msg.extend([0x22, 0x01]);
        msg.extend(&long);
        let (a, b) = msg.split_at(100);
        let mut f0 = vec![0, 0x0d, 0, 0];
        f0.extend((msg.len() as u32).to_be_bytes());
        f0.extend(a);
        let mut f1 = vec![0, 0x0d, 0, 1];
        f1.extend(b);
        let mut combined = vec![0, 0x03, f0.len() as u8];
        combined.extend(&f0);
        let (out, st) = run(&[
            dgram(true, response(1)),
            dgram(true, wire(combined, true)),
            dgram(true, wire(f1, true)),
        ]);
        assert_eq!(st.fragments_done, 1);
        assert_eq!(out.len(), 2);
        assert_eq!(out[0].body, [9]);
        assert_eq!(out[1].opcode, 0x0122);
        assert_eq!(out[1].body, long);
    }

    #[test]
    fn mid_session_capture_still_decodes() {
        // No SessionResponse: the CRC is stripped unchecked and the first
        // sequence number seen is taken as the start.
        let (out, _) = run(&[dgram(true, wire(packet(700, &[5, 0, 42]), true))]);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].body, [42]);
    }

    #[test]
    fn a_zero_low_byte_opcode_has_its_extra_zero_removed() {
        let (out, _) = run(&[
            dgram(true, response(1)),
            dgram(true, wire(packet(0, &[0, 0x00, 0x42, 7]), false)),
        ]);
        assert_eq!(out[0].opcode, 0x4200);
        assert_eq!(out[0].body, [7]);
    }
}
