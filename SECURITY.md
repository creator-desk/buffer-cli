# Security

## What bfr keeps

| What | Where |
|---|---|
| The profiles, and each one's organization | `~/.config/bfr/config.json` (owner-only) |
| What this machine posted per profile: file name, SHA-256, channel, asset and post ids | `~/.config/bfr/history-<profile>.json`; `history.json` for the adopted profile (owner-only) |
| A copy of the config from before profiles, which names that account's organization. Made once, for going back to 0.1; removed by `auth logout --forget` or `profiles remove` of the adopted profile | `~/.config/bfr/config.json.pre-profiles` (owner-only) |
| The config's lock, an empty file | `~/.config/bfr/config.json.lock` (owner-only) |
| Each profile's Buffer API key | the vault entry `<profile>/api-key`; the entry `api-key` for the profile that adopted the key stored before profiles |
| The vault's key | the keychain, service `piekstra.bfr`, account `vault-key` |

The vault is encrypted owner-only files under `~/.config/bfr/vault/`
(cli-common's `pk_cli_auth::vault`). The key is read from standard input,
an environment variable named with `--from-env`, or a hidden prompt; never
from argv. No environment variable supplies the key, since one would choose
the account whatever `--profile` says; `BFR_API_KEY` is refused by name. Buffer's own CLI keeps its key in a plain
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

`bfr --profile <NAME> auth logout` removes that profile's key from this
machine; `--forget` also removes its settings, and the vault's key once the
vault holds no other key. It counts the keys of the profiles there are and
one waiting for `profiles adopt`. A key under a name no profile has, left by
a `profiles rename` that stopped partway or by a profile missing from the
config, is not counted and goes with the vault: finish the rename first. `bfr profiles remove <NAME>` removes the profile
with its key, settings and history. A key is revoked at Buffer under
Settings, API (https://publish.buffer.com/settings/api).

## Reporting

Report a vulnerability privately through GitHub's "Report a vulnerability"
on this repository.
