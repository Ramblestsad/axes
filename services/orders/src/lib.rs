use crate::error::AppError;
use axum::http::StatusCode;
use serde::Deserialize;

pub mod api;
pub mod error;
pub mod store;

#[derive(Debug, Clone, Copy, PartialEq, Eq, sqlx::Type)]
#[sqlx(type_name = "text")]
pub enum OrderStatus {
    Pending,
    Confirmed,
    Rejected,
    Cancelled,
}

impl OrderStatus {
    pub fn code(self) -> i32 {
        self as i32
    }
}

#[derive(Debug, Clone, Deserialize, PartialEq, Eq)]
pub struct CreateOrderRequest {
    pub sku: String,
    pub quantity: i32,
}

impl CreateOrderRequest {
    pub fn validate(mut self) -> Result<Self, AppError> {
        self.sku = self.sku.trim().into();
        if self.sku.is_empty() || self.sku.len() > 128 {
            return Err(AppError::new("Sku must be 1 to 128 bytes"));
        }
        if self.quantity <= 0 {
            return Err(AppError::new("Quantity must be greater than zero")
                .with_status(StatusCode::BAD_REQUEST));
        }
        Ok(self)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn validates_order() {
        let req = |sku: &str, quantity| CreateOrderRequest { sku: sku.into(), quantity }.validate();
        assert_eq!(req(" AXE-1 ", 1).unwrap().sku, "AXE-1");
        assert!(req("  ", 1).is_err());
        assert!(req("AXE-1", 0).is_err());
    }
}
