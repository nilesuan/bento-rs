# Ada uploads a file, downloads the same bytes again, and deletes it. Grace
# cannot read it.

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

# The body is the content itself, and its name goes in the address.
POST {{host}}/api/v1/files
Authorization: Bearer {{ada_token}}
Content-Type: text/plain
[Query]
name: résumé.txt
`Ada Lovelace, 1815: écrivit le premier programme.`
HTTP 201
[Captures]
file: jsonpath "$.id"
[Asserts]
jsonpath "$.ownerId" == {{ada}}
jsonpath "$.name" == "résumé.txt"
jsonpath "$.contentType" == "text/plain"
jsonpath "$.sizeBytes" == 50

GET {{host}}/api/v1/files
Authorization: Bearer {{ada_token}}
HTTP 200
[Asserts]
jsonpath "$.items" count == 1
jsonpath "$.items[0].id" == {{file}}

# A browser saves it, and runs nothing that it holds.
GET {{host}}/api/v1/files/{{file}}/content
Authorization: Bearer {{ada_token}}
HTTP 200
Content-Type: text/plain
X-Content-Type-Options: nosniff
[Asserts]
header "Content-Disposition" startsWith "attachment"
header "Content-Disposition" contains "filename*=UTF-8''r%C3%A9sum%C3%A9.txt"
`Ada Lovelace, 1815: écrivit le premier programme.`

GET {{host}}/api/v1/files/{{file}}
Authorization: Bearer {{grace_token}}
HTTP 404
[Asserts]
jsonpath "$.code" == "files.not_found"

GET {{host}}/api/v1/files/{{file}}/content
Authorization: Bearer {{grace_token}}
HTTP 404

DELETE {{host}}/api/v1/files/{{file}}
Authorization: Bearer {{ada_token}}
HTTP 204

GET {{host}}/api/v1/files/{{file}}/content
Authorization: Bearer {{ada_token}}
HTTP 404
