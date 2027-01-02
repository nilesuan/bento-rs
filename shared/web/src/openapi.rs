//! What every operation of the REST API's OpenAPI document shares
//! ([ADR 0078](../../../docs/adr/0078-describe-the-rest-api-with-a-generated-openapi-document.md)).

use utoipa::{
    Modify, PartialSchema, ToSchema,
    openapi::{
        Components, ContentBuilder, OpenApi, PathItem, RefOr, ResponseBuilder,
        path::Operation,
        security::{HttpAuthScheme, HttpBuilder, SecurityRequirement, SecurityScheme},
    },
};

use crate::error::Problem;

/// The name of the bearer scheme: an access token in `Authorization`.
pub const BEARER: &str = "bearer";

/// The name of the shared `default` response, a problem.
const PROBLEM: &str = "Problem";

/// Adds to the OpenAPI document what every REST route shares, once the
/// modules' routes are in it:
///
/// - the `bearer` scheme, optional on every operation: a caller without a
///   token is anonymous, and policies decide what each caller may do
///   (rule 13), not the document;
/// - a `default` response, the `Problem` schema as
///   `application/problem+json`, on every operation but those of
///   `own_errors`, which describe their errors themselves, as OAuth's
///   token endpoint describes OAuth's.
pub struct ApiConventions {
    /// The paths whose operations describe their errors themselves, in a
    /// format of their own, and get no `default` problem.
    pub own_errors: &'static [&'static str],
}

impl Modify for ApiConventions {
    fn modify(&self, openapi: &mut OpenApi) {
        let components = openapi.components.get_or_insert_with(Components::default);
        components.add_security_scheme(
            BEARER,
            SecurityScheme::Http(
                HttpBuilder::new()
                    .scheme(HttpAuthScheme::Bearer)
                    .bearer_format("JWT")
                    .description(Some(
                        "An access token: from signing in, from `POST /api/v1/auth/token` \
                         for a service account, or from the identity provider. Without \
                         one, the caller is anonymous.",
                    ))
                    .build(),
            ),
        );
        components
            .schemas
            .insert(Problem::name().into_owned(), Problem::schema());
        components.responses.insert(
            PROBLEM.to_owned(),
            RefOr::T(
                ResponseBuilder::new()
                    .description(
                        "An error, as RFC 9457 problem details with the stable `code`. A 401 \
                         carries `WWW-Authenticate: Bearer`, and a refusal that says how long \
                         to wait carries `Retry-After`. While a database is too busy, any route \
                         may answer 503 `request.server_busy`: with `Retry-After`, the request \
                         wrote nothing, and may be sent again as it is; without, it may have \
                         saved something.",
                    )
                    .content(
                        "application/problem+json",
                        ContentBuilder::new()
                            .schema(Some(RefOr::Ref(utoipa::openapi::Ref::from_schema_name(
                                Problem::name(),
                            ))))
                            .build(),
                    )
                    .build(),
            ),
        );
        // Anonymous, or with a token: either may call any route.
        let anyone = [
            SecurityRequirement::default(),
            SecurityRequirement::new(BEARER, Vec::<String>::new()),
        ];
        let security = openapi.security.get_or_insert_with(Vec::new);
        security.retain(|requirement| !anyone.contains(requirement));
        security.splice(0..0, anyone);
        for (path, item) in openapi.paths.paths.iter_mut() {
            if self.own_errors.contains(&path.as_str()) {
                continue;
            }
            for operation in operations_mut(item) {
                operation
                    .responses
                    .responses
                    .entry("default".to_owned())
                    .or_insert_with(|| {
                        RefOr::Ref(utoipa::openapi::Ref::from_response_name(PROBLEM))
                    });
            }
        }
    }
}

/// Each operation of a path.
fn operations_mut(item: &mut PathItem) -> impl Iterator<Item = &mut Operation> {
    [
        item.get.as_mut(),
        item.put.as_mut(),
        item.post.as_mut(),
        item.delete.as_mut(),
        item.options.as_mut(),
        item.head.as_mut(),
        item.patch.as_mut(),
        item.trace.as_mut(),
        item.query.as_mut(),
    ]
    .into_iter()
    .flatten()
}
