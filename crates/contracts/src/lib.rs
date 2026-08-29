use serde::{Deserialize, Serialize};
use uuid::Uuid;

pub const ORDER_CREATED_EVENT_TYPE: &str = "OrderCreated";
pub const INVENTORY_RESULT_EVENT_TYPE: &str = "InventoryResult";

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct OrderCreatedEvent {
    pub message_id: Uuid,
    pub correlation_id: Uuid,
    pub order_id: Uuid,
    pub sku: String,
    pub quantity: i32,
    pub occurred_on_utc: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct InventoryResultEvent {
    pub message_id: Uuid,
    pub correlation_id: Uuid,
    pub order_id: Uuid,
    pub sku: String,
    pub quantity: i32,
    pub success: bool,
    pub reason: Option<String>,
    pub occurred_on_utc: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn order_created_contract_round_trips() {
        let event = OrderCreatedEvent {
            message_id: Uuid::new_v4(),
            correlation_id: Uuid::new_v4(),
            order_id: Uuid::new_v4(),
            sku: "AXE-1".to_string(),
            quantity: 2,
            occurred_on_utc: "2026-08-28T00:00:00Z".to_string(),
        };

        let json = serde_json::to_string(&event).unwrap();
        assert_eq!(serde_json::from_str::<OrderCreatedEvent>(&json).unwrap(), event);
    }
}
