//! Files over REST and GraphQL: uploads and downloads, who may see and
//! delete which files, and policies on what may be uploaded.

use std::{convert::Infallible, io, task::Poll, time::Duration};

use axum::{
    body::{Body, Bytes},
    http::{HeaderName, Method, StatusCode, header},
};
use futures_util::{future::join_all, stream};
use http_body_util::{BodyExt as _, Channel, Full};
use kernel::TimeDelta;
use serde_json::{Value, json};
use uuid::Uuid;

use crate::support::{
    CLIENT_IP_HEADER, MAX_DOWNLOADS, MAX_UPLOAD_BYTES, MAX_UPLOADS, PASSWORD, TestApp,
    TestResponse, TestUser, bearer,
};

/// Uploads `content` as `user` and returns the new file's id. `name` goes
/// in the query string, so it must be percent-encoded.
async fn upload(
    app: &TestApp,
    user: &TestUser,
    name: &str,
    content_type: &str,
    content: &[u8],
) -> String {
    let response = app
        .upload_as(
            user,
            &format!("/api/v1/files?name={name}"),
            Some(content_type),
            content,
        )
        .await;
    assert_eq!(response.status, StatusCode::CREATED, "{response:?}");
    response.body["id"].as_str().expect("an id").to_owned()
}

#[tokio::test]
async fn users_upload_download_list_and_delete_their_own_files() {
    let app = TestApp::in_memory().await;
    let ada = app.sign_up("ada@example.com").await;

    let uploaded = app
        .upload_as(
            &ada,
            "/api/v1/files?name=notes.txt",
            Some("text/plain; charset=utf-8"),
            b"hello",
        )
        .await;
    assert_eq!(uploaded.status, StatusCode::CREATED, "{uploaded:?}");
    assert_eq!(uploaded.body["ownerId"], ada.id.as_str());
    assert_eq!(uploaded.body["name"], "notes.txt");
    assert_eq!(uploaded.body["contentType"], "text/plain; charset=utf-8");
    assert_eq!(uploaded.body["sizeBytes"], 5);
    assert!(uploaded.body["createdAt"].is_string());
    let id = uploaded.body["id"].as_str().expect("an id");

    let record = app.get_as(&ada, &format!("/api/v1/files/{id}")).await;
    assert_eq!(record.status, StatusCode::OK);
    assert_eq!(record.body, uploaded.body);

    let content = app
        .download_as(&ada, &format!("/api/v1/files/{id}/content"))
        .await;
    assert_eq!(content.status, StatusCode::OK);
    assert_eq!(content.body, b"hello");
    assert_eq!(
        content.headers[header::CONTENT_TYPE],
        "text/plain; charset=utf-8"
    );
    assert_eq!(
        content.headers[header::CONTENT_DISPOSITION],
        "attachment; filename=\"notes.txt\"; filename*=UTF-8''notes.txt"
    );
    assert_eq!(content.headers[header::X_CONTENT_TYPE_OPTIONS], "nosniff");
    assert_eq!(content.headers[header::CONTENT_SECURITY_POLICY], "sandbox");
    assert_eq!(content.headers[header::CACHE_CONTROL], "private, no-store");
    assert_eq!(content.headers[header::CONTENT_LENGTH], "5");

    let listed = app.get_as(&ada, "/api/v1/files").await;
    assert_eq!(listed.status, StatusCode::OK);
    assert_eq!(
        listed.body,
        json!({ "items": [uploaded.body], "nextCursor": null, "previousCursor": null })
    );

    let deleted = app.delete_as(&ada, &format!("/api/v1/files/{id}")).await;
    assert_eq!(deleted.status, StatusCode::NO_CONTENT);
    let gone = app.get_as(&ada, &format!("/api/v1/files/{id}")).await;
    assert_eq!(gone.status, StatusCode::NOT_FOUND);
    assert_eq!(gone.body["code"], "files.not_found");
    let content_gone = app
        .get_as(&ada, &format!("/api/v1/files/{id}/content"))
        .await;
    assert_eq!(content_gone.status, StatusCode::NOT_FOUND);
}

