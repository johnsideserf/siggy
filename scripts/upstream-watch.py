#!/usr/bin/env python3
"""Report what presage and libsignal-service changed since siggy's pin (#644).

The native engine is pinned to John's forks of both: an upstream commit plus
siggy's own patches. This compares the pinned commits with upstream's main and
keeps the result in one issue. It never changes the pin: a bump needs a person.

    scripts/upstream-watch.py             print the report
    scripts/upstream-watch.py --publish   also create or update the issue

Needs `gh` with read access, and with `issues: write` for --publish.
"""

import json
import os
import re
import subprocess
import sys
import tomllib
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
REPO = os.environ.get("GITHUB_REPOSITORY", "johnsideserf/siggy")
TITLE = "Upstream watch: presage and libsignal-service"
LABEL = "phase: native-backend"
BOT = "app/github-actions"
# Cargo package name -> upstream repository
UPSTREAMS = {
    "presage": "whisperfish/presage",
    "libsignal-service": "whisperfish/libsignal-service-rs",
}
MAX_LINES = 100


def gh(*args, stdin=None):
    return subprocess.run(
        ["gh", *args], input=stdin, stdout=subprocess.PIPE, text=True, check=True
    ).stdout


def api(path):
    return json.loads(gh("api", path))


def sources(lock_text):
    """Package name -> git source, e.g. git+https://...?rev=abc#abc"""
    packages = tomllib.loads(lock_text)["package"]
    return {p["name"]: p["source"] for p in packages if "git+" in p.get("source", "")}


def libsignal_tag(git_sources):
    source = git_sources["libsignal-protocol"]
    tag = re.search(r"[?&]tag=([^&#]+)", source)
    return tag[1] if tag else source.rsplit("#", 1)[1][:9]


def compare(repo, base, head):
    """All commits in head that base lacks, with the changed files."""
    page, commits = 1, []
    while True:
        part = api(f"repos/{repo}/compare/{base}...{head}?per_page=100&page={page}")
        if page == 1:
            first = part
        commits += part["commits"]
        if not part["commits"] or len(commits) >= part["total_commits"]:
            return first, commits
        page += 1


def block(lines):
    """A code block, so that upstream text can't mention people, link issues or
    add markup here."""
    shown = [re.sub(r"[^ -~]|`", "?", line)[:160] for line in lines[:MAX_LINES]]
    if len(lines) > MAX_LINES:
        shown.append(f"... and {len(lines) - MAX_LINES} more")
    return "\n".join(["```text", *shown, "```"])


def subjects(commits):
    return [f"{c['sha'][:9]} {c['commit']['message'].splitlines()[0]}" for c in commits]


def report():
    """The issue text, the state it describes, and how many commits we lack."""
    ours = sources((ROOT / "Cargo.lock").read_text())
    state, sections, missing = [], [], 0
    for name, repo in UPSTREAMS.items():
        pin = ours[name].rsplit("#", 1)[1]
        head = api(f"repos/{repo}/commits/main")["sha"]
        upstream, new = compare(repo, pin, head)
        _, patches = compare(repo, head, pin)
        base = upstream["merge_base_commit"]["sha"]
        missing += len(new)
        state.append(f"{name}={pin}..{head}")
        text = [
            f"## {name}",
            f"Pinned to upstream `{base[:9]}` plus {len(patches)} of our own patches. "
            f"Upstream's main has **{len(new)} newer commits** "
            f"([compare](https://github.com/{repo}/compare/{base}...{head})).",
        ]
        if new:
            files = [f"{f['filename']} (+{f['additions']} -{f['deletions']})" for f in upstream["files"]]
            text += [
                block(subjects(new)),
                f"<details><summary>{len(files)} changed files</summary>\n\n{block(files)}\n\n</details>",
            ]
        if patches:
            text.append(
                "<details><summary>Our patches: check for each whether upstream has it now"
                f"</summary>\n\n{block(subjects(patches))}\n\n</details>"
            )
        sections.append("\n\n".join(text))
        if name == "presage":
            lock = gh(
                "api",
                "-H",
                "Accept: application/vnd.github.raw",
                f"repos/{repo}/contents/Cargo.lock?ref={head}",
            )
            theirs = libsignal_tag(sources(lock))
    tags = f"libsignal: we use `{libsignal_tag(ours)}`, presage's main uses `{theirs}`."
    marker = f"<!-- upstream-watch {' '.join(state)} -->"
    intro = (
        "What changed upstream since the commits that the native engine is pinned to. "
        "`scripts/upstream-watch.py` rewrites this text every week. It doesn't bump anything.\n\n"
        "The commit titles are other people's text."
    )
    return "\n\n".join([marker, intro, tags, *sections]) + "\n", marker, missing


def publish(body, marker, missing):
    found = json.loads(
        gh("issue", "list", "-R", REPO, "--state", "all", "--author", BOT, "--label", LABEL,
           "--limit", "100", "--json", "number,title,state,body")
    )  # fmt: skip
    issue = next((i for i in found if i["title"] == TITLE), None)
    if issue and marker in issue["body"]:
        return f"#{issue['number']} is up to date"
    is_open = issue is not None and issue["state"] == "OPEN"
    if not is_open:
        if not missing:
            return "nothing new upstream"
        return "created " + gh(
            "issue", "create", "-R", REPO, "--title", TITLE, "--label", LABEL, "--body-file", "-", stdin=body
        ).strip()
    number = str(issue["number"])
    gh("issue", "edit", number, "-R", REPO, "--body-file", "-", stdin=body)
    if not missing:
        gh("issue", "close", number, "-R", REPO, "--comment", "The pin has everything from upstream.")
        return f"closed #{number}"
    # An edit notifies nobody, a comment does.
    gh("issue", "comment", number, "-R", REPO, "--body",
       f"Updated: {missing} commits upstream that the pin doesn't have.")  # fmt: skip
    return f"updated #{number}"


def main():
    if sys.argv[1:] not in ([], ["--publish"]):
        sys.exit(__doc__)
    body, marker, missing = report()
    print(body)
    if sys.argv[1:]:
        print(publish(body, marker, missing), file=sys.stderr)


if __name__ == "__main__":
    main()
