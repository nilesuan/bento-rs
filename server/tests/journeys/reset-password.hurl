# Ada forgets the password, and sets a new one through the link that the
# server emails.

POST {{host}}/api/v1/auth/sign-up
[Options]
variable: email=ada-{{newUuid}}@example.com
variable: password={{newUuid}}
variable: new_password={{newUuid}}
{
  "email": "{{email}}",
  "name": "Ada Lovelace",
  "password": "{{password}}"
}
HTTP 201
[Captures]
access_token: jsonpath "$.accessToken" redact
refresh_token: jsonpath "$.refreshToken" redact

POST {{host}}/api/v1/auth/request-password-reset
{ "email": "{{email}}" }
HTTP 202

# The answer is the same for an address without an account, so that it tells
# nobody who has one.
POST {{host}}/api/v1/auth/request-password-reset
{ "email": "nobody-{{newUuid}}@example.com" }
HTTP 202

GET {{inbox}}/api/v1/search
[Query]
query: to:"{{email}}" subject:"Reset your password"
[Options]
retry: 300
retry-interval: 200ms
HTTP 200
[Captures]
message: jsonpath "$.messages[0].ID"

GET {{inbox}}/api/v1/message/{{message}}
HTTP 200
[Captures]
link: jsonpath "$.Text" regex /reset-password#token=(\S+)/ redact

POST {{host}}/api/v1/auth/reset-password
{
  "token": "{{link}}",
  "password": "{{new_password}}"
}
HTTP 204

# Whoever was signed in with the old password is signed out at once.
GET {{host}}/api/v1/users/me
Authorization: Bearer {{access_token}}
HTTP 401

POST {{host}}/api/v1/auth/refresh
{ "refreshToken": "{{refresh_token}}" }
HTTP 401

# The old password no longer works, and the new one does.
POST {{host}}/api/v1/auth/sign-in
{
  "email": "{{email}}",
  "password": "{{password}}"
}
HTTP 401
[Asserts]
jsonpath "$.code" == "identity.invalid_credentials"

POST {{host}}/api/v1/auth/sign-in
{
  "email": "{{email}}",
  "password": "{{new_password}}"
}
HTTP 200
[Asserts]
# Only the owner of the address could open the link.
jsonpath "$.emailVerified" == true

# The link works once.
POST {{host}}/api/v1/auth/reset-password
{
  "token": "{{link}}",
  "password": "{{password}}"
}
HTTP 422
[Asserts]
jsonpath "$.code" == "identity.invalid_link"
