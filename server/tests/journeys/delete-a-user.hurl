# Ada asks to be forgotten. An admin deletes the account, which signs Ada
# out at once, and a job then erases what every module kept.

POST {{host}}/api/v1/auth/sign-in
{
  "email": "{{admin_email}}",
  "password": "{{admin_password}}"
}
HTTP 200
[Captures]
admin_token: jsonpath "$.accessToken" redact

POST {{host}}/api/v1/auth/sign-up
[Options]
variable: email=ada-{{newUuid}}@example.com
variable: password={{newUuid}}
{
  "email": "{{email}}",
  "name": "Ada Lovelace",
  "password": "{{password}}"
}
HTTP 201
[Captures]
ada: jsonpath "$.userId"
ada_token: jsonpath "$.accessToken" redact
refresh_token: jsonpath "$.refreshToken" redact

POST {{host}}/api/v1/orders
Authorization: Bearer {{ada_token}}
{ "totalCents": 4200 }
HTTP 201
[Captures]
order: jsonpath "$.id"

POST {{host}}/api/v1/files
Authorization: Bearer {{ada_token}}
Content-Type: text/plain
[Query]
name: diary.txt
`Dear diary`
HTTP 201
[Captures]
file: jsonpath "$.id"

GET {{host}}/api/v1/files/{{file}}
Authorization: Bearer {{admin_token}}
HTTP 200

DELETE {{host}}/api/v1/users/{{ada}}
Authorization: Bearer {{admin_token}}
HTTP 204

# Every way in is shut by the time of the answer.
GET {{host}}/api/v1/users/me
Authorization: Bearer {{ada_token}}
HTTP 401

POST {{host}}/api/v1/auth/refresh
{ "refreshToken": "{{refresh_token}}" }
HTTP 401

POST {{host}}/api/v1/auth/sign-in
{
  "email": "{{email}}",
  "password": "{{password}}"
}
HTTP 401
[Asserts]
jsonpath "$.code" == "identity.invalid_credentials"

GET {{host}}/api/v1/users/{{ada}}
Authorization: Bearer {{admin_token}}
HTTP 404

# The orders and the files go a moment later.
GET {{host}}/api/v1/orders/{{order}}
Authorization: Bearer {{admin_token}}
[Options]
retry: 300
retry-interval: 200ms
HTTP 404

GET {{host}}/api/v1/files/{{file}}
Authorization: Bearer {{admin_token}}
[Options]
retry: 300
retry-interval: 200ms
HTTP 404

# The address is free again.
POST {{host}}/api/v1/auth/sign-up
{
  "email": "{{email}}",
  "name": "Ada Lovelace",
  "password": "{{password}}"
}
HTTP 201
[Asserts]
jsonpath "$.userId" != {{ada}}
