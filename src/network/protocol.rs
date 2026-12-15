use rmp_serde;
use serde::{Deserialize, Serialize};
use tokio_tungstenite::tungstenite::Bytes;

use chrono::{DateTime, Local};

use crate::network::{client, smp};

#[derive(Clone, Serialize, Deserialize)]
pub enum ClientMessage {
    // Auth only
    Smp1(smp::Msg1),
    Smp3(smp::Msg3),

    Join(String),
    SetNickname(String),
    SendMessage(String),
    Ping(DateTime<Local>),
    Quit,
}

impl Into<Bytes> for ClientMessage {
    fn into(self) -> Bytes {
        rmp_serde::to_vec(&self).unwrap().into()
    }
}

impl TryFrom<&Bytes> for ClientMessage {
    type Error = rmp_serde::decode::Error;

    fn try_from(bytes: &Bytes) -> Result<Self, Self::Error> {
        rmp_serde::from_slice(bytes.as_slice())
    }
}

impl ClientMessage {
    pub fn forward(&self, from: usize) -> Option<ServerMessage> {
        match self {
            ClientMessage::SetNickname(nickname) => Some(ServerMessage::NicknameChanged(from.to_owned(), nickname.clone())),
            ClientMessage::SendMessage(message) => Some(ServerMessage::TextMessage(from.to_owned(), message.clone())),
            ClientMessage::Quit => Some(ServerMessage::UserLeft(from.to_owned())),
            ClientMessage::Ping(time) => Some(ServerMessage::Pong(time.to_owned())),
            _ => None,
        }
    }
}


#[derive(Clone, Serialize, Deserialize)]
pub enum ServerMessage {
    // Auth only
    Smp2(smp::Msg2),
    Smp4(smp::Msg4),

    Welcome(usize),
    NicknameChanged(usize, String),
    TextMessage(usize, String),
    UserLeft(usize),
    UserJoined(client::User),
    CurrentUsers(Vec<client::User>),
    NicknameAlreadyTaken(String),
    SeatTaken,
    Pong(chrono::DateTime<Local>),
    NoNicknameError,
}

impl Into<Bytes> for ServerMessage {
    fn into(self) -> Bytes {
        rmp_serde::to_vec(&self).unwrap().into()
    }
}

impl TryFrom<Bytes> for ServerMessage {
    type Error = rmp_serde::decode::Error;

    fn try_from(bytes: Bytes) -> Result<Self, Self::Error> {
        rmp_serde::from_slice(bytes.as_slice())
    }
}
