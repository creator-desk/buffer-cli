# Buffer's API as bfr uses it

Sources: developers.buffer.com, read 2026-12-11 (each page is also served
as Markdown at the same path with `.md`, and the whole site at
`/llms-full.txt`). **Live** marks what was checked against Buffer's real
answers on 2026-12-11.

## Endpoints

| What | Where |
|---|---|
| GraphQL | `POST https://api.buffer.com` with `{"query", "variables"}` |
| Uploads (tus 1.0.0) | `POST https://uploads.buffer.com/uploads`, then `PATCH` its `Location` |

Every request carries `Authorization: Bearer <key>`. A key is personal,
made at https://publish.buffer.com/settings/api with chosen scopes, and
reaches every organization of its account.

## Errors

GraphQL answers HTTP 200 for most failures.

| Answer | bfr's exit |
|---|---|
| HTTP 401, or `errors[0].extensions.code` `UNAUTHORIZED` | 3, `credential_refused`. **Live trap**: a wrong key answers HTTP 401 with code `UNAUTHENTICATED`, which the docs do not list; the status decides |
| `FORBIDDEN` | 3, `forbidden` |
| `NOT_FOUND` | 4 (**live**: `post` with an unknown id) |
| `UNEXPECTED` | 5; a query is retried twice, a mutation never |
| `RATE_LIMIT_EXCEEDED`, HTTP 429 | 5, `rate_limited` |
| `GRAPHQL_VALIDATION_FAILED` | 5, `bad_request`: bfr asked for a field Buffer does not have (**live**) |
| `BAD_USER_INPUT` | 2 |
| a typed `MutationError` in `data` (`InvalidInputError`, ...) | 2; `LimitReachedError` 5 `limit_reached`; `NotFoundError` 4; `UnauthorizedError` 3 |

`errors` can come with data that is whole (a warning); bfr keeps such data
and fails only when `data` or one of its fields is null.

A mutation that fails with a 5xx, `UNEXPECTED` or no answer at all may still
have been carried out. bfr does not retry it and exits 5 with reason
`outcome_unknown`.

## Rate limits

Every authenticated answer carries, per window (`15m`, `24h`, `30d`):

```http
RateLimit:        "15m"; r=146; t=892
RateLimit-Policy: "15m"; q=150; w=900; pk=:…:
```

The HTTP client joins the repeated headers with `, `; bfr splits them at
each comma before a quoted name. **Live**: the free plan's quotas are 150,
600 and 1,000 (one channel). A 429 carries `Retry-After` and
`extensions.window`. bfr waits out a `Retry-After` of 60 s or less, up to
three tries, and reports a longer one. Buffer's API credits, when bought,
show in `Buffer-RateLimit-Credits`.

Uploads have their own limits (30 a minute, 300 an hour) and do not count
against the request limits; a poll of `assets` does.

## Operations

### `account` (auth login, account, organization lookup)

```graphql
query Account { account { id name organizations { id name channelCount } } }
```

`Account.email` exists but bfr never asks for it. **Live**.

### `channels`, `channel`

```graphql
query Channels($org: OrganizationId!) { channels(input: { organizationId: $org }) { …fields } }
query Channel($id: ChannelId!) { channel(input: { id: $id }) { …fields } }
```

Fields: `id name displayName service type descriptor organizationId
isDisconnected isLocked isQueuePaused hasActiveMemberDevice externalLink
timezone metadata { __typename ... on TiktokMetadata { defaultToReminders }
… }`. **Live**: a TikTok channel's `type` is `account`, and its
`externalLink` is `https://tiktok.com/@<handle>`.

How a channel may publish (Buffer's "Automatic and notification publishing"
table):

| Channel | `schedulingType` |
|---|---|
| `instagram` + `profile`, `facebook` + `group` | `notification` only: bfr refuses |
| other `instagram`, `tiktok`, `youtube` | `automatic` or `notification`; bfr sends `automatic` |
| everything else | `automatic` only |

`metadata.defaultToReminders` is only the composer's default; an explicit
`automatic` overrides it. A disconnected, locked or paused channel is
refused before anything is uploaded.

