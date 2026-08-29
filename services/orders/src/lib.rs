use axum::http::StatusCode;
use serde::Deserialize;
use time::OffsetDateTime;

use crate::error::AppError;

pub mod api;
pub mod error;
pub mod store;

pub const ORDERS_WORKER_CONSUMER: &str = "axes-orders-worker";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OrderStatus {
    Pending,
    Confirmed,
    Rejected,
}

impl OrderStatus {
    pub fn code(self) -> i32 {
        match self {
            Self::Pending => 0,
            Self::Confirmed => 1,
            Self::Rejected => 2,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "Pending",
            Self::Confirmed => "Confirmed",
            Self::Rejected => "Rejected",
        }
    }
}

impl TryFrom<i32> for OrderStatus {
    type Error = AppError;

    fn try_from(value: i32) -> Result<Self, Self::Error> {
        match value {
            0 => Ok(Self::Pending),
            1 => Ok(Self::Confirmed),
            2 => Ok(Self::Rejected),
            _ => Err(AppError::new("Invalid order status")
                .with_status(StatusCode::INTERNAL_SERVER_ERROR)),
        }
    }
}

#[derive(Debug, Clone, Deserialize, PartialEq, Eq)]
pub struct CreateOrderRequest {
    pub sku: String,
    pub quantity: i32,
}

impl CreateOrderRequest {
    pub fn validate(self) -> Result<Self, AppError> {
        if self.sku.trim().is_empty() {
            return Err(AppError::new("Sku is required").with_status(StatusCode::BAD_REQUEST));
        }
        if self.quantity <= 0 {
            return Err(AppError::new("Quantity must be greater than zero")
                .with_status(StatusCode::BAD_REQUEST));
        }
        Ok(self)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppliedInventoryResult {
    pub status: OrderStatus,
    pub failure_reason: Option<String>,
}

pub fn apply_inventory_result(success: bool, reason: Option<String>) -> AppliedInventoryResult {
    if success {
        AppliedInventoryResult { status: OrderStatus::Confirmed, failure_reason: None }
    } else {
        AppliedInventoryResult {
            status: OrderStatus::Rejected,
            failure_reason: reason.or_else(|| Some("insufficient_stock".to_string())),
        }
    }
}

pub fn utc_now() -> OffsetDateTime {
    OffsetDateTime::now_utc()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_order_and_applies_inventory_result() {
        assert_eq!(OrderStatus::try_from(1).unwrap(), OrderStatus::Confirmed);
        assert!(OrderStatus::try_from(9).is_err());
        assert!(
            CreateOrderRequest { sku: "AXE-1".into(), quantity: 1 }
                .validate()
                .is_ok()
        );
        assert!(
            CreateOrderRequest { sku: "AXE-1".into(), quantity: 0 }
                .validate()
                .is_err()
        );

        let rejected = apply_inventory_result(false, None);
        assert_eq!(rejected.status, OrderStatus::Rejected);
        assert_eq!(rejected.failure_reason.as_deref(), Some("insufficient_stock"));
    }
}
