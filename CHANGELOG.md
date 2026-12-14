# Changelog

## Unreleased

- The repository is now `creator-desk/buffer-cli`: `self-update` reads its releases there, and the
  other links to it name it. GitHub redirects the old name.

## 0.2.1

- The tests' key store, a file, and their test host (`BFR_KEYCHAIN_SERVICE`,
  `BFR_TEST_ROOT`) are in a build with the cargo feature `test-keys` alone. A
  release build has neither, so no variable can move its vault or its host.
  `make smoke` checks a plain build for them. Nothing bfr stores changes, and
  0.2.0 reads it.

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

- `bfr profiles list|add|rename|remove|adopt|leftovers`. A remove deletes
  the profile's key, settings and history, and asks first unless `--force`.
  It needs no vault key, so a lost one does not stop it.
- A new profile keeps its key in the vault as `<storage name>/api-key`, under
  the vault's one keychain key. Adding a profile therefore adds no keychain
  item.
- A profile gets its storage name when it is added and keeps it through
  `profiles rename`. So a rename moves nothing, cannot be cut off halfway and
  can run while a command does. A profile removed and added again has none of
  the earlier one's key or history.
- `profiles leftovers` (`profile-leftovers/v1`) lists the keys and histories
  kept under a storage name no profile has; `--remove <STORAGE_NAME>` removes
  them (`profile-leftover-removed/v1`). That cannot be undone. It asks first
  unless `--force`, and another `--config` may have a profile stored there.
- `posts create` refuses (exit 2) a video that a history no profile has says
  went to the same channel: one a lost config left, or `history.json` while no
  profile has adopted it. `--again` posts it. `posts get --video` finds such a
  post when its channel is one of the key's account.
- The refusal of a video already sent, by the profile's own history or by one
  no profile has, carries the reason `already_posted`. With no organization
  chosen it is `no_organization`, and with `BFR_API_KEY` set `env_key_set`.
  All exit 2.
- `posts recover <STORAGE_NAME|FILE>` (`post-history-recovered/v1`) adds the
  records of such a history to the profile's, only those of channels its key
  reaches (`other_channel_records` counts the others). `profiles add` names it on
  stderr. See "A lost config" in the README.
- A profile or history that does not read is named on stderr, and the other
  histories are still looked at.
- Messages and JSON name the profile as it is called when they are printed,
  also after a rename while the command ran.
- Builds between 0.1.0 and 0.2.0 that already had profiles kept them under
  their names. Their config, vault and histories work as they are, with no
  new sign-in. Once this version adds, adopts or renames a profile, those
  builds refuse the config. 0.1.x still reads it.
- `profiles add`, `adopt` and `rename` refuse the name `drive` (exit 2).
- Settings are per profile (`profiles.<name>.organization`). With
  `--profile`, `config show` prints that profile's settings. Without it,
  `config show` prints the whole file.
- The duplicate-post history is per profile: `history-<storage name>.json`.
- `auth status`, `auth login` (with or without `--no-verify`) and
  `auth set-credential` report `profile`. `auth logout` reports `profile`
  and `vault_kept`: whether the vault's key was left in place, which it
  always is without `--forget`.
- `auth status --check` says when the key does not reach the organization
  the run acts in: `organization_reached` in the JSON, a `Mismatch` line in
  the text. `organization_source` is `profile` for the profile's setting and
  `override` for `--org` or `BFR_ORG`, and the line gives the remedy for that
  source.
- Messages that name a command include the run's profile.

### Changed

- `auth logout --forget` removes that profile's key and settings. It
  removes the vault's key only when the vault is then empty, so any other
  key is kept: another profile's, one still waiting for `profiles adopt`,
  or one `profiles leftovers` lists. Before, it cleared the whole
  vault and config.
- `entries_cleared` in the JSON of `auth logout` is now always 0, as only an
  empty vault is cleared. It stays for compatibility; read `vault_kept`.
- To start over with a damaged vault, move `~/.config/bfr/vault` aside, run
  `bfr --profile <NAME> auth logout --forget`, then sign in to each profile
  again with `auth login`. The errors name the directory.
- `posts create` checks the profile and the history again, and writes its
  record, in one locked step just before it creates the post. A profile
  removed during the upload stops it with exit 2 and no post. So does another
  run that sent the same video meanwhile. A rename does not stop it, and the
  record stays with the profile.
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
  nothing, and exit 2, when the profile was removed while they ran, also
  when another one has its name by then. After a rename they write under the
  new name.
