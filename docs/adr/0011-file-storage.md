# 0011. Keep file contents behind a port, in a directory or S3

- Status: accepted
- Date: 2026-12-04
- Amended by [0012](0012-module-resources.md): the server installs aws-lc-rs as rustls's provider for the whole process at startup, since the Redis client asks rustls for its default, which it cannot choose while two providers are compiled in
- Amended by [0097](0097-refuse-an-upload-with-no-user-before-reading-its-body.md): an upload with no user behind it is refused before its body is read, so the consequence that "a caller without a token can send up to `FILES_MAX_BYTES` before getting its 401" no longer holds
- Amended by [0148](0148-take-and-give-a-files-content-in-pieces.md): the port takes and gives a content in pieces, where it took and returned a `Vec<u8>`
- Amended by [0150](0150-store-uploads-as-they-arrive-a-limited-number-at-once.md): an upload goes to the store as it arrives, so it no longer takes its whole size in memory, and a process carries a limited number at once
- Amended by [0151](0151-send-downloads-as-the-store-gives-them-a-limited-number-at-once.md): a download goes out as the store gives it, so it no longer takes its whole size in memory either, and a process carries a limited number at once
- Amended by [0162](0162-refuse-an-upload-that-does-not-begin-as-files-of-its-type-do.md): an upload of a type whose files begin in a way of their own, such as `image/png`, is refused unless it begins so, so `files:ContentType` is no longer the uploader's word alone for those types
- Amended by [0164](0164-sweep-the-contents-that-no-file-record-names.md): the port also lists what a store holds, and which keys records name, and a daily sweep removes, once an admin turns it on, the contents that no record names a day after they were stored, so a content kept when an insert's outcome is unknown no longer stays for good
- Amended by [0213](0213-ask-postgres-for-a-post-quantum-key-exchange.md): sqlx and lettre use aws-lc-rs too, so ring is no longer in the binary

## Context

Users upload files, and where the contents should live depends on the deployment: a directory in development and on a single server, an object store (S3 or a service with its API) in production. The template promises that an adapter can be replaced without touching use cases. Keeping that promise takes a port, and proof that every adapter behind it behaves the same.

Alternatives:

- **Contents in Postgres** (`bytea`): one transaction for record and content, but every byte goes through the database, its backups and its replicas.
- **A storage port in the kernel**, for every module to use: modules would share one idea of storage. The rule is that each module owns the ports it needs ([ADR 0003](0003-modules-communicate-through-contracts.md)); a module that needs files can use the files module's contract when it has one.
- **The AWS SDK** (`aws-sdk-s3`) rather than `object_store`: heavier to build, with a minimum Rust version that moves faster. `object_store` is maintained by the Apache Arrow project, speaks to any service with the S3 API, and has Google Cloud Storage and Azure behind features.
- **Presigned URLs**, so clients send contents straight to S3: the best way for large files, but there is nothing like them for a directory, clients need two steps, and policies could not test the content's real size. Deferred.
- **Multipart form uploads**: they need a parser and carry one file per part. A raw body, with the name in the query, maps onto an S3 `PUT` and is simpler for clients.
- **MinIO** as the local S3: its community edition was archived, and its Docker images stopped in October 2025. Adobe's S3Mock (Apache 2.0) is made for tests, starts in two seconds and keeps contents in memory.

## Decision

- `files-domain` defines two ports: `FileRepository` for records (owner, name, media type, size, key), and `BlobStore` for contents (`put`, `get` and `delete` by `BlobKey`). A key is 1 to 200 characters of lowercase ASCII, so that every store can keep it as it is, including filesystems that ignore case.
- `files-infrastructure` implements them:
  - `PgFileRepository` and `InMemoryFileRepository` for records;
  - `LocalBlobStore` for contents in a directory: each write goes to a temporary file, which is synced and renamed over the key, and then the directory is synced;
  - `S3BlobStore` with `object_store`, whose credentials and region come from the standard AWS variables or the instance, task or pod role. `FILES_S3_ENDPOINT` points it at another service, which it addresses path-style;
  - `InMemoryBlobStore` for contents in memory.
- Each port has one contract, in `tests/contract.rs`, that `kernel::contract_tests!` runs against every adapter. Contents are checked in memory, in a temporary directory and against S3Mock; records in memory and against Postgres. An adapter that passes may replace the others.
- `server/src/main.rs` picks the store from `FILES_STORAGE` (`local` or `s3`).
- An upload stores the content, then the record. Deleting removes the record, then the content.
- Uploads are REST only, as a raw body held in memory up to `FILES_MAX_BYTES`. A larger body is refused with a 413 (`request.too_large`). This adds `TooLarge` to the error kinds of [ADR 0006](0006-one-error-model.md): HTTP 413, GraphQL `BAD_USER_INPUT`. A JSON body over its limit now gets it too, rather than a 422.
- Policies can test `files:OwnerId`, `files:ContentType` (the media type without parameters, lowercased) and `files:Size`. `FilesSelfService` is attached to `authenticated`. `FilesReadOnlyAccess` is attached to no role, because files can be private documents.
- Downloads are attachments, sent with `X-Content-Type-Options: nosniff`, `Content-Security-Policy: sandbox` and `Cache-Control: private, no-store`.

## Consequences

- Moving contents between a directory and S3, MinIO, Garage or R2 is a change of configuration, not of code. The contents already stored have to be copied across, under the same keys. Another store is one adapter, plus one line in the contract.
- Contents pass through the server and are held whole in memory, so each upload can take up to `FILES_MAX_BYTES` of memory. Uploads also count against the request timeout. Large files will need streaming, or presigned URLs.
- The body is read before the use case runs, so a caller without a token can send up to `FILES_MAX_BYTES` before getting its 401. Rate limiting is still to come.
- A failed upload attempts to remove content only when the insert definitely did not save the record. If the insert outcome is unknown, it logs the key and keeps the content so a saved record cannot point to a missing blob. That can leave an orphaned blob if the record was never saved.
- The binary gains reqwest and a second crypto provider, aws-lc-rs, next to the ring used by sqlx and lettre. Each library names the provider it uses, so nothing needs installing at startup. Building aws-lc-sys needs a C compiler, which the Docker build image has.
- On AWS, the role needs `s3:PutObject`, `s3:GetObject` and `s3:DeleteObject` on the prefix, and `s3:ListBucket` on the bucket. Without `ListBucket`, S3 answers 403 rather than 404 for a missing key.
- Local storage on several instances needs a directory they all share; otherwise use S3. In the Docker image, contents are in `/data/files`, which belongs to the image's user, so a volume mounted there is writable.
- The S3 contract tests need S3Mock, from `docker compose up -d`. CI runs it as a service.
