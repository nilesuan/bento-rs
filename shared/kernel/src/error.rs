use std::{error::Error as StdError, fmt, time::Duration};

/// What went wrong, in terms every transport can translate. `shared/web`
/// maps each kind to an HTTP status and a GraphQL error code.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ErrorKind {
    /// The input is invalid. HTTP 422, GraphQL `BAD_USER_INPUT`.
    Validation,
    /// The input is larger than allowed, such as an upload over the limit.
    /// HTTP 413, GraphQL `BAD_USER_INPUT`.
    TooLarge,
    /// The thing asked for does not exist. HTTP 404, GraphQL `NOT_FOUND`.
    NotFound,
    /// The request clashes with the current state. HTTP 409, GraphQL `CONFLICT`.
    Conflict,
    /// The caller is not authenticated. HTTP 401, GraphQL `UNAUTHENTICATED`.
    Unauthorized,
    /// The caller may not do this. HTTP 403, GraphQL `FORBIDDEN`.
    Forbidden,
    /// The caller has tried too often, and must wait: the error says how
    /// long, in [`AppError::retry_after`]. HTTP 429 with `Retry-After`,
    /// GraphQL `TOO_MANY_REQUESTS` with `retryAfter`.
    TooManyRequests,
    /// A bug or an infrastructure failure. HTTP 500, GraphQL
    /// `INTERNAL_SERVER_ERROR`. Details are logged, never sent to the caller.
    Internal,
}

/// The error every port and use case returns.
///
/// `code` is stable and machine-readable (`users.email_taken`): clients may
/// branch on it, so never change one that has shipped. `message` is for
/// humans and may change. Each module's domain error enum converts into
/// `AppError` and is where its codes are defined.
///
/// Its `Debug`, which the logs print, is written by hand: it shows the
/// kind, the code, the message, `retry_after`, and each cause's message,
/// never a cause's own `Debug`, which may hold what no log may: a database
/// error's quotes the values of the row that broke a constraint.
pub struct AppError {
    kind: ErrorKind,
    code: &'static str,
    message: String,
    /// How long a caller refused with [`ErrorKind::TooManyRequests`] must
    /// wait before it tries again.
    retry_after: Option<Duration>,
    source: Option<Box<dyn StdError + Send + Sync>>,
}

impl AppError {
    pub fn new(kind: ErrorKind, code: &'static str, message: impl Into<String>) -> Self {
        Self {
            kind,
            code,
            message: message.into(),
            retry_after: None,
            source: None,
        }
    }

    pub fn validation(code: &'static str, message: impl Into<String>) -> Self {
        Self::new(ErrorKind::Validation, code, message)
    }

    pub fn too_large(code: &'static str, message: impl Into<String>) -> Self {
        Self::new(ErrorKind::TooLarge, code, message)
    }

    pub fn not_found(code: &'static str, message: impl Into<String>) -> Self {
        Self::new(ErrorKind::NotFound, code, message)
    }

    pub fn conflict(code: &'static str, message: impl Into<String>) -> Self {
        Self::new(ErrorKind::Conflict, code, message)
    }

    pub fn unauthorized(code: &'static str, message: impl Into<String>) -> Self {
        Self::new(ErrorKind::Unauthorized, code, message)
    }

    pub fn forbidden(code: &'static str, message: impl Into<String>) -> Self {
        Self::new(ErrorKind::Forbidden, code, message)
    }

    /// The caller has tried too often, and may try again `retry_after`
    /// from now. A job whose handler returns this is put off until then
    /// ([`JobHandler::handle`](crate::JobHandler::handle)).
    pub fn too_many_requests(
        code: &'static str,
        message: impl Into<String>,
        retry_after: Duration,
    ) -> Self {
        Self {
            retry_after: Some(retry_after),
            ..Self::new(ErrorKind::TooManyRequests, code, message)
        }
    }

    /// An unexpected failure (database down, corrupt row, bug). The source is
    /// kept for the logs, which print its message, and those of its own
    /// causes, never its `Debug`; the caller only ever sees "internal error".
    pub fn internal(source: impl Into<Box<dyn StdError + Send + Sync>>) -> Self {
        Self {
            kind: ErrorKind::Internal,
            code: "internal",
            message: "internal error".to_owned(),
            retry_after: None,
            source: Some(source.into()),
        }
    }

    pub fn kind(&self) -> ErrorKind {
        self.kind
    }

    pub fn code(&self) -> &'static str {
        self.code
    }

    pub fn message(&self) -> &str {
        &self.message
    }

    /// How long to wait before trying again: set on
    /// [`ErrorKind::TooManyRequests`] errors only.
    pub fn retry_after(&self) -> Option<Duration> {
        self.retry_after
    }
}

/// Only the message: `Display` output may reach clients, the source must not.
/// Log with `{:?}` to see the code, and each cause's message.
impl fmt::Display for AppError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

