# Ada signs up, confirms the address through the link in the email, comes
# back to sign in, and signs out.

# A new account is signed in at once, before its address is confirmed.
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
access_token: jsonpath "$.accessToken" redact
[Asserts]
jsonpath "$.tokenType" == "Bearer"
jsonpath "$.emailVerified" == false

GET {{host}}/api/v1/users/me
Authorization: Bearer {{access_token}}
HTTP 200
[Asserts]
jsonpath "$.id" == {{ada}}
jsonpath "$.email" == {{email}}
jsonpath "$.name" == "Ada Lovelace"

# Nobody else can take the address.
POST {{host}}/api/v1/auth/sign-up
{
  "email": "{{email}}",
  "name": "Not Ada",
  "password": "{{password}}"
}
HTTP 409
[Asserts]
jsonpath "$.code" == "users.email_taken"

# A job sends the email, a moment after the answer. Its link opens the web
# app, which posts the token.
GET {{inbox}}/api/v1/search
[Query]
query: to:"{{email}}" subject:"Confirm your email address"
[Options]
retry: 300
retry-interval: 200ms
HTTP 200
[Captures]
message: jsonpath "$.messages[0].ID"

GET {{inbox}}/api/v1/message/{{message}}
HTTP 200
[Captures]
link: jsonpath "$.Text" regex /verify-email#token=(\S+)/ redact

POST {{host}}/api/v1/auth/verify-email
{ "token": "{{link}}" }
HTTP 204

# Back another day: the address counts as confirmed.
POST {{host}}/api/v1/auth/sign-in
{
  "email": "{{email}}",
  "password": "{{password}}"
}
HTTP 200
[Captures]
refresh_token: jsonpath "$.refreshToken" redact
[Asserts]
jsonpath "$.userId" == {{ada}}
jsonpath "$.emailVerified" == true

# The access token lasts 15 minutes. The refresh token gets the next one,
# and a new refresh token with it.
POST {{host}}/api/v1/auth/refresh
{ "refreshToken": "{{refresh_token}}" }
HTTP 200
[Captures]
next_access_token: jsonpath "$.accessToken" redact
next_refresh_token: jsonpath "$.refreshToken" redact

GET {{host}}/api/v1/users/me
Authorization: Bearer {{next_access_token}}
HTTP 200

# Once Ada signs out, the session's access token stops at once, though it
# has not expired, and its refresh token gets no other.
POST {{host}}/api/v1/auth/sign-out
{ "refreshToken": "{{next_refresh_token}}" }
HTTP 204

GET {{host}}/api/v1/users/me
Authorization: Bearer {{next_access_token}}
HTTP 401
[Asserts]
header "WWW-Authenticate" contains "invalid_token"

POST {{host}}/api/v1/auth/refresh
{ "refreshToken": "{{next_refresh_token}}" }
HTTP 401
[Asserts]
jsonpath "$.code" == "identity.invalid_refresh_token"

# The first session, from the sign-up, goes on.
GET {{host}}/api/v1/users/me
Authorization: Bearer {{access_token}}
HTTP 200
