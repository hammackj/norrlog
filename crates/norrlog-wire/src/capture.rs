//! A capture file, down to the IPv4 UDP datagrams in it.
//!
//! Reads tcpdump's pcap and dumpcap's pcapng, over Ethernet, Linux cooked
//! capture (v1 and v2, what `-i any` writes), raw IP and loopback. IPv6 and
//! IP fragments are counted and skipped: the game's packets fit in one
//! datagram, and its servers are IPv4.

use anyhow::{bail, Context, Result};
use pcap_file::pcap::PcapReader;
use pcap_file::pcapng::{Block, PcapNgReader};
use pcap_file::DataLink;
use std::fs::File;
use std::io::{BufReader, Read};
use std::net::{Ipv4Addr, SocketAddrV4};
use std::path::Path;

/// One UDP datagram.
#[derive(Debug, Clone)]
pub struct Datagram {
    /// Seconds since the Unix epoch.
    pub ts: f64,
    pub src: SocketAddrV4,
    pub dst: SocketAddrV4,
    pub payload: Vec<u8>,
}

/// What was in the file besides the datagrams that came out of it.
#[derive(Debug, Default, Clone, serde::Serialize)]
pub struct CaptureStats {
    pub frames: u64,
    pub udp: u64,
    pub not_ipv4: u64,
    pub not_udp: u64,
    pub ip_fragments: u64,
    pub truncated: u64,
    pub unknown_link: u64,
}

/// Every IPv4 UDP datagram in `path`, in file order.
pub fn read(path: &Path) -> Result<(Vec<Datagram>, CaptureStats)> {
    let mut magic = [0u8; 4];
    File::open(path)
        .with_context(|| format!("opening {}", path.display()))?
        .read_exact(&mut magic)
        .with_context(|| format!("reading {}", path.display()))?;
    let file = BufReader::new(File::open(path)?);
    let mut out = Vec::new();
    let mut stats = CaptureStats::default();
    if magic == [0x0a, 0x0d, 0x0d, 0x0a] {
        let mut r = PcapNgReader::new(file).context("not a readable pcapng file")?;
        let mut links: Vec<DataLink> = Vec::new();
        while let Some(block) = r.next_block() {
            let block = block.context("reading a pcapng block")?;
            match block {
                Block::InterfaceDescription(idb) => links.push(idb.linktype),
                Block::EnhancedPacket(epb) => {
                    let link = links.get(epb.interface_id as usize).copied();
                    let ts = epb.timestamp.as_secs_f64();
                    frame(link, &epb.data, ts, &mut out, &mut stats);
                }
                Block::SimplePacket(spb) => {
                    frame(links.first().copied(), &spb.data, 0.0, &mut out, &mut stats);
                }
                _ => {}
            }
        }
    } else {
        let mut r = PcapReader::new(file).context("not a pcap or pcapng file")?;
        let link = r.header().datalink;
        while let Some(pkt) = r.next_packet() {
            match pkt {
                Ok(pkt) => {
                    let ts = pkt.timestamp.as_secs_f64();
                    frame(Some(link), &pkt.data, ts, &mut out, &mut stats);
                }
                // A capture stopped with ^C may end mid-record. Everything
                // before it is still good.
                Err(e) if out.is_empty() => bail!("reading the capture: {e}"),
                Err(_) => {
                    stats.truncated += 1;
                    break;
                }
            }
        }
    }
    Ok((out, stats))
}

