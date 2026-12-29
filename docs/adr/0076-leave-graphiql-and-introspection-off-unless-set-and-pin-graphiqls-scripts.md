# 0076. Leave GraphiQL and introspection off unless set, and pin GraphiQL's scripts

- Status: accepted
- Date: 2026-12-16
- Amends [0065](0065-test-the-running-server-from-outside.md)
- Amended by [0170](0170-turn-apis-and-modules-on-with-switches.md): GraphQL is off too unless it is turned on, and `GET /graphql` then answers 404; `serve` refuses GraphiQL and introspection without it

## Context

Until #144, every deployment made from the template served GraphiQL at `GET /graphql` to anyone, and answered introspection, with names suggested in the errors of unknown fields and arguments ([KI-17](../product/known-issues.md)). Anyone could read the schema (THR-22 of the [threat model](../product/threat-model.md)). The maintainer decided on 2026-12-11 to fix KI-17 in the next release. Only `.env` tells development from production: no setting changed behaviour by environment.

The page was async-graphql 7.2.1's. As #144 found on 2026-12-12, it loaded `react@18` and `react-dom@18`, as development builds, and `graphiql@4`'s script and stylesheet from unpkg.com, by ranges that unpkg resolves at each request, with no `integrity` and no Content Security Policy, and told unpkg the API's origin. None of `GraphiQLSource`'s options sets a hash or a nonce. So a version published into those ranges, or a file that unpkg served in their place, ran on the API's origin whenever the page was opened, in every project made from the template, where it could read what developers type into GraphiQL. GraphiQL 4.1.2 keeps that in the browser's local storage: its history keeps the operation, the variables and the headers of each of the last 20 operations it ran, a token among them. The security review of #132 found it too (its E-5). [ADR 0030](0030-pin-scan-and-sign-the-image.md) pins the images and actions that the template is built with by their content, but nothing pinned what it loads into browsers.

The options were:

1. do nothing, and leave projects to block `GET /graphql` at their proxy;
2. settings, off by default, and a page of the repository's own that names exact versions, each with its hash, under a Content Security Policy;
3. settings, off by default, and the files served by the API itself: over 1 MB more in the repository and the binary, and their licences to keep;
4. no GraphiQL in the server.

The second was taken, and #144's open questions were answered as it proposed: two settings, with GraphiQL refused without introspection; this record, beside ADR 0030; and styles allowed inline, rather than by a nonce.

## Decision

