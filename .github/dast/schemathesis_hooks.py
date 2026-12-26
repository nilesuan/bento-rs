"""Schemathesis' additions for the DAST workflow (ADR 0065).

Loaded through SCHEMATHESIS_HOOKS, they add:

- `server_failure`, the one check the workflow runs: a 5xx, or a GraphQL
  error that the server marks as its own failure (`SERVERS`). Schemathesis'
  own `not_a_server_error` counts as the server's every error that names a
  field: a missing record (NOT_FOUND), a refused attempt
  (TOO_MANY_REQUESTS), or an argument that async-graphql refuses. Those are
  answers, not failures.
- values for the schema's JSON scalar, the policy document of `putPolicy`,
  which Schemathesis cannot make by itself.
"""

import graphql
import schemathesis
from hypothesis import strategies as st
from schemathesis.graphql import nodes

# The codes of what the server failed at, as `is_the_servers` has them in
# framework/src/graphql_telemetry.rs.
SERVERS = {"INTERNAL_SERVER_ERROR", "SERVICE_UNAVAILABLE"}


@schemathesis.check
def server_failure(ctx, response, case):
    """A 5xx, or a GraphQL error that the server marks as its own failure."""
    if response.status_code >= 500:
        raise AssertionError(f"The server answered {response.status_code}")
    try:
        payload = response.json()
    except ValueError:
        return
    errors = payload.get("errors") if isinstance(payload, dict) else None
    for error in errors if isinstance(errors, list) else []:
        extensions = error.get("extensions") if isinstance(error, dict) else None
        if not isinstance(extensions, dict):
            continue
        # A mutation that ran, but whose answer is left out, says why in `cause`.
        if extensions.get("code") in SERVERS or extensions.get("cause") == "request.at_capacity":
            raise AssertionError(f"The server failed: {error.get('message')}")


def _object(fields):
    return nodes.Object(
        [
            graphql.ObjectFieldNode(name=graphql.NameNode(value=name), value=value)
            for name, value in fields.items()
        ]
    )


# Any JSON value, written as GraphQL literals. The policy grammar's keys are
# among the names, so that some documents reach the policy's own checks.
_names = st.sampled_from(["Statement", "Effect", "Action", "Resource", "Condition"]) | st.from_regex(
    r"[_A-Za-z][_0-9A-Za-z]{0,15}", fullmatch=True
)
_scalars = (
    st.just(nodes.Null)
    | st.booleans().map(nodes.Boolean)
    | st.integers(-(2**31), 2**31 - 1).map(nodes.Int)
    | st.floats(allow_nan=False, allow_infinity=False).map(nodes.Float)
    | st.text().map(nodes.String)
)
schemathesis.graphql.scalar(
    "JSON",
    st.recursive(
        _scalars,
        lambda values: st.lists(values, max_size=4).map(nodes.List)
        | st.dictionaries(_names, values, max_size=4).map(_object),
        max_leaves=12,
    ),
)
