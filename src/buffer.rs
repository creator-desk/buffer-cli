//! Buffer's GraphQL operations bfr sends, and the DTOs it prints from
//! their answers. `docs/api.md` records the shapes and the traps.

use pk_cli_core::transport::Transport;
use pk_cli_core::{CliError, Reason};
use serde_json::{json, Value};

use crate::client::{mutation_error, Client};

/// Buffer's `Service` values: a `--channel` given as one of these names the
/// organization's one channel on that network.
pub const SERVICES: &[&str] = &[
    "bluesky",
    "facebook",
    "googlebusiness",
    "instagram",
    "linkedin",
    "mastodon",
    "pinterest",
    "startPage",
    "substack",
    "threads",
    "tiktok",
    "twitter",
    "whatsapp",
    "youtube",
];

/// Buffer's `PostStatus` values.
pub const STATUSES: &[&str] = &[
    "draft",
    "error",
    "needs_approval",
    "scheduled",
    "sending",
    "sent",
];

const CHANNEL_FIELDS: &str = "id name displayName service type descriptor organizationId \
    isDisconnected isLocked isQueuePaused hasActiveMemberDevice externalLink timezone \
    metadata { __typename \
      ... on TiktokMetadata { defaultToReminders } \
      ... on InstagramMetadata { defaultToReminders } \
      ... on YoutubeMetadata { defaultToReminders } }";

const POST_FIELDS: &str = "id status text channelId channelService schedulingType shareMode \
    dueAt sentAt createdAt externalLink notificationStatus isCustomScheduled \
    error { message supportUrl } \
    assets { __typename id mimeType source }";

/// The account and its organizations. The email is not asked for.
pub fn account<T: Transport>(c: &Client<'_, T>) -> Result<Value, CliError> {
    let d = c.query(
        "query Account { account { id name organizations { id name channelCount } } }",
        json!({}),
    )?;
    Ok(d["account"].clone())
}

/// The organizations as `[{id, name, channel_count}]`.
pub fn organizations(account: &Value) -> Vec<Value> {
    account["organizations"]
        .as_array()
        .map(|orgs| {
            orgs.iter()
                .map(|o| {
                    json!({
                        "id": o["id"],
                        "name": o["name"],
                        "channel_count": o["channelCount"],
                    })
                })
                .collect()
        })
        .unwrap_or_default()
}

pub fn channels<T: Transport>(c: &Client<'_, T>, org: &str) -> Result<Vec<Value>, CliError> {
    let d = c.query(
        &format!(
            "query Channels($org: OrganizationId!) {{ channels(input: {{ organizationId: $org }}) \
             {{ {CHANNEL_FIELDS} }} }}"
        ),
        json!({ "org": org }),
    )?;
    Ok(d["channels"].as_array().cloned().unwrap_or_default())
}

pub fn channel<T: Transport>(c: &Client<'_, T>, id: &str) -> Result<Value, CliError> {
    let d = c.query(
        &format!(
            "query Channel($id: ChannelId!) {{ channel(input: {{ id: $id }}) {{ {CHANNEL_FIELDS} }} }}"
        ),
        json!({ "id": id }),
    )?;
    Ok(d["channel"].clone())
}

/// How a channel may publish, from its network and type (Buffer's "Automatic
/// and notification publishing" table).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Publishing {
    /// Buffer publishes on its own; reminders are not offered.
    AutomaticOnly,
    /// Either, chosen per post.
    Either,
    /// Only a reminder to the Buffer mobile app; someone posts by hand.
    NotificationOnly,
}

impl Publishing {
    pub fn of(ch: &Value) -> Publishing {
        match (ch["service"].as_str(), ch["type"].as_str()) {
            (Some("instagram"), Some("profile")) | (Some("facebook"), Some("group")) => {
                Publishing::NotificationOnly
            }
            (Some("instagram" | "tiktok" | "youtube"), _) => Publishing::Either,
            _ => Publishing::AutomaticOnly,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Publishing::AutomaticOnly => "automatic",
            Publishing::Either => "automatic_or_notification",
            Publishing::NotificationOnly => "notification_only",
        }
    }
}

