# Breaking REST changes declared since the last release

The REST compatibility job ([`pull-request.yml`](../.github/workflows/pull-request.yml)) compares the base's `server/openapi.json` with the change's, with oasdiff, and fails on each breaking change of oasdiff's level ERR, with the levels that [`openapi-levels.txt`](openapi-levels.txt) raises, that this file does not declare ([ADR 0090](../docs/adr/0090-fail-a-change-that-breaks-a-rest-client-unless-it-says-so.md)). A pull request that breaks REST clients on purpose, as [ADR 0037](../docs/adr/0037-what-the-api-promises-its-clients.md) allows, declares each of its findings here, one line each, and says so in the changelog.

Each line holds, in any order, but with the method and the path together and a space after the path:

- the date, in UTC;
- the method and the path that oasdiff prints after `in API`, or, for a finding that names no operation, what it prints in their place, such as `in components/securitySchemes`;
- the finding's text, as oasdiff prints it, backticks included;
- what replaces what it breaks, or why no client that worked can fail.

oasdiff 1.46.0 ignores a finding of level ERR when one line of this file holds both its method, a space and its path, and its text, in any case. It takes the line's path to be the line's first word that starts with a slash, so that word must be the path alone, with no backtick or colon after it. A finding that names no operation, in `components` or `security`, is ignored by a line that holds its text and the word `components` or `security`. A line that holds no finding's text, as each above does, declares nothing. To see your change's findings, run the job's command from [`.github/AGENTS.md`](../.github/AGENTS.md#commands).

The file is emptied at each release, once the changelog's section for the release lists the breaking changes it held.

- 2026-12-22, #67: POST /api/v1/auth/token the request property `grant_type` became required. Nothing replaces it: the endpoint always refused a form without it, with OAuth's `invalid_request`, as it still does.
- 2026-12-22, #67: POST /api/v1/auth/token the request property `grant_type` became not nullable. Nothing replaces it: a form cannot send a null, and the endpoint refuses an empty `grant_type` as one left out.
