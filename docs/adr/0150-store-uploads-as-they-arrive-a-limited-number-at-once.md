# 0150. Store uploads as they arrive, a limited number at once

- Status: accepted
- Date: 2026-12-26
- Amends [0011](0011-file-storage.md) and [0097](0097-refuse-an-upload-with-no-user-before-reading-its-body.md)
- Amended by [0162](0162-refuse-an-upload-that-does-not-begin-as-files-of-its-type-do.md): where an upload's type is one whose files begin in a way of their own, the use case reads the body's first pieces, until it holds 14 bytes, before the store asks for any, and refuses it unless they are those of its type
- Amended by [0227](0227-take-webhooks-from-other-systems.md): what gives out the places is `web::Places`, for the API of any module, and large requests to webhooks have some too

## Context

A store takes a content in pieces since [ADR 0148](0148-take-and-give-a-files-content-in-pieces.md), but the upload route still read the whole body before its use case ran. Ten uploads of 100 MiB at once took up to 1.8 GiB of memory, and a caller whom a policy refuses had to send all of the file to learn so.

Pieces alone put no bound on the memory. With S3, an upload holds up to 10 MiB for as long as its client takes, which may be all of `APP_REQUEST_TIMEOUT_SECS`, and `APP_MAX_CONNECTIONS` lets 1,024 clients in. The limits on requests ([ADR 0084](0084-limit-requests-to-every-route.md)) do not help: they are off until a project sets them, they count a request once however long it takes, and they count for every instance together, where each has a memory of its own. So one caller could still take it all, as Aikido's scan said on 2026-12-25.

And not every upload says how large it is: one sent in chunks does not. Policies test `files:Size` before the store sees a byte, and S3 wants the size of what it takes in one request.

Alternatives:

- **Count the bytes under way, not the uploads.** But an upload has 10 MiB at most in memory, however large it is, so to count uploads is to bound the bytes too, and easier to explain.
- **Refuse at once where all places are taken.** A web app that sends ten files at a time would see four refused, though each could have gone a moment later.
- **Wait for as long as it takes.** Requests would pile up, each with its connection, until they run out of time.
- **Count in the cache server, for all instances together.** What is short is one process's memory. A count kept elsewhere would have to be corrected for a process that ends without giving its places back.
- **Refuse every upload that does not say how large it is**, with a 411. A client that makes its content as it goes, such as `curl -T -`, cannot say.
- **Keep such an upload in a temporary file.** It would be written twice, and the image's file system may be read-only.

## Decision

- **The route hands the body on as it arrives.** `web::Blocks`, an extractor, gives it in blocks of 64 KiB, each a buffer of its own ([KI-58](../product/known-issues.md)), and reads nothing before it is asked for one. The use case authorizes with the size that the client declared, and only then does the store ask. A client that waits to be asked (`Expect: 100-continue`) and is refused has sent nothing, and any other gets its answer while it sends ([ADR 0149](0149-hear-out-a-client-that-is-answered-early.md)).
- **An upload that does not say how large it is** is held in memory until all of it is here, up to 10 MiB. Past that it gets a 413, `files.size_required`, which asks for a `Content-Length`, or `request.too_large` where `FILES_MAX_BYTES` allows no more either, as it does by default. The use case asks the authorizer twice: before it reads any of it, as if it were a file of one byte, so that whoever may not upload it takes no memory and no place for long, and again with its size.
- **A process carries `FILES_MAX_UPLOADS` uploads at once, 24 by default, and a quarter of them for one caller**, but one at least. An upload has its place before any of its body is read, and until it is stored. One that finds none waits for up to 5 seconds, or half of `APP_REQUEST_TIMEOUT_SECS` if that is less, unread, and then gets a 429, `files.too_many_transfers`, if its caller has their share, or a 503, `files.at_capacity`, if the process is full. Both say `Retry-After: 5`. The log says that the process is full with a `WARN`, once in 5 seconds at most, and nothing of the other refusals (`web::Unlogged`): callers must not decide how much is logged. The two codes are the API's own, and not in the module's `FileError`, since the use cases know nothing of places.
- **24**, since a server that carried as many took 365 MiB at most, as measured below, of the 512 MiB that the [guide's](../guides/run-the-image.md) example gives a pod. A quarter of them, 6, is as many connections as a browser opens to one host over HTTP/1.1.
- **What is in memory as a whole**, a part for S3 or an upload of unknown size, is in a buffer that asks for more than 32 MiB of room, of which it uses 10 MiB at most (`files_domain::buffer`). glibc gives such a buffer pages of its own, which the system has back as soon as it is freed. It takes smaller ones from pools that it keeps: with those, 24 uploads took up to 446 MiB. Pages that nobody writes to take no memory, but a system that counts them all the same (`vm.overcommit_memory=2`) may refuse so much room; then the buffer has what it needs, and no more.
- **A file is as new as the end of its upload** (`createdAt`), not as its beginning. Lists show the newest first, so a client that has read one, and asks for what is newer, would otherwise never see a file that took longer to arrive than the one after it.
- An upload has as long as any request, `APP_REQUEST_TIMEOUT_SECS`, as before.

## Consequences

- Measured on 2026-12-26 with release builds, on one machine, the server's memory at its peak:

  | Uploads at once | Files in | Before | Since |
  |---|---|---|---|
  | 10 of 100 MiB (with `FILES_MAX_BYTES` and `FILES_MAX_UPLOADS` raised to fit) | a directory | 1,831 MiB | 80 MiB |
  | | S3Mock | 1,670 MiB | 177 MiB |
  | 24 of 10 or 40 MiB, each held at its last byte | a directory | | 100 MiB |
  | | S3Mock | | 341 MiB |
  | 24 of 10 MiB that do not say how large they are | either | | 330 MiB |
  | 1,000 of 10 MiB from 10 callers, of which 24 have a place and the others wait | a directory | | 135 MiB |
  | | S3Mock | | 365 MiB |

  Before any of them, it took 40 to 60 MiB. So an upload takes up to 13 MiB with S3, or where it does not say how large it is, and otherwise 3 MiB with a directory. What those that wait had sent, unread, was in the kernel's buffers: 92 MiB in all, and up to 126 KiB for each.
- An upload of over 10 MiB has to say how large it is. Browsers, curl and HTTP libraries do for a file or a buffer.
- A caller is a user, since each file has an owner. Whoever has four accounts can take all the places. The limits on sign-ups ([ADR 0038](0038-limit-attempts.md)) are what stands in the way.
- Each process counts for itself: three replicas carry three times as many.
- A policy that allows only uploads of some size or more, of over one byte, refuses each one that does not say how large it is.
- **For a project:** `App` has `files`, a `FileLimits`, in place of `max_upload_bytes`; `UploadFileInput` holds an `UploadContent`, which a `Vec<u8>` becomes with `into()`; and `files_api::router` takes the `FileLimits` and the time that a request may take.
- Downloads are still held in memory whole, until the next pull request of #57.
