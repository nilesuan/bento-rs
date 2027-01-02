# Ada does over GraphQL what others do over REST: both reach the same use
# cases, under the same policies.

POST {{host}}/graphql
[Options]
variable: email=ada-{{newUuid}}@example.com
variable: password={{newUuid}}
```graphql
mutation SignUp(
  $email: String!
  $password: String!
) {
  signUp(input: { email: $email, name: "Ada Lovelace", password: $password }) {
    accessToken
    refreshToken
    userId
  }
}
variables {
  "email": "{{email}}",
  "password": "{{password}}"
}
```
HTTP 200
[Captures]
ada: jsonpath "$.data.signUp.userId"
token: jsonpath "$.data.signUp.accessToken" redact
refresh_token: jsonpath "$.data.signUp.refreshToken" redact

POST {{host}}/graphql
Authorization: Bearer {{token}}
```graphql
mutation {
  placeOrder(input: { totalCents: 4200 }) {
    id
    status
  }
}
```
HTTP 200
[Captures]
order: jsonpath "$.data.placeOrder.id"
[Asserts]
jsonpath "$.data.placeOrder.status" == "PLACED"

# A file goes up over REST alone: a GraphQL request is JSON.
POST {{host}}/api/v1/files
Authorization: Bearer {{token}}
Content-Type: text/plain
[Query]
name: notes.txt
`Hello, Ada`
HTTP 201
[Captures]
file: jsonpath "$.id"

# One request for all that a page shows.
POST {{host}}/graphql
Authorization: Bearer {{token}}
```graphql
{
  me {
    id
    email
  }
  orders(first: 10) {
    nodes {
      id
      totalCents
    }
    pageInfo {
      hasNextPage
    }
  }
  files {
    nodes {
      id
      name
      sizeBytes
    }
  }
}
```
HTTP 200
[Asserts]
jsonpath "$.errors" not exists
jsonpath "$.data.me.id" == {{ada}}
jsonpath "$.data.me.email" == {{email}}
jsonpath "$.data.orders.nodes" count == 1
jsonpath "$.data.orders.nodes[0].id" == {{order}}
jsonpath "$.data.orders.nodes[0].totalCents" == 4200
jsonpath "$.data.orders.pageInfo.hasNextPage" == false
jsonpath "$.data.files.nodes[0].id" == {{file}}
jsonpath "$.data.files.nodes[0].name" == "notes.txt"

# What GraphQL changes, REST shows.
POST {{host}}/graphql
Authorization: Bearer {{token}}
```graphql
mutation CancelAndDelete($order: UUID!, $file: UUID!) {
  cancelOrder(id: $order) {
    status
  }
  deleteFile(id: $file)
}
variables {
  "order": "{{order}}",
  "file": "{{file}}"
}
```
HTTP 200
[Asserts]
jsonpath "$.data.cancelOrder.status" == "CANCELLED"
jsonpath "$.data.deleteFile" == true

GET {{host}}/api/v1/orders/{{order}}
Authorization: Bearer {{token}}
HTTP 200
[Asserts]
jsonpath "$.status" == "CANCELLED"

GET {{host}}/api/v1/files/{{file}}
Authorization: Bearer {{token}}
HTTP 404

# A refusal says why twice: a code that GraphQL clients know, and the one
# that REST gives.
POST {{host}}/graphql
Authorization: Bearer {{token}}
```graphql
{
  users {
    nodes {
      email
    }
  }
}
```
HTTP 200
[Asserts]
jsonpath "$.data" == null
jsonpath "$.errors[0].path[0]" == "users"
jsonpath "$.errors[0].extensions.code" == "FORBIDDEN"
jsonpath "$.errors[0].extensions.reason" == "authorization.denied"

POST {{host}}/graphql
Authorization: Bearer {{token}}
```graphql
mutation {
  placeOrder(input: { totalCents: 0 }) {
    id
  }
}
```
HTTP 200
[Asserts]
jsonpath "$.errors[0].extensions.code" == "BAD_USER_INPUT"
jsonpath "$.errors[0].extensions.reason" == "orders.invalid_total"

POST {{host}}/graphql
Authorization: Bearer {{token}}
```graphql
mutation SignOut($refreshToken: String!) {
  signOut(refreshToken: $refreshToken)
}
variables {
  "refreshToken": "{{refresh_token}}"
}
```
HTTP 200
[Asserts]
jsonpath "$.data.signOut" == true

POST {{host}}/graphql
Authorization: Bearer {{token}}
```graphql
{
  orders {
    nodes {
      id
    }
  }
}
```
HTTP 200
[Asserts]
jsonpath "$.errors[0].extensions.code" == "UNAUTHENTICATED"
