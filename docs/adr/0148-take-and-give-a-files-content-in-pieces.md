# 0148. Take and give a file's content in pieces

- Status: accepted
- Date: 2026-12-26
- Amends [0011](0011-file-storage.md)
- Amended by [0151](0151-send-downloads-as-the-store-gives-them-a-limited-number-at-once.md): a read asks S3 for 512 KiB at a time, where it asked for all of the object at once, through an HTTP client of the store's own, and gives up sooner on an S3 that says nothing

## Context

`BlobStore::put` took a whole content as a `Vec<u8>`, and `get` returned one ([ADR 0011](0011-file-storage.md)). So whoever stored or read a file held all of it, and the server's memory grew with `FILES_MAX_BYTES` times the uploads and downloads at once (KI-06). On 2026-12-26, a release build of `a119139`, idle at 56 MiB, took 1.6 GiB for ten uploads of 100 MiB at once, and as much for ten downloads. No route can do better while the port asks for the whole.

A piece at a time brings two questions that a `Vec<u8>` did not have. How large is it? Policies test `files:Size` before the store sees a byte, and S3 wants the size of what it takes in one request. And is that all of it? A content that breaks off halfway must never pass for the whole.

S3 takes an object in one request, or in parts of 5 MiB or more, 10,000 at most ([limits](https://docs.aws.amazon.com/AmazonS3/latest/userguide/qfacts.html)). It keeps, and charges for, the parts of an upload that nobody completes or aborts.

Alternatives:

- **A boxed `Stream` of `Bytes`**, which axum and object_store speak. It knows neither its size nor whether it ended too soon, so each store would have to check both, and it brings `futures-core` to the domain for one method.
- **`tokio::io::AsyncRead`.** It belongs to an I/O crate, which the domain does without (rule 2 of [AGENTS.md](../../AGENTS.md)).
- **object_store's `BufWriter`**, for S3. It holds up to eight parts of 10 MiB on their way for each upload, and leaves them in the bucket when it is dropped, as when a client hangs up.
- **Presigned URLs**, so that contents never pass through the server. ADR 0011 left them out, and #233 has them.

## Decision

- **A `Content` is a size that is known from the start, and a source of pieces** (`Pieces`, a trait of one method), in `files-domain`. It is read once. Reading it fails where the pieces hold more bytes than that, or fewer, so no store has to check.
- **`put` takes a `Content`, and `get` returns one.** A `put` whose content breaks off, or has another size than it said, leaves what was there. One that fails in another way, or whose caller has gone, has stored nothing or all of it. Only the store that keeps contents in memory holds more than 10 MiB of one.
- **In a directory**, the pieces go to the temporary file as they come, and what follows is as before. A write that ends early removes that file. A read takes 64 KiB at a time from a file that stays open, so it goes on with the same content where another replaces it meanwhile.
- **In S3**, a content of up to 10 MiB goes in one request, as before, and a larger one in parts of 5 MiB, one on its way while the next one fills. All but the last have the same size, as Cloudflare R2 [asks](https://developers.cloudflare.com/r2/objects/upload-objects/). An upload in parts that fails, or whose caller has gone, is aborted, and a `WARN` says when S3 refuses that.
- **An upload in parts counts as stored where S3 has made its object, whatever became of the answer.** When that is lost, object_store asks again, and S3, which forgets an upload once it has completed it, says that there is [no such upload](https://docs.aws.amazon.com/AmazonS3/latest/API/API_CompleteMultipartUpload.html). So each upload has an id of its own in the metadata of its object (`x-amz-meta-upload`), and where completing it fails, the store looks for that.
- **A read from S3 lasts for as long as whoever reads takes.** object_store's limit, 30 seconds for a whole answer unless `AWS_TIMEOUT` says otherwise, would cut off a slow download. So reads go through a client of their own, which limits each wait for S3 instead: 15 seconds for an answer, and for its next bytes while somebody waits for them. The HTTP client's own `read_timeout` counts the reader's pauses too. Where S3 is silent for longer, or a connection breaks, as one may while its reader pauses, it is asked for the rest of the same content. object_store does so ten times at most, and only in the first half minute of a request. After that the store makes a new request, once for each piece that somebody waits for. So a read goes on for as long as S3 brings some more of it, and fails within about a minute once it brings nothing. Every other request keeps the limits that it had.
- **`bytes` joins the crates that inner layers may use** ([ADR 0082](0082-list-the-external-crates-that-inner-layers-may-use.md)): a buffer that is handed on without a copy, and no I/O.

## Consequences

- Nothing changes for clients yet, and an upload or a download still takes its whole size in memory: the use cases collect what the port gives, until the next pull requests of #57 have the routes read and write in pieces.
- **For a project with a store of its own:** `put` calls `content.collect().await?` for the `Vec<u8>` that it had, and `get` returns `Ok(Some(content.into()))`. That passes the contract, and holds the whole, as before. To hold less, it reads the pieces as they come.
- **An S3 bucket that takes files over 10 MiB needs a lifecycle rule** with [`AbortIncompleteMultipartUpload`](https://docs.aws.amazon.com/AmazonS3/latest/userguide/mpu-abort-incomplete-mpu-lifecycle-config.html). Nothing aborts an upload when the process ends first, as when it is killed, and a part that is still on its way as one is aborted [may be kept](https://docs.aws.amazon.com/AmazonS3/latest/userguide/mpuoverview.html). R2 has such a rule by default, after 7 days.
- Whoever began an upload in parts may abort it by default. A VPC endpoint's policy has to allow `s3:AbortMultipartUpload`.
- A file over 10 MiB takes more requests than one, each of which S3 charges for: 22 for 100 MiB.
- Adobe's S3Mock, which the tests use, removes the object that was under a key when an upload in parts to that key is aborted. S3 does not, so one check of the contract, that a large `put` which fails leaves what was there, runs in memory and in a directory alone.
