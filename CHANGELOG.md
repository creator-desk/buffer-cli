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

### Adopting the existing sign-in

After installing, run once:

```sh
bfr profiles adopt <NAME>
```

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
- `auth status` and `auth login` report `profile`. `auth logout` reports
  `profile` and `vault_kept`.
- Messages that name a command include the run's profile.

### Changed

- `auth logout --forget` removes that profile's key and settings. It
  removes the vault's key only when no other profile keeps a key. Before,
  it cleared the whole vault and config.
- cli-common v0.49.0, up from v0.46.0.

## 0.1.0

First release: Buffer's public GraphQL API from the command line.
