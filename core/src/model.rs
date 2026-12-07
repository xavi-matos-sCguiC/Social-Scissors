//! Plain data types shared across the core.

use crate::time::Timestamp;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct RecordId(pub String);

#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct NodeId(pub String);

#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct DeviceId(pub String);

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AccountRef {
    pub id: String,
    pub display: String,
    pub read_only: bool,
    /// Copy such as "Also in Gmail and your Android devices".
    pub also_in: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub enum Network {
    Telegram,
    Bluesky,
    Mastodon,
    Discord,
    X,
    LinkedIn,
    Reddit,
    TikTok,
    Facebook,
    Instagram,
    Snapchat,
    WhatsApp,
}

impl Network {
    pub fn display(&self) -> &'static str {
        match self {
            Network::Telegram => "Telegram",
            Network::Bluesky => "Bluesky",
            Network::Mastodon => "Mastodon",
            Network::Discord => "Discord",
            Network::X => "X",
            Network::LinkedIn => "LinkedIn",
            Network::Reddit => "Reddit",
            Network::TikTok => "TikTok",
            Network::Facebook => "Facebook",
            Network::Instagram => "Instagram",
            Network::Snapchat => "Snapchat",
            Network::WhatsApp => "WhatsApp",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Source {
    Contacts(AccountRef),
    Network(Network),
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Record {
    pub id: RecordId,
    pub source: Source,
    pub native_id: String,
    pub handle: Option<String>,
    pub display_name: Option<String>,
    pub phones: Vec<String>,
    pub emails: Vec<String>,
    pub photo_hash: Option<u64>,
    pub default_avatar: bool,
    pub is_group: bool,
    pub account_created: Option<Timestamp>,
    pub following: Option<u32>,
    pub followers: Option<u32>,
    pub mutuals: u32,
    pub last_interaction: Option<Timestamp>,
    pub last_post: Option<Timestamp>,
    pub connected_since: Option<Timestamp>,
    pub edited_at: Option<Timestamp>,
    pub version: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub enum FrequencyAnswer {
    ThisWeek,
    ThisMonth,
    FewTimesAYear,
    Rarely,
    Never,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub enum Channel {
    Calls,
    Texts,
    WhatsApp,
    Telegram,
    Email,
    InPerson,
    SocialDms,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Answer {
    pub frequency: FrequencyAnswer,
    pub channels: Vec<Channel>,
    pub at: Timestamp,
}

/// A "probably the same person" link that was not merged. First-class data.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SoftLink {
    pub records: Vec<RecordId>,
    pub at: Timestamp,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Node {
    pub id: NodeId,
    pub records: Vec<RecordId>,
    pub soft_links: Vec<SoftLink>,
    pub answer: Option<Answer>,
}
