# buffer-cli (`bfr`)

Buffer's public API from the command line: the channels, media uploads, and
posts that Buffer publishes on its own, TikTok included. JSON on every
command, for scripts and schedulers.

Unofficial; not affiliated with or endorsed by Buffer.

The binary is `bfr`, so it does not clash with Buffer's own CLI (`buffer`,
from npm `@bufferapp/cli`). Unlike that one, `bfr` keeps the API key in an
encrypted vault whose key is in the macOS Keychain, never in a plain file.

## Install

```sh
bfr self-update                   # once installed
make install                      # from a checkout: cargo install, signed
```

Release builds for macOS (Apple Silicon and Intel) and Linux are on the
releases page.

## Sign in

Create an API key at https://publish.buffer.com/settings/api with the
scopes `account:read`, `posts:read`, `posts:write`, `assets:read` and
`assets:write`, then:

```sh
pbpaste | bfr auth login --stdin   # checks the key with Buffer, then stores it
bfr auth status                    # reads no keychain item
bfr auth key                       # the first call after an install, at the screen
```

The key is never taken on the command line. `BFR_API_KEY` overrides the
stored key for one run. When the key reaches one organization, login
remembers it; otherwise `bfr config set organization <ID>` or `--org`.

## Post a video

```sh
bfr channels list
bfr posts create --channel tiktok --video clip.mp4 --caption-file caption.txt \
  --at 2026-12-24T18:00:00Z --force --json
```

`--channel` takes a channel id, or a network's name when the organization
has one channel there. Without `--at` the post takes the queue's next slot.
Buffer publishes it itself (`schedulingType: automatic`); `bfr` checks the
channel first and refuses one that only takes reminder (notification)
posts, or whose queue is paused. The upload goes to Buffer's upload
service: one request up to 100 MB, 48 MB parts above, 1 GB at most.

`posts create` asks before posting; `--force` skips that, and without a
terminal it is required. `--dry-run` resolves the channel and checks
everything without uploading. The same file to the same channel is refused
the second time unless `--again`, from this machine's history.

TikTok options: `--ai-generated`, `--your-brand`, `--branded-content`,
`--thumbnail-ms`.

## Read posts

```sh
bfr posts list --channel tiktok --status scheduled,sent,error
bfr posts get <POST_ID>            # status, scheduled_at, sent_at, url once sent
bfr posts get --video clip.mp4     # the post this machine made from that file
bfr posts delete <POST_ID> --force
```

## Limits

Buffer's free plan allows 150 requests per 15 minutes, 600 per 24 hours and
1,000 per channel per 30 days, shared by every key on the account, and 10
queued posts per channel. `bfr limits` shows what is left. A 429 that asks
for a minute or less is waited out; a longer one exits 5 with reason
`rate_limited`, the window and the wait.

## Exit codes

| Code | Meaning |
|---|---|
| 0 | done |
| 2 | refused input: a bad argument, or Buffer refusing the post (`InvalidInputError`) |
| 3 | no key, or a key Buffer refuses or that lacks a scope |
| 4 | not found |
| 5 | Buffer failed or is rate limited (`reason`: `rate_limited`, `limit_reached`, `outcome_unknown`) |
| 6 | a change that needs `--force` without a terminal |

With `--json`, a failure is one document: `{"error": {"code", "message",
"reason", "remedy"}}`.

## Everything else

```sh
bfr account                        # the account and its organizations
bfr media upload clip.mp4          # prints the asset id
bfr api --query '{ account { id } }'
bfr config show
bfr info
```

## License

Copyright (C) 2026 Caleb Piekstra. Licensed under the GNU Affero General
Public License, version 3 only (AGPL-3.0-only); see LICENSE.
