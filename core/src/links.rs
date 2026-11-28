//! Profile URL builders for "Check" and link-out steps.

use crate::model::{Network, Record, Source};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum LinkConfidence {
    StableId,
    Handle,
    FindManually,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Link {
    pub url: String,
    pub confidence: LinkConfidence,
}

fn link(url: String, confidence: LinkConfidence) -> Option<Link> {
    Some(Link { url, confidence })
}

/// Percent-encode everything except RFC 3986 unreserved characters.
fn encode(s: &str) -> String {
    let mut out = String::new();
    for b in s.trim().bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

fn is_numeric_id(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit())
}

fn handle_of(r: &Record) -> Option<&str> {
    r.handle
        .as_deref()
        .map(|h| h.trim().trim_start_matches('@'))
        .filter(|h| !h.is_empty())
}

fn name_of(r: &Record) -> Option<&str> {
    r.display_name
        .as_deref()
        .map(str::trim)
        .filter(|n| !n.is_empty())
}

pub fn profile_link(r: &Record) -> Option<Link> {
    let network = match &r.source {
        Source::Contacts(_) => return None,
        Source::Network(n) => *n,
    };
    let id = r.native_id.as_str();
    let numeric = is_numeric_id(id);
    let handle = handle_of(r);
    let search = |url_prefix: &str| {
        name_of(r).and_then(|n| {
            link(
                format!("{url_prefix}{}", encode(n)),
                LinkConfidence::FindManually,
            )
        })
    };
    let by_handle =
        |prefix: &str| handle.and_then(|h| link(format!("{prefix}{h}"), LinkConfidence::Handle));
    let by_id = |url: String| link(url, LinkConfidence::StableId);

    match network {
        Network::Discord if r.is_group => numeric
            .then(|| by_id(format!("https://discord.com/channels/{id}")))
            .flatten(),
        Network::Reddit if r.is_group => by_handle("https://reddit.com/r/"),
        Network::X => {
            if numeric {
                by_id(format!("https://x.com/i/user/{id}"))
            } else {
                by_handle("https://x.com/").or_else(|| {
                    name_of(r).and_then(|n| {
                        link(
                            format!("https://x.com/search?q={}&f=user", encode(n)),
                            LinkConfidence::FindManually,
                        )
                    })
                })
            }
        }
        Network::Discord => numeric
            .then(|| by_id(format!("https://discord.com/users/{id}")))
            .flatten(),
        Network::Telegram => {
            if numeric {
                by_id(format!("tg://user?id={id}"))
            } else {
                by_handle("https://t.me/")
            }
        }
        Network::Instagram => by_handle("https://instagram.com/")
            .or_else(|| search("https://www.instagram.com/explore/search/keyword/?q=")),
        Network::Facebook => {
            if numeric {
                by_id(format!("https://facebook.com/profile.php?id={id}"))
            } else {
                by_handle("https://facebook.com/")
                    .or_else(|| search("https://facebook.com/search/people/?q="))
            }
        }
        Network::LinkedIn => by_handle("https://linkedin.com/in/")
            .or_else(|| search("https://www.linkedin.com/search/results/people/?keywords=")),
        Network::Bluesky => id
            .starts_with("did:")
            .then(|| by_id(format!("https://bsky.app/profile/{id}")))
            .flatten(),
        Network::Mastodon => {
            let (user, instance) = handle?.split_once('@')?;
            if user.is_empty() || instance.is_empty() {
                None
            } else {
                link(
                    format!("https://{instance}/@{user}"),
                    LinkConfidence::Handle,
                )
            }
        }
        Network::Reddit => by_handle("https://reddit.com/user/"),
        Network::TikTok => {
            handle.and_then(|h| link(format!("https://tiktok.com/@{h}"), LinkConfidence::Handle))
        }
        Network::Snapchat => by_handle("https://snapchat.com/add/"),
        Network::WhatsApp => {
            let digits: String = r
                .phones
                .first()?
                .chars()
                .filter(char::is_ascii_digit)
                .collect();
            if digits.is_empty() {
                None
            } else {
                by_id(format!("https://wa.me/{digits}"))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::RecordId;

    fn blank(source: Source, id: &str) -> Record {
        Record {
            id: RecordId(id.into()),
            source,
            native_id: String::new(),
            handle: None,
            display_name: None,
            phones: vec![],
            emails: vec![],
            photo_hash: None,
            default_avatar: false,
            is_group: false,
            account_created: None,
            following: None,
            followers: None,
            mutuals: 0,
            last_interaction: None,
            last_post: None,
            connected_since: None,
            edited_at: None,
            version: 0,
        }
    }

    fn net(network: Network, native_id: &str, handle: Option<&str>) -> Record {
        let mut r = blank(Source::Network(network), "r1");
        r.native_id = native_id.into();
        r.handle = handle.map(Into::into);
        r
    }

    fn contact(id: &str) -> Record {
        use crate::model::AccountRef;
        blank(
            Source::Contacts(AccountRef {
                id: "a1".into(),
                display: "Gmail".into(),
                read_only: false,
                also_in: String::new(),
            }),
            id,
        )
    }

    #[test]
    fn x_prefers_numeric_id() {
        let l = profile_link(&net(Network::X, "12345", Some("crypto_gains_4u"))).unwrap();
        assert_eq!(l.url, "https://x.com/i/user/12345");
        assert_eq!(l.confidence, LinkConfidence::StableId);
    }
    #[test]
    fn instagram_uses_handle() {
        let l = profile_link(&net(Network::Instagram, "", Some("danaw_photos"))).unwrap();
        assert_eq!(l.url, "https://instagram.com/danaw_photos");
        assert_eq!(l.confidence, LinkConfidence::Handle);
    }
    #[test]
    fn facebook_name_only_falls_back_to_search() {
        let mut r = net(Network::Facebook, "", None);
        r.display_name = Some("Dana Whitfield".into());
        let l = profile_link(&r).unwrap();
        assert_eq!(
            l.url,
            "https://facebook.com/search/people/?q=Dana%20Whitfield"
        );
        assert_eq!(l.confidence, LinkConfidence::FindManually);
    }
    #[test]
    fn mastodon_splits_instance() {
        assert_eq!(
            profile_link(&net(Network::Mastodon, "", Some("ana@mastodon.social")))
                .unwrap()
                .url,
            "https://mastodon.social/@ana"
        );
    }
    #[test]
    fn contacts_have_no_profile_link() {
        assert!(profile_link(&contact("c1")).is_none());
    }
    #[test]
    fn whatsapp_strips_formatting() {
        let mut r = net(Network::WhatsApp, "", None);
        r.phones = vec!["+1 (555) 013-7781".into()];
        assert_eq!(profile_link(&r).unwrap().url, "https://wa.me/15550137781");
    }
    #[test]
    fn discord_server_links_to_channels() {
        let mut r = net(Network::Discord, "98765", None);
        r.is_group = true;
        let l = profile_link(&r).unwrap();
        assert_eq!(l.url, "https://discord.com/channels/98765");
        assert_eq!(l.confidence, LinkConfidence::StableId);
    }
    #[test]
    fn discord_group_non_numeric_id_has_no_link() {
        let mut r = net(Network::Discord, "my-server", None);
        r.is_group = true;
        assert!(profile_link(&r).is_none());
    }
    #[test]
    fn subreddit_links_to_r() {
        let mut r = net(Network::Reddit, "", Some("rust"));
        r.is_group = true;
        assert_eq!(profile_link(&r).unwrap().url, "https://reddit.com/r/rust");
    }
    #[test]
    fn name_only_search_fallbacks() {
        let mut x = net(Network::X, "", None);
        x.display_name = Some("Dana W".into());
        let l = profile_link(&x).unwrap();
        assert_eq!(l.url, "https://x.com/search?q=Dana%20W&f=user");
        assert_eq!(l.confidence, LinkConfidence::FindManually);
        let mut i = net(Network::Instagram, "", None);
        i.display_name = Some("Dana W".into());
        assert_eq!(
            profile_link(&i).unwrap().url,
            "https://www.instagram.com/explore/search/keyword/?q=Dana%20W"
        );
        let mut li = net(Network::LinkedIn, "", None);
        li.display_name = Some("Dana W".into());
        assert_eq!(
            profile_link(&li).unwrap().url,
            "https://www.linkedin.com/search/results/people/?keywords=Dana%20W"
        );
    }
    #[test]
    fn missing_fields_give_none() {
        assert!(profile_link(&net(Network::Telegram, "", None)).is_none());
        assert!(profile_link(&net(Network::Bluesky, "notadid", None)).is_none());
        assert!(profile_link(&net(Network::TikTok, "", None)).is_none());
        assert!(profile_link(&net(Network::Discord, "abc", None)).is_none());
    }
}
