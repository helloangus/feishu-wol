use anyhow::{bail, Result};
use clap::{Parser, Subcommand};
use feishu_wol::{config, feishu, service, wol::WakeOptions};
use std::io::{self, Write};

#[derive(Parser)]
#[command(version, about = "Feishu Wake-on-LAN listener")]
struct Cli {
    #[command(subcommand)]
    action: Action,
}

#[derive(Subcommand)]
enum Action {
    /// Save Feishu credentials and wake target together; prepare account pairing.
    Configure,
    /// Listen for authorized Feishu messages.
    Listen,
    /// Register and start a user service (systemd on Linux, launchd on macOS).
    RegisterService,
}

fn prompt(label: &str) -> Result<String> {
    print!("{label}");
    io::stdout().flush()?;
    let mut value = String::new();
    io::stdin().read_line(&mut value)?;
    Ok(value.trim().to_owned())
}

#[tokio::main]
async fn main() -> Result<()> {
    let cli = Cli::parse();
    env_logger::Builder::new()
        .filter_module("feishu_wol", log::LevelFilter::Info)
        .init();
    #[cfg(unix)]
    unsafe {
        libc::umask(0o077);
    }
    match cli.action {
        Action::RegisterService => service::register()?,
        Action::Configure => {
            let path = config::directory()?;
            print!("Feishu App ID: ");
            io::stdout().flush()?;
            let mut app_id = String::new();
            io::stdin().read_line(&mut app_id)?;
            if app_id.trim().is_empty() {
                bail!("App ID cannot be empty");
            }
            let secret = rpassword::prompt_password("Feishu App Secret (hidden): ")?;
            let mac = prompt("Target MAC (required): ")?;
            let broadcast = prompt("LAN broadcast IPv4 address (required): ")?
                .parse()
                .map_err(|_| anyhow::anyhow!("A valid broadcast IPv4 address is required"))?;
            let port = prompt("UDP port [9]: ")?;
            let port = if port.is_empty() { 9 } else { port.parse()? };
            let target = WakeOptions {
                mac,
                broadcast,
                port,
            };
            let token = config::configure(&path, &app_id, &secret, target)?;
            println!(
                "Saved configuration to {}",
                path.join(config::FILE_NAME).display()
            );
            println!("Next: run `feishu-wol register-service` for background mode, or `feishu-wol listen` for foreground mode.");
            println!("Then send this one-time command in a private chat with your bot:");
            println!("bind {token}");
        }
        Action::Listen => {
            let path = config::directory()?;
            let settings = config::load(&path)?;
            let (app_id, secret) = settings.credentials()?;
            tokio::select! {
                result = feishu::listen(&path, app_id, secret, &settings.target) => result?,
                result = tokio::signal::ctrl_c() => { result?; }
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn service_command_replaces_direct_send_commands() {
        assert!(Cli::try_parse_from(["feishu-wol", "send-test"]).is_err());
        assert!(Cli::try_parse_from(["feishu-wol", "wake"]).is_err());
        assert!(matches!(
            Cli::try_parse_from(["feishu-wol", "register-service"])
                .unwrap()
                .action,
            Action::RegisterService
        ));
        assert!(matches!(
            Cli::try_parse_from(["feishu-wol", "listen"])
                .unwrap()
                .action,
            Action::Listen
        ));
        assert!(
            Cli::try_parse_from(["feishu-wol", "register-service", "--mac", "unused"]).is_err()
        );
    }
}
