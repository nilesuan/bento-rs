use crate::AppError;

/// A validated `limit` and `offset`. Build it at the edge with
/// [`PageRequest::new`] so use cases never see a bad page size.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PageRequest {
    limit: u32,
    offset: u32,
}

impl PageRequest {
    pub const DEFAULT_LIMIT: u32 = 20;
    pub const MAX_LIMIT: u32 = 100;

    /// Fills in the defaults and rejects a limit outside `1..=MAX_LIMIT`.
    pub fn new(limit: Option<u32>, offset: Option<u32>) -> Result<Self, AppError> {
        let limit = limit.unwrap_or(Self::DEFAULT_LIMIT);
        if !(1..=Self::MAX_LIMIT).contains(&limit) {
            return Err(AppError::validation(
                "page.invalid_limit",
                format!("limit must be between 1 and {}", Self::MAX_LIMIT),
            ));
        }
        Ok(Self {
            limit,
            offset: offset.unwrap_or(0),
        })
    }

    pub fn limit(self) -> u32 {
        self.limit
    }

    pub fn offset(self) -> u32 {
        self.offset
    }
}

impl Default for PageRequest {
    fn default() -> Self {
        Self {
            limit: Self::DEFAULT_LIMIT,
            offset: 0,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fills_in_defaults() {
        let page = PageRequest::new(None, None).unwrap();
        assert_eq!(page, PageRequest::default());
        assert_eq!(page.limit(), PageRequest::DEFAULT_LIMIT);
        assert_eq!(page.offset(), 0);
    }

    #[test]
    fn rejects_limits_out_of_range() {
        for limit in [0, PageRequest::MAX_LIMIT + 1] {
            let err = PageRequest::new(Some(limit), None).unwrap_err();
            assert_eq!(err.code(), "page.invalid_limit");
        }
    }
}
