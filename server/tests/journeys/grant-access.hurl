# An admin lets support staff cancel small orders, and nothing else, then
# takes that away again. Each change applies from the next request.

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
ada_token: jsonpath "$.accessToken" redact

POST {{host}}/api/v1/auth/sign-up
{
  "email": "sam-{{newUuid}}@example.com",
  "name": "Sam from support",
  "password": "{{password}}"
}
HTTP 201
[Captures]
sam: jsonpath "$.userId"
sam_token: jsonpath "$.accessToken" redact

POST {{host}}/api/v1/orders
Authorization: Bearer {{ada_token}}
{ "totalCents": 4200 }
HTTP 201
[Captures]
small_order: jsonpath "$.id"

POST {{host}}/api/v1/orders
Authorization: Bearer {{ada_token}}
{ "totalCents": 12900 }
HTTP 201
[Captures]
large_order: jsonpath "$.id"

# Out of the box, Ada's orders are Ada's alone.
POST {{host}}/api/v1/orders/{{small_order}}/cancel
Authorization: Bearer {{sam_token}}
HTTP 404

# A policy says what may be done, to what, and under which condition. Only
# an admin writes one.
PUT {{host}}/api/v1/policies/JourneyCancelSmallOrders
Authorization: Bearer {{sam_token}}
{ "document": { "Statement": [] } }
HTTP 403
[Asserts]
jsonpath "$.code" == "authorization.denied"

PUT {{host}}/api/v1/policies/JourneyCancelSmallOrders
Authorization: Bearer {{admin_token}}
{
  "description": "Cancel orders under $50.",
  "document": {
    "Statement": {
      "Effect": "Allow",
      "Action": ["orders:GetOrder", "orders:CancelOrder"],
      "Resource": "urn:bento::orders:order/*",
      "Condition": { "NumericLessThan": { "orders:TotalCents": 5000 } }
    }
  }
}
HTTP 200
[Asserts]
jsonpath "$.builtIn" == false

# A group holds the policy, for whoever is in it.
PUT {{host}}/api/v1/groups/journey_order_support
Authorization: Bearer {{admin_token}}
{ "description": "Support staff who may cancel small orders." }
HTTP 200

PUT {{host}}/api/v1/groups/journey_order_support/policies/JourneyCancelSmallOrders
Authorization: Bearer {{admin_token}}
HTTP 204

PUT {{host}}/api/v1/groups/journey_order_support/members/{{sam}}
Authorization: Bearer {{admin_token}}
HTTP 204

# Sam may cancel the small order now, and still not the large one.
POST {{host}}/api/v1/orders/{{small_order}}/cancel
Authorization: Bearer {{sam_token}}
HTTP 200
[Asserts]
jsonpath "$.status" == "CANCELLED"

POST {{host}}/api/v1/orders/{{large_order}}/cancel
Authorization: Bearer {{sam_token}}
HTTP 404

# Out of the group, Sam sees neither.
DELETE {{host}}/api/v1/groups/journey_order_support/members/{{sam}}
Authorization: Bearer {{admin_token}}
HTTP 204

GET {{host}}/api/v1/orders/{{small_order}}
Authorization: Bearer {{sam_token}}
HTTP 404

DELETE {{host}}/api/v1/groups/journey_order_support
Authorization: Bearer {{admin_token}}
HTTP 204

DELETE {{host}}/api/v1/policies/JourneyCancelSmallOrders
Authorization: Bearer {{admin_token}}
HTTP 204

# Who changed what is kept, the latest first.
GET {{host}}/api/v1/access/changes
Authorization: Bearer {{admin_token}}
[Query]
principal: {{sam}}
HTTP 200
[Asserts]
jsonpath "$.items" count == 2
jsonpath "$.items[0].action" == "access:RemoveGroupMember"
jsonpath "$.items[1].action" == "access:AddGroupMember"
jsonpath "$.items[1].resource" == "urn:bento::access:group/journey_order_support"
jsonpath "$.items[1].actorId" == {{admin}}