/// A channel as channel/v1 prints it.
pub fn channel_json(ch: &Value) -> Value {
    let mut v = json!({
        "id": ch["id"],
        "service": ch["service"],
        "name": ch["name"],
        "display_name": ch["displayName"],
        "type": ch["type"],
        "publishing": Publishing::of(ch).as_str(),
        "disconnected": ch["isDisconnected"],
        "locked": ch["isLocked"],
        "queue_paused": ch["isQueuePaused"],
        "url": ch["externalLink"],
        "timezone": ch["timezone"],
        "organization_id": ch["organizationId"],
    });
    if let Some(r) = ch["metadata"]["defaultToReminders"].as_bool() {
        v["default_to_reminders"] = r.into();
    }
    v
}

/// Why `ch` cannot take an automatic post, if it cannot.
pub fn refuse_automatic(ch: &Value) -> Option<CliError> {
    let name = format!(
        "{} channel {} ({})",
        ch["service"].as_str().unwrap_or("?"),
        ch["id"].as_str().unwrap_or("?"),
        ch["name"].as_str().unwrap_or("?")
    );
    if Publishing::of(ch) == Publishing::NotificationOnly {
        return Some(
            CliError::Usage(format!(
                "the {name} only takes notification posts, which Buffer sends to the mobile app \
                 for someone to post by hand; bfr makes only posts Buffer publishes itself"
            ))
            .with_remedy("post to it from the Buffer app instead"),
        );
    }
    if ch["isDisconnected"] == true {
        return Some(
            CliError::Usage(format!("the {name} is disconnected from Buffer"))
                .with_remedy("reconnect it at https://publish.buffer.com"),
        );
    }
    if ch["isLocked"] == true {
        return Some(
            CliError::Usage(format!(
                "the {name} is locked: its plan has too few channels"
            ))
            .with_remedy("unlock it at https://publish.buffer.com"),
        );
    }
    if ch["isQueuePaused"] == true {
        return Some(
            CliError::Usage(format!(
                "the {name} has its queue paused, so nothing in it would be published"
            ))
            .with_remedy("resume the queue at https://publish.buffer.com"),
        );
    }
    None
}

/// The one channel `arg` names: an id, or a service name (`tiktok`) that
/// matches exactly one channel in `org`.
pub fn resolve_channel<T: Transport>(
    c: &Client<'_, T>,
    org: Option<&str>,
    arg: &str,
) -> Result<Value, CliError> {
    let bfr = crate::bfr();
    let wanted = arg.trim();
    if let Some(service) = SERVICES.iter().find(|s| s.eq_ignore_ascii_case(wanted)) {
        let org = org.ok_or_else(no_organization)?;
        let all = channels(c, org)?;
        let matching: Vec<&Value> = all.iter().filter(|ch| ch["service"] == *service).collect();
        return match matching.as_slice() {
            [one] => Ok((*one).clone()),
            [] => Err(CliError::NotFound(format!(
                "no {service} channel is connected to organization {org}"
            ))
            .with_remedy(format!("`{bfr} channels list` shows the channels"))),
            many => Err(CliError::Usage(format!(
                "{} {service} channels are connected; name one by id: {}",
                many.len(),
                many.iter()
                    .filter_map(|ch| ch["id"].as_str())
                    .collect::<Vec<_>>()
                    .join(", ")
            ))),
        };
    }
    let id = crate::config::check_id(wanted, "--channel")?;
    channel(c, &id).map_err(|e| {
        if e.exit_code() == 4 {
            CliError::NotFound(format!("no channel {id} in the key's organizations"))
                .with_remedy(format!("`{bfr} channels list` shows the channels"))
        } else {
            e
        }
    })
}

/// The reason of [`no_organization`]: its remedy names a command with
/// `--profile`, and the profile is not what is wrong.
pub const NO_ORGANIZATION: Reason = Reason::Provider("no_organization");

pub fn no_organization() -> CliError {
    let bfr = crate::bfr();
    CliError::Usage("no Buffer organization is chosen".into())
        .because(NO_ORGANIZATION)
        .with_remedy(format!(
            "`{bfr} account` lists them; `{bfr} config set organization <ID>`, or --org <ID>"
        ))
}

pub fn post<T: Transport>(c: &Client<'_, T>, id: &str) -> Result<Value, CliError> {
    let d = c.query(
        &format!("query Post($id: PostId!) {{ post(input: {{ id: $id }}) {{ {POST_FIELDS} }} }}"),
        json!({ "id": id }),
    )?;
    Ok(d["post"].clone())
}

