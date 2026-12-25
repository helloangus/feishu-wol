//! Wake-on-LAN packet construction and transport for an explicit target.
use anyhow::{bail, Context, Result};
use std::net::{Ipv4Addr, SocketAddrV4, UdpSocket};

#[derive(Clone, Debug, serde::Deserialize, serde::Serialize)]
pub struct WakeOptions {
    pub mac: String,
    pub broadcast: Ipv4Addr,
    #[serde(default = "default_port")]
    pub port: u16,
}

fn default_port() -> u16 {
    9
}

pub fn magic_packet(mac: &str) -> Result<[u8; 102]> {
    let compact = if mac.len() == 17 {
        let separator = mac.as_bytes()[2];
        if !matches!(separator, b':' | b'-')
            || ![2, 5, 8, 11, 14]
                .iter()
                .all(|&i| mac.as_bytes()[i] == separator)
        {
            bail!("Invalid MAC address");
        }
        mac.chars()
            .filter(|&c| c != ':' && c != '-')
            .collect::<String>()
    } else {
        mac.to_owned()
    };
    if compact.len() != 12 || !compact.bytes().all(|b| b.is_ascii_hexdigit()) {
        bail!("MAC must contain six hexadecimal octets");
    }
    let mut address = [0; 6];
    for (i, byte) in address.iter_mut().enumerate() {
        *byte = u8::from_str_radix(&compact[i * 2..i * 2 + 2], 16)?;
    }
    let mut packet = [0xff; 102];
    for chunk in packet[6..].as_chunks_mut::<6>().0 {
        chunk.copy_from_slice(&address);
    }
    Ok(packet)
}

pub fn send(options: &WakeOptions) -> Result<usize> {
    let packet = magic_packet(&options.mac)?;
    let socket = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).context("Bind UDP socket")?;
    socket.set_broadcast(true).context("Enable UDP broadcast")?;
    let target = SocketAddrV4::new(options.broadcast, options.port);
    let bytes = socket.send_to(&packet, target).context("Send WoL packet")?;
    log::info!("Sent {bytes} bytes to {target}");
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn packet_contains_sync_bytes_and_sixteen_mac_copies() {
        let packet = magic_packet("02:00:00:00:00:01").unwrap();
        assert_eq!(&packet[..6], &[255; 6]);
        for chunk in packet[6..].as_chunks::<6>().0 {
            assert_eq!(chunk, &[0x02, 0x00, 0x00, 0x00, 0x00, 0x01]);
        }
        assert_eq!(packet, magic_packet("020000000001").unwrap());
        assert_eq!(packet, magic_packet("02-00-00-00-00-01").unwrap());
    }
    #[test]
    fn rejects_invalid_mac() {
        for value in [
            "",
            "xx0000000001",
            "02:00-00:00:00:01",
            "02000000000",
            "中文中文中文",
        ] {
            assert!(magic_packet(value).is_err());
        }
    }
    #[test]
    fn sends_actual_udp_datagram() {
        let receiver = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        receiver
            .set_read_timeout(Some(std::time::Duration::from_secs(2)))
            .unwrap();
        let options = WakeOptions {
            broadcast: Ipv4Addr::LOCALHOST,
            port: receiver.local_addr().unwrap().port(),
            mac: "02:00:00:00:00:01".into(),
        };
        assert_eq!(send(&options).unwrap(), 102);
        let mut buffer = [0; 200];
        let size = receiver.recv(&mut buffer).unwrap();
        assert_eq!(&buffer[..size], &magic_packet("02:00:00:00:00:01").unwrap());
    }
}
