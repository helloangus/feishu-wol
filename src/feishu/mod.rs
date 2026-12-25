//! Feishu authorization and event handling, separate from the WoL transport.
mod websocket;
pub use websocket::listen;

use crate::config;
use anyhow::{Context, Result};
use serde_json::Value;
use std::{
    collections::VecDeque,
    path::{Path, PathBuf},
};

const RECENT_MESSAGE_LIMIT: usize = 16;

pub struct Handler {
    directory: PathBuf,
    recent_messages: VecDeque<String>,
}

impl Handler {
    pub fn new(directory: &Path) -> Self {
        Self {
            directory: directory.into(),
            recent_messages: VecDeque::with_capacity(RECENT_MESSAGE_LIMIT),
        }
    }

    /// The callback keeps authorization independent of the wake mechanism.
    pub fn handle(&mut self, payload: &[u8], mut wake: impl FnMut() -> Result<()>) -> Result<()> {
        let data: Value = serde_json::from_slice(payload).context("Decode event JSON")?;
        if data["header"]["event_type"] != "im.message.receive_v1" {
            return Ok(());
        }
        let message = &data["event"]["message"];
        let sender = &data["event"]["sender"];
        if message["chat_type"] != "p2p"
            || message["message_type"] != "text"
            || sender["sender_type"] != "user"
        {
            return Ok(());
        }
        let Some(open_id) = sender["sender_id"]["open_id"]
            .as_str()
            .filter(|s| !s.is_empty())
        else {
            return Ok(());
        };
        let content: Value = serde_json::from_str(
            message["content"]
                .as_str()
                .context("Missing message content")?,
        )?;
        let text = content["text"].as_str().unwrap_or("").trim();
        let mut settings = config::load(&self.directory)?;
        match settings.owner_open_id.as_deref().filter(|s| !s.is_empty()) {
            None => {
                if let Some(token) = settings.bind_token.as_deref().filter(|s| !s.is_empty()) {
                    if text == format!("bind {token}") {
                        settings.owner_open_id = Some(open_id.to_owned());
                        settings.bind_token = None;
                        config::store(&self.directory, &settings)?;
                        log::info!("Authorized the sender of the one-time pairing command");
                    }
                }
            }
            Some(owner) if owner == open_id && matches!(text, "开机" | "start" | "Start") => {
                let Some(id) = message["message_id"].as_str().filter(|s| !s.is_empty()) else {
                    return Ok(());
                };
                if self.recent_messages.iter().any(|recent| recent == id) {
                    return Ok(());
                }
                wake()?;
                if self.recent_messages.len() == RECENT_MESSAGE_LIMIT {
                    self.recent_messages.pop_front();
                }
                self.recent_messages.push_back(id.to_owned());
            }
            _ => {}
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::fs;

    fn target() -> crate::wol::WakeOptions {
        crate::wol::WakeOptions {
            mac: "02:00:00:00:00:01".into(),
            broadcast: "192.0.2.255".parse().unwrap(),
            port: 9,
        }
    }

    fn authorize(directory: &Path) {
        config::configure(directory, "cli_test", "secret", target()).unwrap();
        let mut settings = config::load(directory).unwrap();
        settings.owner_open_id = Some("owner".into());
        settings.bind_token = None;
        config::store(directory, &settings).unwrap();
    }
    fn event(user: &str, text: &str, id: &str) -> Value {
        json!({"header":{"event_type":"im.message.receive_v1"},"event":{
            "sender":{"sender_type":"user","sender_id":{"open_id":user}},
            "message":{"chat_type":"p2p","message_type":"text","message_id":id,
            "content":json!({"text":text}).to_string()}}})
    }
    fn run(handler: &mut Handler, value: &Value, wakes: &mut usize) -> Result<()> {
        handler.handle(&serde_json::to_vec(value)?, || {
            *wakes += 1;
            Ok(())
        })
    }
    #[test]
    fn pairing_authorization_and_memory_deduplication() {
        let dir = tempfile::tempdir().unwrap();
        let token = config::configure(dir.path(), "cli_test", "secret", target()).unwrap();
        let mut handler = Handler::new(dir.path());
        let mut wakes = 0;
        let obsolete_command = format!("绑定 {token}");
        for (user, text) in [
            ("owner", "开机"),
            ("owner", "start"),
            ("owner", "Start"),
            ("other", "bind wrong"),
            ("owner", obsolete_command.as_str()),
        ] {
            run(&mut handler, &event(user, text, "before"), &mut wakes).unwrap();
        }
        assert!(config::load(dir.path()).unwrap().owner_open_id.is_none());
        run(
            &mut handler,
            &event("owner", &format!("bind {token}"), "bind"),
            &mut wakes,
        )
        .unwrap();
        assert!(config::load(dir.path()).unwrap().bind_token.is_none());
        assert_eq!(
            config::load(dir.path()).unwrap().owner_open_id.as_deref(),
            Some("owner")
        );
        for (user, text, id) in [
            ("other", "开机", "a"),
            ("owner", "开机", ""),
            ("owner", "hello", "b"),
            ("owner", " 开机 ", "c"),
            ("owner", "开机", "c"),
        ] {
            run(&mut handler, &event(user, text, id), &mut wakes).unwrap();
        }
        assert_eq!(wakes, 1);
        run(
            &mut Handler::new(dir.path()),
            &event("owner", "开机", "c"),
            &mut wakes,
        )
        .unwrap();
        assert_eq!(wakes, 2);
        assert!(!dir.path().join("processed.sqlite3").exists());
    }
    #[test]
    fn rejects_group_bot_and_other_events() {
        let dir = tempfile::tempdir().unwrap();
        authorize(dir.path());
        let mut handler = Handler::new(dir.path());
        let base = event("owner", "开机", "id");
        let mut wakes = 0;
        for (pointer, value) in [
            ("/event/message/chat_type", "group"),
            ("/event/message/message_type", "image"),
            ("/event/sender/sender_type", "app"),
            ("/header/event_type", "other"),
            ("/event/sender/sender_id/open_id", ""),
        ] {
            let mut data = base.clone();
            *data.pointer_mut(pointer).unwrap() = value.into();
            run(&mut handler, &data, &mut wakes).unwrap();
        }
        assert_eq!(wakes, 0);
    }
    #[test]
    fn wake_commands_require_authorization_and_share_deduplication() {
        let dir = tempfile::tempdir().unwrap();
        authorize(dir.path());
        let mut handler = Handler::new(dir.path());
        let mut wakes = 0;
        for (index, command) in ["开机", "start", "Start"].iter().enumerate() {
            let id = index.to_string();
            run(&mut handler, &event("other", command, &id), &mut wakes).unwrap();
            assert_eq!(wakes, index);
            run(&mut handler, &event("owner", command, &id), &mut wakes).unwrap();
            assert_eq!(wakes, index + 1);
            run(&mut handler, &event("owner", "start", &id), &mut wakes).unwrap();
            assert_eq!(wakes, index + 1);
        }
        for command in ["restart", "start now", "Start now", "bind wrong"] {
            run(
                &mut handler,
                &event("owner", command, "ignored"),
                &mut wakes,
            )
            .unwrap();
        }
        assert_eq!(wakes, 3);
    }
    #[test]
    fn failed_send_is_not_remembered() {
        let dir = tempfile::tempdir().unwrap();
        authorize(dir.path());
        let mut handler = Handler::new(dir.path());
        let data = event("owner", "开机", "id");
        assert!(handler
            .handle(&serde_json::to_vec(&data).unwrap(), || anyhow::bail!(
                "send failed"
            ))
            .is_err());
        let mut wakes = 0;
        assert!(handler.recent_messages.is_empty());
        run(&mut handler, &data, &mut wakes).unwrap();
        assert_eq!(wakes, 1);
    }
    #[test]
    fn deduplication_keeps_only_the_last_sixteen_successful_messages() {
        let dir = tempfile::tempdir().unwrap();
        authorize(dir.path());
        let mut handler = Handler::new(dir.path());
        let mut wakes = 0;
        for id in 0..=RECENT_MESSAGE_LIMIT {
            run(
                &mut handler,
                &event("owner", "开机", &id.to_string()),
                &mut wakes,
            )
            .unwrap();
            assert!(handler.recent_messages.len() <= RECENT_MESSAGE_LIMIT);
        }
        run(&mut handler, &event("owner", "开机", "16"), &mut wakes).unwrap();
        assert_eq!(wakes, 17);
        run(&mut handler, &event("owner", "开机", "0"), &mut wakes).unwrap();
        assert_eq!(wakes, 18);
        assert_eq!(handler.recent_messages.len(), RECENT_MESSAGE_LIMIT);
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
    }
    #[test]
    fn invalid_json_is_an_error() {
        let dir = tempfile::tempdir().unwrap();
        assert!(Handler::new(dir.path())
            .handle(b"invalid", || Ok(()))
            .is_err());
    }
}
