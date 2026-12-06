use kernel::AppError;

/// Everything that can go wrong in the orders domain.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum OrderError {
    #[error("total must be a positive number of cents")]
    InvalidTotal,
    #[error("total must be at most 2147483647 cents")]
    TotalTooLarge,
    #[error("customer does not exist")]
    UnknownCustomer,
    #[error("order is already cancelled")]
    AlreadyCancelled,
    #[error("order not found")]
    NotFound,
}

/// Where the module's error codes are defined. Codes are part of the API:
/// never change one that has shipped.
impl From<OrderError> for AppError {
    fn from(err: OrderError) -> Self {
        let message = err.to_string();
        match err {
            OrderError::InvalidTotal => AppError::validation("orders.invalid_total", message),
            OrderError::TotalTooLarge => AppError::validation("orders.total_too_large", message),
            OrderError::UnknownCustomer => AppError::validation("orders.unknown_customer", message),
            OrderError::AlreadyCancelled => AppError::conflict("orders.already_cancelled", message),
            OrderError::NotFound => AppError::not_found("orders.not_found", message),
        }
    }
}
