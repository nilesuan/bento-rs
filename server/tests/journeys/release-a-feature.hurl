# An admin releases a feature to one person, then switches it off again.
# Until it is on for somebody, it does not exist for them.

POST {{host}}/api/v1/auth/sign-in
{
  "email": "{{admin_email}}",
  "password": "{{admin_password}}"
}
HTTP 200
[Captures]
admin: jsonpath "$.userId"
admin_token: jsonpath "$.accessToken" redact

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

POST {{host}}/api/v1/orders
Authorization: Bearer {{ada_token}}
{ "totalCents": 4200 }
HTTP 201
[Captures]
ada_order: jsonpath "$.id"

POST {{host}}/api/v1/orders
Authorization: Bearer {{grace_token}}
{ "totalCents": 1550 }
HTTP 201
[Captures]
grace_order: jsonpath "$.id"

POST {{host}}/api/v1/orders/{{ada_order}}/reorder
Authorization: Bearer {{ada_token}}
HTTP 404
[Asserts]
jsonpath "$.code" == "feature.unavailable"

# On, for Ada alone.
PUT {{host}}/api/v1/features/orders:Reorder
Authorization: Bearer {{admin_token}}
{ "users": ["{{ada}}"] }
HTTP 200
[Asserts]
jsonpath "$.rollout.everyone" == false
jsonpath "$.rollout.users[0]" == {{ada}}
jsonpath "$.updatedBy" == {{admin}}

GET {{host}}/api/v1/features/enabled
Authorization: Bearer {{ada_token}}
HTTP 200
[Asserts]
jsonpath "$" contains "orders:Reorder"

POST {{host}}/api/v1/orders/{{ada_order}}/reorder
Authorization: Bearer {{ada_token}}
HTTP 201
[Asserts]
jsonpath "$.id" != {{ada_order}}
jsonpath "$.totalCents" == 4200
jsonpath "$.status" == "PLACED"

# Grace still has no such thing.
POST {{host}}/api/v1/orders/{{grace_order}}/reorder
Authorization: Bearer {{grace_token}}
HTTP 404
[Asserts]
jsonpath "$.code" == "feature.unavailable"

# Off again, for everybody, without a deploy.
PUT {{host}}/api/v1/features/orders:Reorder
Authorization: Bearer {{admin_token}}
{}
HTTP 200

POST {{host}}/api/v1/orders/{{ada_order}}/reorder
Authorization: Bearer {{ada_token}}
HTTP 404
