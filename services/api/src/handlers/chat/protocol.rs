use serde::{Deserialize, Serialize};
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Default)]
pub struct ChatEmptyPayload {}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ChatUserSummary {
    pub user_id: String,
    pub user_name: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ChatSessionUser {
    pub connection_id: String,
    pub user_id: String,
    pub user_name: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ChatRoomMessage {
    pub room_id: String,
    pub message_id: String,
    pub sender_id: String,
    pub sender_name: String,
    pub content: String,
    pub sent_at: i64,
    pub version: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ChatRoomSnapshot {
    pub room_id: String,
    pub members: Vec<ChatUserSummary>,
    pub recent_messages: Vec<ChatRoomMessage>,
    pub version: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ChatPresenceChange {
    pub room_id: String,
    pub joined_members: Vec<ChatUserSummary>,
    pub left_members: Vec<ChatUserSummary>,
    pub version: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ChatLeftRoomNotice {
    pub room_id: String,
    pub version: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ChatErrorPayload {
    pub code: String,
    pub message: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "type", content = "payload", rename_all = "snake_case")]
pub enum ChatCommand {
    JoinRoom { room_id: String },
    LeaveRoom { room_id: String },
    SendRoomMessage { room_id: String, content: String },
    SyncRoomState { room_id: String },
    Ping(ChatEmptyPayload),
}

impl ChatCommand {
    pub fn event_type(&self) -> &'static str {
        match self {
            Self::JoinRoom { .. } => "join_room",
            Self::LeaveRoom { .. } => "leave_room",
            Self::SendRoomMessage { .. } => "send_room_message",
            Self::SyncRoomState { .. } => "sync_room_state",
            Self::Ping(_) => "ping",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "type", content = "payload", rename_all = "snake_case")]
pub enum ChatEvent {
    Connected { user_id: String, user_name: String },
    JoinedRoom(ChatRoomSnapshot),
    LeftRoom(ChatLeftRoomNotice),
    RoomMessage(ChatRoomMessage),
    RoomState(ChatRoomSnapshot),
    PresenceChanged(ChatPresenceChange),
    Pong(ChatEmptyPayload),
    Error(ChatErrorPayload),
}

#[derive(Debug, Clone, thiserror::Error, PartialEq, Eq)]
pub enum ChatError {
    #[error("room id is required")]
    InvalidRoomId,
    #[error("room message content is required")]
    EmptyContent,
    #[error("room message content is too long")]
    ContentTooLong { max_len: usize },
    #[error("connection is not in room {room_id}")]
    NotInRoom { room_id: String },
}

impl ChatError {
    pub fn code(&self) -> &'static str {
        match self {
            Self::InvalidRoomId => "invalid_room_id",
            Self::EmptyContent => "empty_content",
            Self::ContentTooLong { .. } => "content_too_long",
            Self::NotInRoom { .. } => "not_in_room",
        }
    }

    pub fn to_event(&self) -> ChatEvent {
        ChatEvent::Error(ChatErrorPayload {
            code: self.code().to_string(),
            message: self.to_string(),
        })
    }
}