/// A content that no file record names, as a failed upload leaves it
/// behind, goes with the daily sweep once a day has passed since it was
/// stored and an admin has turned the sweep's removals on; until then, the
/// sweep only counts it. A file's content stays (ADR 0164).
#[tokio::test]
async fn the_daily_sweep_removes_what_no_file_names_once_an_admin_turns_it_on() {
    let app = TestApp::in_memory().await;
    let ada = app.sign_up("ada@example.com").await;
    let id = upload(&app, &ada, "notes.txt", "text/plain", b"hello").await;
    app.store_content(&Uuid::now_v7().to_string(), b"left behind")
        .await;

    // The sweeper queues the next day's pass, which counts what it finds.
    app.sweep().await;
    app.advance(TimeDelta::days(2));
    app.run_jobs().await;
    assert_eq!(app.file_contents(), 2, "the feature is off");

    let admin = app.admin("admin@example.com").await;
    let on = app
        .put_json_as(
            &admin,
            "/api/v1/features/files:SweepUnusedContent",
            json!({ "everyone": true }),
        )
        .await;
    assert_eq!(on.status, StatusCode::OK, "{on:?}");
    app.sweep().await;
    app.advance(TimeDelta::days(1));
    app.run_jobs().await;

    assert_eq!(app.file_contents(), 1, "the file's content alone is left");
    let signed_in = app.sign_in("ada@example.com", PASSWORD).await;
    assert_eq!(signed_in.status, StatusCode::OK, "{signed_in:?}");
    let token = signed_in.body["accessToken"].as_str().expect("a token");
    let ada = TestUser::with_token("ada@example.com", token.to_owned());
    let content = app
        .download_as(&ada, &format!("/api/v1/files/{id}/content"))
        .await;
    assert_eq!(content.status, StatusCode::OK);
    assert_eq!(content.body, b"hello");
}

/// The daily sweep leaves a content that no file record names for a day
/// and `APP_REQUEST_TIMEOUT_SECS` after the store took it, the longest that
/// an upload may take to save its record and a day more (ADR 0164).
#[tokio::test]
async fn the_daily_sweep_leaves_a_content_for_a_day_and_the_longest_a_request_takes() {
    let app = TestApp::with_request_timeout_and_cors(Duration::from_secs(3_600), &[]).await;
    let ada = app.sign_up("ada@example.com").await;
    upload(&app, &ada, "notes.txt", "text/plain", b"hello").await;
    let admin = app.admin("admin@example.com").await;
    let on = app
        .put_json_as(
            &admin,
            "/api/v1/features/files:SweepUnusedContent",
            json!({ "everyone": true }),
        )
        .await;
    assert_eq!(on.status, StatusCode::OK, "{on:?}");
    app.store_content(&Uuid::now_v7().to_string(), b"left behind")
        .await;

    // The next 00:00 comes within a day, and its pass runs a day and half
    // an hour after the content was stored.
    app.sweep().await;
    app.advance(TimeDelta::days(1) + TimeDelta::minutes(30));
    app.run_jobs().await;
    assert_eq!(app.file_contents(), 2, "a request may take an hour");

    app.sweep().await;
    app.advance(TimeDelta::days(1));
    app.run_jobs().await;
    assert_eq!(app.file_contents(), 1, "the file's content alone is left");
}

#[tokio::test]
async fn names_in_any_language_are_kept_and_saved_under() {
    let app = TestApp::in_memory().await;
    let ada = app.sign_up("ada@example.com").await;

    let id = upload(
        &app,
        &ada,
        "R%C3%A9sum%C3%A9%20%22final%22.pdf",
        "application/pdf",
        b"%PDF-1.7",
    )
    .await;

    let record = app.get_as(&ada, &format!("/api/v1/files/{id}")).await;
    assert_eq!(record.body["name"], "Résumé \"final\".pdf");
    let content = app
        .download_as(&ada, &format!("/api/v1/files/{id}/content"))
        .await;
    assert_eq!(
        content.headers[header::CONTENT_DISPOSITION],
        "attachment; filename=\"R_sum_ _final_.pdf\"; \
         filename*=UTF-8''R%C3%A9sum%C3%A9%20%22final%22.pdf"
    );
}

