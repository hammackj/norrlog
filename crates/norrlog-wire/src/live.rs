//! Live capture: the machine's UDP traffic as it happens, instead of a file.
//!
//! Two halves, because seeing other programs' packets takes a privilege
//! (`CAP_NET_RAW`) the collector's window should not hold:
//!
//! * [`Socket`] is a Linux packet socket on every interface, filtered in
//!   the kernel to IPv4 UDP, so TCP (the web, mail, the game's patcher)
//!   never reaches this process at all. `norrlog-sniff` opens it, drops the
//!   privilege, and writes what it receives to its stdout as [`frames`].
//! * The collector runs `norrlog-sniff`, reads the frames with [`Frames`],
//!   and decodes them like a capture file. Nothing is written to disk.
//!
//! The frame on the pipe: a u32 LE length of what follows, an f64 LE
//! timestamp (Unix seconds), and the IPv4 packet.
//!
//! [`frames`]: write_frame

use crate::capture::{self, Datagram};
use std::io::{self, Read, Write};

/// Write one frame.
pub fn write_frame(w: &mut impl Write, ts: f64, ip: &[u8]) -> io::Result<()> {
    w.write_all(&((ip.len() + 8) as u32).to_le_bytes())?;
    w.write_all(&ts.to_le_bytes())?;
    w.write_all(ip)
}

/// Frames from a pipe, as the datagrams in them. Ends when the pipe does.
pub struct Frames<R: Read> {
    r: R,
    buf: Vec<u8>,
}

impl<R: Read> Frames<R> {
    pub fn new(r: R) -> Self {
        Frames { r, buf: Vec::new() }
    }

    /// The whole IPv4 packet the last datagram returned came from.
    pub fn last_ip(&self) -> &[u8] {
        self.buf.get(8..).unwrap_or_default()
    }

    /// The next UDP datagram; `Ok(None)` at the end of the stream.
    /// Frames that are not UDP over IPv4 are skipped.
    pub fn next_datagram(&mut self) -> io::Result<Option<Datagram>> {
        loop {
            let mut len = [0u8; 4];
            match self.r.read_exact(&mut len) {
                Ok(()) => {}
                Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => return Ok(None),
                Err(e) => return Err(e),
            }
            let len = u32::from_le_bytes(len) as usize;
            if !(8..=(1 << 20)).contains(&len) {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("frame of {len} bytes"),
                ));
            }
            self.buf.resize(len, 0);
            self.r.read_exact(&mut self.buf)?;
            let ts = f64::from_le_bytes(self.buf[..8].try_into().unwrap());
            if let Some(d) = capture::from_ip(ts, &self.buf[8..]) {
                return Ok(Some(d));
            }
        }
    }
}

#[cfg(target_os = "linux")]
pub use linux::Socket;

#[cfg(target_os = "linux")]
mod linux {
    use std::io;

    /// A packet socket receiving every interface's IPv4 UDP packets, in
    /// both directions, without their link-layer headers.
    pub struct Socket {
        fd: libc::c_int,
    }

    impl Socket {
        /// Needs `CAP_NET_RAW` (or root). The error says so in words.
        pub fn open() -> io::Result<Socket> {
            const ETH_P_IP: u16 = 0x0800;
            // SOCK_DGRAM: the kernel strips the link header, so every
            // interface (Ethernet, Wi-Fi, VPN tunnels) hands over the same
            // thing, an IP packet.
            let fd = unsafe {
                libc::socket(
                    libc::AF_PACKET,
                    libc::SOCK_DGRAM | libc::SOCK_CLOEXEC,
                    ETH_P_IP.to_be() as i32,
                )
            };
            if fd < 0 {
                let e = io::Error::last_os_error();
                if e.kind() == io::ErrorKind::PermissionDenied {
                    return Err(io::Error::new(
                        e.kind(),
                        "seeing the game's packets needs CAP_NET_RAW: \
                         run packaging/install-sniffer.sh once (it asks for sudo)",
                    ));
                }
                return Err(e);
            }
            let s = Socket { fd };
            s.only_udp()?;
            Ok(s)
        }

