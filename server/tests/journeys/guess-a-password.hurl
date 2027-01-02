# Mallory tries one password after another on Ada's account.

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
access_token: jsonpath "$.accessToken" redact

POST {{host}}/api/v1/auth/sign-in
[Options]
repeat: 10
{
  "email": "{{email}}",
  "password": "{{newUuid}}"
}
HTTP 401
[Asserts]
jsonpath "$.code" == "identity.invalid_credentials"

# After ten, the server checks no more, not even the right password.
POST {{host}}/api/v1/auth/sign-in
{
  "email": "{{email}}",
  "password": "{{password}}"
}
HTTP 429
[Asserts]
jsonpath "$.code" == "identity.too_many_attempts"
header "Retry-After" toInt > 0

# Ada, who is signed in already, notices nothing.
GET {{host}}/api/v1/users/me
Authorization: Bearer {{access_token}}
HTTP 200