- **Two settings, `false` by default**, each `true` or `false` and nothing else. `APP_GRAPHIQL` serves GraphiQL at `GET /graphql`; unset, that answers 405 `request.method_not_allowed`, with `Allow: POST`. `APP_GRAPHQL_INTROSPECTION` answers introspection and suggests names in errors; unset, `__schema` and `__type` answer `null` without an error (async-graphql's `disable_introspection`), and errors suggest nothing (`disable_suggestions`). The schema is the same either way. `.env.example` sets both to `true`, for development.
- **GraphiQL needs introspection**, as it reads the schema with it. `serve` does not start with `APP_GRAPHIQL=true` unless `APP_GRAPHQL_INTROSPECTION=true` too, and names both. The other commands serve no GraphQL, and run.
- **The page is the repository's own**, [`server/src/graphiql.html`](../../framework/src/graphiql.html), a fixed string served by [`server/src/graphiql.rs`](../../framework/src/graphiql.rs):
  - it loads `react@18.3.1/umd/react.production.min.js`, `react-dom@18.3.1/umd/react-dom.production.min.js`, `graphiql@4.1.2/graphiql.min.js` and `graphiql@4.1.2/graphiql.min.css` from unpkg.com, by those exact addresses, each with `integrity="sha384-…"` and `crossorigin="anonymous"`, and its icon from a `data:` URL;
  - it is served with `X-Content-Type-Options: nosniff`, `Referrer-Policy: no-referrer`, so that no request to unpkg carries a `Referer`, and a Content Security Policy: `default-src 'none'`; scripts from the three addresses, and the page's own by the SHA-256 of its text; styles from the stylesheet's address, and inline; requests to the API's origin alone (`connect-src 'self'`); images and fonts from `data:` URLs alone; no `<base>`, no form submission, and no page may frame it;
  - GraphiQL adds `<style>` elements as it runs, for its dialogs and menus, with a nonce only if the page defines `__webpack_nonce__`. A nonce per response would make the page a template built at each request, so styles are allowed with `'unsafe-inline'`, which lets in inline CSS, never script. No hash or nonce stands beside it, since either would turn it off.
- **Each hash is of the file that the version's npm package holds.** The package's tarball is fetched from registry.npmjs.org and checked against the `dist.integrity` that the registry publishes for it; then the file's hash is `openssl dgst -sha384 -binary <file> | openssl base64 -A`. The files are read as data, never run or built. unpkg serves the files of npm's packages, so a browser that gets other bytes refuses them, and GraphiQL does not load, rather than run them.
- **async-graphql's `graphiql` feature is dropped**, and handlebars, which only it used, with 11 crates that came with it.
- **A file that the template loads into a browser from another origin is named by its exact version and its hash**, under a policy that names it, as images and actions are pinned by [ADR 0030](0030-pin-scan-and-sign-the-image.md).
- **DAST runs the server as a deployment that sets neither setting.** graphql-cop's Introspection, Field Suggestions and GraphQL IDE findings, which KI-17 accepted ([ADR 0065](0065-test-the-running-server-from-outside.md)), are accepted no more.

## Consequences

- **A deployment that sets neither loses both at once**, on deploy. That breaks a client or tool that introspects it, such as a code generator ([ADR 0037](0037-what-the-api-promises-its-clients.md)): it reads [`server/schema.graphql`](../../server/schema.graphql), which is the same either way, or the deployment sets `APP_GRAPHQL_INTROSPECTION=true`. Before 1.0.0, a minor release may break so, and the changelog says so. Rolling back is setting both to `true`.
- **Errors still suggest the arguments of a directive**, which async-graphql does whatever the setting. The template's directives are the specification's.
- **The page stays on GraphiQL 4.1.2 and React 18.3.1**, the last of GraphiQL 4 and React 18: as #144 found, no later release of either publishes these files, which a page loads as scripts. No bot proposes a version. An update changes the address and its `integrity` in the page and the address in `POLICY` together, with hashes made as above, and `tests/api/graphiql.rs` checks that the page and its policy agree, that every version is exact, and that every hash is SHA-384's.
- **GraphiQL still needs unpkg.com**, and loads nothing while unpkg is out of reach. Nothing else the server does depends on it.
- **unpkg still learns the API's origin while GraphiQL is on.** The browser fetches each file with `crossorigin`, as `integrity` needs for a file of another origin, so each request carries an `Origin` header with the API's scheme, host and port, which `Referrer-Policy` does not remove. A deployment whose address must stay private leaves GraphiQL off, as it is unless set. Found by CodeRabbit's review of this change, on 2026-12-16.
- **GraphiQL gets no schema yet.** The query that GraphiQL 4.1.2 reads the schema with nests 15 fields deep, as async-graphql counts them, nine of them `ofType`, past the depth of 10 that every operation is held to (THR-03), so the server answers it `Query is nested too deep.`, as it did before this change. GraphiQL's Docs and completion get no schema, while the operations it sends are answered as any client's. Found on 2026-12-16, by sending that query, as the bundle writes it, to the test app with both settings on; letting GraphiQL read the schema is left to an issue of its own.
- **What the policy refuses**, read in the bundle and not yet seen in a browser: clicking a type in an autocomplete hint follows a `javascript:` link that does nothing, which the browser blocks and reports in the console; and GraphiQL's preview of an image that a result links to shows none, as the policy allows images only from `data:` URLs. Neither changes what GraphiQL sends or shows otherwise.
- **The history still keeps headers**, tokens among them, in the browser's local storage for the API's origin. Pinned scripts keep what unpkg might serve in their place from reading them, but not someone with the browser: a developer clears GraphiQL's history on a machine that others use.
- **DAST no longer sees GraphiQL**: ZAP's and Nuclei's findings on the page go with it. The scans read `server/schema.graphql`, as before, so none needs introspection.
- **A project made from an earlier commit** copies the settings, the page and its test, or blocks `GET /graphql` at its proxy and accepts that anyone reads its schema, as [KI-17](../product/known-issues.md) did.