/// One page of an organization's posts on `channel`, newest first as
/// Buffer sorts them.
pub fn posts<T: Transport>(
    c: &Client<'_, T>,
    org: &str,
    channel: &str,
    statuses: &[String],
    first: u32,
    after: Option<&str>,
) -> Result<(Vec<Value>, Option<String>), CliError> {
    let d = c.query(
        &format!(
            "query Posts($org: OrganizationId!, $first: Int, $after: String, $filter: \
             PostsFiltersInput) {{ posts(first: $first, after: $after, input: {{ \
             organizationId: $org, filter: $filter }}) {{ edges {{ node {{ {POST_FIELDS} }} }} \
             pageInfo {{ hasNextPage endCursor }} }} }}"
        ),
        json!({
            "org": org,
            "first": first,
            "after": after,
            "filter": { "channelIds": [channel], "status": statuses },
        }),
    )?;
    let page = &d["posts"];
    let items = page["edges"]
        .as_array()
        .map(|e| e.iter().map(|x| x["node"].clone()).collect())
        .unwrap_or_default();
    let next = if page["pageInfo"]["hasNextPage"] == true {
        page["pageInfo"]["endCursor"].as_str().map(str::to_string)
    } else {
        None
    };
    Ok((items, next))
}

/// What `posts create` sends: Buffer publishes it itself (`automatic`), at
/// `due_at` or in the queue's next slot.
pub struct NewPost<'a> {
    pub channel_id: &'a str,
    pub text: &'a str,
    pub asset_id: &'a str,
    pub due_at: Option<String>,
    pub thumbnail_ms: Option<u32>,
    /// `metadata.tiktok`, for a TikTok channel.
    pub tiktok: Option<Value>,
}

impl NewPost<'_> {
    pub fn input(&self) -> Value {
        let mut video = json!({ "id": self.asset_id });
        if let Some(ms) = self.thumbnail_ms {
            video["metadata"] = json!({ "thumbnailOffset": ms });
        }
        let mut input = json!({
            "channelId": self.channel_id,
            "text": self.text,
            "schedulingType": "automatic",
            "mode": if self.due_at.is_some() { "customScheduled" } else { "addToQueue" },
            "assets": [{ "video": video }],
        });
        if let Some(at) = &self.due_at {
            input["dueAt"] = at.clone().into();
        }
        if let Some(t) = &self.tiktok {
            input["metadata"] = json!({ "tiktok": t });
        }
        input
    }
}

pub fn create_post<T: Transport>(c: &Client<'_, T>, p: &NewPost<'_>) -> Result<Value, CliError> {
    let d = c.mutate(
        &format!(
            "mutation CreatePost($input: CreatePostInput!) {{ createPost(input: $input) {{ \
             __typename ... on PostActionSuccess {{ post {{ {POST_FIELDS} }} }} \
             ... on MutationError {{ message }} }} }}"
        ),
        json!({ "input": p.input() }),
    )?;
    let payload = &d["createPost"];
    if let Some(e) = mutation_error(payload) {
        return Err(e);
    }
    let post = &payload["post"];
    if post["id"].as_str().is_none_or(str::is_empty) {
        return Err(CliError::Upstream(
            "Buffer answered createPost without a post".into(),
        ));
    }
    Ok(post.clone())
}

pub fn delete_post<T: Transport>(c: &Client<'_, T>, id: &str) -> Result<(), CliError> {
    let d = c.mutate(
        "mutation DeletePost($id: PostId!) { deletePost(input: { id: $id }) { __typename \
         ... on DeletePostSuccess { id } ... on MutationError { message } } }",
        json!({ "id": id }),
    )?;
    let payload = &d["deletePost"];
    if let Some(e) = mutation_error(payload) {
        return Err(e);
    }
    Ok(())
}

/// Assets by id, to wait for one to be ready.
pub fn assets<T: Transport>(
    c: &Client<'_, T>,
    org: &str,
    ids: &[&str],
) -> Result<Vec<Value>, CliError> {
    let d = c.query(
        "query Assets($org: OrganizationId!, $ids: [AssetId!]!) { assets(input: { \
         organizationId: $org, ids: $ids }) { edges { node { __typename id status type mimeType } } } }",
        json!({ "org": org, "ids": ids }),
    )?;
    Ok(d["assets"]["edges"]
        .as_array()
        .map(|e| e.iter().map(|x| x["node"].clone()).collect())
        .unwrap_or_default())
}