        /// A classic BPF filter, run in the kernel: accept a packet whose
        /// IPv4 protocol byte (offset 9) is 17, UDP; drop the rest.
        fn only_udp(&self) -> io::Result<()> {
            let code = [
                libc::sock_filter {
                    code: 0x30,
                    jt: 0,
                    jf: 0,
                    k: 9,
                }, // ldb [9]
                libc::sock_filter {
                    code: 0x15,
                    jt: 0,
                    jf: 1,
                    k: 17,
                }, // jeq #17
                libc::sock_filter {
                    code: 0x06,
                    jt: 0,
                    jf: 0,
                    k: 0xffff,
                }, // ret all
                libc::sock_filter {
                    code: 0x06,
                    jt: 0,
                    jf: 0,
                    k: 0,
                }, // ret 0
            ];
            let prog = libc::sock_fprog {
                len: code.len() as u16,
                filter: code.as_ptr() as *mut _,
            };
            let r = unsafe {
                libc::setsockopt(
                    self.fd,
                    libc::SOL_SOCKET,
                    libc::SO_ATTACH_FILTER,
                    &prog as *const _ as *const libc::c_void,
                    std::mem::size_of::<libc::sock_fprog>() as u32,
                )
            };
            if r < 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        }

        /// The next packet into `buf`, returning its length. Blocks.
        pub fn recv(&self, buf: &mut [u8]) -> io::Result<usize> {
            loop {
                let n = unsafe {
                    libc::recv(self.fd, buf.as_mut_ptr() as *mut libc::c_void, buf.len(), 0)
                };
                if n >= 0 {
                    return Ok(n as usize);
                }
                let e = io::Error::last_os_error();
                if e.kind() != io::ErrorKind::Interrupted {
                    return Err(e);
                }
            }
        }
    }

    impl Drop for Socket {
        fn drop(&mut self) {
            unsafe { libc::close(self.fd) };
        }
    }

    /// Give up every capability this process holds. The open socket keeps
    /// working; nothing else it does needs privilege.
    pub fn drop_privileges() -> io::Result<()> {
        #[repr(C)]
        struct Header {
            version: u32,
            pid: i32,
        }
        #[repr(C)]
        #[derive(Clone, Copy)]
        struct Data {
            effective: u32,
            permitted: u32,
            inheritable: u32,
        }
        let mut h = Header {
            version: 0x2008_0522,
            pid: 0,
        }; // _LINUX_CAPABILITY_VERSION_3
        let d = [Data {
            effective: 0,
            permitted: 0,
            inheritable: 0,
        }; 2];
        let r = unsafe { libc::syscall(libc::SYS_capset, &mut h as *mut Header, d.as_ptr()) };
        if r != 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }
}

#[cfg(target_os = "linux")]
pub use linux::drop_privileges;

#[cfg(test)]
mod tests {
    use super::*;

    fn udp_packet(sport: u16, dport: u16, payload: &[u8]) -> Vec<u8> {
        let total = 20 + 8 + payload.len();
        let mut p = vec![
            0x45,
            0,
            (total >> 8) as u8,
            total as u8,
            0,
            0,
            0x40,
            0,
            64,
            17,
            0,
            0,
        ];
        p.extend([10, 0, 0, 1, 10, 0, 0, 2]);
        p.extend(sport.to_be_bytes());
        p.extend(dport.to_be_bytes());
        p.extend(((8 + payload.len()) as u16).to_be_bytes());
        p.extend([0, 0]);
        p.extend(payload);
        p
    }

    #[test]
    fn frames_carry_datagrams_through_a_pipe() {
        let mut pipe = Vec::new();
        write_frame(&mut pipe, 12.5, &udp_packet(1591, 51180, b"hello")).unwrap();
        let mut tcp = udp_packet(1, 2, b"x");
        tcp[9] = 6;
        write_frame(&mut pipe, 13.0, &tcp).unwrap();
        write_frame(&mut pipe, 14.0, &udp_packet(51180, 1591, b"back")).unwrap();
        let mut f = Frames::new(pipe.as_slice());
        let a = f.next_datagram().unwrap().unwrap();
        assert_eq!(
            (a.ts, a.src.port(), a.dst.port(), a.payload.as_slice()),
            (12.5, 1591, 51180, &b"hello"[..])
        );
        // The TCP frame is skipped, not returned.
        let b = f.next_datagram().unwrap().unwrap();
        assert_eq!(b.payload, b"back");
        assert!(f.next_datagram().unwrap().is_none());
    }

    #[test]
    fn a_nonsense_length_is_an_error_not_a_huge_allocation() {
        let pipe = u32::MAX.to_le_bytes();
        assert!(Frames::new(&pipe[..]).next_datagram().is_err());
    }
}