- A key is stored and removed under a lock, `~/.config/bfr/token-refresh.lock`.
  `auth login`, `auth set-credential`, `auth logout` and `profiles remove`
  exit 5 when another process holds it for longer than they wait. The first
  two then stored nothing. After the other two the key may already be gone,
  and the profile of a `remove` is still listed: run the command again.
- A `profiles remove` that stops partway finishes when it is run again.
- cli-common v0.55.0, up from v0.46.0.

### Rolling back to 0.1.x

0.1.x reads only the top-level `organization`, and its next config write
drops the `profiles` section: every profile's settings. So save the 0.2.0
config first. Before 0.2.0 replaces a config 0.1.x wrote, it copies it to
`config.json.pre-profiles` beside it, always the newest such config.
`auth logout --forget` and `profiles remove` of the adopted profile remove
that copy with the account.

To go back:

1. Install 0.1.x. Until the next step is done, run nothing with it.
2. Save the 0.2.0 config, then restore 0.1.x's:

   ```sh
   test ! -e ~/.config/bfr/config.json.profiles &&
     cp ~/.config/bfr/config.json ~/.config/bfr/config.json.profiles &&
     if test -e ~/.config/bfr/config.json.pre-profiles; then
       cp ~/.config/bfr/config.json.pre-profiles ~/.config/bfr/config.json
     else
       echo '{}' > ~/.config/bfr/config.json
     fi
   ```

   It stops without changing anything when `config.json.profiles` is there
   already, so running it twice is safe. If that file is from an earlier
   rollback, move it away first. With no `config.json.pre-profiles`, 0.1.x
   had no organization set or its account was forgotten, and it starts with
   no settings.
3. Before anything else, with `BFR_ORG` unset, as it hides the config's
   organization, run `bfr auth status --check --json`, and check that
   `organizations` (what the key reaches) lists `account` (what the config
   names). 0.1.x uses the vault entry `api-key` and `history.json`, which the
   adopted profile shares, so it finds the key that profile stored last, and
   the restored config may name an earlier account's organization. A post to
   a channel given by its id goes to the key's account, whatever the config
   says. If they do not match, or no key is stored, run `bfr auth login
   --overwrite`.
4. An organization set on 0.2.0 by `auth login`, `config set` or `config
   unset`, or looked up by another command, is not in the restored file. If
   the key reaches several, run `bfr config set organization <ID>` again.

0.1.x does not see the keys and histories of profiles added on 0.2.0, and
leaves them as they are. Never run `bfr auth logout --forget` on 0.1.x: it
clears the whole vault, every profile's key included. No bfr command removes
`config.json.profiles`, which names your organizations: delete it if you are
not returning to 0.2.0.

To return to 0.2.0 with the profiles as they were, install it and, before any
other `bfr` command, run:

```sh
test -e ~/.config/bfr/config.json.profiles &&
  if test -e ~/.config/bfr/config.json &&
    ! grep -q '"profiles"' ~/.config/bfr/config.json; then
    cp ~/.config/bfr/config.json ~/.config/bfr/config.json.pre-profiles
  fi &&
  mv ~/.config/bfr/config.json.profiles ~/.config/bfr/config.json
```

It stops without changing anything when there is no `config.json.profiles`,
so running it twice is safe. The `cp` keeps what 0.1.x last wrote for another
rollback, and never a config with `profiles`, which 0.1.x did not write. The `mv` brings back every profile, the adopted one still marked
as such, so do not run `profiles adopt` again. Each finds its own key and
post history, and the adopted one has what 0.1.x posted meanwhile.

Without `config.json.profiles` the profiles' histories belong to no profile.
`posts create` still refuses what they hold, unless `--again`. To give each
profile its history back, follow "A lost config" in the README.

Then, before anything else and with `BFR_ORG` unset, run `bfr --profile <NAME>
auth status --check` for the adopted profile. Its key is the one 0.1.x stored last, and its settings
are from before the rollback, so they can belong to two accounts. On a
`Mismatch` line, or with no key stored, run `bfr --profile <NAME> auth login
--overwrite`. An organization set on 0.1.x by `auth login`, `config set` or
`config unset` is not in the file either: if the key reaches several, run `bfr
--profile <NAME> config set organization <ID>` again.

## 0.1.0

First release: Buffer's public GraphQL API from the command line.
