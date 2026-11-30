# Browser choice and private recovery

Ask one question: **Use the browser wizard or continue in chat?** Add a brief
warning: on a remote host or VM, the browser link may be unreachable from the
user's device; they can switch to chat and keep their setup progress.

Do not require proof of locality, a forwarding declaration or a VM eligibility
questionnaire before recording the choice or serving the owner page. A VM,
agent desktop or streamed screen alone proves neither user access nor its
absence. The user may control and view that VM's browser directly.

The read-write MCP process serves the authenticated **loopback** owner page.
Reuse it. CLI-only users may run `orbit-mcp owner-serve` in their own foreground
terminal, which holds the process lock. They obtain the authenticated link with
`orbit-mcp owner-url --wait` and open it privately. Keep bearer links out of chat,
agent output and captured logs. An existing private forward is another possible
access path; choosing browser creates no tunnel, public listener or wallet
connection. If the page is unreachable, offer chat without discarding recorded
network, Safe, package choices or setup receipts.

`ORBIT_ONBOARDING_CAPABILITIES` and recorded browser information are
reachability hints, not Orbit eligibility gates. An unavailable or unknown hint
must not prohibit browser choice or owner serving. This does not override an
actual platform permission denial, process lock, missing token or bind failure.
Report the concrete failure and the user-controlled alternative. Do not bypass
sandbox policy or expose the owner service publicly. Read-only builds still
cannot serve the signing UI.

## Save recovery privately

The user can save recovery through the authenticated owner backup page, or run
this command in a private terminal they control, including a VM terminal:

```sh
orbit-mcp recovery-export --output /private/path/recovery.json
```

The combined file includes encrypted operator and guardian keystores, their
paired passphrases and an acknowledgement code. **Anyone with this file can
access the keys.** The combined file is not itself encrypted. The user may
privately copy it into their password manager or retrieve it through a private
file download. No special download capability declaration or public-key
ceremony is required. Optional `--recipient age1…` encrypts the whole file for
a public recipient supplied by the user; do not create their private identity.

The agent must not read the recovery file, passphrase files or a terminal/screen
showing them. Never put those contents in agent/tool transcripts, logs, chat or
public links. The CLI emits only file metadata; the user handles the contents
privately. If they cannot privately view or retrieve the file, keep recovery
pending and offer another private route. A path alone is not delivery.

After actual retrieval and secure storage, the user tells you only the short
confirmation code written in the file (for example `ABCD-EFGH`; the file
carries it as `confirmation_code`). Ask for "the confirmation code in your
backup file", never an "acknowledgement code". A backup saved from the owner
page is confirmed on the page instead. Call `acknowledge_recovery_backup` with
that code (its argument is `acknowledgement_code`) and `saved_by_user=true`
only after their confirmation. Export success is not a
saved acknowledgement. The acknowledgement is bound to the exported keys and
is user attestation; Orbit cannot inspect their password manager or storage.
Never fabricate it. Tests use disposable keys only.


## HTTP chat action discovery

For HTTP-hosted chat, discover each action's current description and `inputSchema` with authenticated `GET /api/console/{action}` before sending its JSON arguments to `POST /api/console/{action}` with `Content-Type: application/json` (a form-encoded body, such as plain `curl -d`, is refused). Unknown actions list the supported names. Keep the owner bearer private. Schema discovery does not execute the action. Use `health_check` and `acknowledge_recovery_backup` through the same routes; backup acknowledgement requires the user's file-bound acknowledgement_code and saved_by_user confirmation, never a browser download_id or delivery_revision substituted for that code.

The HTTP `create_operator_keystore` action is for the private user interface: its response contains the backup and paired passphrases. Do not call it through agent tools or log its response. Chat key creation uses the native MCP or CLI tool, which returns a pointer; an HTTP-only host must let the user create keys privately in the owner page. Never display or inspect the backup contents.
