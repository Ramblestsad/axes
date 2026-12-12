use serde::{Deserialize, Serialize};
use uuid::Uuid;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Event<T> {
    pub message_id: Uuid,
    pub order_id: Uuid,
    pub sku: String,
    pub quantity: i32,
    pub action: T,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub enum InventoryCommand {
    Reserve,
    Release,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub enum InventoryResult {
    Reserved,
    InsufficientStock,
}

impl<T> Event<T> {
    pub fn valid(&self) -> bool {
        self.quantity > 0 && !self.sku.is_empty() && self.sku == self.sku.trim()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn invalid_quantity_is_rejected_even_on_kafka() {
        let mut event = Event {
            message_id: Uuid::new_v4(),
            order_id: Uuid::new_v4(),
            sku: "AXE-1".into(),
            quantity: 1,
            action: InventoryCommand::Reserve,
        };
        let json = serde_json::to_string(&event).unwrap();
        assert_eq!(serde_json::from_str::<Event<InventoryCommand>>(&json).unwrap(), event);
        for q in [0, -1] {
            event.quantity = q;
            assert!(!event.valid());
        }
    }
}
