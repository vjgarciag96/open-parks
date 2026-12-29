use super::{ChatId, Client};
use crate::core::error::with_sources;
use crate::watchdog;

/// The site's owner, in their chat with the bot.
pub struct Owner {
    client: Client,
    chat: ChatId,
}

impl Owner {
    pub fn new(client: Client, chat: ChatId) -> Self {
        Self { client, chat }
    }
}

impl watchdog::Owner for Owner {
    async fn tell(&self, message: &str) -> bool {
        match self.client.send_message(self.chat, message).await {
            Ok(()) => true,
            Err(error) => {
                eprintln!("telling the owner on Telegram: {}", with_sources(&error));
                false
            }
        }
    }
}
