//! Register the listener with the current user's service manager.
use crate::config;
use anyhow::{bail, Context, Result};
use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
};

const SYSTEMD_UNIT: &str = "feishu-wol.service";
const LAUNCHD_LABEL: &str = "com.feishu-wol.listener";

struct ServiceCommand {
    program: &'static str,
    args: Vec<String>,
    allow_failure: bool,
}

impl ServiceCommand {
    fn new(program: &'static str, args: &[&str]) -> Self {
        Self {
            program,
            args: args.iter().map(|s| (*s).to_owned()).collect(),
            allow_failure: false,
        }
    }

    fn execute(&self) -> Result<()> {
        // No shell: executable paths and arguments never become shell code.
        let output = Command::new(self.program)
            .args(&self.args)
            .output()
            .with_context(|| {
                format!(
                    "Run {}; ensure your user service manager is available",
                    self.program
                )
            })?;
        if !output.status.success() && !self.allow_failure {
            bail!(
                "{} {} failed: {}",
                self.program,
                self.args.join(" "),
                String::from_utf8_lossy(&output.stderr).trim()
            );
        }
        Ok(())
    }
}

struct ServicePlan {
    path: PathBuf,
    content: String,
    check: ServiceCommand,
    commands: Vec<ServiceCommand>,
}

impl ServicePlan {
    fn install(&self, mut run: impl FnMut(&ServiceCommand) -> Result<()>) -> Result<()> {
        run(&self.check).context(
            "User service manager unavailable; run from your own login session without sudo",
        )?;
        fs::create_dir_all(self.path.parent().context("Missing service directory")?)?;
        config::save(&self.path, &self.content)?;
        for command in &self.commands {
            run(command).with_context(|| {
                format!(
                    "Service file saved at {}, but registration did not complete",
                    self.path.display()
                )
            })?;
        }
        Ok(())
    }
}

fn checked(value: &str) -> Result<&str> {
    if value.chars().any(char::is_control) {
        bail!("Service paths and arguments must not contain control characters");
    }
    Ok(value)
}

fn path_text(path: &Path) -> Result<&str> {
    checked(path.to_str().context("Service paths must be valid UTF-8")?)
}

fn unit_quote(value: &str) -> Result<String> {
    Ok(format!(
        "\"{}\"",
        checked(value)?
            .replace('\\', "\\\\")
            .replace('"', "\\\"")
            .replace('%', "%%")
    ))
}

fn xml(value: &str) -> Result<String> {
    Ok(checked(value)?
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;"))
}

fn listener_args(executable: &Path) -> Result<Vec<String>> {
    Ok(vec![path_text(executable)?.to_owned(), "listen".into()])
}

fn linux_plan(home: &Path, executable: &Path) -> Result<ServicePlan> {
    let args = listener_args(executable)?
        .iter()
        .map(|value| unit_quote(&value.replace('$', "$$")))
        .collect::<Result<Vec<_>>>()?
        .join(" ");
    let home_environment = unit_quote(&format!("HOME={}", path_text(home)?))?;
    let content = format!("[Unit]\nDescription=Feishu Wake-on-LAN listener\nStartLimitIntervalSec=0\n\n\
        [Service]\nType=exec\nExecStart={args}\nEnvironment={home_environment}\n\
        Restart=on-failure\nRestartSec=10\nUMask=0077\nStandardOutput=journal\nStandardError=inherit\n\n\
        [Install]\nWantedBy=default.target\n");
    Ok(ServicePlan {
        path: home.join(".config/systemd/user").join(SYSTEMD_UNIT),
        content,
        check: ServiceCommand::new("systemctl", &["--user", "show", "--property=Version"]),
        commands: vec![
            ServiceCommand::new("systemctl", &["--user", "daemon-reload"]),
            ServiceCommand::new("systemctl", &["--user", "enable", SYSTEMD_UNIT]),
            ServiceCommand::new("systemctl", &["--user", "restart", SYSTEMD_UNIT]),
        ],
    })
}

fn macos_plan(home: &Path, executable: &Path, uid: u32) -> Result<ServicePlan> {
    let arguments = listener_args(executable)?
        .iter()
        .map(|value| Ok(format!("<string>{}</string>", xml(value)?)))
        .collect::<Result<Vec<_>>>()?
        .join("\n");
    let home_value = xml(path_text(home)?)?;
    let log = xml(path_text(&home.join(".config/feishu-wol/service.log"))?)?;
    let content = format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
<key>Label</key><string>{LAUNCHD_LABEL}</string>
<key>ProgramArguments</key><array>{arguments}</array>
<key>EnvironmentVariables</key><dict><key>HOME</key><string>{home_value}</string></dict>
<key>RunAtLoad</key><true/>
<key>KeepAlive</key><true/>
<key>ThrottleInterval</key><integer>10</integer>
<key>Umask</key><integer>63</integer>
<key>StandardOutPath</key><string>{log}</string>
<key>StandardErrorPath</key><string>{log}</string>
</dict>
</plist>
"#
    );
    let domain = format!("gui/{uid}");
    let service = format!("{domain}/{LAUNCHD_LABEL}");
    let path = home
        .join("Library/LaunchAgents")
        .join(format!("{LAUNCHD_LABEL}.plist"));
    let mut bootout = ServiceCommand::new("/bin/launchctl", &["bootout", &service]);
    // A first-time registration has no existing service to remove.
    bootout.allow_failure = true;
    let commands = vec![
        bootout,
        ServiceCommand::new("/bin/launchctl", &["enable", &service]),
        ServiceCommand::new("/bin/launchctl", &["bootstrap", &domain, path_text(&path)?]),
    ];
    Ok(ServicePlan {
        path,
        content,
        check: ServiceCommand::new("/bin/launchctl", &["print", &domain]),
        commands,
    })
}

