# Security

## What bfr keeps

| What | Where |
|---|---|
| The organization commands act in | `~/.config/bfr/config.json` (owner-only) |
| What this machine posted: file name, SHA-256, channel, asset and post ids | `~/.config/bfr/history.json` (owner-only) |
| The Buffer API key | the vault entry `api-key` |
| The vault's key | the keychain, service `piekstra.bfr`, account `vault-key` |

The vault is encrypted owner-only files under `~/.config/bfr/vault/`
(cli-common's `pk_cli_auth::vault`). The key is read from standard input,
an environment variable named with `--from-env`, or a hidden prompt; never
from argv. `BFR_API_KEY`, when set, is used for that run instead of the
vault and is never stored. Buffer's own CLI keeps its key in a plain
config file; bfr does not. Nothing secret goes into a log: `--verbose`
prints the operation's name and the requests left, never the variables.

## Where the key goes

Only to `https://api.buffer.com` and `https://uploads.buffer.com`, as an
`Authorization: Bearer` header, never in a URL. The client refuses any
address that is not https before the key is attached, and follows no
redirect. A large upload's part URL, which Buffer answers in `Location`,
gets the key only on the upload service's own host. `bfr api` sends a
GraphQL document to Buffer's endpoint and nowhere else.

## What bfr changes at Buffer

`media upload` and `posts create` upload files and create posts that Buffer
publishes, publicly, on the channel's network. `posts delete` deletes a
post from Buffer. Each asks first, and without a terminal needs `--force`;
`posts create --dry-run` uploads and creates nothing. bfr makes no
notification (reminder) posts and changes no channel or setting. `bfr api`
with a mutation asks first.

## Revoking

`bfr auth logout` removes the key from this machine; `--forget` also
removes the vault's key and the settings. A key is revoked at Buffer under
Settings, API (https://publish.buffer.com/settings/api).

## Reporting

Report a vulnerability privately through GitHub's "Report a vulnerability"
on this repository.
