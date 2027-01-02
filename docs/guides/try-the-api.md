# Try the API

A tour of what the server does as it comes. You sign up, place an order, upload a file and get refused. Then you become an admin, who writes a policy, releases a feature and reads who changed what. It is all over REST, until the last step asks over GraphQL.

Start the server first, as the [quick start](../../README.md#quick-start) says, with the `.env` that it has you make: that turns on uploads and GraphQL, which are off by default ([Switches](../architecture.md#switches)). The tour needs none of its sample data. It uses `curl`, in one terminal, so that each step finds what the last one kept.

## 1. Sign up

```sh
curl -s localhost:8080/api/v1/auth/sign-up -H 'content-type: application/json' \
  -d '{"email": "ada@example.com", "name": "Ada Lovelace", "password": "correct horse battery staple"}'
# {"accessToken":"eyJ0eXAiOiJKV1Qi…","tokenType":"Bearer","expiresIn":900,"refreshToken":"…","userId":"01a23e7c-fcbf-77c7-b536-cd57d9f17e3f","emailVerified":false}
```

Keep the access token, which each request from here on sends. It lasts 15 minutes. After that, sign in for a new one, at `POST /api/v1/auth/sign-in`, with the same email and password.

```sh
TOKEN=<the accessToken>
```

Signing up also sent an email to confirm the address. Nothing leaves your machine: open Mailpit, a mailbox for development, at <http://localhost:8025> to read it. Its link points at your web app (`APP_WEB_URL`), which posts the token to `POST /api/v1/auth/verify-email`.

## 2. Place an order

The order belongs to the caller, so there is no customer id to send:

```sh
curl -s localhost:8080/api/v1/orders -H "authorization: Bearer $TOKEN" \
  -H 'content-type: application/json' -d '{"totalCents": 4200}'
# {"id":"01a23e7c-fd37-75c4-97cc-3591321873fb","customerId":"01a23e7c-fcbf-77c7-b536-cd57d9f17e3f","totalCents":4200,"status":"PLACED",...}
ORDER_ID=<the id>
```

## 3. Upload a file

Its content goes to `data/files`, the default `FILES_STORAGE=local`. With `FILES_STORAGE=s3` it would go to S3 instead, and nothing else would change:

```sh
curl -s 'localhost:8080/api/v1/files?name=notes.txt' -H "authorization: Bearer $TOKEN" \
  -H 'content-type: text/plain' --data-binary 'Hello, Ada'
# {"id":"01a23e7d-1a4f-7c4e-9a0e-5b3c2f8d4e61","ownerId":"01a23e7c-fcbf-77c7-b536-cd57d9f17e3f","name":"notes.txt","contentType":"text/plain","sizeBytes":10,...}
FILE_ID=<the id>
curl -s "localhost:8080/api/v1/files/$FILE_ID/content" -H "authorization: Bearer $TOKEN"
# Hello, Ada
```

## 4. Be refused

Listing every user needs a policy that allows `users:ListUsers`, and none of Ada's roles has one. The error carries a stable code, for a program to read:

```sh
curl -s localhost:8080/api/v1/users -H "authorization: Bearer $TOKEN"
# HTTP 403, application/problem+json
# {"type":"about:blank","title":"Forbidden","status":403,"detail":"you may not perform users:ListUsers on urn:bento::users:user/*: no policy allows it","code":"authorization.denied"}
```

## 5. Become an admin

The first admin is made from the command line, by the user id that Ada reads with the access token. The role applies from Ada's next request, with the same access token:

```sh
curl -s localhost:8080/api/v1/users/me -H "authorization: Bearer $TOKEN"
# {"id":"01a23e7c-fcbf-77c7-b536-cd57d9f17e3f","email":"ada@example.com","name":"Ada Lovelace",...}
ADA_ID=<the id>
cargo run -p server -- grant-role "$ADA_ID" admin
# ada@example.com has the admin role, from their next request.
```

The command refuses an address: anyone can sign up with one before its owner does, so only the id that a person reads with their own token says which account is theirs. When the role is for someone else, take the id from them in person, or over a channel where you know that it is them.

Now `GET /api/v1/users` answers.

## 6. Write a policy

This one lets support staff cancel orders under $50, and attaching it to the `support` role puts it into effect:

```sh
curl -s -X PUT localhost:8080/api/v1/policies/CancelSmallOrders -H "authorization: Bearer $TOKEN" \
  -H 'content-type: application/json' -d '{
    "description": "Cancel orders under $50.",
    "document": {"Statement": {"Effect": "Allow", "Action": "orders:CancelOrder", "Resource": "urn:bento::orders:order/*",
                               "Condition": {"NumericLessThan": {"orders:TotalCents": 5000}}}}}'
curl -s -X PUT localhost:8080/api/v1/roles/support/policies/CancelSmallOrders -H "authorization: Bearer $TOKEN"
```

[What they may do](../architecture.md#what-they-may-do) lists the actions, the conditions and the policies that the modules come with.

## 7. Release a feature

Customers can place an order again, with the same total, but that is behind a feature flag, `orders:Reorder`, and every feature is off until an admin turns it on. While it is, the route does not exist:

```sh
curl -s -X POST "localhost:8080/api/v1/orders/$ORDER_ID/reorder" -H "authorization: Bearer $TOKEN"
# {"type":"about:blank","title":"Not Found","status":404,"detail":"this feature is not available","code":"feature.unavailable"}
curl -s -X PUT localhost:8080/api/v1/features/orders:Reorder -H "authorization: Bearer $TOKEN" \
  -H 'content-type: application/json' -d '{"everyone": true}'
curl -s -X POST "localhost:8080/api/v1/orders/$ORDER_ID/reorder" -H "authorization: Bearer $TOKEN"
# {"id":"…","customerId":"01a23e7c-fcbf-77c7-b536-cd57d9f17e3f","totalCents":4200,"status":"PLACED",...}
```

`{"percent": 10}` would have released it to a tenth of the users, always the same ones, and `{"users": ["<an id>"]}` to those you name ([feature flags](../architecture.md#feature-flags)).

## 8. See who changed what

What an admin changes is recorded, with who did it and when. The latest comes first:

```sh
curl -s 'localhost:8080/api/v1/audit/changes?limit=3' -H "authorization: Bearer $TOKEN"
# {"items":[{"id":"…","changedAt":"…","actorKind":"USER","actorId":"01a23e7c-fcbf-77c7-b536-cd57d9f17e3f","action":"features:UpdateFeature","resource":"urn:bento::features:feature/orders:Reorder",...},...]}
```

## 9. Ask over GraphQL

The same use cases answer at `/graphql`, under the same policies:

```sh
curl -s localhost:8080/graphql -H "authorization: Bearer $TOKEN" -H 'content-type: application/json' \
  -d '{"query": "{ me { email name } orders { nodes { totalCents status } } }"}'
# {"data":{"me":{"email":"ada@example.com","name":"Ada Lovelace"},"orders":{"nodes":[{"totalCents":4200,"status":"PLACED"},{"totalCents":4200,"status":"PLACED"}]}}}
```

Or open <http://localhost:8080/graphql> for GraphiQL, an editor that knows the schema, which the `.env` made from `.env.example` turns on. Its history keeps the headers of each operation it runs, a token among them, in the browser's local storage for that address. Add `{"Authorization": "Bearer <the accessToken>"}` under Headers, and try:

```graphql
mutation {
  placeOrder(input: { totalCents: 4200 }) {
    id
    status
  }
}
```

## Where to go next

- `cargo run -p server -- routes` lists every REST route and GraphQL field that is on, and `http://localhost:8080/api/openapi.json` describes the REST API.
- [The journeys](../../server/tests/journeys/) show more in the same way, such as resetting a password, uploading a file or letting a program in: each request, in order, with what it must answer. One command [runs them](../testing.md#journeys).
- [Add a module](add-a-module.md) of your own, with one command.
- [Commands](../commands.md) lists the rest of what you can run.
