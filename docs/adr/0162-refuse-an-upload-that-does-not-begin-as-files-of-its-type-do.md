# 0162. Refuse an upload that does not begin as files of its type do

- Status: accepted
- Date: 2026-12-27
- Amends [0011](0011-file-storage.md) and [0150](0150-store-uploads-as-they-arrive-a-limited-number-at-once.md): where an upload's type is one whose files begin in a way of their own, the use case reads its first bytes before the store asks for any, and refuses it unless they are those of its type

## Context

Policies get an upload's media type as a fact, `files:ContentType` ([ADR 0011](0011-file-storage.md)), and the server took it from the request's `Content-Type` without looking at the content. So a policy that let people upload only `image/png` let in anything sent as `image/png`: a web page, a program. Aikido's scan of the code rated this medium. #419 made the documents say so, and changed nothing in the server ([#464](https://github.com/nilesuan/bento-rs/issues/464)). Downloads are attachments, with `nosniff` and a sandbox, so no browser opens such a file as a page. What was left was a program that opens files by their type, such as one that makes previews, and a project's policy that trusts the type.

The files of many types show what they are in their first bytes. The [MIME Sniffing Standard](https://mimesniff.spec.whatwg.org/) lists the patterns by which browsers tell an image, a PDF or an archive from its first bytes. Other types have no such beginning: text, CSV, JSON, HTML and SVG can begin with anything, and audio and video take more than a pattern to tell.

Not taken:

- **A crate that guesses a type from the content,** such as `infer`. It would decide what Bento promises its clients, change with its releases, and know far more types than the check needs. The patterns fit in a table of nine formats.
- **Keeping a file whose content does not fit its type, as `application/octet-stream`.** Its owner would find it under a type that they did not give, its client would not learn that it sent the wrong one, and policies would have authorized it as the type that it gave.
- **A check behind a feature.** A feature is off whenever its rollout cannot be read (rule 15), and policies would then trust a type that nobody checked.

## Decision

- **A table in `files-domain` names the types whose files begin in a way of their own, and how** (`signature.rs`): `image/png` and `image/x-png`; `image/jpeg`, `image/jpg` and `image/pjpeg`; `image/gif`; `image/webp`; `image/bmp`, `image/x-bmp` and `image/x-ms-bmp`; `image/x-icon` and `image/vnd.microsoft.icon`; `application/pdf` and `application/x-pdf`; `application/zip` and `application/x-zip-compressed`; and `application/gzip` and `application/x-gzip`, by the patterns of the MIME Sniffing Standard, and an empty ZIP archive's. Each format is there by its name and by the others that clients send for it, such as `image/pjpeg` from old browsers and `application/x-zip-compressed` from browsers on Windows, so that a policy that allows one of those lets in no other content. A type is compared without parameters and case, as policies compare it.
- **An upload of one of those types whose content does not begin so is refused**, 422 `files.content_type_mismatch`, and nothing is stored, neither content nor record. An empty file, or one that ends before its pattern does, does not begin so.
- **Any other type stays the uploader's word**, as `text/csv` and `application/octet-stream` do, and so does a name for one of these formats that is not in the table: no content is refused for it.
- **The use case checks once it has authorized the upload, and before the store asks for any of it.** It reads the body's first pieces until it holds 14 bytes, the longest pattern, or the body ends, and hands those pieces on to the store with the rest (`Content::first_bytes`). An upload that is in memory already, as one that does not say how large it is, is looked at where it is. So nothing is read of what the caller may not upload, as before, and the store takes what it took.
- **The code that matches bytes against a pattern is proved** with Verus to say exactly what a pattern means, for every content and pattern ([ADR 0091](0091-prove-what-tests-cannot-cover-with-verus.md)), since it matches what a caller sent (rule 17).
- For everyone at once, not behind a feature.

## Consequences

- A policy that allows only types of the table lets in only files that begin as files of those types do. One that allows `image/*` still lets in an SVG image, which may hold a script, sent as itself. A `Deny` on `text/html` still lets in a page sent as another type that is not checked, such as `text/plain`. So does a policy that allows a name of a checked format that the table lacks. The documents name the types that are checked.
- A file that begins as its type says may hold anything after that: a PNG's first bytes followed by a page or a program pass. So this does not show that a file is harmless, and there is still no malware scan. A program that opens the files still checks for itself what each holds.
- **Breaking for clients** that send a wrong type of the table: such an upload worked, and now gets a 422. Browsers take a file's type from its name, so a file renamed to `.png` is refused where it was kept. The client sends the type that the file is, or `application/octet-stream`. Allowed before 1.0.0.
- Files that are already stored are not checked.
- An upload whose type is checked waits until 14 of its bytes are here before the store asks for any. It takes no more memory: the pieces read go to the store, and one in memory is not copied (`what_is_in_memory_is_looked_at_where_it_is_and_still_gathered_without_a_copy`).
- The table is part of the API, since a type added refuses uploads that worked. `the_checked_types_are_the_ones_the_documents_name`, in `signature.rs`, fails on any change to it, and names the documents that list the types.
- Audio and video are not checked: an MP3 file need not begin with what the standard looks for, and MP4 and WebM files take more than a pattern to tell.
