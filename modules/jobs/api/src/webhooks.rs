//! The route that other systems send to.

use std::{num::NonZeroUsize, time::Duration};

use axum::{
    body::HttpBody as _,
    extract::{DefaultBodyLimit, FromRequest as _, Request, State},
    http::StatusCode,
    response::{IntoResponse as _, Response},
};
use jobs_application::ReceiveWebhook;
use kernel::{
    AppError,
    webhooks::{Headers, IncomingWebhook},
};
use utoipa_axum::{router::OpenApiRouter, routes};
use web::{ApiError, Bytes, CurrentActor, Json, Path, Place, Places, PlacesFor};

use crate::dto::WebhookAnswerDto;

/// How many large requests the process reads at once: those of more than
/// [`IncomingWebhook::DEFAULT_MAX_BODY`], to webhooks that take them. Each is
/// in memory whole before its signature can be checked, up to 1 MiB, so
/// without a limit, whoever sends enough of them slowly would need no secret
/// to take all the memory there is (ADR 0227).
const LARGE_AT_ONCE: NonZeroUsize = NonZeroUsize::new(16).unwrap();

const LARGE: PlacesFor = PlacesFor {
    what: "a large request to a webhook",
    set_by: "fixed",
    too_many: (
        "jobs.too_many_large_webhooks",
        "you have as many large requests under way as one caller may: send this one again in a \
         moment",
    ),
    full: (
        "jobs.webhooks_at_capacity",
        "this server reads as many large requests as it may: send this one again in a moment",
    ),
};

#[derive(Clone)]
struct Webhooks {
    receive: ReceiveWebhook,
    large: Places,
}

/// `POST /api/v1/incoming-webhooks/{name}`, for the webhooks that the modules
/// declare. `request_timeout` is how long a request may take.
pub(crate) fn router(receive: ReceiveWebhook, request_timeout: Duration) -> OpenApiRouter {
    OpenApiRouter::default()
        .routes(routes!(receive_webhook))
        .with_state(Webhooks {
            receive,
            large: Places::new(LARGE, LARGE_AT_ONCE, request_timeout),
        })
}

/// Takes what another system sends.
///
/// To the webhook that a module declares by this name, such as
/// `orders:ParcelNews`, once its feature is on and its secret is set. The
/// request is as its sender makes it, signed in the way that the webhook
/// expects: with Standard Webhooks, as GitHub, Stripe or Slack do, with the
/// secret itself in a header, or in a way of the project's own. No access
/// token is needed (`jobs:ReceiveWebhook`, which everyone has by default).
///
/// The same delivery counts once for a week, or for as long as the webhook
/// says. A 5xx asks for it again, and so does a 429. Anything else will be the
/// same the next time: 401 `jobs.webhook_refused` for a request that is not
/// signed as it should be, or was signed more than 5 minutes ago, and 422
/// `jobs.webhook_unreadable` for one that this server cannot read. A webhook
/// takes 64 KiB, or up to 1 MiB where it says so. Slack's 200 is empty, since
/// Slack acts on the text of an answer.
#[utoipa::path(
    post,
    path = "/api/v1/incoming-webhooks/{name}",
    tag = "jobs",
    params(("name" = String, Path, description = "The webhook's name, such as `orders:ParcelNews`.")),
    request_body(
        content = inline(Bytes),
        content_type = "*/*",
        description = "What the sender signed, exactly as it signed it."
    ),
    responses((status = OK, description = "What became of it.", body = WebhookAnswerDto))
)]
async fn receive_webhook(
    State(webhooks): State<Webhooks>,
    CurrentActor(actor): CurrentActor,
    Path(name): Path<String>,
    request: Request,
) -> axum::response::Result<Response> {
    let (sent, body) = request.into_parts();
    let headers = sent.headers.iter();
    let headers = Headers::new(headers.map(|(name, value)| (name.as_str(), value.as_bytes())));

    let limit = webhooks.receive.max_body(&name);
    let usual = IncomingWebhook::DEFAULT_MAX_BODY;
    // One that does not say how large it is may be as large as it may be.
    let size = body.size_hint().upper().unwrap_or(u64::MAX);
    let is_large = limit > usual && size > usual as u64;

    // Why there was no place for it: a full process is no error that a use
    // case has.
    let mut turned_away = None;
    // Runs once the headers are found right, so that whoever has no secret to
    // put in one takes no place from the sender who has.
    let body = async {
        let place = match is_large {
            true => match webhooks.large.take(&actor).await {
                Ok(place) => Some(place),
                Err(why) => {
                    turned_away = Some(why);
                    return Err(AppError::internal("no place for a large request"));
                }
            },
            false => None,
        };
        let mut unread = Request::new(body);
        DefaultBodyLimit::max(limit).apply(&mut unread);
        let read = Bytes::from_request(unread, &()).await;
        let Bytes(text) = read.map_err(|ApiError(err)| err)?;
        Ok(Held {
            text,
            _place: place,
        })
    };
    let receiving = webhooks.receive.execute(&actor, &name, &headers, body);
    let received = receiving.await;
    if let Some(why) = turned_away {
        return Err(why.into());
    }
    let answer = WebhookAnswerDto::from(received.map_err(ApiError)?);
    if webhooks.receive.answers_without_a_text(&name) {
        return Ok(StatusCode::OK.into_response());
    }
    Ok(Json(answer).into_response())
}

/// A request's text, with the place of a large one for as long as it is in
/// memory.
struct Held {
    text: axum::body::Bytes,
    _place: Option<Place>,
}

impl AsRef<[u8]> for Held {
    fn as_ref(&self) -> &[u8] {
        &self.text
    }
}