#[tokio::test]
async fn uploads_are_checked() {
    let app = TestApp::in_memory().await;
    let ada = app.sign_up("ada@example.com").await;

    let untyped = app
        .upload_as(&ada, "/api/v1/files?name=data.bin", None, &[0, 1, 2])
        .await;
    assert_eq!(untyped.status, StatusCode::CREATED, "{untyped:?}");
    assert_eq!(untyped.body["contentType"], "application/octet-stream");

    let path = app
        .upload_as(&ada, "/api/v1/files?name=..%2Fsecrets", None, b"x")
        .await;
    assert_eq!(path.status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(path.body["code"], "files.invalid_name");

    let content_type = app
        .upload_as(&ada, "/api/v1/files?name=a.txt", Some("text"), b"x")
        .await;
    assert_eq!(content_type.status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(content_type.body["code"], "files.invalid_content_type");

    let nameless = app.upload_as(&ada, "/api/v1/files", None, b"x").await;
    assert_eq!(nameless.status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(nameless.body["code"], "request.invalid_query");

    let too_large = app
        .upload_as(
            &ada,
            "/api/v1/files?name=big.bin",
            None,
            &vec![0; MAX_UPLOAD_BYTES + 1],
        )
        .await;
    assert_eq!(too_large.status, StatusCode::PAYLOAD_TOO_LARGE);
    assert_eq!(too_large.body["code"], "request.too_large");
    assert_eq!(
        too_large.content_type.as_deref(),
        Some("application/problem+json")
    );

    let at_the_limit = app
        .upload_as(
            &ada,
            "/api/v1/files?name=big.bin",
            None,
            &vec![0; MAX_UPLOAD_BYTES],
        )
        .await;
    assert_eq!(at_the_limit.status, StatusCode::CREATED);

    let listed = app.get_as(&ada, "/api/v1/files").await;
    assert_eq!(listed.body["items"].as_array().map(Vec::len), Some(2));
}

/// A body that says it holds `size` bytes, and must not be read.
fn unread(size: usize) -> Body {
    Body::new(Full::from(vec![0; size]).inspect_frame(|_| panic!("it is read")))
}

/// A body that says nothing of its size, and must not be read.
fn unread_of_unknown_size() -> Body {
    let blocks =
        stream::poll_fn(|_| -> Poll<Option<Result<Bytes, Infallible>>> { panic!("it is read") });
    Body::from_stream(blocks)
}

/// A body that says nothing of its size, sent in blocks of 1,000 bytes.
fn of_unknown_size(content: &[u8]) -> Body {
    let blocks: Vec<_> = content.chunks(1000).map(Bytes::copy_from_slice).collect();
    Body::from_stream(stream::iter(blocks.into_iter().map(Ok::<_, Infallible>)))
}

/// `size` bytes that show it if a part of them is lost, sent twice or moved.
fn numbered(size: usize) -> Vec<u8> {
    (0..size.div_ceil(4))
        .flat_map(|number| u32::try_from(number).expect("small").to_le_bytes())
        .take(size)
        .collect()
}

#[tokio::test]
async fn an_anonymous_upload_is_refused_before_its_body_is_read() {
    let app = TestApp::in_memory().await;

    // With 401 because the caller is not a user, also where the body says
    // that it is over the limit: the authentication check runs before
    // anything of the body (GHSA-cwx3-gmf8-v3hc).
    for size in [1, MAX_UPLOAD_BYTES + 1] {
        let refused = app
            .send_raw(
                Method::POST,
                "/api/v1/files?name=big.bin",
                unread(size),
                &[],
            )
            .await
            .json();
        assert_eq!(refused.status, StatusCode::UNAUTHORIZED, "{refused:?}");
        assert_eq!(refused.body["code"], "authentication.required");
    }
}

#[tokio::test]
async fn an_upload_that_may_not_be_stored_is_refused_before_its_body_is_read() {
    let app = TestApp::in_memory().await;
    let ada = app.sign_up("ada@example.com").await;
    let admin = app.admin("admin@example.com").await;
    let refused = |condition: Value| {
        json!({
            "Effect": "Deny",
            "Action": "files:UploadFile",
            "Resource": "*",
            "Condition": condition,
        })
    };
    app.grant(
        &admin,
        "authenticated",
        "NoImagesAndNothingOver1KiB",
        json!({ "Statement": [
            refused(json!({ "StringLike": { "files:ContentType": "image/*" } })),
            refused(json!({ "NumericGreaterThan": { "files:Size": 1024 } })),
        ] }),
    )
    .await;

    for (query, content_type, body, status, code) in [
        (
            "?name=big.bin",
            "text/plain",
            unread(MAX_UPLOAD_BYTES + 1),
            StatusCode::PAYLOAD_TOO_LARGE,
            "request.too_large",
        ),
        (
            "?name=big.bin",
            "text/plain",
            unread(1025),
            StatusCode::FORBIDDEN,
            "authorization.denied",
        ),
        (
            "?name=a.png",
            "image/png",
            unread_of_unknown_size(),
            StatusCode::FORBIDDEN,
            "authorization.denied",
        ),
        (
            "?name=..%2Fsecrets",
            "text/plain",
            unread(1024),
            StatusCode::UNPROCESSABLE_ENTITY,
            "files.invalid_name",
        ),
        (
            "?name=a.txt",
            "text",
            unread_of_unknown_size(),
            StatusCode::UNPROCESSABLE_ENTITY,
            "files.invalid_content_type",
        ),
        (
            "",
            "text/plain",
            unread(1024),
            StatusCode::UNPROCESSABLE_ENTITY,
            "request.invalid_query",
        ),
    ] {
        let refused = app
            .send_raw(
                Method::POST,
                &format!("/api/v1/files{query}"),
                body,
                &upload_headers(&ada, content_type),
            )
            .await
            .json();
        assert_eq!(refused.status, status, "{refused:?}");
        assert_eq!(refused.body["code"], code);
        assert_eq!(
            refused.content_type.as_deref(),
            Some("application/problem+json")
        );
    }
    assert_eq!(app.file_contents(), 0);
}

fn upload_headers(user: &TestUser, content_type: &str) -> [(HeaderName, String); 2] {
    [
        (header::AUTHORIZATION, bearer(user)),
        (header::CONTENT_TYPE, content_type.to_owned()),
    ]
}

/// Uploads `body` as `user`, as a file of plain text.
async fn upload_body(app: &TestApp, user: &TestUser, body: Body) -> TestResponse {
    let headers = upload_headers(user, "text/plain");
    app.send_raw(Method::POST, "/api/v1/files?name=notes.txt", body, &headers)
        .await
        .json()
}

#[tokio::test]
async fn a_file_comes_back_as_it_was_sent_whether_or_not_it_said_how_large_it_is() {
    let app = TestApp::in_memory().await;
    let ada = app.sign_up("ada@example.com").await;
    let content = numbered(MAX_UPLOAD_BYTES);

    for body in [Body::from(content.clone()), of_unknown_size(&content)] {
        let uploaded = upload_body(&app, &ada, body).await;

        assert_eq!(uploaded.status, StatusCode::CREATED, "{uploaded:?}");
        assert_eq!(uploaded.body["sizeBytes"], MAX_UPLOAD_BYTES);
        let id = uploaded.body["id"].as_str().expect("an id");
        let downloaded = app
            .download_as(&ada, &format!("/api/v1/files/{id}/content"))
            .await;
        assert_eq!(downloaded.status, StatusCode::OK);
        assert!(downloaded.body == content, "it is another content");
    }

    let over = upload_body(&app, &ada, of_unknown_size(&numbered(MAX_UPLOAD_BYTES + 1))).await;
    assert_eq!(over.status, StatusCode::PAYLOAD_TOO_LARGE);
    assert_eq!(over.body["code"], "request.too_large");
}

#[tokio::test]
async fn an_upload_that_breaks_off_leaves_nothing_behind() {
    let app = TestApp::in_memory().await;
    let ada = app.sign_up("ada@example.com").await;

    let blocks = [
        Ok(Bytes::from(numbered(1000))),
        Err(io::Error::other("the line went dead")),
    ];
    let cut = upload_body(&app, &ada, Body::from_stream(stream::iter(blocks))).await;

    assert_eq!(cut.status, StatusCode::UNPROCESSABLE_ENTITY, "{cut:?}");
    assert_eq!(cut.body["code"], "request.invalid_body");
    assert_eq!(app.file_contents(), 0);
    let listed = app.get_as(&ada, "/api/v1/files").await;
    assert_eq!(listed.body["items"], json!([]));
}

/// The process carries [`MAX_UPLOADS`] at once, and one caller a quarter of
/// them.
#[tokio::test]
async fn a_caller_with_too_many_uploads_at_once_is_told_to_try_again() {
    let app = TestApp::in_memory().await;
    let ada = app.sign_up("ada@example.com").await;
    let bob = app.sign_up("bob@example.com").await;
    // No wait below takes any time.
    tokio::time::pause();
    let mut clients = Vec::new();
    let under_way: Vec<_> = (0..MAX_UPLOADS.get() / 4)
        .map(|_| {
            let (client, body) = Channel::<Bytes, Infallible>::new(1);
            clients.push(client);
            upload_body(&app, &ada, Body::new(body))
        })
        .collect();
    let mut under_way = join_all(under_way);

    let one_more = tokio::select! {
        biased;
        uploaded = &mut under_way => panic!("they are still being sent: {uploaded:?}"),
        one_more = upload_body(&app, &ada, unread(5)) => one_more,
    };

    assert_eq!(one_more.status, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(one_more.body["code"], "files.too_many_transfers");
    assert_eq!(one_more.headers[header::RETRY_AFTER], "5");
    let bobs = upload_body(&app, &bob, "hello".into()).await;
    assert_eq!(bobs.status, StatusCode::CREATED, "{bobs:?}");

    // Once hers have ended, there is room again.
    drop(clients);
    for uploaded in under_way.await {
        assert_eq!(uploaded.status, StatusCode::CREATED, "{uploaded:?}");
    }
    let one_more = upload_body(&app, &ada, "hello".into()).await;
    assert_eq!(one_more.status, StatusCode::CREATED, "{one_more:?}");
}

/// The process carries [`MAX_DOWNLOADS`] at once, and one caller a quarter of
/// them, which is one.
#[tokio::test]
async fn a_caller_with_too_many_downloads_at_once_is_told_to_try_again() {
    assert_eq!(MAX_DOWNLOADS.get() / 4, 1);
    let app = TestApp::in_memory().await;
    let ada = app.sign_up("ada@example.com").await;
    let bob = app.sign_up("bob@example.com").await;
    // It must begin as a PDF does (ADR 0162).
    let content = [b"%PDF-".as_slice(), &numbered(MAX_UPLOAD_BYTES - 5)].concat();
    let hers = upload(&app, &ada, "report.pdf", "application/pdf", &content).await;
    let hers = format!("/api/v1/files/{hers}/content");
    let his = upload(&app, &bob, "notes.txt", "text/plain", b"hello").await;
    let his = format!("/api/v1/files/{his}/content");
    let headers = [(header::AUTHORIZATION, bearer(&ada))];
    let ask = |method| app.send_unread(method, &hers, Body::empty(), &headers);
    // No wait below takes any time.
    tokio::time::pause();

    let mut under_way = ask(Method::GET).await;
    assert_eq!(under_way.status(), StatusCode::OK);
    let first = under_way.body_mut().frame().await.expect("a first piece");
    let first = first.unwrap().into_data().expect("not trailers");
    // The rest stays in the store until she takes it.
    assert_eq!(app.file_bytes_read(), first.len());
    assert!(first.len() < content.len());

    // No other is looked for, whether there is one or not.
    let unknown = format!("/api/v1/files/{}/content", Uuid::now_v7());
    for uri in [&hers, &unknown] {
        let one_more = app.download_as(&ada, uri).await.json();
        assert_eq!(one_more.status, StatusCode::TOO_MANY_REQUESTS);
        assert_eq!(one_more.body["code"], "files.too_many_transfers");
        assert_eq!(one_more.headers[header::RETRY_AFTER], "5");
    }
    let bobs = app.download_as(&bob, &his).await;
    assert_eq!(bobs.status, StatusCode::OK);
    let uploaded = upload_body(&app, &ada, "hello".into()).await;
    assert_eq!(uploaded.status, StatusCode::CREATED, "{uploaded:?}");

    // Once she has it all, there is room again.
    let rest = under_way.into_body().collect().await.unwrap().to_bytes();
    assert!([first, rest].concat() == content, "it is another content");
    let given_up = ask(Method::GET).await;
    assert_eq!(given_up.status(), StatusCode::OK);
    // And once she gave up on it.
    drop(given_up);
    // This one has no body, so it needs no room for long.
    let head = ask(Method::HEAD).await;
    assert_eq!(head.status(), StatusCode::OK);
    let size = MAX_UPLOAD_BYTES.to_string();
    assert_eq!(head.headers()[header::CONTENT_LENGTH], size.as_str());
    let one_more = app.download_as(&ada, &hers).await;
    assert_eq!(one_more.status, StatusCode::OK);
}

/// Whoever does not sign in counts by their address.
#[tokio::test]
async fn a_policy_may_let_everyone_download_a_file() {
    let app = TestApp::in_memory().await;
    let ada = app.sign_up("ada@example.com").await;
    let admin = app.admin("admin@example.com").await;
    let id = upload(&app, &ada, "notes.txt", "text/plain", b"hello").await;
    let ask = async |ip: &str| {
        let uri = format!("/api/v1/files/{id}/content");
        let headers = [(HeaderName::from_static(CLIENT_IP_HEADER), ip.to_owned())];
        app.send_unread(Method::GET, &uri, Body::empty(), &headers)
            .await
    };
    let refused = ask("192.0.2.1").await;
    assert_eq!(refused.status(), StatusCode::UNAUTHORIZED);

    let attached = app
        .put_as(
            &admin,
            "/api/v1/roles/anonymous/policies/FilesReadOnlyAccess",
        )
        .await;
    assert_eq!(attached.status, StatusCode::NO_CONTENT, "{attached:?}");
    // No wait below takes any time.
    tokio::time::pause();

    let under_way = ask("192.0.2.1").await;
    assert_eq!(under_way.status(), StatusCode::OK);
    let same = ask("192.0.2.1").await;
    assert_eq!(same.status(), StatusCode::TOO_MANY_REQUESTS);
    let other = ask("192.0.2.2").await;
    assert_eq!(other.status(), StatusCode::OK);
    drop(under_way);
}

#[tokio::test]
async fn files_are_private_to_their_owner() {
    let app = TestApp::in_memory().await;
    let ada = app.sign_up("ada@example.com").await;
    let bob = app.sign_up("bob@example.com").await;
    let id = upload(&app, &ada, "diary.txt", "text/plain", b"secret").await;

    for uri in [
        format!("/api/v1/files/{id}"),
        format!("/api/v1/files/{id}/content"),
    ] {
        let response = app.get_as(&bob, &uri).await;
        assert_eq!(response.status, StatusCode::NOT_FOUND, "{uri}");
        assert_eq!(response.body["code"], "files.not_found");
    }
    let deleted = app.delete_as(&bob, &format!("/api/v1/files/{id}")).await;
    assert_eq!(deleted.status, StatusCode::NOT_FOUND);
    let theirs = app
        .get_as(&bob, &format!("/api/v1/files?ownerId={}", ada.id))
        .await;
    assert_eq!(theirs.status, StatusCode::FORBIDDEN);
    assert_eq!(
        app.get_as(&bob, "/api/v1/files").await.body["items"],
        json!([])
    );

    let anonymous = app.get(&format!("/api/v1/files/{id}")).await;
    assert_eq!(anonymous.status, StatusCode::UNAUTHORIZED);
    let anonymous_upload = app
        .send_raw(
            Method::POST,
            "/api/v1/files?name=a.txt",
            Body::from("x"),
            &[],
        )
        .await
        .json();
    assert_eq!(anonymous_upload.status, StatusCode::UNAUTHORIZED);
    assert_eq!(anonymous_upload.body["code"], "authentication.required");

    let still_there = app.get_as(&ada, &format!("/api/v1/files/{id}")).await;
    assert_eq!(still_there.status, StatusCode::OK);
}

#[tokio::test]
async fn readers_of_other_peoples_files_are_told_they_may_not_delete_them() {
    let app = TestApp::in_memory().await;
    let ada = app.sign_up("ada@example.com").await;
    let admin = app.admin("admin@example.com").await;
    let support = app.user_with_role("support@example.com", "support").await;
    let attached = app
        .put_as(&admin, "/api/v1/roles/support/policies/FilesReadOnlyAccess")
        .await;
    assert_eq!(attached.status, StatusCode::NO_CONTENT, "{attached:?}");
    let id = upload(&app, &ada, "report.pdf", "application/pdf", b"%PDF-1.7").await;

    let content = app
        .download_as(&support, &format!("/api/v1/files/{id}/content"))
        .await;
    assert_eq!(content.status, StatusCode::OK);
    assert_eq!(content.body, b"%PDF-1.7");
    let listed = app
        .get_as(&support, &format!("/api/v1/files?ownerId={}", ada.id))
        .await;
    assert_eq!(listed.body["items"].as_array().map(Vec::len), Some(1));

    let deleted = app
        .delete_as(&support, &format!("/api/v1/files/{id}"))
        .await;
    assert_eq!(deleted.status, StatusCode::FORBIDDEN);
    assert_eq!(deleted.body["code"], "authorization.denied");
}

/// A policy that hides a file from a read hides it from the list too: the
/// list refuses any page that holds the file, and names no file. It does
/// so for a deny of reading alone, since the list returns the record that a
/// read returns, and for a deny of listing alone, which it asks about each
/// file too (ADR 0071).
#[tokio::test]
async fn a_file_hidden_from_its_readers_refuses_every_list_that_holds_it() {
    let files = "query($id: UUID!) { files(ownerId: $id) { nodes { name } } }";
    for (actions, read) in [
        (
            json!(["files:GetFile", "files:ListFiles"]),
            StatusCode::NOT_FOUND,
        ),
        (json!("files:ListFiles"), StatusCode::OK),
        (json!("files:GetFile"), StatusCode::NOT_FOUND),
    ] {
        let app = TestApp::in_memory().await;
        let ada = app.sign_up("ada@example.com").await;
        let admin = app.admin("admin@example.com").await;
        let support = app.user_with_role("support@example.com", "support").await;
        let attached = app
            .put_as(&admin, "/api/v1/roles/support/policies/FilesReadOnlyAccess")
            .await;
        assert_eq!(attached.status, StatusCode::NO_CONTENT, "{attached:?}");
        app.grant(
            &admin,
            "support",
            "NoWebPages",
            json!({ "Statement": {
                "Effect": "Deny",
                "Action": actions,
                "Resource": "urn:bento::files:file/*",
                "Condition": { "StringEquals": { "files:ContentType": "text/html" } }
            } }),
        )
        .await;
        let list = format!("/api/v1/files?ownerId={}", ada.id);
        upload(&app, &ada, "notes.txt", "text/plain", b"hi").await;
        let notes = app.get_as(&support, &list).await;
        assert_eq!(notes.status, StatusCode::OK, "{actions}: {notes:?}");
        assert_eq!(notes.body["items"].as_array().map(Vec::len), Some(1));

        let id = upload(&app, &ada, "page.html", "text/html", b"<p>hi</p>").await;

        let got = app.get_as(&support, &format!("/api/v1/files/{id}")).await;
        assert_eq!(got.status, read, "{actions}: {got:?}");
        let refused = app.get_as(&support, &list).await;
        assert_eq!(
            refused.status,
            StatusCode::FORBIDDEN,
            "{actions}: {refused:?}"
        );
        assert_eq!(refused.body["code"], "authorization.denied");
        let detail = refused.body["detail"].as_str().expect("a detail");
        assert!(!detail.contains(&id), "it names no file: {detail}");
        let refused = app
            .graphql_as(&support, files, json!({ "id": ada.id }))
            .await;
        let error = &refused["errors"][0];
        assert_eq!(error["extensions"]["code"], "FORBIDDEN", "{refused}");
        assert_eq!(error["extensions"]["reason"], "authorization.denied");
        let message = error["message"].as_str().expect("a message");
        assert!(!message.contains(&id), "it names no file: {message}");
        let own = app.get_as(&ada, "/api/v1/files").await;
        assert_eq!(
            own.body["items"].as_array().map(Vec::len),
            Some(2),
            "the owner still lists both: {own:?}"
        );
    }
}

#[tokio::test]
async fn policies_can_limit_what_may_be_uploaded() {
    let app = TestApp::in_memory().await;
    let ada = app.sign_up("ada@example.com").await;
    let admin = app.admin("admin@example.com").await;
    app.grant(
        &admin,
        "authenticated",
        "NoWebPagesOrLargeFiles",
        json!({ "Statement": [
            {
                "Sid": "NoWebPages",
                "Effect": "Deny",
                "Action": "files:UploadFile",
                "Resource": "*",
                "Condition": { "StringEquals": { "files:ContentType": ["text/html", "image/svg+xml"] } }
            },
            {
                "Sid": "NothingOver1KiB",
                "Effect": "Deny",
                "Action": "files:UploadFile",
                "Resource": "*",
                "Condition": { "NumericGreaterThan": { "files:Size": 1024 } }
            }
        ] }),
    )
    .await;

    // Types are compared without parameters and case, so neither gets round it.
    let page = app
        .upload_as(
            &ada,
            "/api/v1/files?name=page.html",
            Some("Text/HTML; charset=utf-8"),
            b"<script>",
        )
        .await;
    assert_eq!(page.status, StatusCode::FORBIDDEN, "{page:?}");
    assert_eq!(page.body["code"], "authorization.denied");

    let large = app
        .upload_as(&ada, "/api/v1/files?name=big.bin", None, &[0; 1025])
        .await;
    assert_eq!(large.status, StatusCode::FORBIDDEN);

    let text = app
        .upload_as(
            &ada,
            "/api/v1/files?name=notes.txt",
            Some("text/plain"),
            b"fine",
        )
        .await;
    assert_eq!(text.status, StatusCode::CREATED);
    let listed = app.get_as(&ada, "/api/v1/files").await;
    assert_eq!(listed.body["items"].as_array().map(Vec::len), Some(1));
}

/// A whole PNG of one clear pixel, as Pillow 13 writes it.
const PIXEL_PNG: &[u8] = b"\x89PNG\x0d\x0a\x1a\x0a\x00\x00\x00\x0dIHDR\x00\x00\x00\x01\x00\x00\x00\x01\x08\x06\x00\x00\x00\x1f\x15\xc4\x89\x00\x00\x00\x0dIDATx\x9cc````\x00\x00\x00\x05\x00\x01\xa5\xf6E@\x00\x00\x00\x00IEND\xaeB`\x82";

#[tokio::test]
async fn an_upload_of_a_type_whose_files_begin_in_a_way_of_their_own_must_begin_so() {
    let app = TestApp::in_memory().await;
    let ada = app.sign_up("ada@example.com").await;
    let admin = app.admin("admin@example.com").await;
    app.grant(
        &admin,
        "authenticated",
        "OnlyPngImages",
        json!({ "Statement": [{
            "Effect": "Deny",
            "Action": "files:UploadFile",
            "Resource": "*",
            "Condition": { "StringNotEquals": { "files:ContentType": "image/png" } }
        }] }),
    )
    .await;

    // A web page that says it is a PNG image: the policy takes it at its
    // word, its first bytes do not.
    let page = b"<!DOCTYPE html><script>alert(document.cookie)</script>";
    for body in [Body::from(page.to_vec()), of_unknown_size(page)] {
        let refused = app
            .send_raw(
                Method::POST,
                "/api/v1/files?name=cat.png",
                body,
                &upload_headers(&ada, "image/png"),
            )
            .await
            .json();
        assert_eq!(
            refused.status,
            StatusCode::UNPROCESSABLE_ENTITY,
            "{refused:?}"
        );
        assert_eq!(refused.body["code"], "files.content_type_mismatch");
        assert_eq!(
            refused.content_type.as_deref(),
            Some("application/problem+json")
        );
    }
    assert_eq!(app.file_contents(), 0);
    let listed = app.get_as(&ada, "/api/v1/files").await;
    assert_eq!(listed.body["items"], json!([]));

    // Said to be what it is, the policy refuses it.
    let as_itself = app
        .upload_as(&ada, "/api/v1/files?name=cat.html", Some("text/html"), page)
        .await;
    assert_eq!(as_itself.status, StatusCode::FORBIDDEN, "{as_itself:?}");

    // A PNG image goes in, and comes back as it was sent.
    let id = upload(&app, &ada, "cat.png", "image/png", PIXEL_PNG).await;
    let downloaded = app
        .download_as(&ada, &format!("/api/v1/files/{id}/content"))
        .await;
    assert_eq!(downloaded.status, StatusCode::OK);
    assert_eq!(downloaded.body, PIXEL_PNG);
    assert_eq!(app.file_contents(), 1);
}

#[tokio::test]
async fn files_are_read_and_deleted_over_graphql_too() {
    let app = TestApp::in_memory().await;
    let ada = app.sign_up("ada@example.com").await;
    let bob = app.sign_up("bob@example.com").await;
    let id = upload(&app, &ada, "notes.txt", "text/plain", b"hello").await;
    let query = "query($id: UUID!) { \
                 file(id: $id) { id ownerId name contentType sizeBytes } \
                 files { nodes { id } } }";

    let mine = app.graphql_as(&ada, query, json!({ "id": id })).await;
    assert_eq!(
        mine["data"]["file"],
        json!({
            "id": id,
            "ownerId": ada.id,
            "name": "notes.txt",
            "contentType": "text/plain",
            "sizeBytes": 5,
        })
    );
    assert_eq!(mine["data"]["files"]["nodes"], json!([{ "id": id }]));

    let theirs = app.graphql_as(&bob, query, json!({ "id": id })).await;
    assert_eq!(theirs["data"]["file"], Value::Null);
    assert_eq!(theirs["data"]["files"]["nodes"], json!([]));

    let delete = "mutation($id: UUID!) { deleteFile(id: $id) }";
    let refused = app.graphql_as(&bob, delete, json!({ "id": id })).await;
    assert_eq!(
        refused["errors"][0]["extensions"]["reason"],
        "files.not_found"
    );
    let deleted = app.graphql_as(&ada, delete, json!({ "id": id })).await;
    assert_eq!(deleted["data"]["deleteFile"], true);
    let gone = app.get_as(&ada, &format!("/api/v1/files/{id}")).await;
    assert_eq!(gone.status, StatusCode::NOT_FOUND);
}