### Uploads

Single request, for a file of up to 100 MB:

```http
POST /uploads
Tus-Resumable: 1.0.0
Content-Type: application/offset+octet-stream
Upload-Length: <bytes>
Upload-Metadata: filename <base64>,organizationId <base64>
<the file>
```

`201` with the asset: `{id, type, mimeType, size, status, source,
thumbnail, video: {width, height, durationMs, frameRate, audioCodec,
videoCodec}}`. **Live**: a 4-second H.264 MP4 answered `status: ready` at
once.

Larger: the same POST with no body answers `201` and `Location`; each
`PATCH` with `Upload-Offset` and a part under 100 MB (bfr sends 48 MB)
answers `204`, the last `200` with the asset. bfr sends the key to the
`Location` only when its host is the upload service's.

Errors are HTTP statuses with JSON or plain-text bodies: 401 → 3, 403
(missing `assets:write`) → 3, 413/415/422 → 2, 429 → 5 `rate_limited`,
others → 5.

Videos: `mp4 mov m4v avi webm`, 1 GB at most; bfr checks the extension and
size before any request. An asset no post uses is deleted after 7 days.

### `assets`

```graphql
query Assets($org: OrganizationId!, $ids: [AssetId!]!) {
  assets(input: { organizationId: $org, ids: $ids }) { edges { node { __typename id status type mimeType } } }
}
```

**Live trap**: `Asset` has no `size` here (`GRAPHQL_VALIDATION_FAILED`),
though the upload's answer has one. An id not found is left out. bfr polls
it only when an upload answers other than `ready`: 5 s, doubling, at most
60 s apart, for five minutes.

### `createPost`

```graphql
mutation CreatePost($input: CreatePostInput!) {
  createPost(input: $input) {
    __typename
    ... on PostActionSuccess { post { …post fields } }
    ... on MutationError { message }
  }
}
```

bfr's input: `channelId`, `text`, `schedulingType: automatic`, `mode:
customScheduled` with `dueAt` (UTC, `…T18:00:00.000Z`) or `mode:
addToQueue`, `assets: [{ video: { id, metadata: { thumbnailOffset } } }]`,
and for TikTok `metadata.tiktok: { isAiGenerated, isBrandOrganic,
isBrandedContent }`. TikTok takes 2,200 characters of caption with a video;
bfr checks that first. The free plan queues 10 posts per channel
(`LimitReachedError`).

Not yet exercised live: the owner has not asked for a real post.

### `post`, `posts`

```graphql
query Post($id: PostId!) { post(input: { id: $id }) { …post fields } }
query Posts($org: OrganizationId!, $first: Int, $after: String, $filter: PostsFiltersInput) {
  posts(first: $first, after: $after, input: { organizationId: $org, filter: $filter }) {
    edges { node { …post fields } } pageInfo { hasNextPage endCursor }
  }
}
```

Post fields: `id status text channelId channelService schedulingType
shareMode dueAt sentAt createdAt externalLink notificationStatus
isCustomScheduled error { message supportUrl } assets { __typename id
mimeType source }`. `status` is one of `draft error needs_approval
scheduled sending sent`. **Live**: a sent TikTok post's `externalLink` is
`https://www.tiktok.com/@<handle>/video/<id>?utm_campaign=…&utm_source=…`,
and a post made outside Buffer's API (`via: network`) has an asset with a
null `id`.

### `deletePost`

```graphql
mutation DeletePost($id: PostId!) {
  deletePost(input: { id: $id }) { __typename ... on DeletePostSuccess { id } ... on MutationError { message } }
}
```

Deleting a sent post leaves it on the network.

## The history and an unconfirmed post

`posts create` writes `{video, sha256, channel_id, asset_id}` to the
profile's history, `~/.config/bfr/history-<storage name>.json` (`history.json`
for the profile that adopted the key stored before profiles), after the
upload and before `createPost`, then
adds `post_id` once Buffer confirms. A refused post removes its record. A
record without a `post_id` is a create Buffer never confirmed: `posts get
--video` then reads the channel's newest 50 posts for one carrying the
asset, and records it if found.
