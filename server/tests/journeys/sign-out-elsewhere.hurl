# Ada is signed in on a phone and on a laptop, and ends the session on the
# phone from the laptop: first by signing it out, then by a new password.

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
phone: jsonpath "$.accessToken" redact
phone_refresh: jsonpath "$.refreshToken" redact

POST {{host}}/api/v1/auth/sign-in
{
  "email": "{{email}}",
  "password": "{{password}}"
}
HTTP 200
[Captures]
laptop: jsonpath "$.accessToken" redact
laptop_refresh: jsonpath "$.refreshToken" redact

# The refresh token says which session is to stay.
POST {{host}}/api/v1/auth/sign-out-others
{ "refreshToken": "{{laptop_refresh}}" }
HTTP 204

GET {{host}}/api/v1/users/me
Authorization: Bearer {{phone}}
HTTP 401

POST {{host}}/api/v1/auth/refresh
{ "refreshToken": "{{phone_refresh}}" }
HTTP 401

GET {{host}}/api/v1/users/me
Authorization: Bearer {{laptop}}
HTTP 200

# The phone signs in again. A new password, set on the laptop, ends every
# session but the one that the answer begins.
POST {{host}}/api/v1/auth/sign-in
{
  "email": "{{email}}",
  "password": "{{password}}"
}
HTTP 200
[Captures]
phone: jsonpath "$.accessToken" redact

POST {{host}}/api/v1/auth/change-password
Authorization: Bearer {{laptop}}
{
  "currentPassword": "not {{password}}",
  "newPassword": "{{new_password}}"
}
HTTP 422
[Asserts]
jsonpath "$.code" == "identity.wrong_password"

POST {{host}}/api/v1/auth/change-password
Authorization: Bearer {{laptop}}
{
  "currentPassword": "{{password}}",
  "newPassword": "{{new_password}}"
}
HTTP 200
[Captures]
new_laptop: jsonpath "$.accessToken" redact

GET {{host}}/api/v1/users/me
Authorization: Bearer {{phone}}
HTTP 401

GET {{host}}/api/v1/users/me
Authorization: Bearer {{laptop}}
HTTP 401

GET {{host}}/api/v1/users/me
Authorization: Bearer {{new_laptop}}
HTTP 200
