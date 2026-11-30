#!/usr/bin/env python3
"""Answer an interactive command's prompts BY NAME instead of by position.

    answer-prompts.py <answers.json> -- <command> [args...]

Reads the command's output, matches each prompt against the `prompts` list in
the JSON by substring, and writes the matching `answer` to its stdin.

WHY THIS EXISTS, in one sentence: a pipe of answers encodes an ORDER, so
adding a question shifts every later answer into the wrong slot, silently,
until something downstream refuses — which is how the rc.10 cut died.

## The signal, and why it is not a timer

A prompt is a line that (a) has no newline yet and (b) matches an entry in the
map. That is a CONTENT signal, so the happy path never waits for anything: the
answer goes out the moment the prompt's last byte arrives.

The obvious implementation instead waits for the output to go quiet and calls
that a prompt. It is a race, it false-fires on any mid-line pause, and a race
in a RELEASE gate fails cuts at 2am for no reason. Worse, it is wrong even
when it works: `  NOTE: enumeration could not run…` contains ": " mid-line and
reads exactly like a prompt to a quiet-detector. (This driver made that
mistake first and the product told it so — the transcript is what corrected
the map.)

There IS one timeout, and it can only fire when the run is ALREADY STUCK: if
the command produces nothing for a long while and has not exited, it is
blocked on a question nobody answered. That is the unknown-prompt diagnosis,
and it costs time only on a failure.

## Failure is always loud and always named

- A prompt with no entry: exit 9, quoting the line verbatim.
- An entry no prompt ever used: exit 9, naming the entry. This matters as much
  as the first — a question REMOVED leaves a stale answer sitting here looking
  maintained, and the map slowly stops describing the interview it claims to.
"""

import json
import os
import selectors
import subprocess
import sys

STALE = 9  # "the answers are stale" — distinct from the command's own codes
# Only reachable when nothing is being answered; overridable so tests can
# exercise the stuck path quickly.
STUCK_AFTER_S = float(os.environ.get("ANSWER_PROMPTS_STUCK_S", "30"))


def die(*lines):
    print("answer-prompts: " + lines[0], file=sys.stderr)
    for line in lines[1:]:
        print("  " + line, file=sys.stderr)
    sys.exit(STALE)


def main(argv):
    if "--" not in argv:
        die("usage: answer-prompts.py <answers.json> -- <command> [args...]")
    split = argv.index("--")
    head, command = argv[:split], argv[split + 1 :]
    if len(head) != 1 or not command:
        die("usage: answer-prompts.py <answers.json> -- <command> [args...]")

    with open(head[0], encoding="utf-8") as fh:
        spec = json.load(fh)
    entries = spec["prompts"]
    if not entries:
        die("the answer map is empty — this would 'succeed' by answering nothing")
    used = [False] * len(entries)
    spec_name = os.path.basename(head[0])

    proc = subprocess.Popen(
        command,
        stdin=subprocess.PIPE,
        stdout=subprocess.PIPE,
        stderr=subprocess.STDOUT,
        bufsize=0,
    )
    transcript = bytearray()
    line = bytearray()  # bytes since the last newline
    sel = selectors.DefaultSelector()
    sel.register(proc.stdout, selectors.EVENT_READ)

    def bail(*lines):
        proc.kill()
        sys.stderr.write(transcript.decode("utf-8", "replace") + "\n")
        die(*lines)

    while sel.get_map():
        if not sel.select(timeout=STUCK_AFTER_S):
            bail(
                "THIS COMMAND IS WAITING ON A QUESTION THE ANSWER MAP DOES NOT KNOW.",
                "waiting at: " + line.decode("utf-8", "replace").strip(),
                "",
                f"Nothing was printed for {STUCK_AFTER_S}s and the command has not exited,",
                "so it is blocked on a prompt no entry matched. The map is STALE — a",
                f"question was added or reworded. Add an entry to {spec_name}",
                "with a `match` and a `why`.",
                "Do NOT change the product to match this file.",
            )
        chunk = os.read(proc.stdout.fileno(), 4096)
        if not chunk:
            sel.unregister(proc.stdout)
            break
        transcript += chunk
        for byte in chunk:
            if byte == 0x0A:
                line.clear()
                continue
            line.append(byte)
            # The signal: an unterminated line that a known prompt matches. Both
            # halves are needed: `match` alone would fire on the menu line before
            # the prompt, and ending with ": " alone fires mid-line on `  NOTE: …`.
            if not line.endswith(b": "):
                continue
            text = line.decode("utf-8", "replace")
            hit = next((i for i, e in enumerate(entries) if e["match"] in text), None)
            if hit is None:
                continue  # not a prompt we know; the stuck-timeout decides
            used[hit] = True
            proc.stdin.write((entries[hit]["answer"] + "\n").encode())
            proc.stdin.flush()
            line.clear()

    proc.stdin.close()
    code = proc.wait()
    sys.stdout.write(transcript.decode("utf-8", "replace"))
    sys.stdout.flush()

    unused = [entries[i]["match"] for i, u in enumerate(used) if not u]
    if unused:
        die(
            "THE COMMAND NEVER ASKED FOR SOME ANSWERS IN THE MAP.",
            "unused: " + ", ".join(repr(u) for u in unused),
            "",
            "Either a question was removed or reworded, or the walk stopped early.",
            f"The transcript is on stdout; fix {spec_name}, or fix what ended the walk.",
        )
    return code


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
