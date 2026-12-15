# AGENTS.md — buffer-cli

`bfr` drives Buffer's public GraphQL API (`https://api.buffer.com`) and its
upload service (`https://uploads.buffer.com`): the account and its
organizations, channels, media uploads, and posts Buffer publishes itself
(`schedulingType: automatic`), TikTok included. Rust, on cli-common
(`pk-cli-*`), pinned to a tag. Conforms to piekstra-cli/1. The binary is
`bfr`, not `buffer`, so it never shadows Buffer's own CLI (npm
`@bufferapp/cli`).

It exists so a scheduler can post to TikTok: TikTok's Content Posting API is
refused to private tools, and Buffer's approved app posts on the account's
behalf.

## Layout

| File | What it owns |
|---|---|
| `src/cli.rs` | The command tree |
| `src/main.rs` | Parse, run, map errors to exit codes; a clap error under `--json` becomes one JSON error document |
| `src/commands/mod.rs` | Dispatch, the `--profile` check, and `Ctx`: config, the profile's organization and key, the transport, `BFR_TEST_ROOT` |
| `src/commands/profiles.rs` | `profiles list\|add\|rename\|remove\|adopt\|leftovers`: the `ProfileHost` removing a profile's key, settings and history, and finding those no profile has |
| `src/commands/auth.rs` | `auth login\|status\|logout\|set-credential\|key`; login reads `account` with the key before storing it |
| `src/commands/account.rs` | `account`, `limits` |
| `src/commands/channels.rs` | `channels list\|get` |
| `src/commands/media.rs` | `media upload\|get` |
| `src/commands/posts.rs` | `posts create\|get\|list\|recover\|delete`, the duplicate guard, the recovery of an unconfirmed create, and taking over a history no profile has |
| `src/commands/api.rs` | The GraphQL passthrough; a mutation asks first |
| `src/buffer.rs` | Every GraphQL operation, the channel's publishing rules, and the DTOs |
| `src/client.rs` | The key header, https only, retries, `RateLimit` headers, Buffer's errors to exit codes |
| `src/upload.rs` | The tus upload: one request up to 100 MB, 48 MB parts above |
| `src/history.rs` | `history-<storage name>.json` (`history.json` for the adopted profile): what this machine posted, by the video's SHA-256 |
| `src/time.rs` | `--at` (RFC 3339 with a zone) to Buffer's `dueAt` |
| `src/store.rs` | The vault entry `<storage name>/api-key` (`api-key` for the adopted profile) and the lock it is written and removed under: the one seam that knows where a key lives |
| `docs/api.md` | Every operation, how Buffer answers, and the traps |

## Rules from the owner

- Buffer's public API only. The README says "Unofficial; not affiliated
  with or endorsed by Buffer."
- Posts are public. No real post is created from a test or a dogfooding
  run unless the owner asks for that one post; use `posts create
  --dry-run`, `media upload` (unattached assets are deleted after 7 days)
  and the reads.
- Automatic publishing only: `posts create` refuses a channel that takes
  only notification posts rather than making one.
- The free plan's API budget is small (150 per 15 minutes, 600 per day,
  1,000 per 30 days per channel, shared by every key): keep each command to
  the fewest requests, and never poll Buffer in a loop.
- No real ids, keys or the owner's email in any fixture, test, doc or
  commit; invented values only (`tests/fixtures/buffer/README.md`).
- `ppr check` before each push, a `cr` review, merge once piekstra-dev
  approves.

## Profiles

Every command that touches a Buffer account takes the required global
`--profile <NAME>` (cli-common DESIGN.md §2.5): no default, no environment
variable, a lone profile never picked. `commands::run` checks it before
anything reads the vault or the network; `needs_profile` lists the
commands that need it. A profile keeps its key (vault entry
`<storage name>/api-key`), its settings (`profiles.<name>` in the config)
and its history (`history-<storage name>.json`). Never key anything by the
profile's name, which a rename changes: use `store::entry` and
`history::file_name`. `history::ownerless` lists the histories no profile
has; `posts create` refuses a match there for the same channel like one of
its own, and the look never fails over one damaged profile or file: it
returns what it could not read, to be said on stderr. The profile that adopted the
earlier key (`bfr profiles adopt <NAME>`) keeps the vault entry `api-key`,
the top-level `organization` (moved under the profile on its first
settings write) and `history.json`. No variable supplies a key:
`BFR_API_KEY` is refused by name. `--org`/`BFR_ORG` pick an organization
within the profile's account only. Every config write goes through
`config::update` (cli-common's locked `ConfigStore::update`): do network
and keychain work first, then re-check inside the closure what it relied
on (`Ctx::still_here`, which also gives the name the profile has now). Never
`load` then `save`. The post history is written under the same lock
(`record_before_sending`, `settle_record`), and a remove drops it inside its
commit, so a running `posts create` never recreates it. A key is stored with
`Ctx::store_key` under `Store::lock`, the lock a remove and a logout delete
under; take it before the config's, never inside it. A remove names the
profile's one vault entry instead of listing them, so it needs no vault key. `config::forget_account` is for a change that forgets an
account: it drops the copy of the earlier config too. Messages name commands with
`crate::bfr()`, which carries the run's profile under the name it has now:
call it where the message is made, not before a long step.

## Tests are offline, always

`make test` and `make verify` reach no Buffer host and no keychain. The
tests run with the cargo feature `test-keys` (`make test`, or `cargo test
--features test-keys`); a build without it has none of what follows, and
`make smoke` checks that. `BFR_KEYCHAIN_SERVICE` makes the vault a test one under
`$XDG_CONFIG_HOME/bfr/vault` with its key in a file; `BFR_TEST_ROOT`
(honored only with it) points the API and the upload service at the stub in
`tests/support`, which answers each GraphQL operation by its name from
`tests/fixtures/buffer`, serves tus uploads, and records each request.
`tests/e2e.rs` drives the binary against it; `tests/cli_surface.rs` covers
help, exit codes and refusals before any read; `tests/no_personal_data.rs`
scans tracked files and holds the fixtures to invented values. Each test
gets its own config directory, named with an atomic counter, as both
`HOME` and `XDG_CONFIG_HOME`: the config's lock file is under `HOME`. A
unit test's `ConfigStore` takes `with_lock_dir`.

## Buffer

Read `docs/api.md` before changing a request. The traps:

- GraphQL answers HTTP 200 for most failures: `errors[].extensions.code`
  for a refused key, a missing resource or a fault; a typed
  `MutationError` inside `data` for input Buffer refuses.
- A rate limit is HTTP 429 with `Retry-After` and the window in
  `extensions.window`; the 15-minute one can ask for 900 s, which bfr
  reports instead of waiting.
- A mutation is never retried after a fault: Buffer may have made the post.
  `posts create` keeps the asset id in the history first, so `posts get
  --video` finds such a post by its asset.
- A wrong key answers HTTP 401 with `UNAUTHENTICATED`, not the documented
  `UNAUTHORIZED`: the HTTP status decides the exit code.
- `Asset` has no `size` field in the `assets` query; the upload's answer
  does.
- The upload service answers HTTP statuses with JSON or plain-text bodies.
- A TikTok channel's `type` is `account`.

## Shipping

`make verify` is the gate and mirrors CI. Release by pushing a tag `v*`
matching `Cargo.toml`'s version (`.github/workflows/release.yml`). Install
with `make install`, which signs the binary; run `bfr --profile <NAME> auth
key` once after each new binary and answer its one dialog with Always Allow.
