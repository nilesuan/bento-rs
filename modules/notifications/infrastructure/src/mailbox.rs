use std::sync::{Arc, Mutex, PoisonError};

use async_trait::async_trait;
use notifications_domain::{DeliveryError, Email, EmailSender};

/// An [`EmailSender`] that keeps every email it is given, for tests to read.
#[derive(Debug, Clone, Default)]
pub struct InMemoryMailbox {
    emails: Arc<Mutex<Vec<Email>>>,
}

impl InMemoryMailbox {
    /// The emails sent since the last call, oldest first.
    pub fn take(&self) -> Vec<Email> {
        std::mem::take(&mut *self.emails.lock().unwrap_or_else(PoisonError::into_inner))
    }
}

#[async_trait]
impl EmailSender for InMemoryMailbox {
    async fn send(&self, email: &Email, deadline: std::time::Instant) -> Result<(), DeliveryError> {
        let mut emails = self.emails.lock().unwrap_or_else(PoisonError::into_inner);
        if std::time::Instant::now() >= deadline {
            return Err(DeliveryError::temporary("delivery lease expired"));
        }
        emails.push(email.clone());
        Ok(())
    }
}
