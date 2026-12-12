# Changelog

## 0.2.0

Profiles: each Buffer account is a named profile, and `--profile <NAME>` is
required on every command that touches an account. There is no default
profile.

### Callers must change

- Pass `--profile <NAME>` to every `auth`, `account`, `channels`, `media`,
  `posts`, `limits`, `api`, `config set` and `config unset` command, for
  example `bfr --profile <NAME> posts create --channel tiktok ... --force
  --json` and `bfr --profile <NAME> auth key --json`. Without it the command
  exits 2 before it reads the keychain or calls Buffer, listing the
  profiles. A lone profile is not picked.
- `--help`, `--version`, `info`, `profiles …`, `config path`, `config show`,
  `completions` and `self-update` need no profile.
- `BFR_API_KEY` is no longer read. A key from the environment would choose
  the account whatever `--profile` says. A command that would read a key
  exits 2 naming the variable while it is set. Store the key once with
  `bfr --profile <NAME> auth login --from-env BFR_API_KEY`, then unset it.
- `--org` and `BFR_ORG` still pick an organization, but only within the
  named profile's account. They never pick a profile.
- `config show --json` has two shapes, each with its own schema. With
  `--profile <NAME>` it is `profile-settings/v1`:
  `{"profile", "settings": {"organization"}}`. Without `--profile` it is
  `config-file/v1`, the whole file (`profiles`, plus the top-level
  `organization` until it moves under the adopted profile). `config set`
  and `config unset` print `profile-settings/v1`. Before, all three printed
  `config/v1` as `{"organization"}`, so a script reading `.organization`
  now reads `.settings.organization` with `--profile`.

### Adopting the existing sign-in

After installing, run once:

```sh
bfr profiles adopt <NAME>
```

Do it before `profiles add` for the same account: a new profile starts with
an empty post history. `profiles add` says so while the earlier key or
history belongs to no profile.

The key stored before profiles (vault entry `api-key`) becomes profile
`<NAME>`. Nothing is moved: no keychain item changes, so no new Always
Allow is needed. The adopted profile keeps the top-level `organization` and
`~/.config/bfr/history.json`, so the duplicate-post guard still knows what
was sent.

### Added

- `bfr profiles list|add|rename|remove|adopt`. A rename moves the profile's
  key and history. A remove deletes its key, settings and history, and asks
  first unless `--force`.
- A new profile keeps its key in the vault as `<profile>/api-key`, under the
  vault's one keychain key. Adding a profile therefore adds no keychain item.
- Settings are per profile (`profiles.<name>.organization`). With
  `--profile`, `config show` prints that profile's settings. Without it,
  `config show` prints the whole file.
- The duplicate-post history is per profile: `history-<profile>.json`.
- `auth status`, `auth login` (with or without `--no-verify`) and
  `auth set-credential` report `profile`. `auth logout` reports `profile`
  and `vault_kept`: whether the vault's key was left in place, which it
  always is without `--forget`.
- Messages that name a command include the run's profile.

### Changed

- `auth logout --forget` removes that profile's key and settings. It
  removes the vault's key only when the vault is then empty, so any other
  key is kept: another profile's, one still waiting for `profiles adopt`,
  or one a stopped `profiles rename` left. Before, it cleared the whole
  vault and config.
- `entries_cleared` in the JSON of `auth logout` is now always 0, as only an
  empty vault is cleared. It stays for compatibility; read `vault_kept`.
- To start over with a damaged vault, move `~/.config/bfr/vault` aside, run
  `bfr --profile <NAME> auth logout --forget`, then sign in to each profile
  again with `auth login`. The errors name the directory.
- `posts create` checks the profile and the history again, and writes its
  record, in one locked step just before it creates the post. A profile
  renamed or removed during the upload stops it with exit 2 and no post. So
  does another run that sent the same video meanwhile. A rename after that
  takes the record along.
- Once Buffer has made the post, `posts create` succeeds even when the
  history cannot be updated, and says so on stderr.
- `auth login` puts the earlier key back when it cannot record the new
  key's account.
- Every config write is a locked read-modify-write, so two commands that
  write at once both land. A run that finds the config locked for 10
  seconds exits 5 and changes nothing. The lock is an empty file in
  `~/.config/bfr/` (`config.json.lock`). It protects only between copies of
  bfr on 0.2.0 or later.
- `auth login`, `auth set-credential` and the organization lookup write
  nothing, and exit 2, when the profile was removed, renamed or replaced
  while they ran.
- A `profiles rename` or `remove` that stops partway finishes when it is
  run again.
- cli-common v0.51.0, up from v0.46.0.

### Rolling back to 0.1.x

0.1.x reads only the top-level `organization`, and its next config write
drops the `profiles` section: every profile's settings. So save the 0.2.0
config first. Before 0.2.0 replaces a config 0.1.x wrote, it copies it to
`config.json.pre-profiles` beside it, always the newest such config.
`auth logout --forget` and `profiles remove` of the adopted profile remove
that copy with the account.

To go back:

1. `cd ~/.config/bfr && cp config.json config.json.profiles`
2. `cp config.json.pre-profiles config.json`. If there is no such copy,
   0.1.x had no organization set or its account was forgotten:
   `echo '{}' > config.json`.
3. Install 0.1.x. It uses the key and post history from before profiles
   (the vault entry `api-key` and `history.json`), which the adopted
   profile shares. It does not see the other profiles' keys and histories,
   and leaves them as they are.

Never run `auth logout --forget` on 0.1.x: it clears the whole vault, every
profile's key included.

To return to 0.2.0 with the profiles as they were:

1. Install 0.2.0. Before running it, `cd ~/.config/bfr` and keep what 0.1.x
   last wrote: `cp config.json config.json.pre-profiles`.
2. `cp config.json.profiles config.json && rm config.json.profiles`
3. `bfr --profile <NAME> auth status --check` for each profile. If you
   signed in to another account or changed the organization on 0.1.x, sign
   the adopted profile in again with `auth login --overwrite`, or run
   `config set organization <ID>`: its saved settings are the older ones.

## 0.1.0

First release: Buffer's public GraphQL API from the command line.
