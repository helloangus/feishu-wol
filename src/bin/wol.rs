use clap::Parser;
use feishu_wol::{
    config,
    wol::{self, WakeOptions},
};
use std::net::Ipv4Addr;

/// Send a Wake-on-LAN packet using config.json or an explicit target.
#[derive(Parser)]
#[command(name = "wol", version)]
struct Cli {
    /// Target MAC; must be provided together with --broadcast.
    #[arg(long, requires = "broadcast")]
    mac: Option<String>,
    /// LAN broadcast address; must be provided together with --mac.
    #[arg(long, requires = "mac")]
    broadcast: Option<Ipv4Addr>,
    /// Override the configured UDP port (9 for an explicit target).
    #[arg(long)]
    port: Option<u16>,
}

impl Cli {
    fn target(self) -> anyhow::Result<WakeOptions> {
        let mut target = match (self.mac, self.broadcast) {
            (Some(mac), Some(broadcast)) => WakeOptions {
                mac,
                broadcast,
                port: 9,
            },
            (None, None) => config::load(&config::directory()?)?.target,
            _ => anyhow::bail!("--mac and --broadcast must be provided together"),
        };
        if let Some(port) = self.port {
            target.port = port;
        }
        Ok(target)
    }
}

fn main() -> anyhow::Result<()> {
    let target = Cli::parse().target()?;
    let bytes = wol::send(&target)?;
    println!("Sent {bytes} bytes to {}:{}", target.broadcast, target.port);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn explicit_addresses_are_required_together_and_have_no_defaults() {
        assert!(Cli::try_parse_from(["wol", "--mac", "02:00:00:00:00:01"]).is_err());
        assert!(Cli::try_parse_from(["wol", "--broadcast", "192.0.2.255"]).is_err());
        let cli = Cli::try_parse_from(["wol"]).unwrap();
        assert!(cli.mac.is_none() && cli.broadcast.is_none());
        let target = Cli::try_parse_from([
            "wol",
            "--mac",
            "02:00:00:00:00:01",
            "--broadcast",
            "192.0.2.255",
            "--port",
            "7",
        ])
        .unwrap()
        .target()
        .unwrap();
        assert_eq!(target.port, 7);
        assert_eq!(target.mac, "02:00:00:00:00:01");
        assert_eq!(target.broadcast, "192.0.2.255".parse::<Ipv4Addr>().unwrap());
    }
}
