# Fixtures

Every file here is invented. None is a capture of a real Buffer answer: the
shapes follow Buffer's own documentation at developers.buffer.com (the
guides, the examples and the type reference, read 2026-12-11), as
`docs/api.md` records.

Rules, enforced by `tests/no_personal_data.rs`:

- Ids are 24 hex digits that are mostly zeros: the account `…a01`,
  organizations `…b01` and `…b02`, channels `…c01` (TikTok) and `…c02`
  (an Instagram profile), posts `…d01` and `…d02`, assets `…e01` and `…e02`.
- Names say `Example` or `example`; every web address is at `example.com`,
  an `@example…` profile on TikTok or Instagram, Buffer's media host under an
  invented id, or `support.buffer.com/example`.
- The TikTok video id in a post's link is `7000000000000000001`.

`../upgrade` holds configs as 0.1 and the builds with profiles before
storage names wrote them, under the same rules.

When a real answer differs from a fixture, change the fixture to the real
shape with invented values, and note the difference in `docs/api.md`. Never
commit a real answer.
