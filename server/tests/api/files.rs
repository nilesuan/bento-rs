//! Files over REST and GraphQL: uploads and downloads, who may see and
//! delete which files, and policies on what may be uploaded.

use axum::{
    body::Body,
    http::{Method, StatusCode, header},
};
use serde_json::{Value, json};

use crate::support::{MAX_UPLOAD_BYTES, TestApp, TestUser};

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

#[tokio::test]
async fn an_anonymous_upload_is_refused_before_its_body_is_read() {
    let app = TestApp::in_memory().await;

    // A body over the upload limit, sent without a token, is refused with
    // 401 because the caller is not a user, not 413 after the body has been
    // read up to the limit: the authentication check runs before the body
    // (GHSA-cwx3-gmf8-v3hc).
    let over_the_limit = app
        .send_raw(
            Method::POST,
            "/api/v1/files?name=big.bin",
            Body::from(vec![0; MAX_UPLOAD_BYTES + 1]),
            &[],
        )
        .await
        .json();
    assert_eq!(over_the_limit.status, StatusCode::UNAUTHORIZED);
    assert_eq!(over_the_limit.body["code"], "authentication.required");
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
    let id = upload(&app, &ada, "report.pdf", "application/pdf", b"%PDF").await;

    let content = app
        .download_as(&support, &format!("/api/v1/files/{id}/content"))
        .await;
    assert_eq!(content.status, StatusCode::OK);
    assert_eq!(content.body, b"%PDF");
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
