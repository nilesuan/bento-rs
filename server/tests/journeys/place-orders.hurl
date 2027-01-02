# Ada places orders, pages through them, and cancels one. Grace sees none of
# them.

POST {{host}}/api/v1/auth/sign-up
[Options]
variable: password={{newUuid}}
{
  "email": "ada-{{newUuid}}@example.com",
  "name": "Ada Lovelace",
  "password": "{{password}}"
}
HTTP 201
[Captures]
ada: jsonpath "$.userId"
ada_token: jsonpath "$.accessToken" redact

POST {{host}}/api/v1/auth/sign-up
{
  "email": "grace-{{newUuid}}@example.com",
  "name": "Grace Hopper",
  "password": "{{password}}"
}
HTTP 201
[Captures]
grace_token: jsonpath "$.accessToken" redact

# An order belongs to whoever places it, so there is no customer to name.
POST {{host}}/api/v1/orders
Authorization: Bearer {{ada_token}}
{ "totalCents": 4200 }
HTTP 201
[Captures]
order: jsonpath "$.id"
[Asserts]
jsonpath "$.customerId" == {{ada}}
jsonpath "$.totalCents" == 4200
jsonpath "$.status" == "PLACED"

POST {{host}}/api/v1/orders
Authorization: Bearer {{ada_token}}
{ "totalCents": 1550 }
HTTP 201

POST {{host}}/api/v1/orders
Authorization: Bearer {{ada_token}}
{ "totalCents": 12900 }
HTTP 201

# A total that breaks the rules is refused with a code, for a program to
# read, and so is a body that is no order at all.
POST {{host}}/api/v1/orders
Authorization: Bearer {{ada_token}}
{ "totalCents": 0 }
HTTP 422
Content-Type: application/problem+json
[Asserts]
jsonpath "$.code" == "orders.invalid_total"

POST {{host}}/api/v1/orders
Authorization: Bearer {{ada_token}}
{ "totalCents": "a lot" }
HTTP 422
[Asserts]
jsonpath "$.code" == "request.invalid_body"

# The newest comes first, two a page, and the cursor gets the next page.
GET {{host}}/api/v1/orders
Authorization: Bearer {{ada_token}}
[Query]
limit: 2
HTTP 200
[Captures]
next: jsonpath "$.nextCursor"
[Asserts]
jsonpath "$.items" count == 2
jsonpath "$.items[0].totalCents" == 12900
jsonpath "$.items[1].totalCents" == 1550

GET {{host}}/api/v1/orders
Authorization: Bearer {{ada_token}}
[Query]
limit: 2
after: {{next}}
HTTP 200
[Asserts]
jsonpath "$.items" count == 1
jsonpath "$.items[0].id" == {{order}}
jsonpath "$.nextCursor" == null

# To anybody else, the order does not exist.
GET {{host}}/api/v1/orders/{{order}}
Authorization: Bearer {{grace_token}}
HTTP 404
[Asserts]
jsonpath "$.code" == "orders.not_found"

POST {{host}}/api/v1/orders/{{order}}/cancel
Authorization: Bearer {{grace_token}}
HTTP 404

GET {{host}}/api/v1/orders
Authorization: Bearer {{grace_token}}
HTTP 200
[Asserts]
jsonpath "$.items" isEmpty

# Ada cancels it, once.
POST {{host}}/api/v1/orders/{{order}}/cancel
Authorization: Bearer {{ada_token}}
HTTP 200
[Asserts]
jsonpath "$.status" == "CANCELLED"
jsonpath "$.cancelledAt" isIsoDate

POST {{host}}/api/v1/orders/{{order}}/cancel
Authorization: Bearer {{ada_token}}
HTTP 409
[Asserts]
jsonpath "$.code" == "orders.already_cancelled"

GET {{host}}/api/v1/orders/{{order}}
Authorization: Bearer {{ada_token}}
HTTP 200
[Asserts]
jsonpath "$.status" == "CANCELLED"

# Without a token, nobody gets that far.
GET {{host}}/api/v1/orders
HTTP 401
WWW-Authenticate: Bearer
[Asserts]
jsonpath "$.code" == "authentication.required"