/// A post as post/v1 prints it. `scheduled_at` is Buffer's `dueAt`; `url`
/// the post on the network once it is sent.
pub fn post_json(p: &Value) -> Value {
    let mut v = json!({
        "id": p["id"],
        "status": p["status"],
        "channel_id": p["channelId"],
        "service": p["channelService"],
        "scheduled_at": p["dueAt"],
        "sent_at": p["sentAt"],
        "url": p["externalLink"],
        "scheduling_type": p["schedulingType"],
        "share_mode": p["shareMode"],
        "created_at": p["createdAt"],
        "text": p["text"],
    });
    if let Some(n) = p["notificationStatus"].as_str() {
        v["notification_status"] = n.into();
    }
    if p["error"].is_object() {
        v["error"] = json!({
            "message": p["error"]["message"],
            "support_url": p["error"]["supportUrl"],
        });
    }
    let ids: Vec<Value> = p["assets"]
        .as_array()
        .map(|a| {
            a.iter()
                .map(|x| x["id"].clone())
                .filter(|id| !id.is_null())
                .collect()
        })
        .unwrap_or_default();
    v["asset_ids"] = ids.into();
    v
}

/// Whether post `p` carries asset `id`.
pub fn has_asset(p: &Value, id: &str) -> bool {
    p["assets"]
        .as_array()
        .is_some_and(|a| a.iter().any(|x| x["id"] == id))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn publishing_follows_the_networks_table() {
        let ch = |s: &str, t: &str| json!({"service": s, "type": t});
        assert_eq!(
            Publishing::of(&ch("tiktok", "business")),
            Publishing::Either
        );
        assert_eq!(
            Publishing::of(&ch("instagram", "profile")),
            Publishing::NotificationOnly
        );
        assert_eq!(
            Publishing::of(&ch("instagram", "business")),
            Publishing::Either
        );
        assert_eq!(
            Publishing::of(&ch("facebook", "group")),
            Publishing::NotificationOnly
        );
        assert_eq!(
            Publishing::of(&ch("facebook", "page")),
            Publishing::AutomaticOnly
        );
        assert_eq!(
            Publishing::of(&ch("threads", "profile")),
            Publishing::AutomaticOnly
        );
    }

    #[test]
    fn a_notification_only_or_unusable_channel_is_refused() {
        let base = json!({"id": "c1", "name": "n", "service": "tiktok", "type": "business",
            "isDisconnected": false, "isLocked": false, "isQueuePaused": false});
        assert!(refuse_automatic(&base).is_none());
        for (k, v) in [
            ("isDisconnected", true),
            ("isLocked", true),
            ("isQueuePaused", true),
        ] {
            let mut ch = base.clone();
            ch[k] = v.into();
            assert_eq!(refuse_automatic(&ch).unwrap().exit_code(), 2, "{k}");
        }
        let mut ch = base.clone();
        ch["service"] = "instagram".into();
        ch["type"] = "profile".into();
        let e = refuse_automatic(&ch).unwrap();
        assert!(e.message().contains("notification"));
    }

    #[test]
    fn the_input_is_automatic_and_queued_or_custom() {
        let p = NewPost {
            channel_id: "c1",
            text: "hi",
            asset_id: "a1",
            due_at: None,
            thumbnail_ms: None,
            tiktok: None,
        };
        let i = p.input();
        assert_eq!(i["schedulingType"], "automatic");
        assert_eq!(i["mode"], "addToQueue");
        assert!(i.get("dueAt").is_none());
        assert_eq!(i["assets"][0]["video"]["id"], "a1");
        let p = NewPost {
            due_at: Some("2026-12-24T18:00:00.000Z".into()),
            thumbnail_ms: Some(1500),
            tiktok: Some(json!({"isAiGenerated": true})),
            ..p
        };
        let i = p.input();
        assert_eq!(i["mode"], "customScheduled");
        assert_eq!(i["dueAt"], "2026-12-24T18:00:00.000Z");
        assert_eq!(i["assets"][0]["video"]["metadata"]["thumbnailOffset"], 1500);
        assert_eq!(i["metadata"]["tiktok"]["isAiGenerated"], true);
    }
}
