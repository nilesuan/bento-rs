# An admin gives a program an account of its own. The program gets a token
# for its client secret, as OAuth has it, and does what its role allows,
# until the secret is revoked.

POST {{host}}/api/v1/auth/sign-in
{
  "email": "{{admin_email}}",
  "password": "{{admin_password}}"
}
HTTP 200
[Captures]
admin_token: jsonpath "$.accessToken" redact

POST {{host}}/api/v1/service-accounts
Authorization: Bearer {{admin_token}}
{
  "name": "journey-{{newUuid}}",
  "description": "Reports on orders."
}
HTTP 201
[Captures]
program: jsonpath "$.id"

# The one time that anybody sees the secret.
POST {{host}}/api/v1/service-accounts/{{program}}/secrets
Authorization: Bearer {{admin_token}}
{ "expiresInDays": 1 }
HTTP 201
[Captures]
secret: jsonpath "$.id"
client_id: jsonpath "$.clientId"
client_secret: jsonpath "$.clientSecret" redact

POST {{host}}/api/v1/auth/token
[BasicAuth]
{{client_id}}: {{client_secret}}
[Form]
grant_type: client_credentials
HTTP 200
Cache-Control: no-store
[Captures]
program_token: jsonpath "$.access_token" redact
[Asserts]
jsonpath "$.token_type" == "Bearer"

# It may do nothing yet.
GET {{host}}/api/v1/users
Authorization: Bearer {{program_token}}
HTTP 403

# Support staff may read users and orders. The role applies at once, to the
# token that the program has.
PUT {{host}}/api/v1/service-accounts/{{program}}/roles/support
Authorization: Bearer {{admin_token}}
HTTP 204

GET {{host}}/api/v1/users
Authorization: Bearer {{program_token}}
[Query]
limit: 1
HTTP 200
[Asserts]
jsonpath "$.items" count == 1

# An order belongs to a person, so a program places none.
POST {{host}}/api/v1/orders
Authorization: Bearer {{program_token}}
{ "totalCents": 4200 }
HTTP 403

# Revoked, the secret gets no token, and those that it got stop at once.
DELETE {{host}}/api/v1/service-accounts/{{program}}/secrets/{{secret}}
Authorization: Bearer {{admin_token}}
HTTP 204

GET {{host}}/api/v1/users
Authorization: Bearer {{program_token}}
HTTP 401

POST {{host}}/api/v1/auth/token
[BasicAuth]
{{client_id}}: {{client_secret}}
[Form]
grant_type: client_credentials
HTTP 401
[Asserts]
jsonpath "$.error" == "invalid_client"

DELETE {{host}}/api/v1/service-accounts/{{program}}
Authorization: Bearer {{admin_token}}
HTTP 204

GET {{host}}/api/v1/service-accounts/{{program}}
Authorization: Bearer {{admin_token}}
HTTP 404
