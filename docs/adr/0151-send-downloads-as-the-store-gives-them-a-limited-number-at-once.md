# 0151. Send downloads as the store gives them, a limited number at once

- Status: accepted
- Date: 2026-12-26
- Amends [0011](0011-file-storage.md) and [0148](0148-take-and-give-a-files-content-in-pieces.md)

## Context

A store gives a content in pieces since [ADR 0148](0148-take-and-give-a-files-content-in-pieces.md), and uploads go in as they arrive since [ADR 0150](0150-store-uploads-as-they-arrive-a-limited-number-at-once.md), but a download still collected all of its file before it answered. Ten downloads of 100 MiB at once took up to 1.6 GiB, and a client that read nothing kept the whole file in memory until the server closed its connection ([ADR 0147](0147-close-a-connection-whose-client-takes-nothing.md)). Nothing limited how many ran at once, as Aikido's scan said on 2026-12-25.

What a download that goes out in pieces takes is what the store has given and the client has not taken. With S3, some of it is where the process does not see it: S3 sends for as long as the kernel has room, and the kernel makes room for several MiB for each connection. 128 downloads of 10 MiB that nobody read, each with one request to S3 for all of its object, left up to 396 MiB there, which counts towards a container's memory limit. And each held its connection to S3 for as long as its client took.

Who downloads is not always known. A policy may let everyone read files, signed in or not, so a caller may have no id to count by.

Alternatives:

- **Presigned URLs**, so that contents never pass through the server. A directory has none, and #233 has them for S3.
- **One request to S3 for the whole object, with less room in the kernel.** The HTTP client has no setting for that. The connection to S3 would still wait for the client, which had the store keep a client and limits of its own for reads (ADR 0148).
- **Larger ranges of an object, or a few at once.** One download would be faster where S3 is far away, and each client that reads nothing would hold as much more memory.
- **One limit for uploads and downloads together.** An upload takes up to 13 MiB and a download 1, so one number is too high for the one or too low for the other, and either could keep the other out.
- **A least speed for a download**, as a bound on how long one keeps its place. It would cut off people with a poor connection.

## Decision

- **The route sends what the store gives, a piece at a time**, and asks for the next one as the client takes them. `DownloadFile` returns a `Content`. Its headers are as before, `Content-Length` among them, which is the content's size.
- **A download that breaks off** brings fewer bytes than its `Content-Length` says, and its connection ends: the status is on its way by then, so there is no other way to tell the client. A failure of the store is logged as an internal error, with the request's id. A file that is deleted while it is read is no failure: in S3 the download breaks off, and in a directory it goes on.
- **A process carries `FILES_MAX_DOWNLOADS` downloads at once, 128 by default, and a quarter of them for one caller**, but one at least, just as it does uploads (ADR 0150), with places of their own. A download has its place before its use case runs, and until the last of it is written to its client's connection, or that is gone. So each piece keeps the place, and not the answer alone: the server lets go of an answer as soon as it has its last piece, which with a small file is at once, whether the client takes any of it or not. One that finds no place waits for up to 5 seconds, then gets the same 429, `files.too_many_transfers`, or 503, `files.at_capacity`.
- **A caller who does not say who they are counts by their address**, an IPv6 one by its first 64 bits, which is the least that a provider gives one subscriber. Callers whose address the server does not know share one caller's part, so that whoever gets past the proxy that would name them cannot take all the places.
- **S3 is asked for 512 KiB at a time**, once the client waits for them, and all of them are here before it gets any. So the kernel holds nothing that a client has not taken, and no connection to S3 waits for one. An object whose ETag is not that of the first range is another content, and the read fails.
- **S3 is asked again once it has been silent for 10 seconds, and for a range no more once 15 have passed.** Its answers come at its own pace now, whatever the client's, so settings of object_store's do what ADR 0148 had an HTTP client of the store's own for. A connection that went dead costs a download 10 seconds. An S3 that says nothing at all fails it after 20, while the request still runs, which has 30 by default, so the log has the reason.
- **128**, since each takes up to 1 MiB: what the client is being sent, and the range that comes next. A process that carried all the uploads and all the downloads that it may took up to 528 MiB, the kernel's part included, as measured below. So the [guide's](../guides/run-the-image.md) example gives a pod 768 MiB, where it gave 512.

## Consequences

- Measured on 2026-12-26 with release builds, on one machine, the server's memory at its peak:

  | Downloads at once | Files in | Before | Since |
  |---|---|---|---|
  | 10 of 100 MiB (with `FILES_MAX_BYTES` raised to fit) | a directory | 1,623 MiB | 90 MiB |
  | | S3Mock | 1,658 MiB | 90 MiB |
  | 128 of 10 MiB, from 4 callers who read nothing | a directory | | 131 MiB |
  | | S3Mock | | 152 MiB |
  | the same, from callers who stop after 2 MiB | a directory | | 159 MiB |
  | | S3Mock | | 196 MiB |
  | the same, and hundreds of uploads of 10 MiB, of which 24 have a place at once | S3Mock | | 442 MiB |

  Before any of them, it took 60 to 100 MiB. The kernel held up to 20 MiB for the downloads alone, and up to 110 MiB with the uploads.
- 1,000 downloads of 400 KiB at once, by one caller who read nothing, took 440 MiB with S3Mock while a place went with the answer: each had given its place back. Now 32 run, the others get the 429, and all of it takes 46 MiB.
- What the kernel has taken of a download, up to 128 KiB ahead of what it sends, counts for no place. So of 1,000 downloads of 120 KiB, by one caller who read nothing, all ran: the server took 38 MiB more, and the kernel 108. Downloads that small are like any other answers: `APP_MAX_CONNECTIONS` bounds how many there are while their connections are open, and [ADR 0147](0147-close-a-connection-whose-client-takes-nothing.md) says what closed ones leave.
- **One download from S3 is as fast as S3 answers one request after another.** With S3 30 ms away, 100 MiB took 7.1 seconds, about 14 MiB a second, where one request for all of it took 0.3 seconds on the same machine. A client on a line of 100 Mbit/s or less sees no difference. Where files are large and clients near, presigned URLs (#233) are the way.
- A file of 10 MiB takes 20 requests to S3, where it took one. S3 charges for each.
- Whoever has four accounts, or four addresses where a policy lets everyone read, can take all the places, and keep them by reading as slowly as `APP_WRITE_TIMEOUT_SECS` allows. Others then get no file, while the rest of the API works. Before, they could take all of the memory. The limits on sign-ups ([ADR 0038](0038-limit-attempts.md)), and the proxy's on each address, are what stands in the way.
- `http.server.request.duration` ends when a download's first piece is ready, and counts one that breaks off later as the 200 that it began as. In Sentry, an error of the store halfway through a download comes without the request's route and id, which the log and its trace have.
- **For a project:** `FileContent::content` is a `Content`, of which `collect().await?` makes the `Vec<u8>` that it was; `FileLimits` has `max_downloads`; and what a project sets on the builder that it gives `S3BlobStore::with_builder` holds for reads too, but for its `read_timeout` and how long it tries again.
