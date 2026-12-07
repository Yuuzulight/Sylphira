use std::io::ErrorKind;
use std::net::{IpAddr, SocketAddr, UdpSocket};

use sylphira_live2d::tracking::{
    MAX_TRACKING_PACKET_BYTES, TrackingFrame, parse_ifacialmocap_packet, parse_json_packet,
    parse_vmc_packet,
};

#[derive(Clone, Copy, Debug)]
enum UdpProtocol {
    Vmc,
    IfacialMocap,
    Json,
}

struct UdpSource {
    protocol: UdpProtocol,
    socket: UdpSocket,
}

/// Non-blocking UDP listener bundle feeding decoded [`TrackingFrame`] updates.
pub struct UdpTrackingReceiver {
    sources: Vec<UdpSource>,
    buf: Vec<u8>,
}

impl UdpTrackingReceiver {
    pub fn bind(
        bind_addr: IpAddr,
        vmc_port: Option<u16>,
        ifacialmocap_port: Option<u16>,
        json_port: Option<u16>,
    ) -> Result<Self, String> {
        let mut sources = Vec::new();
        for (port_opt, protocol, label) in [
            (vmc_port, UdpProtocol::Vmc, "VMC"),
            (ifacialmocap_port, UdpProtocol::IfacialMocap, "iFacialMocap"),
            (json_port, UdpProtocol::Json, "JSON"),
        ] {
            if let Some(port) = port_opt {
                let addr = SocketAddr::new(bind_addr, port);
                let socket = UdpSocket::bind(addr)
                    .map_err(|e| format!("failed to bind {label} UDP socket at {addr}: {e}"))?;
                socket
                    .set_nonblocking(true)
                    .map_err(|e| format!("failed to set {label} UDP socket non-blocking: {e}"))?;
                sources.push(UdpSource { protocol, socket });
            }
        }
        Ok(Self {
            sources,
            buf: vec![0_u8; MAX_TRACKING_PACKET_BYTES + 1],
        })
    }

    pub fn is_empty(&self) -> bool {
        self.sources.is_empty()
    }

    /// Drains all queued UDP packets without blocking, returning the newest decoded frame.
    pub fn poll_latest(&mut self) -> Option<TrackingFrame> {
        let mut latest = None;
        for source in &self.sources {
            for _ in 0..64 {
                match source.socket.recv(&mut self.buf) {
                    Ok(len) => {
                        if len == 0 || len > MAX_TRACKING_PACKET_BYTES {
                            continue;
                        }
                        let payload = &self.buf[..len];
                        let decoded = match source.protocol {
                            UdpProtocol::Vmc => parse_vmc_packet(payload).ok().flatten(),
                            UdpProtocol::IfacialMocap => std::str::from_utf8(payload)
                                .ok()
                                .and_then(|s| parse_ifacialmocap_packet(s).ok()),
                            UdpProtocol::Json => parse_json_packet(payload).ok(),
                        };
                        if let Some(frame) = decoded {
                            latest = Some(frame);
                        }
                    }
                    Err(err) if err.kind() == ErrorKind::WouldBlock => break,
                    Err(_) => break,
                }
            }
        }
        latest
    }
}
