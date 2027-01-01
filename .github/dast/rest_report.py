"""Says what Schemathesis found in the REST API, for dast.yml (ADR 0239).

    python3 rest_report.py <junit.xml> <requests.har> <openapi.json> <exit code>

The exit code is Schemathesis' own. It prints, in Markdown: each finding, with
the request to send again; and the operations that never answered with a
success, whose answers were compared with nothing but the document's errors.
It fails when more than a quarter of the operations are among those: the run's
admin has lost a right, or what rest.toml sends is out of date, and a run that
finds nothing would say little.
"""

import json
import re
import sys
from collections import defaultdict
from xml.etree import ElementTree

METHODS = ("get", "put", "post", "delete", "options", "head", "patch", "trace")
# What begins each finding, such as "- ST108 Response violates schema".
FINDING = re.compile(r"^- ST\d+ ", re.MULTILINE)


def failures(junit):
    """Each operation that failed, and the text with all that it failed by."""
    for case in ElementTree.parse(junit).getroot().iter("testcase"):
        for failure in (*case.iter("failure"), *case.iter("error")):
            yield case.attrib["name"], failure.text or failure.attrib.get("message", "")


def without_a_success(har, document):
    """Every operation of the document, and those that no request got a 2xx
    or a 3xx from."""
    with open(document, encoding="utf-8") as file:
        paths = json.load(file)["paths"]
    # `/users/me` before `/users/{id}`, which it matches too.
    routes = [
        (re.compile(re.sub(r"\\\{\w+\\\}", "[^/]+", re.escape(path))), path)
        for path in sorted(paths, key=lambda path: path.count("{"))
    ]
    statuses = defaultdict(set)
    with open(har, encoding="utf-8") as file:
        for entry in json.load(file)["log"]["entries"]:
            sent = "/" + entry["request"]["url"].split("/", 3)[3].split("?")[0]
            route = next((path for pattern, path in routes if pattern.fullmatch(sent)), None)
            statuses[entry["request"]["method"], route].add(entry["response"]["status"])
    operations = [
        (method.upper(), path) for path, item in paths.items() for method in item if method in METHODS
    ]
    return operations, [
        operation
        for operation in operations
        if not any(200 <= status < 400 for status in statuses[operation])
    ]


def main():
    junit, har, document, exit_code = sys.argv[1:]
    print("## Schemathesis on REST\n")
    failed = list(failures(junit))
    # An error, such as an answer that never came, has no number.
    print(f"Findings: **{sum(len(FINDING.findall(text)) or 1 for _, text in failed)}**.\n")
    if exit_code != "0" and not failed:
        print("The run failed for another reason, which its log gives: an entry of")
        print("`.github/dast/rest.toml` may match nothing in the document.\n")
    for operation, text in failed:
        # Indented, so that no answer quoted here is taken for Markdown.
        print(f"`{operation}`\n")
        print("\n".join("    " + line for line in text.splitlines()) + "\n")
    operations, refused = without_a_success(har, document)
    print(f"{len(operations) - len(refused)} of {len(operations)} operations answered with a success.")
    if refused:
        print("The others, of which the run compared the errors alone:\n")
        for method, path in refused:
            print(f"- `{method} {path}`")
    if len(refused) * 4 > len(operations):
        sys.exit("::error::More than a quarter of the REST operations never succeeded: see the summary")


main()
