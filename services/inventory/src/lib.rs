pub mod store;

pub const INVENTORY_WORKER_CONSUMER: &str = "axes-inventory-worker";

pub fn redis_stock_key(sku: &str) -> String {
    format!("demo:stock:{sku}")
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InventoryProcessingOutcome {
    pub success: bool,
    pub reason: Option<String>,
}

pub fn determine_inventory_result(updated_rows: u64) -> InventoryProcessingOutcome {
    if updated_rows == 1 {
        InventoryProcessingOutcome { success: true, reason: None }
    } else {
        InventoryProcessingOutcome {
            success: false,
            reason: Some("insufficient_stock".to_string()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_stock_update_to_inventory_result() {
        assert_eq!(redis_stock_key("AXE-1"), "demo:stock:AXE-1");
        assert!(determine_inventory_result(1).success);
        assert_eq!(determine_inventory_result(0).reason.as_deref(), Some("insufficient_stock"));
    }
}
