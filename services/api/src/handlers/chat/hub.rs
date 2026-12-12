use super::protocol::*;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use time::OffsetDateTime;
const MAX_ROOM_ID_LEN: usize = 64;
const MAX_MESSAGE_LEN: usize = 500;
const MAX_RECENT_MESSAGES: usize = 20;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChatJoinRoomResult {
    pub room_id: String,
    pub members: Vec<ChatUserSummary>,
    pub recent_messages: Vec<ChatRoomMessage>,
    pub version: u64,
    pub joined_newly: bool,
    pub peer_connection_ids: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChatSendRoomMessageResult {
    pub room_id: String,
    pub message: ChatRoomMessage,
    pub recipient_connection_ids: Vec<String>,
}

#[derive(Debug, Clone)]
struct ChatConnection {
    user: ChatSessionUser,
    joined_rooms: BTreeSet<String>,
}

#[derive(Debug, Clone)]
struct ChatRoom {
    version: u64,
    members: BTreeMap<String, ChatUserSummary>,
    recent_messages: Vec<ChatRoomMessage>,
}

#[derive(Debug, Default)]
pub struct ChatHub {
    rooms: HashMap<String, ChatRoom>,
    connections: HashMap<String, ChatConnection>,
    next_message_id: u64,
}

impl ChatHub {
    pub fn join_room(
        &mut self,
        user: ChatSessionUser,
        room_id: &str,
    ) -> Result<ChatJoinRoomResult, ChatError> {
        let room_id = normalized_room_id(room_id)?;
        let room = self
            .rooms
            .entry(room_id.clone())
            .or_insert_with(|| ChatRoom {
                version: 0,
                members: BTreeMap::new(),
                recent_messages: Vec::new(),
            });
        let connection = self
            .connections
            .entry(user.connection_id.clone())
            .or_insert_with(|| ChatConnection {
                user: user.clone(),
                joined_rooms: BTreeSet::new(),
            });
        connection.user = user.clone();

        let joined_newly = !room
            .members
            .values()
            .any(|member| member.user_id == user.user_id);
        if !room.members.contains_key(&user.connection_id) {
            if joined_newly {
                room.version += 1;
            }
            room.members.insert(
                user.connection_id.clone(),
                ChatUserSummary {
                    user_id: user.user_id.clone(),
                    user_name: user.user_name.clone(),
                },
            );
            connection.joined_rooms.insert(room_id.clone());
        }

        Ok(ChatJoinRoomResult {
            room_id: room_id.clone(),
            members: sorted_members(room),
            recent_messages: room.recent_messages.clone(),
            version: room.version,
            joined_newly,
            peer_connection_ids: room
                .members
                .keys()
                .filter(|connection_id| *connection_id != &user.connection_id)
                .cloned()
                .collect(),
        })
    }

    pub fn leave_room(
        &mut self,
        connection_id: &str,
        room_id: &str,
    ) -> Result<(ChatLeftRoomNotice, ChatPresenceChange, Vec<String>), ChatError> {
        let room_id = normalized_room_id(room_id)?;
        let connection = self
            .connections
            .get_mut(connection_id)
            .ok_or_else(|| ChatError::NotInRoom { room_id: room_id.clone() })?;
        let room = self
            .rooms
            .get_mut(&room_id)
            .ok_or_else(|| ChatError::NotInRoom { room_id: room_id.clone() })?;
        let Some(left_member) = room.members.remove(connection_id) else {
            return Err(ChatError::NotInRoom { room_id });
        };

        connection.joined_rooms.remove(&room_id);
        let last = !room
            .members
            .values()
            .any(|m| m.user_id == left_member.user_id);
        if last {
            room.version += 1;
        }
        let version = room.version;
        let peer_connection_ids = room.members.keys().cloned().collect::<Vec<_>>();
        let left_notice = ChatLeftRoomNotice { room_id: room_id.clone(), version };
        let presence = ChatPresenceChange {
            room_id: room_id.clone(),
            joined_members: Vec::new(),
            left_members: if last { vec![left_member] } else { Vec::new() },
            version,
        };

        if room.members.is_empty() {
            self.rooms.remove(&room_id);
        }
        if connection.joined_rooms.is_empty() {
            self.connections.remove(connection_id);
        }

        Ok((left_notice, presence, peer_connection_ids))
    }

    pub fn send_room_message(
        &mut self,
        connection_id: &str,
        room_id: &str,
        content: &str,
    ) -> Result<ChatSendRoomMessageResult, ChatError> {
        let room_id = normalized_room_id(room_id)?;
        let content = normalized_content(content)?;
        let connection = self
            .connections
            .get(connection_id)
            .ok_or_else(|| ChatError::NotInRoom { room_id: room_id.clone() })?;
        let room = self
            .rooms
            .get_mut(&room_id)
            .ok_or_else(|| ChatError::NotInRoom { room_id: room_id.clone() })?;

        if !room.members.contains_key(connection_id) {
            return Err(ChatError::NotInRoom { room_id });
        }

        room.version += 1;
        self.next_message_id += 1;
        let message = ChatRoomMessage {
            room_id: room_id.clone(),
            message_id: format!("msg-{}", self.next_message_id),
            sender_id: connection.user.user_id.clone(),
            sender_name: connection.user.user_name.clone(),
            content,
            sent_at: OffsetDateTime::now_utc().unix_timestamp(),
            version: room.version,
        };
        room.recent_messages.push(message.clone());
        if room.recent_messages.len() > MAX_RECENT_MESSAGES {
            let drop_len = room.recent_messages.len() - MAX_RECENT_MESSAGES;
            room.recent_messages.drain(0..drop_len);
        }

        Ok(ChatSendRoomMessageResult {
            room_id,
            message,
            recipient_connection_ids: room.members.keys().cloned().collect(),
        })
    }

    pub fn sync_room_state(
        &self,
        connection_id: &str,
        room_id: &str,
    ) -> Result<ChatRoomSnapshot, ChatError> {
        let room_id = normalized_room_id(room_id)?;
        let room = self
            .rooms
            .get(&room_id)
            .ok_or_else(|| ChatError::NotInRoom { room_id: room_id.clone() })?;
        if !room.members.contains_key(connection_id) {
            return Err(ChatError::NotInRoom { room_id });
        }

        Ok(ChatRoomSnapshot {
            room_id,
            members: sorted_members(room),
            recent_messages: room.recent_messages.clone(),
            version: room.version,
        })
    }

    pub fn disconnect(&mut self, connection_id: &str) -> Vec<ChatPresenceChange> {
        let Some(connection) = self.connections.remove(connection_id) else {
            return Vec::new();
        };

        let left_member = ChatUserSummary {
            user_id: connection.user.user_id.clone(),
            user_name: connection.user.user_name.clone(),
        };
        let mut changes = Vec::new();
        for room_id in connection.joined_rooms {
            if let Some(room) = self.rooms.get_mut(&room_id) {
                room.members.remove(connection_id);
                if room
                    .members
                    .values()
                    .any(|m| m.user_id == left_member.user_id)
                {
                    continue;
                }
                room.version += 1;
                changes.push(ChatPresenceChange {
                    room_id: room_id.clone(),
                    joined_members: Vec::new(),
                    left_members: vec![left_member.clone()],
                    version: room.version,
                });
                if room.members.is_empty() {
                    self.rooms.remove(&room_id);
                }
            }
        }

        changes
    }

    pub fn room_exists(&self, room_id: &str) -> bool {
        self.rooms.contains_key(room_id)
    }

    pub(super) fn chat_member_connection_ids(&self, room_id: &str) -> Vec<String> {
        self.rooms
            .get(room_id)
            .map(|room| room.members.keys().cloned().collect())
            .unwrap_or_default()
    }
}

fn sorted_members(room: &ChatRoom) -> Vec<ChatUserSummary> {
    let mut members = room.members.values().cloned().collect::<Vec<_>>();
    members.sort_by(|left, right| {
        left.user_id
            .cmp(&right.user_id)
            .then(left.user_name.cmp(&right.user_name))
    });
    members.dedup_by(|a, b| a.user_id == b.user_id);
    members
}

fn normalized_room_id(room_id: &str) -> Result<String, ChatError> {
    let room_id = room_id.trim();
    if room_id.is_empty() || room_id.len() > MAX_ROOM_ID_LEN {
        return Err(ChatError::InvalidRoomId);
    }

    Ok(room_id.to_string())
}

fn normalized_content(content: &str) -> Result<String, ChatError> {
    let content = content.trim();
    if content.is_empty() {
        return Err(ChatError::EmptyContent);
    }
    if content.chars().count() > MAX_MESSAGE_LEN {
        return Err(ChatError::ContentTooLong { max_len: MAX_MESSAGE_LEN });
    }

    Ok(content.to_string())
}