/// What the logs print: the kind, the code, the message, `retry_after`, and
/// `causes`, the message of each error that caused this one, the source's
/// first. A cause's message is its `Display`, never its `Debug`: sqlx's
/// `Debug` prints Postgres's detail, which quotes the row in a unique, check
/// or not-null violation (`Key (email)=(ada@example.com) already exists.`),
/// where its message names the constraint, or the column, and no value.
impl fmt::Debug for AppError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AppError")
            .field("kind", &self.kind)
            .field("code", &self.code)
            .field("message", &self.message)
            .field("retry_after", &self.retry_after)
            .field("causes", &Causes(self))
            .finish()
    }
}

/// The message of each error that caused an [`AppError`], in turn: its
/// source's, then that of the source's own source, and so on.
struct Causes<'a>(&'a AppError);

impl fmt::Debug for Causes<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let causes = std::iter::successors(self.0.source(), |&cause| cause.source());
        f.debug_list()
            .entries(causes.map(ToString::to_string))
            .finish()
    }
}

impl StdError for AppError {
    fn source(&self) -> Option<&(dyn StdError + 'static)> {
        self.source
            .as_deref()
            .map(|source| source as &(dyn StdError + 'static))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const VIOLATION: &str = r#"duplicate key value violates unique constraint "users_email_key""#;

    /// What Postgres answers a second sign-up with the same address, as
    /// sqlx holds it: its message names the constraint that the row broke,
    /// and only its `Debug` quotes the row's values, in Postgres's detail.
    struct UniqueViolation;

    impl fmt::Display for UniqueViolation {
        fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.write_str(VIOLATION)
        }
    }

    impl fmt::Debug for UniqueViolation {
        fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.debug_struct("PgDatabaseError")
                .field("message", &VIOLATION)
                .field("detail", &"Key (email)=(ada@example.com) already exists.")
                .field("constraint", &"users_email_key")
                .finish()
        }
    }

    impl StdError for UniqueViolation {}

    /// The error that a driver wraps it in, as `sqlx::Error::Database`
    /// does: a message of its own, and the database's error as its source.
    #[derive(Debug)]
    struct Returned(UniqueViolation);

    impl fmt::Display for Returned {
        fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            write!(f, "error returned from database: {}", self.0)
        }
    }

    impl StdError for Returned {
        fn source(&self) -> Option<&(dyn StdError + 'static)> {
            Some(&self.0)
        }
    }

    fn email_taken() -> Returned {
        Returned(UniqueViolation)
    }

    #[test]
    fn an_internal_errors_debug_holds_its_causes_messages_and_never_their_debug() {
        let err = AppError::internal(email_taken());

        for debug in [format!("{err:?}"), format!("{err:#?}")] {
            assert!(!debug.contains("ada@example.com"), "{debug}");
            assert!(
                debug.contains("Internal") && debug.contains(r#"code: "internal""#),
                "{debug}"
            );
            assert!(
                debug.contains("error returned from database: duplicate key value")
                    && debug.contains("users_email_key"),
                "{debug}"
            );
        }
    }

    #[test]
    fn debug_shows_the_kind_code_message_wait_and_each_cause_in_turn() {
        let refused = AppError::too_many_requests("x.too_many", "wait", Duration::from_secs(90));
        let internal = AppError::internal(email_taken());

        assert_eq!(
            format!("{refused:?}"),
            r#"AppError { kind: TooManyRequests, code: "x.too_many", message: "wait", retry_after: Some(90s), causes: [] }"#
        );
        assert_eq!(
            format!("{internal:?}"),
            r#"AppError { kind: Internal, code: "internal", message: "internal error", retry_after: None, causes: ["error returned from database: duplicate key value violates unique constraint \"users_email_key\"", "duplicate key value violates unique constraint \"users_email_key\""] }"#
        );
    }

    #[test]
    fn internal_errors_keep_their_source_out_of_the_message() {
        let err = AppError::internal("connection refused");

        assert_eq!(err.kind(), ErrorKind::Internal);
        assert_eq!(err.code(), "internal");
        assert_eq!(err.to_string(), "internal error");
        assert_eq!(
            err.source().map(ToString::to_string).as_deref(),
            Some("connection refused")
        );
    }

    #[test]
    fn constructors_set_the_kind() {
        assert_eq!(AppError::validation("x", "m").kind(), ErrorKind::Validation);
        assert_eq!(AppError::too_large("x", "m").kind(), ErrorKind::TooLarge);
        assert_eq!(AppError::not_found("x", "m").kind(), ErrorKind::NotFound);
        assert_eq!(AppError::conflict("x", "m").kind(), ErrorKind::Conflict);
        assert_eq!(
            AppError::unauthorized("x", "m").kind(),
            ErrorKind::Unauthorized
        );
        assert_eq!(AppError::forbidden("x", "m").kind(), ErrorKind::Forbidden);
        assert_eq!(AppError::forbidden("x", "m").retry_after(), None);
    }

    #[test]
    fn a_caller_that_tried_too_often_is_told_how_long_to_wait() {
        let wait = Duration::from_secs(90);
        let err = AppError::too_many_requests("x.too_many", "wait", wait);

        assert_eq!(err.kind(), ErrorKind::TooManyRequests);
        assert_eq!(err.code(), "x.too_many");
        assert_eq!(err.retry_after(), Some(wait));
    }
}