// Keep service binaries outside build and download directories. Atomic replacement
// also allows upgrading a binary while its previous version is still running.
fn install_listener(home: &Path, source: &Path) -> Result<PathBuf> {
    let directory = home.join(".local/bin");
    fs::create_dir_all(&directory).context("Create user binary directory")?;
    let destination = directory.join("feishu-wol");
    let mut temporary = tempfile::NamedTempFile::new_in(&directory)?;
    std::io::copy(&mut fs::File::open(source)?, &mut temporary)
        .context("Copy listener to user binary directory")?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        temporary
            .as_file()
            .set_permissions(fs::Permissions::from_mode(0o755))?;
    }
    temporary.as_file().sync_all()?;
    temporary
        .persist(&destination)
        .context("Install listener atomically")?;
    Ok(destination)
}

pub fn register() -> Result<()> {
    let directory = config::directory()?;
    config::load(&directory)?.credentials()?;
    let home = directory
        .parent()
        .and_then(Path::parent)
        .context("Missing home directory")?;
    if !matches!(std::env::consts::OS, "linux" | "macos") {
        bail!("Service registration is supported only on Linux and macOS");
    }
    let executable = install_listener(home, &std::env::current_exe()?.canonicalize()?)?;
    let plan = match std::env::consts::OS {
        "linux" => linux_plan(home, &executable)?,
        "macos" => {
            #[cfg(unix)]
            let uid = unsafe { libc::geteuid() };
            #[cfg(not(unix))]
            let uid = 0;
            macos_plan(home, &executable, uid)?
        }
        _ => bail!("Service registration is supported only on Linux and macOS"),
    };
    config::ensure_directory(&directory)?;
    plan.install(ServiceCommand::execute)?;
    println!(
        "Registered and started user service: {}",
        plan.path.display()
    );
    println!(
        "Installed listener at {}. The original download or build directory can be removed.",
        executable.display()
    );
    if std::env::consts::OS == "linux" {
        println!("Logs: journalctl --user -u {SYSTEMD_UNIT} -f");
    } else {
        println!("Logs: {}", directory.join("service.log").display());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn linux_registration_writes_installed_executable_and_restarts_service() {
        let temp = tempfile::tempdir().unwrap();
        let executable = Path::new("/opt/My App/100%/$binary");
        let plan = linux_plan(temp.path(), executable).unwrap();
        let mut calls = Vec::new();
        plan.install(|command| {
            calls.push(command.args.clone());
            Ok(())
        })
        .unwrap();
        assert_eq!(
            calls,
            vec![
                vec!["--user", "show", "--property=Version"],
                vec!["--user", "daemon-reload"],
                vec!["--user", "enable", SYSTEMD_UNIT],
                vec!["--user", "restart", SYSTEMD_UNIT]
            ]
        );
        let content = fs::read_to_string(&plan.path).unwrap();
        assert!(content.contains("ExecStart=\"/opt/My App/100%%/$$binary\" \"listen\""));
        assert!(!content.contains("--mac"));
        assert!(!content.contains("--broadcast"));
        assert!(!content.contains("--port"));
        assert!(content.contains("Restart=on-failure"));
        assert!(!content.contains("AppSecret"));
    }

    #[test]
    fn installed_listener_survives_download_removal_and_can_upgrade_itself() {
        let temp = tempfile::tempdir().unwrap();
        let home = temp.path().join("home");
        let download = temp.path().join("downloaded-listener");
        fs::write(&download, b"first binary").unwrap();
        let installed = install_listener(&home, &download).unwrap();
        assert_eq!(installed, home.join(".local/bin/feishu-wol"));
        fs::remove_file(&download).unwrap();
        assert_eq!(fs::read(&installed).unwrap(), b"first binary");
        install_listener(&home, &installed).unwrap();
        assert_eq!(fs::read(&installed).unwrap(), b"first binary");
        fs::write(&download, b"updated binary").unwrap();
        install_listener(&home, &download).unwrap();
        assert_eq!(fs::read(&installed).unwrap(), b"updated binary");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                fs::metadata(&installed).unwrap().permissions().mode() & 0o777,
                0o755
            );
        }
        let plan = linux_plan(&home, &installed).unwrap();
        assert!(plan.content.contains("/.local/bin/feishu-wol"));
        assert!(!plan.content.contains("downloaded-listener"));
    }

    #[test]
    fn macos_registration_escapes_paths_and_reloads_service() {
        let temp = tempfile::tempdir().unwrap();
        let home = temp.path().join("user & name");
        let plan = macos_plan(&home, Path::new("/Apps/A&B/feishu-wol"), 501).unwrap();
        let mut calls = Vec::new();
        plan.install(|command| {
            calls.push(command.args.clone());
            Ok(())
        })
        .unwrap();
        assert_eq!(calls[0], ["print", "gui/501"]);
        assert_eq!(calls[1], ["bootout", "gui/501/com.feishu-wol.listener"]);
        assert_eq!(calls[2], ["enable", "gui/501/com.feishu-wol.listener"]);
        assert_eq!(calls[3][..2], ["bootstrap", "gui/501"]);
        assert!(plan.commands[0].allow_failure);
        assert!(plan.content.contains("/Apps/A&amp;B/feishu-wol"));
        assert!(!plan.content.contains("--mac"));
        assert!(!plan.content.contains("--broadcast"));
        assert!(plan
            .content
            .contains("<key>Umask</key><integer>63</integer>"));
        assert!(plan.content.contains("<key>KeepAlive</key><true/>"));
        #[cfg(target_os = "macos")]
        assert!(Command::new("/usr/bin/plutil")
            .arg("-lint")
            .arg("--")
            .arg(&plan.path)
            .output()
            .unwrap()
            .status
            .success());
    }

    #[test]
    fn unavailable_manager_does_not_write_service_files() {
        let temp = tempfile::tempdir().unwrap();
        let plan = linux_plan(temp.path(), Path::new("/bin/feishu-wol")).unwrap();
        assert!(plan.install(|_| bail!("manager unavailable")).is_err());
        assert!(!plan.path.exists());
    }

    #[test]
    fn command_failure_is_reported_without_claiming_success() {
        let temp = tempfile::tempdir().unwrap();
        let plan = linux_plan(temp.path(), Path::new("/bin/feishu-wol")).unwrap();
        let mut count = 0;
        let error = plan
            .install(|_| {
                count += 1;
                if count == 3 {
                    bail!("enable failed");
                }
                Ok(())
            })
            .unwrap_err();
        assert!(error.to_string().contains("registration did not complete"));
        assert!(plan.path.is_file());
        assert_eq!(count, 3);
    }

    #[test]
    fn manifest_escaping_rejects_line_injection() {
        assert!(unit_quote("/tmp/path\nExecStart=bad").is_err());
        assert!(xml("/tmp/path\0").is_err());
        assert_eq!(unit_quote("a\\b\"c%").unwrap(), "\"a\\\\b\\\"c%%\"");
    }
}
