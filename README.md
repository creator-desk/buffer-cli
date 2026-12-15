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

## Profiles

Each Buffer account is a named profile (`work`, `home`), and every command
that touches an account needs `--profile <NAME>`. There is no default
profile, no environment variable that picks one, and a lone profile is
never picked for you: without the flag a command exits 2 listing the
profiles. `--help`, `--version`, `info`, `profiles …`, `config path`,
`config show`, `completions` and `self-update` need none.

```sh
bfr profiles add work              # one per Buffer account
bfr profiles list
bfr profiles rename work brand1    # keeps its key, settings and history
bfr profiles remove brand1 --force # removes its key, settings and history
bfr profiles adopt work            # the key stored before profiles becomes `work`
bfr profiles leftovers             # keys and histories no profile has
```

Coming from 0.1, `adopt` before you add a profile for the same account: a
new profile has neither the key nor the history of 0.1. `profiles add` says
so while the earlier key or history belongs to no profile.

A profile keeps its own key, its own organization setting and its own post
history. A second brand with its own Buffer account is a second profile.

The key and the history are kept under the profile's storage name, which it
gets when it is added and keeps through renames. A profile removed and added
again under the same name is a new one, with neither. A profile made before
storage names is kept under the name it had then, and works as it is.
`profiles leftovers` lists what is kept under a storage name no profile of
this config has. `--remove <STORAGE_NAME>` deletes it for good: it asks
first unless `--force`, and another `--config` may have a profile stored
there, which this one cannot see.

### A lost config

The config says which storage name is whose. With a config that was lost,
made anew or put back from before the profile was added, a profile added
again has no key and no history. `posts create` still refuses (exit 2) a
video that a history no profile has says went to the same channel, as it
refuses one from the profile's own history; `--again` posts it. `history.json`
counts too while no profile has adopted it. To give the profile its history
back:

1. `bfr profiles add work`, if `work` is not there, and sign in again. For
   the profile that had adopted the sign-in from before profiles, run `bfr
   profiles adopt work` instead: that gives it its key and `history.json`
   back, with no new sign-in, and it is done. If the key reaches more than
   one organization, choose it again with `bfr --profile work config set
   organization <ID>`.
2. `bfr profiles leftovers` lists the earlier storage name, say
   `work.0123456789abcdef`.
3. `bfr --profile work posts recover work.0123456789abcdef` adds the records
   of that history to the profile's own, those of the key's channels only:
   `other_channel_records` in `--json` counts the rest: records of channels
   this key does not reach, such as another account's. What was posted since the loss stays in it. Running it twice changes
   nothing.
4. `bfr profiles leftovers --remove work.0123456789abcdef` then removes the
   earlier history and key. Do this last: before step 3 it deletes the only
   record of those posts.

If the profile that had adopted the earlier sign-in was added again instead,
`bfr --profile work posts recover history.json` takes that history over. A
history or a profile that does not read is named on stderr, and the others
still count.

## Sign in

Create an API key at https://publish.buffer.com/settings/api with the
scopes `account:read`, `posts:read`, `posts:write`, `assets:read` and
`assets:write`, then:

```sh
bfr profiles add work
pbpaste | bfr --profile work auth login --stdin   # checks the key with Buffer, then stores it
bfr --profile work auth status                    # reads no keychain item
bfr --profile work auth key                       # the first call after an install; answer its dialog with Always Allow
```

The key is never taken on the command line, and no environment variable
supplies it: `BFR_API_KEY`, read before profiles, is now refused by name
(store it with `bfr --profile <NAME> auth login --from-env BFR_API_KEY`).
When the key reaches one organization, login remembers it in the profile;
otherwise `bfr --profile <NAME> config set organization <ID>`. `--org <ID>`
(or `BFR_ORG`) picks another organization of the profile's account for one
run; it never picks a profile. `bfr --profile <NAME> auth status --check`
says when the key does not reach the organization, and whether that came from
the profile or from `--org`/`BFR_ORG`.

## Post a video

```sh
bfr --profile work channels list
bfr --profile work posts create --channel tiktok --video clip.mp4 --caption-file caption.txt \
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
the second time (reason `already_posted`) unless `--again`, from this
machine's history of that profile, or from a history that no profile has
(see "A lost config").

TikTok options: `--ai-generated`, `--your-brand`, `--branded-content`,
`--thumbnail-ms`.

## Read posts

```sh
bfr --profile work posts list --channel tiktok --status scheduled,sent,error
bfr --profile work posts get <POST_ID>         # status, scheduled_at, sent_at, url once sent
bfr --profile work posts get --video clip.mp4  # the post this machine made from that file
bfr --profile work posts delete <POST_ID> --force
bfr --profile work posts recover <STORAGE_NAME> # take over a history no profile has
```

## Limits

Buffer's free plan allows 150 requests per 15 minutes, 600 per 24 hours and
1,000 per channel per 30 days, shared by every key on the account, and 10
queued posts per channel. `bfr --profile <NAME> limits` shows what is left. A 429 that asks
for a minute or less is waited out; a longer one exits 5 with reason
`rate_limited`, the window and the wait.

## Exit codes

| Code | Meaning |
|---|---|
| 0 | done |
| 2 | refused input: a bad argument, a missing or unknown `--profile`, a video already sent to that channel (`reason`: `already_posted`), no organization chosen (`no_organization`), `BFR_API_KEY` set in the environment (`env_key_set`), or Buffer refusing the post (`InvalidInputError`) |
| 3 | no key, or a key Buffer refuses or that lacks a scope |
| 4 | not found |
| 5 | Buffer failed or is rate limited (`reason`: `rate_limited`, `limit_reached`, `outcome_unknown`), or another run held the config's lock for 10 seconds or the key lock for longer than the command waits: run it again (after `auth logout` or `profiles remove` the key may already be gone) |
| 6 | a change that needs `--force` without a terminal |

With `--json`, a failure is one document: `{"error": {"code", "message",
"reason", "remedy"}}`.

## Everything else

```sh
bfr --profile work account                     # the account and its organizations
bfr --profile work media upload clip.mp4       # prints the asset id
bfr --profile work api --query '{ account { id } }'
bfr --profile work config show                 # the profile's settings (profile-settings/v1)
bfr config show                                # the whole file (config-file/v1)
bfr info
```

## License

Copyright (C) 2026 Caleb Piekstra. Licensed under the GNU Affero General
Public License, version 3 only (AGPL-3.0-only); see LICENSE.