fn frame(
    link: Option<DataLink>,
    data: &[u8],
    ts: f64,
    out: &mut Vec<Datagram>,
    st: &mut CaptureStats,
) {
    st.frames += 1;
    let ip = match link {
        Some(DataLink::ETHERNET) => ethernet(data),
        Some(DataLink::LINUX_SLL) => {
            (data.len() >= 16 && be16(data, 14) == 0x0800).then(|| &data[16..])
        }
        Some(DataLink::LINUX_SLL2) => {
            (data.len() >= 20 && be16(data, 0) == 0x0800).then(|| &data[20..])
        }
        Some(DataLink::RAW) | Some(DataLink::IPV4) => Some(data),
        // BSD loopback: a 4-byte address family in host order; 2 is AF_INET.
        Some(DataLink::NULL) | Some(DataLink::LOOP) => {
            (data.len() >= 4 && (data[0] == 2 || data[3] == 2)).then(|| &data[4..])
        }
        _ => {
            st.unknown_link += 1;
            return;
        }
    };
    let Some(ip) = ip else {
        st.not_ipv4 += 1;
        return;
    };
    match udp(ip) {
        Ok(d) => {
            st.udp += 1;
            out.push(Datagram { ts, ..d });
        }
        Err(Skip::NotIpv4) => st.not_ipv4 += 1,
        Err(Skip::NotUdp) => st.not_udp += 1,
        Err(Skip::Fragment) => st.ip_fragments += 1,
        Err(Skip::Short) => st.truncated += 1,
    }
}

fn ethernet(data: &[u8]) -> Option<&[u8]> {
    if data.len() < 14 {
        return None;
    }
    let (mut kind, mut off) = (be16(data, 12), 14);
    // 802.1Q and 802.1ad tags, possibly stacked.
    while (kind == 0x8100 || kind == 0x88a8) && data.len() >= off + 4 {
        kind = be16(data, off + 2);
        off += 4;
    }
    (kind == 0x0800).then(|| &data[off..])
}

/// A datagram as an IPv4 packet again: the reverse of [`from_ip`], with
/// the checksums left at 0 (nothing that reads it here checks them).
pub fn to_ip(d: &Datagram) -> Vec<u8> {
    let total = 28 + d.payload.len();
    let mut ip = vec![
        0x45,
        0,
        (total >> 8) as u8,
        total as u8,
        0,
        0,
        0,
        0,
        64,
        17,
        0,
        0,
    ];
    ip.extend(d.src.ip().octets());
    ip.extend(d.dst.ip().octets());
    ip.extend(d.src.port().to_be_bytes());
    ip.extend(d.dst.port().to_be_bytes());
    ip.extend(((8 + d.payload.len()) as u16).to_be_bytes());
    ip.extend([0, 0]);
    ip.extend(&d.payload);
    ip
}

/// The UDP datagram in a raw IPv4 packet, or `None` for anything else
/// (another protocol, a fragment, a short packet). For live capture, which
/// hands over IP packets without a link layer.
pub fn from_ip(ts: f64, ip: &[u8]) -> Option<Datagram> {
    udp(ip).ok().map(|d| Datagram { ts, ..d })
}

enum Skip {
    NotIpv4,
    NotUdp,
    Fragment,
    Short,
}

fn udp(ip: &[u8]) -> Result<Datagram, Skip> {
    if ip.len() < 20 || ip[0] >> 4 != 4 {
        return Err(Skip::NotIpv4);
    }
    let ihl = (ip[0] & 0x0f) as usize * 4;
    let total = (be16(ip, 2) as usize).min(ip.len());
    if ip[9] != 17 {
        return Err(Skip::NotUdp);
    }
    let frag = be16(ip, 6);
    if frag & 0x3fff != 0 {
        return Err(Skip::Fragment);
    }
    if total < ihl + 8 {
        return Err(Skip::Short);
    }
    let u = &ip[ihl..total];
    let len = (be16(u, 4) as usize).clamp(8, u.len());
    let addr = |o: usize| Ipv4Addr::new(ip[o], ip[o + 1], ip[o + 2], ip[o + 3]);
    Ok(Datagram {
        ts: 0.0,
        src: SocketAddrV4::new(addr(12), be16(u, 0)),
        dst: SocketAddrV4::new(addr(16), be16(u, 2)),
        payload: u[8..len].to_vec(),
    })
}

fn be16(d: &[u8], o: usize) -> u16 {
    u16::from_be_bytes([d[o], d[o + 1]])
}
