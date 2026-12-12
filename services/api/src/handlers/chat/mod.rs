mod hub;
mod protocol;

pub use hub::*;
pub use protocol::*;

use crate::route::AppState;
use axes_service_runtime::auth::Keys;
use axum::{
    Extension,
    extract::{
        State,
        ws::{Message, WebSocket, WebSocketUpgrade},
    },
    response::IntoResponse,
};
use futures_util::{SinkExt, StreamExt};
use std::{collections::HashMap, sync::Arc, time::Duration};
use tokio::sync::{Mutex, mpsc};
use tokio_util::sync::CancellationToken;

const QUEUE_SIZE: usize = 64;
struct Peer {
    sender: mpsc::Sender<Message>,
    closed: CancellationToken,
}

#[derive(Default)]
struct ChatRuntime {
    hub: ChatHub,
    peers: HashMap<String, Peer>,
    next_id: u64,
}

impl ChatRuntime {
    // Queue in the same order as room versions, without awaiting a socket under the lock.
    fn send(&self, ids: &[String], event: ChatEvent) {
        let Ok(payload) = serde_json::to_string(&event) else {
            tracing::error!("cannot encode chat event");
            return;
        };
        let message = Message::Text(payload.into());
        for id in ids {
            if let Some(peer) = self.peers.get(id)
                && peer.sender.try_send(message.clone()).is_err()
            {
                peer.closed.cancel();
            }
        }
    }

    fn process(&mut self, user: &ChatSessionUser, cmd: ChatCommand) -> Result<(), ChatError> {
        let id = &user.connection_id;
        let me = std::slice::from_ref(id);
        match cmd {
            ChatCommand::JoinRoom { room_id } => {
                let result = self.hub.join_room(user.clone(), &room_id)?;
                self.send(
                    me,
                    ChatEvent::JoinedRoom(ChatRoomSnapshot {
                        room_id: result.room_id.clone(),
                        members: result.members,
                        recent_messages: result.recent_messages,
                        version: result.version,
                    }),
                );
                if result.joined_newly {
                    self.send(
                        &result.peer_connection_ids,
                        ChatEvent::PresenceChanged(ChatPresenceChange {
                            room_id: result.room_id,
                            version: result.version,
                            left_members: vec![],
                            joined_members: vec![ChatUserSummary {
                                user_id: user.user_id.clone(),
                                user_name: user.user_name.clone(),
                            }],
                        }),
                    );
                }
            }
            ChatCommand::LeaveRoom { room_id } => {
                let (notice, change, peers) = self.hub.leave_room(id, &room_id)?;
                self.send(me, ChatEvent::LeftRoom(notice));
                if !change.left_members.is_empty() {
                    self.send(&peers, ChatEvent::PresenceChanged(change));
                }
            }
            ChatCommand::SendRoomMessage { room_id, content } => {
                let sent = self.hub.send_room_message(id, &room_id, &content)?;
                self.send(&sent.recipient_connection_ids, ChatEvent::RoomMessage(sent.message));
            }
            ChatCommand::SyncRoomState { room_id } => {
                self.send(me, ChatEvent::RoomState(self.hub.sync_room_state(id, &room_id)?));
            }
            ChatCommand::Ping(payload) => self.send(me, ChatEvent::Pong(payload)),
        }
        Ok(())
    }

    fn disconnect(&mut self, id: &str) {
        self.peers.remove(id);
        for change in self.hub.disconnect(id) {
            self.send(
                &self.hub.chat_member_connection_ids(&change.room_id),
                ChatEvent::PresenceChanged(change),
            );
        }
    }
}

#[derive(Default)]
pub struct ChatState {
    runtime: Mutex<ChatRuntime>,
}

pub async fn connect(
    socket: WebSocketUpgrade,
    Extension(keys): Extension<Arc<Keys>>,
    State(state): State<Arc<AppState>>,
) -> impl IntoResponse {
    socket
        .max_message_size(8192)
        .on_upgrade(move |mut socket| async move {
            // Browser WebSocket clients send the token in the first frame, never in the URL.
            let Ok(Some(Ok(Message::Text(token)))) =
                tokio::time::timeout(Duration::from_secs(5), socket.recv()).await
            else {
                return;
            };
            let Some(claims) = keys.verify(&token) else { return };
            run_socket(&state.chat_service, socket, claims.sub).await;
        })
}

async fn run_socket(state: &ChatState, socket: WebSocket, user_id: String) {
    let (sender, mut rx) = mpsc::channel(QUEUE_SIZE);
    let closed = CancellationToken::new();
    let user = {
        let mut rt = state.runtime.lock().await;
        rt.next_id += 1;
        let id = format!("chat-{}", rt.next_id);
        rt.peers
            .insert(id.clone(), Peer { sender, closed: closed.clone() });
        rt.send(
            std::slice::from_ref(&id),
            ChatEvent::Connected { user_id: user_id.clone(), user_name: user_id.clone() },
        );
        ChatSessionUser { connection_id: id, user_name: user_id.clone(), user_id }
    };
    let (mut writer, mut reader) = socket.split();
    let write = async {
        while let Some(msg) = rx.recv().await {
            let sent = tokio::time::timeout(Duration::from_secs(10), writer.send(msg)).await;
            if !matches!(sent, Ok(Ok(()))) {
                break;
            }
        }
    };
    let read = async {
        while let Some(Ok(msg)) = reader.next().await {
            match msg {
                Message::Close(_) => break,
                Message::Text(text) => {
                    let command = serde_json::from_str::<ChatCommand>(&text);
                    let mut rt = state.runtime.lock().await;
                    let error = match command {
                        Ok(cmd) => rt.process(&user, cmd).err().map(|e| e.to_event()),
                        Err(_) => Some(ChatEvent::Error(ChatErrorPayload {
                            code: "invalid_message".into(),
                            message: "invalid websocket message".into(),
                        })),
                    };
                    if let Some(event) = error {
                        rt.send(std::slice::from_ref(&user.connection_id), event);
                    }
                }
                _ => {}
            }
        }
    };
    tokio::select! {
        _ = closed.cancelled() => {}
        _ = write => {}
        _ = read => {}
    }
    state.runtime.lock().await.disconnect(&user.connection_id);
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn full_queue_disconnects_only_the_slow_peer() {
        let mut rt = ChatRuntime::default();
        let (sender, _rx) = mpsc::channel(1);
        let closed = CancellationToken::new();
        rt.peers
            .insert("a".into(), Peer { sender, closed: closed.clone() });
        let event = ChatEvent::Pong(ChatEmptyPayload {});
        rt.send(&["a".into()], event.clone());
        assert!(!closed.is_cancelled());
        rt.send(&["a".into()], event);
        assert!(closed.is_cancelled());
    }
}
